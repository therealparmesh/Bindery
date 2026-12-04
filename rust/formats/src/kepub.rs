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

const SCRIPT: &[u8] = include_bytes!("../../../resources/templates/kobo.js");
pub(crate) type Edits = Vec<(Range<usize>, String)>;

pub(crate) fn qualified(n: Node<'_, '_>, tag: &str) -> String {
    n.tag_name()
        .namespace()
        .and_then(|ns| n.lookup_prefix(ns))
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
fn document(source: String, js: &str) -> Result<String, String> {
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
    if doc.descendants().any(|n| {
        n.attribute("id") == Some("book-inner")
            && n.parent().and_then(|p| p.attribute("id")) == Some("book-columns")
    }) {
        return Ok(source);
    }
    let (Some(first), Some(last)) = (body.first_child(), body.last_child()) else {
        return Ok(source);
    };
    let div = qualified(body, "div");
    let span = qualified(body, "span");
    let mut edits = Vec::new();
    insert(
        &mut edits,
        first.range().start,
        format!(r#"<{div} id="book-columns"><{div} id="book-inner">"#),
    );
    insert(&mut edits, last.range().end, format!("</{div}></{div}>"));
    if let Some(head) = doc.descendants().find(|n| n.tag_name().name() == "head") {
        let style = qualified(head, "style");
        let script = qualified(head, "script");
        let markup = format!(
            r#"<{style} type="text/css" id="kobostylehacks">div#book-inner {{ margin-top: 0; margin-bottom: 0; }}</{style}><{style} type="text/css" id="koboSpanStyle">.koboSpan {{ -webkit-text-combine: inherit; }}</{style}><{script} type="text/javascript" src="{}"></{script}>"#,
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
                    next = true;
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
            for sentence in value.split_sentence_bounds() {
                seg += 1;
                markup.push_str(&format!(
                    r#"<{span} class="koboSpan" id="kobo.{para}.{seg}">{}</{span}>"#,
                    xml_escape(sentence)
                ));
            }
            edits.push((n.range(), markup));
        }
    }
    Ok(apply(source, edits))
}

pub fn write(source: &Path, output: &mut File) -> Result<(), String> {
    let mut zip = ZipArchive::new(File::open(source).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    if zip.index_for_name("META-INF/signatures.xml").is_some() {
        return Err("Kobo conversion would invalidate this EPUB’s digital signatures.".into());
    }
    let package = package_path(&mut zip)?;
    let (opf, encoding) = xml_source(&mut zip, &package)?;
    let doc = Document::parse(&opf).map_err(|e| e.to_string())?;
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
            )
        })
        .filter_map(|n| n.attribute("href").and_then(|h| resolve(&package, h)))
        .collect();
    let existing = items
        .clone()
        .filter_map(|n| n.attribute("href"))
        .filter_map(|h| resolve(&package, h))
        .find(|p| p.rsplit('/').next() == Some("kobo.js"));
    let mut changed = BTreeMap::new();
    let mut new_script = None;
    let script = match existing {
        Some(p) => p,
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
            changed.insert(package.clone(),encoding.encode(&apply(opf.clone(),vec![(at..at,format!(r#"<{tag} id="{id}" href="{href}" media-type="application/javascript"/>"#))])));
            new_script = Some(path.clone());
            path
        }
    };
    for chapter in chapters {
        let (html, encoding) = xml_source(&mut zip, &chapter)?;
        let converted =
            document(html, &relative(&chapter, &script)).map_err(|e| format!("{chapter}: {e}"))?;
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
    if let Some(path) = new_script {
        out.start_file(path, SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        out.write_all(SCRIPT).map_err(|e| e.to_string())?;
    }
    out.finish().map_err(|e| e.to_string())?;
    Ok(())
}
