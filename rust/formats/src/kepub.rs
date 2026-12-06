//! Convert an existing EPUB by changing only its chapter documents and by
//! registering the Kobo pagination script. All original resources retain their paths.
use crate::metadata::{package_path, resolve, xml_source};
use ebook_rs::dom::xml_escape;
use roxmltree::{Document, Node, ParsingOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Write,
    ops::Range,
    path::Path,
};
use unicode_segmentation::UnicodeSegmentation;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

#[derive(Clone, Debug)]
pub struct KepubOptions {
    pub prefer_justification: bool,
    pub affect_hyphenation: bool,
    pub disable_hyphenation: bool,
    pub min_chars: i32,
    pub min_chars_before: i32,
    pub min_chars_after: i32,
    pub limit_lines: i32,
    pub extra_css: String,
    pub max_image_size: crate::ImageSize,
}
impl Default for KepubOptions {
    fn default() -> Self {
        Self {
            prefer_justification: false,
            affect_hyphenation: false,
            disable_hyphenation: false,
            min_chars: 6,
            min_chars_before: 3,
            min_chars_after: 3,
            limit_lines: 2,
            extra_css: String::new(),
            max_image_size: crate::ImageSize::None,
        }
    }
}
impl KepubOptions {
    fn stylesheet(&self) -> String {
        let hyphens = if !self.affect_hyphenation {
            String::new()
        } else if self.disable_hyphenation {
            "* { -webkit-hyphens: none !important; hyphens: none !important; }".into()
        } else if self.min_chars > 0 {
            let (n, b, a, l) = (
                self.min_chars,
                self.min_chars_before,
                self.min_chars_after,
                self.limit_lines,
            );
            format!(
                "* {{ -webkit-hyphens: auto; -webkit-hyphenate-limit-after: {a}; -webkit-hyphenate-limit-before: {b}; -webkit-hyphenate-limit-chars: {n} {b} {a}; -webkit-hyphenate-limit-lines: {l}; hyphens: auto; hyphenate-limit-chars: {n} {b} {a}; hyphenate-limit-lines: {l}; hyphenate-limit-last: page; }}\nh1, h2, h3, h4, h5, h6, td {{ -webkit-hyphens: none !important; hyphens: none !important; }}"
            )
        } else {
            String::new()
        };
        [hyphens.trim(), self.extra_css.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// Add Kobo resources directly to an existing EPUB for transfer to a reader.
pub fn kepubify_epub(source: &Path, destination: &Path, opts: &KepubOptions) -> Result<(), String> {
    crate::metadata::check_epub_content(source)?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut output = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    write(source, output.as_file_mut(), opts)?;
    output.as_file_mut().flush().map_err(|e| e.to_string())?;
    output.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

/// ebook-convert writes an EPUB 3 package before adding Kobo's device markup.
pub fn convert_kepub(source: &Path, destination: &Path, opts: &KepubOptions) -> Result<(), String> {
    convert_kepub_flow(source, destination, opts, crate::FlowOptions::KEPUB)
}
pub fn convert_kepub_flow(
    source: &Path,
    destination: &Path,
    opts: &KepubOptions,
    flow: crate::FlowOptions,
) -> Result<(), String> {
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let epub = work.path().join("intermediate.epub");
    crate::convert_epub_flow(
        source,
        &epub,
        &crate::EpubOptions {
            version: crate::EpubVersion::Three,
            max_image_size: opts.max_image_size,
            ..Default::default()
        },
        flow,
    )?;
    kepubify_epub(&epub, destination, opts)
}

const SCRIPT: &[u8] = include_bytes!("../assets/kobo.js");
pub(crate) type Edits = Vec<(Range<usize>, String)>;

pub(crate) fn qualified(n: Node<'_, '_>, tag: &str) -> String {
    let Some(ns) = n.tag_name().namespace() else {
        return tag.into();
    };
    if n.lookup_namespace_uri(None) == Some(ns) {
        return tag.into();
    }
    n.lookup_prefix(ns)
        .map_or_else(|| tag.into(), |p| format!("{p}:{tag}"))
}
pub(crate) fn close(source: &str, n: Node<'_, '_>) -> Result<usize, String> {
    source[n.range()]
        .rfind("</")
        .map(|v| n.range().start + v)
        .ok_or_else(|| format!("Empty EPUB {} element", n.tag_name().name()))
}
fn insert(edits: &mut Edits, at: usize, v: String) {
    edits.push((at..at, v));
}
pub(crate) fn apply(mut source: String, mut edits: Edits) -> String {
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    for (pos, replacement) in edits.into_iter().rev() {
        source.replace_range(pos, &replacement);
    }
    source
}
pub(crate) fn relative(base: &str, target: &str) -> String {
    let mut from = base.split('/').collect::<Vec<_>>();
    from.pop();
    let to = target.split('/').collect::<Vec<_>>();
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    "../".repeat(from.len() - shared) + &to[shared..].join("/")
}
fn document(source: String, js: &str, opts: &KepubOptions) -> Result<String, String> {
    let source = crate::kepub_input::clean_document(&source)?;
    let doc = Document::parse_with_options(
        &source,
        ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|e| format!("Invalid EPUB chapter XML: {e}"))?;
    let Some(body) = doc.descendants().find(|n| n.tag_name().name() == "body") else {
        return Ok(source);
    };
    let (Some(first), Some(last)) = (body.first_child(), body.last_child()) else {
        return Ok(source);
    };
    let div = qualified(body, "div");
    let span = qualified(body, "span");
    let mut edits = Vec::new();
    if !opts.extra_css.trim().is_empty() {
        for node in doc.descendants().filter(|n| {
            n.tag_name().name() == "style" && n.attribute("type").is_none_or(|t| t == "text/css")
        }) {
            if let (Some(first), Some(last)) = (node.first_child(), node.last_child()) {
                let css: String = node
                    .children()
                    .filter(|c| c.is_text())
                    .filter_map(|c| c.text())
                    .collect();
                let output = crate::kobo_css_overrides(&css, &opts.extra_css, true);
                if css != output {
                    edits.push((first.range().start..last.range().end, xml_escape(&output)));
                }
            }
        }
    }
    insert(
        &mut edits,
        first.range().start,
        format!(r#"<{div} id="book-columns"><{div} id="book-inner">"#),
    );
    insert(&mut edits, last.range().end, format!("</{div}></{div}>"));
    if let Some(head) = doc.descendants().find(|n| n.tag_name().name() == "head") {
        let style = qualified(head, "style");
        let script = qualified(head, "script");
        let extra = opts.stylesheet();
        let extra = if extra.is_empty() {
            String::new()
        } else {
            format!(
                r#"<{style} type="text/css" id="kepubify-extra-css">{}</{style}>"#,
                xml_escape(&extra)
            )
        };
        let markup = format!(
            r#"<{style} type="text/css" id="kobostylehacks">div#book-inner {{ margin-top: 0; margin-bottom: 0; }}</{style}><{style} type="text/css" id="koboSpanStyle">.koboSpan {{ -webkit-text-combine: inherit; }}</{style}>{extra}<{script} type="text/javascript" src="{}"></{script}>"#,
            xml_escape(js)
        );
        if let Ok(at) = close(&source, head) {
            insert(&mut edits, at, markup);
        } else {
            let mut text = source[head.range()].to_owned();
            if text.ends_with("/>") {
                text.truncate(text.len() - 2);
                text += &format!(">{markup}</{}>", qualified(head, "head"));
                edits.push((head.range(), text));
            }
        }
    }
    let mut stack = body.children().rev().collect::<Vec<_>>();
    let (mut para, mut seg, mut next) = (0, 0, true);
    while let Some(n) = stack.pop() {
        if n.is_element() {
            match n.tag_name().name() {
                "script" | "style" | "atom" | "pre" | "audio" | "video" | "svg" | "math" => {
                    continue;
                }
                "p" | "ol" | "ul" | "table" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    next = true
                }
                "img" => {
                    para += 1;
                    seg = 1;
                    let inner = &source[n.range()];
                    edits.push((
                        n.range(),
                        format!(
                            r#"<{span} class="koboSpan" id="kobo.{para}.{seg}">{inner}</{span}>"#
                        ),
                    ));
                    next = false;
                    continue;
                }
                _ => {}
            }
            stack.extend(n.children().rev());
        } else if n.is_text() {
            let value = n.text().unwrap_or("");
            if value.is_empty()
                || (value.trim().is_empty() && n.parent().is_none_or(|p| p.children().count() != 1))
            {
                continue;
            }
            if next {
                para += 1;
                seg = 0;
                next = false;
            }
            let mut markup = String::new();
            let mut value = value;
            let blank = value.trim().is_empty();
            if opts.prefer_justification && !blank {
                let trimmed = value.trim_start();
                markup.push_str(&xml_escape(&value[..value.len() - trimmed.len()]));
                value = trimmed;
            }
            for sentence in value.split_sentence_bounds() {
                seg += 1;
                let inside = if opts.prefer_justification && !blank {
                    sentence.trim_end()
                } else {
                    sentence
                };
                markup.push_str(&format!(
                    r#"<{span} class="koboSpan" id="kobo.{para}.{seg}">{}</{span}>"#,
                    xml_escape(inside)
                ));
                markup.push_str(&xml_escape(&sentence[inside.len()..]));
            }
            edits.push((n.range(), markup));
        }
    }
    Ok(apply(source, edits))
}

fn write(source: &Path, output: &mut File, opts: &KepubOptions) -> Result<(), String> {
    let mut zip = ZipArchive::new(File::open(source).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    if zip.index_for_name("META-INF/signatures.xml").is_some() {
        return Err("Kobo conversion would invalidate this EPUB’s digital signatures.".into());
    }
    let package = package_path(&mut zip)?;
    let (opf, encoding) = xml_source(&mut zip, &package)?;
    let doc = Document::parse_with_options(
        &opf,
        ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let is_epub3 = doc
        .root_element()
        .attribute("version")
        .is_some_and(|v| v.starts_with('3'));
    let manifest = doc
        .descendants()
        .find(|n| n.tag_name().name() == "manifest")
        .ok_or("Missing EPUB manifest")?;
    let items = manifest
        .children()
        .filter(|n| n.tag_name().name() == "item");
    let chapters: BTreeSet<_> = items
        .clone()
        .filter(|n| {
            matches!(
                n.attribute("media-type"),
                Some("application/xhtml+xml" | "text/html")
            ) && !n
                .attribute("properties")
                .is_some_and(|p| p.split_whitespace().any(|t| t == "nav"))
        })
        .filter_map(|n| n.attribute("href").and_then(|h| resolve(&package, h)))
        .collect();
    let styles: Vec<_> = items
        .clone()
        .filter(|n| n.attribute("media-type") == Some("text/css"))
        .filter_map(|n| n.attribute("href").and_then(|h| resolve(&package, h)))
        .collect();
    let existing = items
        .clone()
        .filter_map(|n| n.attribute("href"))
        .filter_map(|h| resolve(&package, h))
        .find(|p| p.rsplit('/').next() == Some("kobo.js"));
    let mut changed = BTreeMap::new();
    if !opts.extra_css.trim().is_empty() {
        for name in styles {
            let raw = crate::metadata::entry(&mut zip, &name, 16 * 1024 * 1024)?;
            let css = std::str::from_utf8(&raw).map_err(|e| e.to_string())?;
            let updated = crate::kobo_css_overrides(css, &opts.extra_css, true);
            if updated != css {
                changed.insert(name, updated.into_bytes());
            }
        }
    }
    let mut opf_edits = Edits::new();
    if is_epub3 {
        for item in manifest
            .children()
            .filter(|n| n.tag_name().name() == "item")
        {
            if let Some(path) = item.attribute("href").and_then(|h| resolve(&package, h))
                && chapters.contains(&path)
            {
                let cur = item.attribute("properties").unwrap_or("");
                if !cur.split_whitespace().any(|p| p == "scripted") {
                    let next = if cur.is_empty() {
                        "scripted".to_owned()
                    } else {
                        format!("{cur} scripted")
                    };
                    crate::edit::attribute(&mut opf_edits, &opf, item, "properties", &next);
                }
            }
        }
    }
    let mut new_script = None;
    let script = match existing {
        Some(p) => {
            changed.insert(p.clone(), SCRIPT.to_vec());
            if !opf_edits.is_empty() {
                changed.insert(
                    package.clone(),
                    encoding.encode(&apply(opf.clone(), opf_edits)),
                );
            }
            p
        }
        None => {
            let names: BTreeSet<_> = items.filter_map(|n| n.attribute("id")).collect();
            let id = (0..)
                .map(|i| format!("rune-kobo-{i}"))
                .find(|s| !names.contains(s.as_str()))
                .unwrap();
            let (href, path) = (0..)
                .find_map(|i| {
                    let h = if i == 0 {
                        "kobo.js".to_owned()
                    } else {
                        format!("rune-kobo-{i}.js")
                    };
                    let p = resolve(&package, &h)?;
                    zip.index_for_name(&p).is_none().then_some((h, p))
                })
                .unwrap();
            let tag = qualified(manifest, "item");
            let at = close(&opf, manifest)?;
            opf_edits.push((
                at..at,
                format!(r#"<{tag} id="{id}" href="{href}" media-type="application/javascript"/>"#),
            ));
            changed.insert(
                package.clone(),
                encoding.encode(&apply(opf.clone(), opf_edits)),
            );
            new_script = Some(path.clone());
            path
        }
    };
    let rewritten = match changed.remove(&package) {
        Some(bytes) => crate::metadata::decode_xml(&bytes, &package)?.0,
        None => opf,
    };
    let mut additions = BTreeMap::new();
    let rewritten =
        crate::kepub_frontmatter::prepare(&mut zip, &package, &rewritten, &script, &mut additions)?;
    changed.insert(package.clone(), encoding.encode(&rewritten));
    for chapter in chapters {
        let (html, encoding) = xml_source(&mut zip, &chapter)?;
        let js_href = crate::epub_options::uri(&relative(&chapter, &script));
        let converted = document(html, &js_href, opts).map_err(|e| format!("{chapter}: {e}"))?;
        changed.insert(chapter, encoding.encode(&converted));
    }
    let mut out = ZipWriter::new(output);
    out.set_raw_comment(zip.comment().to_vec().into_boxed_slice())
        .map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let member = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = member.name().map_err(|e| e.to_string())?.into_owned();
        if let Some(data) = changed.remove(&name) {
            out.start_file(name, member.options())
                .map_err(|e| e.to_string())?;
            out.write_all(&data).map_err(|e| e.to_string())?;
        } else {
            out.raw_copy_file(member).map_err(|e| e.to_string())?;
        }
    }
    for (path, data) in additions {
        out.start_file(path, SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        out.write_all(&data).map_err(|e| e.to_string())?;
    }
    if let Some(path) = new_script {
        out.start_file(path, SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        out.write_all(SCRIPT).map_err(|e| e.to_string())?;
    }
    out.finish().map_err(|e| e.to_string())?;
    Ok(())
}
