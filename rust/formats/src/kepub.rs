//! Undo Kobo renderer additions on the private copy of a sideloaded book.
use crate::metadata::{
    epub_has_encrypted_content, package_path, parse_xml_dtd, resolve, xml_source,
};
use roxmltree::Node;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Write,
    ops::Range,
    path::Path,
};
use zip::{ZipArchive, ZipWriter};

fn restore_css(css: &str) -> String {
    let mut output = String::new();
    let mut rest = css;
    while let Some((before, comment)) = rest.split_once("/* calibre-removed-css-for-kobo: ") {
        let Some((rule, tail)) = comment.split_once(" */") else {
            break;
        };
        output.push_str(before);
        output.push_str(&rule.replace("*\u{200c}/", "*/"));
        rest = tail;
    }
    output.push_str(rest);
    output
        .replace("-calibre-removed-css-for-kobo-widows", "widows")
        .replace("-calibre-removed-css-for-kobo-orphans", "orphans")
}

// Slice out tags only. Re-serializing the DOM can alter whitespace, entity
// spelling and namespace prefixes in the publisher's content.
fn unwrap_tag(node: Node<'_, '_>, cuts: &mut Vec<Range<usize>>) {
    let range = node.range();
    // Adjacent text and CDATA can share a node with a truncated source range.
    // Start after all attributes so a quoted '>' cannot end the opening tag.
    let src = node.document().input_text();
    let after_attrs = node
        .attributes()
        .next_back()
        .map_or(range.start, |a| a.range().end);
    let Some(end) = src[after_attrs..range.end].find('>') else {
        return;
    };
    let content = after_attrs + end + 1;
    if let Some(close) = src[content..range.end].rfind("</") {
        cuts.extend([range.start..content, content + close..range.end]);
    } else if src[range.clone()].ends_with("/>") {
        cuts.push(range);
    }
}

fn without_ranges(src: &str, mut cuts: Vec<Range<usize>>) -> String {
    cuts.sort_unstable_by_key(|r| r.start);
    let mut out = String::with_capacity(src.len());
    let mut pos = 0;
    for r in cuts {
        if pos < r.start {
            out.push_str(&src[pos..r.start]);
        }
        pos = pos.max(r.end);
    }
    out.push_str(&src[pos..]);
    out
}

fn clean_html(src: &str) -> Result<String, String> {
    let doc = parse_xml_dtd(src).map_err(|e| e.to_string())?;
    let mut cuts = Vec::new();

    for n in doc.descendants() {
        if n.is_comment() && n.text() == Some(" kobo-style ") {
            cuts.push(n.range());
        }
        if !n.is_element()
            || !matches!(
                n.tag_name().namespace(),
                None | Some("http://www.w3.org/1999/xhtml")
            )
        {
            continue;
        }
        let id = n.attribute("id").unwrap_or_default();
        let filename = |attr| n.attribute(attr).and_then(|s| s.rsplit('/').next());
        match n.tag_name().name() {
            "style"
                if matches!(
                    id,
                    "kobostylehacks" | "kepubify-extra-css" | "koboSpanStyle"
                ) =>
            {
                cuts.push(n.range())
            }

            "link"
                if n.attribute("rel") == Some("stylesheet")
                    && n.attribute("type") == Some("text/css")
                    && filename("href") == Some("kobo.css") =>
            {
                cuts.push(n.range())
            }
            "script"
                if n.attribute("type") == Some("text/javascript")
                    && filename("src") == Some("kobo.js") =>
            {
                cuts.push(n.range())
            }
            "span" if n.attribute("class") == Some("koboSpan") && id.starts_with("kobo.") => {
                unwrap_tag(n, &mut cuts)
            }
            "div"
                if id == "book-columns"
                    && n.parent_element().is_some_and(|p| p.has_tag_name("body")) =>
            {
                if let Some(inner) = n
                    .children()
                    .find(|c| c.has_tag_name("div") && c.attribute("id") == Some("book-inner"))
                {
                    unwrap_tag(n, &mut cuts);
                    unwrap_tag(inner, &mut cuts);
                }
            }
            _ => {}
        }
    }
    let mut result = without_ranges(src, cuts);
    if result.contains("calibre-removed-css-for-kobo") {
        let doc = parse_xml_dtd(&result).map_err(|e| e.to_string())?;
        let is_css_style = |n: &Node<'_, '_>| {
            n.has_tag_name("style") && n.attribute("type").unwrap_or("text/css") == "text/css"
        };
        let styles: Vec<_> = doc
            .descendants()
            .filter(|n| is_css_style(n) && !n.ancestors().skip(1).any(|a| is_css_style(&a)))
            .map(|n| n.range())
            .collect();
        for r in styles.into_iter().rev() {
            result.replace_range(r.clone(), &restore_css(&result[r]));
        }
    }
    parse_xml_dtd(&result).map_err(|e| e.to_string())?;
    Ok(result)
}

fn clean_package(
    src: &str,
    package: &str,
    removed: &mut HashSet<String>,
    documents: &mut HashMap<String, bool>,
) -> Result<String, String> {
    let doc = parse_xml_dtd(src).map_err(|e| e.to_string())?;
    let first = doc
        .descendants()
        .find(|n| n.has_tag_name("itemref") && n.attribute("linear") != Some("no"))
        .and_then(|n| n.attribute("idref"));
    let mut ids = HashSet::new();
    let mut cuts = Vec::new();
    for item in doc.descendants().filter(|n| n.has_tag_name("item")) {
        let Some(path) = item.attribute("href").and_then(|h| resolve(package, h)) else {
            continue;
        };
        let mime = item.attribute("media-type").unwrap_or_default();
        let filename = path.rsplit('/').next().unwrap_or_default();
        if matches!(
            (mime, filename),
            ("application/javascript", "kobo.js") | ("text/css", "kobo.css")
        ) || path.contains("kobo-cover-image-generated-by-calibre")
            || (first.is_some()
                && item.attribute("id") == first
                && path.contains("kobo-title-page-generated-by-calibre"))
        {
            if let Some(id) = item.attribute("id") {
                ids.insert(id);
            }
            cuts.push(item.range());
            removed.insert(path);
        } else if matches!(mime, "application/xhtml+xml" | "text/html" | "text/css") {
            documents.insert(path, mime == "text/css");
        }
    }
    for n in doc.descendants().filter(Node::is_element) {
        if n.attribute("idref").is_some_and(|id| ids.contains(id))
            || (n.has_tag_name("meta")
                && n.attribute("name") == Some("cover")
                && n.attribute("content").is_some_and(|id| ids.contains(id)))
            || (n.has_tag_name("reference")
                && n.attribute("href")
                    .and_then(|h| resolve(package, h))
                    .is_some_and(|p| removed.contains(&p)))
        {
            cuts.push(n.range());
        }
    }
    Ok(without_ranges(src, cuts))
}

/// Caller supplies a staged copy. Encrypted books pass through unmodified.
/// Replace the copy only after the entire output archive has been finalized.
pub fn unkepubify_staged(path: &Path) -> Result<(), String> {
    if epub_has_encrypted_content(path)? {
        return Ok(());
    }
    let mut archive =
        ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let package = package_path(&mut archive)?;
    let (src, encoding) = xml_source(&mut archive, &package)?;
    let mut removed = HashSet::new();
    let mut documents = HashMap::new();
    let opf = clean_package(&src, &package, &mut removed, &mut documents)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut stage = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let mut writer = ZipWriter::new(stage.as_file_mut());
    for i in 0..archive.len() {
        let name = archive
            .by_index(i)
            .map_err(|e| e.to_string())?
            .name()
            .map_err(|e| e.to_string())?
            .into_owned();
        if removed.contains(&name) {
            continue;
        }
        let data = if name == package {
            Some(encoding.encode(&opf))
        } else if let Some(sheet) = documents.get(&name) {
            let (text, codec) = xml_source(&mut archive, &name)?;
            let cleaned = if *sheet {
                restore_css(&text)
            } else {
                clean_html(&text).map_err(|e| format!("{name}: {e}"))?
            };
            (cleaned != text).then(|| codec.encode(&cleaned))
        } else {
            None
        };
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if let Some(bytes) = data {
            writer
                .start_file(name, entry.options())
                .map_err(|e| e.to_string())?;
            writer.write_all(&bytes).map_err(|e| e.to_string())?;
        } else {
            writer.raw_copy_file(entry).map_err(|e| e.to_string())?;
        }
    }
    writer.finish().map_err(|e| e.to_string())?;
    drop(archive);
    stage.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::xml;
    use zip::write::SimpleFileOptions;

    fn fixture(path: &Path, chapter: &str, encrypted: bool) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, body) in [
            ("mimetype", "application/epub+zip"),
            (
                "META-INF/container.xml",
                r#"<container><rootfile full-path="OPS/content.opf"/></container>"#,
            ),
            (
                "OPS/content.opf",
                r#"<package><metadata><meta name="cover" content="img"/></metadata><manifest>
            <item id="title" href="kobo-title-page-generated-by-calibre.xhtml" media-type="application/xhtml+xml"/>
            <item id="img" href="kobo-cover-image-generated-by-calibre.jpg" media-type="image/jpeg"/>
            <item id="chapter" href="chapter%201.xhtml" media-type="application/xhtml+xml"/>
            <item id="script" href="kobo.js" media-type="application/javascript"/>
            <item id="css" href="style.css" media-type="text/css"/>
            </manifest><spine><itemref idref="title"/><itemref idref="chapter"/></spine></package>"#,
            ),
            ("OPS/kobo-title-page-generated-by-calibre.xhtml", "<html/>"),
            ("OPS/kobo-cover-image-generated-by-calibre.jpg", "image"),
            ("OPS/kobo.js", "script"),
            ("OPS/chapter 1.xhtml", chapter),
            (
                "OPS/style.css",
                "/* calibre-removed-css-for-kobo: @page {margin:0} */ p{-calibre-removed-css-for-kobo-widows:2}",
            ),
            ("OPS/misc", "untouched"),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        if encrypted {
            zip.start_file("META-INF/encryption.xml", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"<encryption><EncryptedData/></encryption>")
                .unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn import_unwraps_text_and_removes_generated_resources_and_references() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("original.kepub.epub");
        let staged = dir.path().join("copy.epub");
        fixture(
            &source,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><script type="text/javascript" src="kobo.js"></script><style id="kobostylehacks">bad</style><style>p{-calibre-removed-css-for-kobo-orphans:3}</style></head><body><div id="book-columns"><div id="book-inner"><p> A <span class="koboSpan" id="kobo.1.2">é &amp; <b>two</b>!</span> <span class="koboSpan" id="own">keep</span></p></div></div></body></html>"#,
            false,
        );
        let original = std::fs::read(&source).unwrap();
        std::fs::copy(&source, &staged).unwrap();
        unkepubify_staged(&staged).unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), original);
        let mut zip = ZipArchive::new(File::open(staged).unwrap()).unwrap();
        let opf = xml(&mut zip, "OPS/content.opf").unwrap();
        assert!(
            !opf.contains("kobo")
                && !opf.contains("idref=\"title\"")
                && !opf.contains("name=\"cover\"")
        );
        assert!(opf.contains("idref=\"chapter\""));
        assert!(!zip.file_names().any(|s| s.unwrap().contains("kobo")));
        assert_eq!(
            xml(&mut zip, "OPS/chapter 1.xhtml").unwrap(),
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style>p{orphans:3}</style></head><body><p> A é &amp; <b>two</b>! <span class="koboSpan" id="own">keep</span></p></body></html>"#
        );
        assert_eq!(
            xml(&mut zip, "OPS/style.css").unwrap(),
            "@page {margin:0} p{widows:2}"
        );
        assert_eq!(xml(&mut zip, "OPS/misc").unwrap(), "untouched");
    }

    #[test]
    fn unwrap_keeps_adjacent_text_cdata_and_escaped_delimiters() {
        let src = r#"<html><body><span id="kobo.1.1" class="koboSpan" title="a>b">one<![CDATA[<&>]]>two &amp; three</span></body></html>"#;
        assert_eq!(
            clean_html(src).unwrap(),
            "<html><body>one<![CDATA[<&>]]>two &amp; three</body></html>"
        );
    }

    #[test]
    fn encrypted_or_malformed_chapters_leave_the_copy_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.epub");
        for encrypted in [true, false] {
            fixture(&path, "<html>", encrypted);
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(unkepubify_staged(&path).is_ok(), encrypted);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn clean_html_handles_nested_style_elements_without_panicking() {
        let src = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style><style>/* calibre-removed-css-for-kobo: a */</style></style></head><body/></html>"#;
        assert_eq!(
            clean_html(src).unwrap(),
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style><style>a</style></style></head><body/></html>"#
        );

        let mixed = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style type="text/plain"><style>/* calibre-removed-css-for-kobo: a */</style></style><style>/* calibre-removed-css-for-kobo: b */<style type="text/css">p{-calibre-removed-css-for-kobo-widows:2}</style></style></head><body/></html>"#;
        assert_eq!(
            clean_html(mixed).unwrap(),
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style type="text/plain"><style>a</style></style><style>b<style type="text/css">p{widows:2}</style></style></head><body/></html>"#
        );
    }

    #[test]
    fn unkepubify_staged_accepts_bare_relative_filename() {
        let temp_path = tempfile::Builder::new()
            .prefix(".kepub-bare-rel-test-")
            .suffix(".epub")
            .tempfile_in(".")
            .unwrap()
            .into_temp_path();
        let bare = std::path::PathBuf::from(temp_path.file_name().unwrap());
        assert_eq!(bare.parent(), Some(Path::new("")));
        fixture(
            &bare,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head/><body><p><span class="koboSpan" id="kobo.1.1">hi</span></p></body></html>"#,
            false,
        );
        unkepubify_staged(&bare).unwrap();
        let mut zip = ZipArchive::new(File::open(&bare).unwrap()).unwrap();
        assert_eq!(
            xml(&mut zip, "OPS/chapter 1.xhtml").unwrap(),
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head/><body><p>hi</p></body></html>"#
        );
        drop(zip);
        drop(temp_path);
        assert!(!bare.exists());
    }
}
