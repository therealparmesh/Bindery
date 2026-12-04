use super::{Result, flag, pop_value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const METADATA_OPTIONS: &[(&str, &[&str])] = &[
    ("title", &["--title", "-t"]),
    ("authors", &["--authors", "-a"]),
    ("title_sort", &["--title-sort"]),
    ("author_sort", &["--author-sort"]),
    ("tags", &["--tags"]),
    ("publisher", &["--publisher", "-p"]),
    ("series", &["--series", "-s"]),
    ("series_index", &["--index", "--series-index", "-i"]),
    ("isbn", &["--isbn"]),
    ("languages", &["--language", "-l"]),
    ("pubdate", &["--date", "--pubdate", "-d"]),
    ("comments", &["--comments", "-c"]),
    ("rating", &["--rating", "-r"]),
];
pub struct Changes {
    fields: BTreeMap<String, String>,
    cover: Option<Option<Vec<u8>>>,
}
impl Changes {
    fn read(args: &mut Vec<String>) -> Result<Self> {
        let mut fields = BTreeMap::new();
        for &(key, names) in METADATA_OPTIONS {
            if let Some(mut value) = pop_value(args, names)? {
                if key == "rating" {
                    let rating: f64 = value.parse()?;
                    if !(0.0..=5.0).contains(&rating) {
                        return Err("Rating must be between 0 and 5".into());
                    }
                    value = (rating * 2.).round().to_string();
                }
                fields.insert(key.to_owned(), value);
            }
        }
        let mut identifiers = vec![];
        while let Some(v) = pop_value(args, &["--identifier"])? {
            identifiers.push(v);
        }
        if !identifiers.is_empty() {
            fields.insert("identifiers".into(), identifiers.join(","));
        }
        let cover = pop_value(args, &["--cover"])?
            .map(|p| {
                if p.is_empty() {
                    Ok(None)
                } else {
                    fs::read(p).map(Some)
                }
            })
            .transpose()?;
        Ok(Self { fields, cover })
    }
    fn empty(&self) -> bool {
        self.fields.is_empty() && self.cover.is_none()
    }
    fn apply(&self, path: &Path) -> Result<()> {
        calibre_formats::edit_metadata(
            path,
            &self.fields,
            self.cover.as_ref().map(|v| v.as_deref()),
        )?;
        Ok(())
    }
}
pub const FLOW_OPTIONS: &[&str] = &["--flow-size", "--dont-split-on-page-breaks", "--extract-to"];
pub const KEPUB_OPTIONS: &[&str] = &[
    "--kepub-prefer-justification",
    "--kepub-affect-hyphenation",
    "--kepub-disable-hyphenation",
    "--kepub-hyphenation-min-chars",
    "--kepub-hyphenation-min-chars-before",
    "--kepub-hyphenation-min-chars-after",
    "--kepub-hyphenation-limit-lines",
    "--kepub-max-image-size",
];
fn kepub_options(args: &mut Vec<String>) -> Result<calibre_formats::KepubOptions> {
    let mut opts = calibre_formats::KepubOptions {
        prefer_justification: flag(args, &["--kepub-prefer-justification"]),
        affect_hyphenation: flag(args, &["--kepub-affect-hyphenation"]),
        disable_hyphenation: flag(args, &["--kepub-disable-hyphenation"]),
        ..Default::default()
    };
    for (flag, value) in [
        ("--kepub-hyphenation-min-chars", &mut opts.min_chars),
        (
            "--kepub-hyphenation-min-chars-before",
            &mut opts.min_chars_before,
        ),
        (
            "--kepub-hyphenation-min-chars-after",
            &mut opts.min_chars_after,
        ),
        ("--kepub-hyphenation-limit-lines", &mut opts.limit_lines),
    ] {
        if let Some(s) = pop_value(args, &[flag])? {
            *value = s
                .parse()
                .map_err(|_| format!("{flag} requires an integer"))?;
        }
    }
    if let Some(s) = pop_value(args, &["--kepub-max-image-size"])? {
        opts.max_image_size = s.parse()?;
    }
    Ok(opts)
}

pub const EPUB_OPTIONS: &[&str] = &[
    "--epub-flatten",
    "--epub-inline-toc",
    "--epub-max-image-size",
    "--epub-toc-at-end",
    "--epub-version",
];
fn epub_options(args: &mut Vec<String>) -> Result<calibre_formats::EpubOptions> {
    let version = match pop_value(args, &["--epub-version"])?.as_deref() {
        None | Some("2") => calibre_formats::EpubVersion::Two,
        Some("3") => calibre_formats::EpubVersion::Three,
        _ => return Err("EPUB version must be 2 or 3".into()),
    };
    Ok(calibre_formats::EpubOptions {
        version,
        flatten: flag(args, &["--epub-flatten"]),
        inline_toc: flag(args, &["--epub-inline-toc"]),
        toc_at_end: flag(args, &["--epub-toc-at-end"]),
        max_image_size: pop_value(args, &["--epub-max-image-size"])?
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or_default(),
    })
}
pub const TEXT_OPTIONS: &[&str] = &[
    "--txt-output-formatting",
    "--keep-links",
    "--keep-image-references",
    "--use-alt-text-for-images",
    "--unsmarten-punctuation",
];
fn text_options(args: &mut Vec<String>) -> Result<calibre_formats::TextOptions> {
    use calibre_formats::TextFormatting::*;
    let formatting = match pop_value(args, &["--txt-output-formatting"])?.as_deref() {
        None | Some("plain") => Plain,
        Some("markdown") => Markdown,
        Some("textile") => Textile,
        _ => return Err("Expected plain, markdown or textile".into()),
    };
    Ok(calibre_formats::TextOptions {
        formatting,
        keep_links: flag(args, &["--keep-links"]),
        keep_image_references: flag(args, &["--keep-image-references"]),
        use_alt_text_for_images: flag(args, &["--use-alt-text-for-images"]),
        unsmarten_punctuation: flag(args, &["--unsmarten-punctuation"]),
    })
}
pub fn convert(mut args: Vec<String>) -> Result<()> {
    if args == ["--version"] {
        println!("ebook-convert (calibre 9.20.0)\nCreated by: Kovid Goyal <kovid@kovidgoyal.net>");
        return Ok(());
    }
    if flag(&mut args, &["--help", "-h"]) {
        println!(
            "Usage: ebook-convert INPUT OUTPUT [--title TITLE] [--authors AUTHORS] [--cover IMAGE]\nOutput formats: {}\nTXT options: --txt-output-formatting plain|markdown|textile, --keep-links, --keep-image-references, --use-alt-text-for-images, --unsmarten-punctuation\nDOCX option: --docx-notes footnotes|endnotes|links\nEPUB and KEPUB flow options: --flow-size KiB, --dont-split-on-page-breaks, --extract-to DIRECTORY (replace its contents)\nKEPUB options: {}\nEPUB options: --epub-version 2|3, --epub-flatten, --epub-inline-toc, --epub-toc-at-end, --epub-max-image-size none|profile|WIDTHxHEIGHT",
            calibre_formats::OUTPUT_FORMATS.join(", "),
            KEPUB_OPTIONS.join(", ")
        );
        return Ok(());
    }
    args = args
        .into_iter()
        .flat_map(|arg| {
            if arg.starts_with("--")
                && let Some((key, value)) = arg.split_once('=')
            {
                vec![key.to_string(), value.to_string()]
            } else {
                vec![arg]
            }
        })
        .collect();
    let explicit_flow = args.iter().any(|v| FLOW_OPTIONS.contains(&v.as_str()));
    let extract = pop_value(&mut args, &["--extract-to"])?;
    let size = pop_value(&mut args, &["--flow-size"])?
        .map(|v| v.parse::<i64>().map(|s| s.max(0) as usize))
        .transpose()?;
    let dont_split_on_page_breaks = flag(&mut args, &["--dont-split-on-page-breaks"]);
    let explicit_kepub = args.iter().any(|arg| KEPUB_OPTIONS.contains(&arg.as_str()));
    let kobo_opts = kepub_options(&mut args)?;
    let explicit_epub = args.iter().any(|arg| EPUB_OPTIONS.contains(&arg.as_str()));
    let explicit_text = args.iter().any(|s| TEXT_OPTIONS.contains(&s.as_str()));
    let word_mode = match pop_value(&mut args, &["--docx-notes"])?.as_deref() {
        None => None,
        Some("footnotes") => Some(calibre_formats::DocxNotes::Footnotes),
        Some("endnotes") => Some(calibre_formats::DocxNotes::Endnotes),
        Some("links") => Some(calibre_formats::DocxNotes::Links),
        _ => return Err("Expected footnotes, endnotes or links".into()),
    };
    let text_opts = text_options(&mut args)?;
    let options = epub_options(&mut args)?;
    let changes = Changes::read(&mut args)?;
    if args.len() != 2 {
        return Err("Usage: ebook-convert INPUT OUTPUT [metadata options]".into());
    }
    let src = Path::new(&args[0]);
    if !src.is_file() {
        println!("Cannot read from {}", std::path::absolute(src)?.display());
        std::process::exit(1);
    }
    let out = if let Some(ext) = args[1]
        .strip_prefix('.')
        .filter(|s| !s.is_empty() && s.chars().all(char::is_alphanumeric))
    {
        src.with_extension(ext)
    } else {
        PathBuf::from(&args[1])
    };
    let is_epub = out.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        let n = n.to_ascii_lowercase();
        n.ends_with(".epub") && !n.ends_with(".kepub.epub")
    });
    let is_kepub = out.file_name().and_then(|p| p.to_str()).is_some_and(|p| {
        let n = p.to_ascii_lowercase();
        n.ends_with(".kepub") || n.ends_with(".kepub.epub")
    });
    if explicit_flow && !(is_epub || is_kepub) {
        return Err("Flow splitting options require EPUB or KEPUB output".into());
    }
    let default_flow = if is_kepub {
        calibre_formats::FlowOptions::KEPUB
    } else {
        calibre_formats::FlowOptions::EPUB
    };
    let flow = calibre_formats::FlowOptions {
        size_kb: size.unwrap_or(default_flow.size_kb),
        dont_split_on_page_breaks,
    };
    if explicit_kepub && !is_kepub {
        return Err("KEPUB options require KEPUB output".into());
    }
    if explicit_epub && !is_epub {
        return Err("EPUB output options require EPUB output".into());
    }
    if explicit_text
        && !out
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
    {
        return Err("TXT formatting options require TXT output".into());
    }
    if word_mode.is_some()
        && !out
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("docx"))
    {
        return Err("DOCX note options require DOCX output".into());
    }
    let write = |input: &Path| {
        if is_kepub {
            calibre_formats::convert_kepub_flow(input, &out, &kobo_opts, flow)
        } else if is_epub
            && !explicit_epub
            && !explicit_flow
            && input.file_name().and_then(|n| n.to_str()).is_some_and(|v| {
                let n = v.to_ascii_lowercase();
                n.ends_with(".kepub") || n.ends_with(".kepub.epub")
            })
        {
            calibre_formats::convert(input, &out)
        } else if is_epub {
            calibre_formats::convert_epub_flow(input, &out, &options, flow)
        } else if let Some(mode) = word_mode {
            calibre_formats::convert_docx(input, &out, mode)
        } else if explicit_text {
            calibre_formats::convert_text(input, &out, &text_opts)
        } else {
            calibre_formats::convert(input, &out)
        }
    };
    if changes.empty() {
        write(src)?;
    } else {
        let temp = tempfile::tempdir()?;
        let intermediate = temp.path().join("metadata.epub");
        calibre_formats::convert(src, &intermediate)?;
        changes.apply(&intermediate)?;
        write(&intermediate)?;
    }
    if let Some(dir) = extract {
        calibre_formats::extract_book(&out, Path::new(&dir), src)?;
    }
    Ok(())
}
pub fn metadata(mut args: Vec<String>) -> Result<()> {
    if flag(&mut args, &["--help", "-h"]) {
        println!(
            "Usage: ebook-meta FILE [--title TITLE] [--authors AUTHORS] [--cover IMAGE] [--get-cover FILE]\nEmbedded metadata editing supports EPUB, KEPUB and unencrypted Kindle MOBI/AZW3 books."
        );
        return Ok(());
    }
    let artwork = pop_value(&mut args, &["--get-cover"])?;
    let to_opf = pop_value(&mut args, &["--to-opf"])?;
    let from_opf = pop_value(&mut args, &["--from-opf"])?;
    let mut changes = Changes::read(&mut args)?;
    if args.len() != 1 {
        return Err("Expected one book file and supported metadata options".into());
    }
    let path = Path::new(&args[0]);
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(extension.as_str(), "epub" | "kepub" | "htmlz" | "txtz")
        && let Some(value) = changes.fields.get("authors")
        && !changes.fields.contains_key("author_sort")
    {
        let sort = calibre_catalogue::default_author_sort(&calibre_formats::split_authors(value));
        changes.fields.insert("author_sort".into(), sort);
    }
    let kindle = matches!(extension.as_str(), "mobi" | "prc" | "pobi" | "azw" | "azw3");
    if let Some(file) = from_opf {
        let (mut fields, cover) =
            calibre_catalogue::Import::from(calibre_formats::read_opf_metadata(Path::new(&file))?)
                .into_edit();
        if let Some(r) = fields.get_mut("rating") {
            *r = (r.parse::<f64>()? * 2.).to_string();
        }
        if kindle {
            fields.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "title"
                        | "authors"
                        | "publisher"
                        | "comments"
                        | "isbn"
                        | "tags"
                        | "pubdate"
                        | "languages"
                        | "identifiers"
                )
            });
            if let Some(ids) = fields.get_mut("identifiers") {
                *ids = ids
                    .split(',')
                    .filter(|v| {
                        v.trim().split_once(':').is_some_and(|(k, _)| {
                            matches!(k, "isbn" | "asin" | "mobi-asin" | "amazon")
                        })
                    })
                    .collect::<Vec<_>>()
                    .join(",");
            }
        }
        fields.extend(changes.fields);
        changes.fields = fields;
        if changes.cover.is_none() {
            changes.cover = cover.map(Some);
        }
    }
    for output in [&artwork, &to_opf].into_iter().flatten() {
        if Path::new(output).exists() && fs::canonicalize(output)? == path.canonicalize()? {
            return Err("Choose an output distinct from the input book".into());
        }
    }
    if !changes.empty() {
        changes.apply(path)?;
    }
    let m = calibre_formats::read_metadata(path)?;
    if let Some(dest) = to_opf {
        let art = artwork
            .as_ref()
            .and_then(|name| Path::new(name).file_name())
            .and_then(|n| n.to_str());
        fs::write(dest, calibre_catalogue::standalone_opf(&m, art))?;
    }
    if let Some(dest) = artwork {
        fs::write(dest, m.cover.as_ref().ok_or("Book has no embedded cover")?)?;
    }
    println!(
        "{:<20}: {}\n{:<20}: {}",
        "Title",
        m.title,
        "Author(s)",
        m.authors.join(" & ")
    );
    for (k, v) in [
        ("Publisher", m.publisher),
        ("Series", m.series),
        ("Published", m.pubdate),
        ("Tags", (!m.tags.is_empty()).then(|| m.tags.join(", "))),
        (
            "Languages",
            (!m.languages.is_empty()).then(|| m.languages.join(", ")),
        ),
        (
            "Identifiers",
            (kindle && !m.identifiers.is_empty()).then(|| {
                m.identifiers
                    .iter()
                    .map(|(k, v)| format!("{k}:{v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }),
        ),
        ("Comments", m.comments),
    ] {
        if let Some(v) = v {
            println!("{k:<20}: {v}");
        }
    }
    Ok(())
}
