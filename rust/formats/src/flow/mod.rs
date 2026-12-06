//! Split EPUB spine documents at publisher page breaks and device size limits.
mod chapter;
mod css;
mod extract;
use crate::{
    kepub::{apply, relative},
    metadata::{self, package_path, resolve, xml_source},
};
use ebook_rs::dom::xml_escape;
pub use extract::extract_book;
use roxmltree::{Document, Node, ParsingOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Write,
    path::Path,
};
use tempfile::NamedTempFile;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
type Result<T> = std::result::Result<T, String>;
type Anchors = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Clone, Copy, Debug)]
pub struct FlowOptions {
    pub size_kb: usize,
    pub dont_split_on_page_breaks: bool,
}
impl FlowOptions {
    pub const EPUB: Self = Self {
        size_kb: 260,
        dont_split_on_page_breaks: false,
    };
    pub const KEPUB: Self = Self {
        size_kb: 512,
        dont_split_on_page_breaks: false,
    };
}
fn parse(s: &str) -> Result<Document<'_>> {
    Document::parse_with_options(
        s,
        ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())
}
fn updated_tag(source: &str, n: Node<'_, '_>, fields: &[(&str, &str)]) -> String {
    let start = n.range().start;
    let edits = fields
        .iter()
        .filter_map(|(k, v)| {
            let r = n.attribute_node(*k)?.range_value();
            Some((r.start - start..r.end - start, xml_escape(v)))
        })
        .collect();
    apply(source[n.range()].into(), edits)
}
fn update_links(source: &str, original: &str, current: &str, anchors: &Anchors) -> Result<String> {
    let doc = parse(source)?;
    let mut edits = vec![];
    for a in doc
        .descendants()
        .filter(|n| n.is_element())
        .flat_map(|n| n.attributes())
    {
        if !matches!(
            a.name(),
            "href" | "src" | "data" | "longdesc" | "poster" | "textref"
        ) {
            continue;
        }
        let Some((path, fragment)) = a.value().split_once('#') else {
            continue;
        };
        if fragment.is_empty() {
            continue;
        }
        let target = if path.is_empty() {
            Some(original.to_owned())
        } else {
            resolve(original, path)
        };
        if let Some(file) = target
            .as_ref()
            .and_then(|t| anchors.get(t))
            .and_then(|ids| {
                percent_encoding::percent_decode_str(fragment)
                    .decode_utf8()
                    .ok()
                    .and_then(|v| ids.get(v.as_ref()))
            })
        {
            let replacement = if file == current {
                format!("#{fragment}")
            } else {
                format!(
                    "{}#{fragment}",
                    crate::epub_options::uri(&relative(current, file))
                )
            };
            if replacement != a.value() {
                edits.push((a.range_value(), xml_escape(&replacement)));
            }
        }
    }
    Ok(apply(source.to_owned(), edits))
}
fn free(used: &mut BTreeSet<String>, stem: &str, ext: &str, index: usize) -> String {
    for n in index.. {
        let name = format!("{stem}_split_{n:03}{ext}");
        if used.insert(name.clone()) {
            return name;
        }
    }
    unreachable!()
}
pub(crate) fn prepare(path: &Path, opts: FlowOptions) -> Result<Option<NamedTempFile>> {
    if opts.dont_split_on_page_breaks && opts.size_kb == 0 {
        return Ok(None);
    }
    let mut zip =
        ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let package = package_path(&mut zip)?;
    let (opf, opf_encoding) = xml_source(&mut zip, &package)?;
    let doc = parse(&opf)?;
    let manifest = doc
        .descendants()
        .find(|n| n.tag_name().name() == "manifest")
        .ok_or("Missing EPUB manifest")?;
    let spine = doc
        .descendants()
        .find(|n| n.tag_name().name() == "spine")
        .ok_or("Missing EPUB spine")?;
    let mut items = BTreeMap::new();
    let mut sheets = BTreeMap::new();
    let mut updated_sheets = BTreeMap::new();
    let mut used_sheets = BTreeSet::new();
    let mut changed = BTreeMap::new();
    let mut names = BTreeSet::new();
    for i in 0..zip.len() {
        let f = zip.by_index(i).map_err(|e| e.to_string())?;
        names.insert(f.name().map_err(|e| e.to_string())?.into_owned());
    }
    let mut ids: BTreeSet<_> = doc
        .descendants()
        .filter_map(|n| n.attribute("id").map(str::to_owned))
        .collect();
    for n in manifest
        .children()
        .filter(|n| n.tag_name().name() == "item")
    {
        if let (Some(id), Some(href)) = (
            n.attribute("id"),
            n.attribute("href").and_then(|h| resolve(&package, h)),
        ) {
            let mime = n.attribute("media-type").unwrap_or("");
            if mime == "text/css" && !opts.dont_split_on_page_breaks {
                let bytes = metadata::entry(&mut zip, &href, 16 << 20)?;
                if let Ok(css) = std::str::from_utf8(&bytes)
                    && {
                        let lower = css.to_ascii_lowercase();
                        lower.contains("page-break-")
                            || lower.contains("break-before")
                            || lower.contains("break-after")
                    }
                {
                    let (new, rules) = css::stylesheet(css);
                    if new != css {
                        updated_sheets.insert(href.clone(), new.into_bytes());
                    }
                    sheets.insert(href.clone(), rules);
                }
            }
            items.insert(id, (n, href, mime));
        }
    }
    let mut package_edits = vec![];
    let mut anchors = Anchors::new();
    let mut chapters = BTreeMap::new();
    let mut split_ids = BTreeMap::new();
    for reference in spine
        .children()
        .filter(|n| n.tag_name().name() == "itemref")
    {
        let Some(id) = reference.attribute("idref") else {
            continue;
        };
        let Some((item, p, mime)) = items.get(id) else {
            continue;
        };
        if !matches!(
            *mime,
            "text/html" | "application/xhtml+xml" | "text/x-oeb1-document"
        ) {
            continue;
        }
        if !split_ids.contains_key(id) {
            let (source, encoding) = xml_source(&mut zip, p)?;
            let pieces = chapter::pieces(&source, p, &sheets, opts, &mut used_sheets)
                .map_err(|e| format!("{p}: {e}"))?;
            if pieces.len() == 1 {
                if pieces[0] != source {
                    changed.insert(p.clone(), encoding.encode(&pieces[0]));
                }
                split_ids.insert(id, vec![id.to_owned()]);
                continue;
            }
            let stem = p.rsplit_once('.').map(|(s, _)| s).unwrap_or(p);
            let ext = &p[stem.len()..];
            let mut item_tags = String::new();
            let mut part_ids = vec![];
            let ids_for = anchors.entry(p.clone()).or_default();
            for (i, part) in pieces.into_iter().enumerate() {
                let dest = if i == 0 {
                    p.clone()
                } else {
                    free(&mut names, stem, ext, i)
                };
                let part_id = if i == 0 {
                    id.to_owned()
                } else {
                    free(&mut ids, id, "", i)
                };
                let doc = parse(&part)?;
                for n in doc.descendants().filter(|n| n.is_element()) {
                    for anchor in [n.attribute("id"), n.attribute("name")]
                        .into_iter()
                        .flatten()
                    {
                        ids_for.entry(anchor.into()).or_insert_with(|| dest.clone());
                    }
                }
                item_tags += &updated_tag(
                    &opf,
                    *item,
                    &[
                        (
                            "href",
                            &crate::epub_options::uri(&relative(&package, &dest)),
                        ),
                        ("id", &part_id),
                    ],
                );
                chapters.insert(dest, (p.clone(), encoding, part));
                part_ids.push(part_id);
            }
            package_edits.push((item.range(), item_tags));
            split_ids.insert(id, part_ids);
        }
        let part_ids = &split_ids[id];
        if part_ids.len() > 1 {
            let refs = part_ids
                .iter()
                .map(|id| updated_tag(&opf, reference, &[("idref", id)]))
                .collect::<String>();
            package_edits.push((reference.range(), refs));
        }
    }
    for name in used_sheets {
        if let Some(bytes) = updated_sheets.remove(&name) {
            changed.insert(name, bytes);
        }
    }
    if !anchors.is_empty() {
        for (_, p, mime) in items.values() {
            if chapters.contains_key(p)
                || !(mime.ends_with("+xml")
                    || matches!(*mime, "text/xml" | "text/html" | "application/smil"))
            {
                continue;
            }
            let (s, enc) = if let Some(data) = changed.get(p) {
                metadata::decode_xml(data, p)?
            } else {
                xml_source(&mut zip, p)?
            };
            let updated = update_links(&s, p, p, &anchors)?;
            if updated != s {
                changed.insert(p.clone(), enc.encode(&updated));
            }
        }
        for (dst, (src, enc, s)) in chapters {
            changed.insert(
                dst.clone(),
                enc.encode(&update_links(&s, &src, &dst, &anchors)?),
            );
        }
        let new = apply(opf.clone(), package_edits);
        changed.insert(
            package.clone(),
            opf_encoding.encode(&update_links(&new, &package, &package, &anchors)?),
        );
    }
    if changed.is_empty() {
        return Ok(None);
    }
    let mut out = NamedTempFile::new().map_err(|e| e.to_string())?;
    let mut w = ZipWriter::new(out.as_file_mut());
    w.set_raw_comment(zip.comment().to_vec().into_boxed_slice())
        .map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?;
        if let Some(data) = changed.remove(name.as_ref()) {
            w.start_file(&*name, entry.options())
                .map_err(|e| e.to_string())?;
            w.write_all(&data).map_err(|e| e.to_string())?;
        } else {
            w.raw_copy_file(entry).map_err(|e| e.to_string())?;
        }
    }
    for (name, data) in changed {
        w.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )
        .map_err(|e| e.to_string())?;
        w.write_all(&data).map_err(|e| e.to_string())?;
    }
    w.finish().map_err(|e| e.to_string())?;
    Ok(Some(out))
}
