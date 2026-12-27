//! Keep calibre's recovery sidecar in sync while retaining custom metadata and extensions.
use crate::{Result, read_metadata};
use roxmltree::{Document, Node};
use rusqlite::Connection;
use serde_json::Value;
use std::{fs, io::Write, path::Path};

const DC: &str = "http://purl.org/dc/elements/1.1/";
const OPF: &str = "http://www.idpf.org/2007/opf";
const EMPTY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="uuid_id" version="2.0"><metadata></metadata><guide></guide></package>"#;

use crate::metadata::iso_with_tz;
use bindery_formats::escape_xml_text as escaped;
fn string<'a>(m: &'a Value, key: &str) -> &'a str {
    m[key].as_str().unwrap_or_default()
}

fn fields(m: &Value) -> String {
    let mut out = String::new();
    let mut put = |tag: &str, attributes: &str, value: &str| {
        if !value.is_empty() {
            out += &format!(
                "\n<dc:{tag} xmlns:dc=\"{DC}\" xmlns:opf=\"{OPF}\"{attributes}>{}</dc:{tag}>",
                escaped(value)
            );
        }
    };
    if let Some(id) = m["id"].as_i64() {
        put(
            "identifier",
            " opf:scheme=\"calibre\" id=\"calibre_id\"",
            &id.to_string(),
        );
    }
    put(
        "identifier",
        " opf:scheme=\"uuid\" id=\"uuid_id\"",
        string(m, "uuid"),
    );
    put("title", "", string(m, "title"));
    let sort = format!(
        " opf:role=\"aut\" opf:file-as=\"{}\"",
        escaped(string(m, "author_sort"))
    );
    for (idx, author) in m["authors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .enumerate()
    {
        let attrs = if idx == 0 {
            sort.as_str()
        } else {
            " opf:role=\"aut\""
        };
        put("creator", attrs, author);
    }
    for (key, tag) in [("tags", "subject"), ("languages", "language")] {
        for item in m[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            put(tag, "", item);
        }
    }
    for (key, tag) in [
        ("comments", "description"),
        ("pubdate", "date"),
        ("publisher", "publisher"),
    ] {
        if key == "pubdate" {
            let pd = string(m, key).replace(' ', "T");
            put(tag, "", &pd);
        } else {
            put(tag, "", string(m, key));
        }
    }
    for (kind, val) in m["identifiers"].as_object().into_iter().flatten() {
        put(
            "identifier",
            &format!(" opf:scheme=\"{}\"", escaped(&kind.to_uppercase())),
            val.as_str().unwrap_or(""),
        );
    }
    let series = string(m, "series");
    let series_index = if !series.is_empty()
        && let Some(idx) = m["series_index"].as_f64()
        && idx.is_finite()
    {
        idx.to_string()
    } else {
        String::new()
    };
    let rating = m["rating"]
        .as_f64()
        .filter(|r| r.is_finite() && *r > 0.)
        .map(|r| (r * 2.).to_string())
        .unwrap_or_default();
    for (key, value) in [
        ("series", series.to_owned()),
        ("series_index", series_index),
        ("rating", rating),
        ("timestamp", iso_with_tz(string(m, "timestamp"))),
        ("title_sort", string(m, "title_sort").to_owned()),
    ] {
        if !value.is_empty() {
            out += &format!(
                "\n<meta xmlns=\"{OPF}\" name=\"calibre:{key}\" content=\"{}\"/>",
                escaped(&value)
            );
        }
    }
    out
}
fn managed(n: Node<'_, '_>) -> bool {
    if n.tag_name().namespace() == Some(DC) {
        return match n.tag_name().name() {
            "creator" => n
                .attribute((OPF, "role"))
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .is_none_or(|v| v.eq_ignore_ascii_case("aut")),
            "title" | "identifier" | "subject" | "publisher" | "language" | "description"
            | "date" => true,
            _ => false,
        };
    }
    n.tag_name().name() == "meta"
        && matches!(
            n.attribute("name"),
            Some(
                "calibre:series"
                    | "calibre:series_index"
                    | "calibre:rating"
                    | "calibre:timestamp"
                    | "calibre:title_sort"
                    | "calibre:author_sort"
                    | "calibre:author_link_map"
                    | "calibre:link_maps"
            )
        )
}
fn replace_children(
    xml: &str,
    node: Node<'_, '_>,
    content: &str,
    managed: impl Fn(Node<'_, '_>) -> bool,
) -> Result<String> {
    let range = node.range();
    let mut body = xml[range.clone()].to_owned();
    for child in node
        .children()
        .filter(|c| c.is_element() && managed(*c))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let r = child.range();
        if r.start < range.start || r.end > range.end {
            continue;
        }
        let mut start = r.start - range.start;
        let end = r.end - range.start;
        let prefix = &body[..start];
        let indent_start = prefix
            .rfind(|c: char| c != ' ' && c != '\t')
            .map_or(0, |i| {
                i + prefix[i..].chars().next().map_or(0, char::len_utf8)
            });
        if body[..indent_start].ends_with("\r\n") {
            start = indent_start - 2;
        } else if body[..indent_start].ends_with('\n') {
            start = indent_start - 1;
        }
        body.replace_range(start..end, "");
    }
    if body.ends_with("/>") {
        let name = body[1..]
            .split([' ', '\n', '\t', '\r', '/'])
            .next()
            .ok_or("Invalid OPF element")?
            .to_owned();
        body.truncate(body.len() - 2);
        body += &format!(">{content}</{name}>");
    } else {
        let end = body.rfind("</").ok_or("Missing OPF closing tag")?;
        let to_insert = if body[..end].ends_with('\n') && content.starts_with('\n') {
            &content[1..]
        } else {
            content
        };
        body.insert_str(end, to_insert);
    }
    Ok(body)
}
pub(crate) fn export_cover(xml: &str, name: Option<&str>) -> Result<String> {
    let doc = bindery_formats::parse_xml_dtd(xml)?;
    let root = doc.root_element();
    let reference = name
        .map(|n| {
            format!(
                r#"<reference xmlns="{OPF}" type="cover" title="Cover" href="{}"/>"#,
                escaped(n)
            )
        })
        .unwrap_or_default();
    let mut text = xml.to_owned();
    if let Some(guide) = root.children().find(|n| n.tag_name().name() == "guide") {
        let replaced = replace_children(xml, guide, &reference, |n| {
            n.tag_name().name() == "reference" && n.attribute("type") == Some("cover")
        })?;
        text.replace_range(guide.range(), &replaced);
    } else if name.is_some() {
        let end = xml[..root.range().end]
            .rfind("</")
            .ok_or("Invalid OPF package")?;
        text.insert_str(end, &format!(r#"<guide xmlns="{OPF}">{reference}</guide>"#));
    }
    Ok(text)
}

pub(crate) fn bytes(db: &Connection, id: i64, dir: &Path) -> Result<Vec<u8>> {
    let info = read_metadata(db, id)?;
    let path = crate::journal::path_inside(dir, Path::new("metadata.opf"))?;
    let source = match fs::File::open(path).and_then(bindery_formats::read_opf_text) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
            ) =>
        {
            EMPTY.into()
        }
        Err(e) => return Err(e.into()),
    };
    let (source, doc) = match bindery_formats::parse_xml_dtd(&source) {
        Ok(doc)
            if doc
                .root_element()
                .children()
                .any(|n| n.tag_name().name() == "metadata") =>
        {
            (source.as_str(), doc)
        }
        _ => (EMPTY, Document::parse(EMPTY)?),
    };
    let root = doc.root_element();
    let metadata = root
        .children()
        .find(|n| n.tag_name().name() == "metadata")
        .ok_or("Missing OPF metadata")?;
    let mut contents = fields(&info);
    let columns = crate::custom::columns(db)?;
    let maps = crate::links::read(db, id, &columns)?;
    if !maps.is_empty() {
        contents += &format!(
            r#"<meta xmlns="{OPF}" name="calibre:link_maps" content="{}"/>"#,
            escaped(&serde_json::to_string(&maps)?)
        );
        if let Some(authors) = maps.get("authors") {
            contents += &format!(
                r#"<meta xmlns="{OPF}" name="calibre:author_link_map" content="{}"/>"#,
                escaped(&serde_json::to_string(authors)?)
            );
        }
    }
    for c in columns {
        let (value, index) = if c.kind == "composite" {
            (
                if c.display["composite_store_template_value_in_opf"] == false {
                    "".into()
                } else {
                    info[&c.key].clone()
                },
                serde_json::Value::Null,
            )
        } else {
            c.read(db, id)?
        };
        let name = format!("calibre:user_metadata:{}", c.key);
        let json = c.opf(value, index);
        contents += &format!(
            "<meta xmlns=\"{OPF}\" name=\"{}\" content=\"{}\"/>",
            escaped(&name),
            escaped(&serde_json::to_string(&json)?)
        );
    }
    for annot_json in crate::annotations::serialize_for_opf(db, id)? {
        contents += &format!(
            "\n<meta xmlns=\"{OPF}\" name=\"calibre:annotation\" content=\"{}\"/>",
            escaped(&annot_json)
        );
    }
    let base_managed = |n: Node<'_, '_>| {
        managed(n)
            || (n.tag_name().name() == "meta"
                && n.attribute("name").is_some_and(|v| {
                    v.starts_with("calibre:user_metadata:") || v == "calibre:annotation"
                }))
    };
    let mut removed_ids: std::collections::HashSet<&str> = metadata
        .children()
        .filter(|n| n.is_element() && base_managed(*n))
        .filter_map(|n| n.attribute("id").map(str::trim).filter(|s| !s.is_empty()))
        .collect();
    loop {
        let mut added_any = false;
        for child in metadata.children().filter(|n| n.is_element()) {
            if child.tag_name().name() == "meta"
                && let Some(target) = child
                    .attribute("refines")
                    .and_then(|r| r.trim().strip_prefix('#'))
                && removed_ids.contains(target)
                && let Some(id) = child
                    .attribute("id")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                && removed_ids.insert(id)
            {
                added_any = true;
            }
        }
        if !added_any {
            break;
        }
    }
    let mut edits = vec![(
        metadata.range(),
        replace_children(source, metadata, &contents, |n| {
            base_managed(n)
                || (n.tag_name().name() == "meta"
                    && n.attribute("refines")
                        .and_then(|r| r.trim().strip_prefix('#'))
                        .is_some_and(|target| removed_ids.contains(target)))
        })?,
    )];
    let cover = if dir.join("cover.jpg").is_file() {
        format!("<reference xmlns=\"{OPF}\" type=\"cover\" title=\"Cover\" href=\"cover.jpg\"/>")
    } else {
        String::new()
    };
    if let Some(guide) = root.children().find(|n| n.tag_name().name() == "guide") {
        edits.push((
            guide.range(),
            replace_children(source, guide, &cover, |n| {
                n.tag_name().name() == "reference" && n.attribute("type") == Some("cover")
            })?,
        ));
    } else if !cover.is_empty() {
        let end = source[..root.range().end]
            .rfind("</")
            .ok_or("Invalid OPF package")?;
        edits.push((end..end, format!("<guide xmlns=\"{OPF}\">{cover}</guide>")));
    }
    let mut result = source.to_owned();
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    for (range, text) in edits {
        result.replace_range(range, &text);
    }
    // Backups and exports are UTF-8 even if another editor wrote the original OPF.
    static ENCODING: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"^<\?xml\s+[^?]*\bencoding\s*=\s*["']([^"']+)["']"#).unwrap()
    });
    if let Some(label) = ENCODING.captures(&result).and_then(|c| c.get(1))
        && !label.as_str().eq_ignore_ascii_case("utf-8")
    {
        result.replace_range(label.range(), "UTF-8");
    }
    Ok(result.into_bytes())
}
pub(crate) fn save(db: &Connection, id: i64, dir: &Path) -> Result<()> {
    let mut fresh = tempfile::NamedTempFile::new_in(dir)?;
    fresh.write_all(&bytes(db, id, dir)?)?;
    fresh.as_file().sync_all()?;
    fresh.persist(dir.join("metadata.opf"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_sidecar_is_regenerated_on_edit_and_backup() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let id = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Original".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        let meta = crate::metadata(&root, id).unwrap();
        let opf_path = root
            .join(meta["path"].as_str().unwrap())
            .join("metadata.opf");
        fs::write(&opf_path, "<package><metadata><broken").unwrap();

        let fields = std::collections::BTreeMap::from([("publisher".into(), "Press".into())]);
        crate::edit(&root, id, &fields, None).unwrap();
        let repaired = fs::read_to_string(&opf_path).unwrap();
        assert!(Document::parse(&repaired).is_ok());
        assert!(repaired.contains("Press"));

        // Non-UTF-8 corrupt sidecar is also regenerated cleanly.
        fs::write(&opf_path, [0xff, 0xfe, 0xfd]).unwrap();
        let fields2 = std::collections::BTreeMap::from([("publisher".into(), "Press 2".into())]);
        crate::edit(&root, id, &fields2, None).unwrap();
        let repaired2 = fs::read_to_string(&opf_path).unwrap();
        assert!(Document::parse(&repaired2).is_ok());
        assert!(repaired2.contains("Press 2"));
    }

    #[test]
    fn export_cover_does_not_panic_on_dtd_entity_guide_reference() {
        let opf = concat!(
            "<!DOCTYPE package [ <!ENTITY cov '<reference type=\"cover\" href=\"old.jpg\"/>'> ]>",
            "<package xmlns=\"http://www.idpf.org/2007/opf\"><metadata/><guide>&cov;</guide></package>"
        );
        let updated = export_cover(opf, Some("cover.jpg")).unwrap();
        assert!(updated.contains("href=\"cover.jpg\""));
    }

    #[test]
    fn managed_replaces_uppercase_aut_creator_role_without_duplicating() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let id = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Roles".into(),
                authors: vec!["Alice".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        let meta = crate::metadata(&root, id).unwrap();
        let opf_path = root
            .join(meta["path"].as_str().unwrap())
            .join("metadata.opf");
        fs::write(
            &opf_path,
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="{OPF}" unique-identifier="uuid_id" version="2.0">
  <metadata xmlns:dc="{DC}" xmlns:opf="{OPF}">
    <dc:creator opf:role="AUT">Alice</dc:creator>
    <dc:creator opf:role="">Blank</dc:creator>
    <dc:creator opf:role="   ">Spaces</dc:creator>
    <dc:creator opf:role="edt">Editor</dc:creator>
  </metadata>
</package>"#
            ),
        )
        .unwrap();

        let fields = std::collections::BTreeMap::from([("authors".into(), "Bob".into())]);
        crate::edit(&root, id, &fields, None).unwrap();
        let updated_meta = crate::metadata(&root, id).unwrap();
        let updated_opf = fs::read_to_string(
            root.join(updated_meta["path"].as_str().unwrap())
                .join("metadata.opf"),
        )
        .unwrap();
        let doc = Document::parse(&updated_opf).unwrap();
        let creators: Vec<(&str, Option<&str>)> = doc
            .descendants()
            .filter(|n| n.tag_name().namespace() == Some(DC) && n.tag_name().name() == "creator")
            .map(|n| (n.text().unwrap_or_default(), n.attribute((OPF, "role"))))
            .collect();
        assert_eq!(
            creators,
            vec![("Editor", Some("edt")), ("Bob", Some("aut"))]
        );
    }

    #[test]
    fn opf_bytes_strips_orphaned_meta_refines_for_replaced_dc_elements_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let id = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Refined".into(),
                authors: vec!["Alice".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        let meta = crate::metadata(&root, id).unwrap();
        let book_dir = root.join(meta["path"].as_str().unwrap());
        let opf_path = book_dir.join("metadata.opf");
        fs::write(
            &opf_path,
            format!(
                r##"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="{OPF}" unique-identifier="uuid_id" version="3.0">
  <metadata xmlns:dc="{DC}" xmlns:opf="{OPF}">
    <dc:title id="t1">Refined</dc:title>
    <meta id="t1_ref" refines="#t1" property="title-type">main</meta>
    <meta refines="#t1_ref" property="display-seq">1</meta>
    <dc:creator id="c1">Alice</dc:creator>
    <meta refines="#c1" property="file-as">Alice</meta>
    <dc:creator id="e1" opf:role="edt">Jane Editor</dc:creator>
    <meta refines="#e1" property="file-as">Editor, Jane</meta>
    <meta id="col1" property="belongs-to-collection">Keep Series</meta>
    <meta refines="#col1" property="collection-type">series</meta>
  </metadata>
</package>"##
            ),
        )
        .unwrap();

        let db = crate::connect_read(&root).unwrap();
        let rewritten = String::from_utf8(bytes(&db, id, &book_dir).unwrap()).unwrap();
        assert!(Document::parse(&rewritten).is_ok(), "{rewritten}");
        assert!(!rewritten.contains("refines=\"#t1\""), "{rewritten}");
        assert!(!rewritten.contains("refines=\"#t1_ref\""), "{rewritten}");
        assert!(!rewritten.contains("refines=\"#c1\""), "{rewritten}");
        assert!(rewritten.contains("refines=\"#e1\""), "{rewritten}");
        assert!(rewritten.contains("refines=\"#col1\""), "{rewritten}");
    }
}
