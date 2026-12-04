use crate::{BookMetadata, Lookup, Providers};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const HELP: &str = "Usage: fetch-ebook-metadata [options]

Fetch book metadata from the configured sources by title, author or identifier.

  -h, --help                  Show this help
  --version                   Show the compatibility version
  -t, --title TITLE           Book title
  -a, --authors AUTHORS       Authors separated by &
  -i, --isbn ISBN             Book ISBN
  -I, --identifier TYPE:ID    Identifier, repeatable
  -p, --allowed-plugin NAME   Restrict identification and covers to this built-in source
      --source NAME           Alias for --allowed-plugin
  -c, --cover FILE            Save an available cover
  -o, --opf                   Print OPF 2 metadata instead of a text summary
  -d, --timeout SECONDS       Request timeout, default 30
  -v, --verbose               Print provider messages to standard error

Sources: Google, Amazon.com, Open Library, Google Images";

#[derive(Default)]
struct Options {
    query: Lookup,
    opf: bool,
    cover: Option<PathBuf>,
    verbose: bool,
    timeout: Option<u64>,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut out = Options::default();
    let mut iter = args.iter();
    while let Some(raw) = iter.next() {
        let (key, attached) = raw
            .split_once('=')
            .map_or((raw.as_str(), None), |(k, v)| (k, Some(v)));
        if matches!(key, "-o" | "--opf" | "-v" | "--verbose") {
            if attached.is_some() {
                return Err(format!("{key} takes no value"));
            }
            if matches!(key, "-o" | "--opf") {
                out.opf = true;
            } else {
                out.verbose = true;
            }
            continue;
        }
        if !matches!(
            key,
            "-t" | "--title"
                | "-a"
                | "--authors"
                | "-i"
                | "--isbn"
                | "-I"
                | "--identifier"
                | "-p"
                | "--allowed-plugin"
                | "--source"
                | "-d"
                | "--timeout"
                | "-c"
                | "--cover"
        ) {
            return Err(format!("Unknown metadata option: {key}"));
        }
        let v = attached
            .or_else(|| iter.next().map(String::as_str))
            .ok_or_else(|| format!("{key} requires a value"))?;
        match key {
            "-t" | "--title" => out.query.title = v.to_owned(),
            "-a" | "--authors" => out.query.authors = v.to_owned(),
            "-i" | "--isbn" => {
                out.query.identifiers.insert("isbn".into(), v.into());
            }
            "-I" | "--identifier" => {
                let (k, id) = v
                    .split_once(':')
                    .filter(|(k, id)| !k.is_empty() && !id.is_empty())
                    .ok_or_else(|| format!("Not a valid identifier: {v}"))?;
                out.query.identifiers.insert(k.to_lowercase(), id.into());
            }
            "-p" | "--source" | "--allowed-plugin" => out.query.sources.push(v.into()),
            "-c" | "--cover" => out.cover = Some(v.into()),
            "-d" | "--timeout" => {
                let value = v
                    .parse::<u64>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("Timeout must be a positive number of seconds.")?;
                out.timeout = Some(value);
            }
            _ => unreachable!(),
        }
    }
    if out.query.title.trim().is_empty()
        && out.query.authors.trim().is_empty()
        && out.query.identifiers.is_empty()
    {
        return Err("Supply a title, authors, ISBN or identifier.".into());
    }
    Ok(out)
}
fn escape(value: &str) -> String {
    value
        .chars()
        .filter(|&c| c >= ' ' || matches!(c, '\t' | '\n' | '\r'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn opf(m: &BookMetadata, cover: Option<&Path>) -> String {
    use std::fmt::Write;
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\" unique-identifier=\"uuid_id\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:opf=\"http://www.idpf.org/2007/opf\">\n",
    );
    writeln!(
        out,
        "<dc:identifier opf:scheme=\"uuid\" id=\"uuid_id\">{}</dc:identifier>",
        uuid::Uuid::new_v4()
    )
    .unwrap();
    for (key, value) in &m.identifiers {
        writeln!(
            out,
            "<dc:identifier opf:scheme=\"{}\">{}</dc:identifier>",
            escape(key),
            escape(value)
        )
        .unwrap();
    }
    for (field, tag, sep) in [
        ("title", "title", "\0"),
        ("publisher", "publisher", "\0"),
        ("languages", "language", ", "),
        ("comments", "description", "\0"),
        ("tags", "subject", ", "),
    ] {
        if let Some(v) = m.values.get(field) {
            for value in v.split(sep) {
                writeln!(out, "<dc:{tag}>{}</dc:{tag}>", escape(value)).unwrap();
            }
        }
    }
    if let Some(authors) = m.values.get("authors") {
        for author in authors.split(" & ") {
            writeln!(
                out,
                "<dc:creator opf:role=\"aut\">{}</dc:creator>",
                escape(author)
            )
            .unwrap();
        }
    }
    if let Some(path) = cover {
        writeln!(out,"<meta name=\"cover\" content=\"cover\"/></metadata><manifest><item id=\"cover\" href=\"{}\" media-type=\"image/jpeg\"/></manifest>",escape(&path.to_string_lossy())).unwrap();
    } else {
        out.push_str("</metadata>");
    }
    out.push_str("</package>");
    out
}
fn plain(m: &BookMetadata) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for (key, label) in [
        ("title", "Title"),
        ("authors", "Author(s)"),
        ("publisher", "Publisher"),
        ("tags", "Tags"),
        ("languages", "Languages"),
        ("identifiers", "Identifiers"),
        ("comments", "Comments"),
    ] {
        if let Some(v) = m.values.get(key) {
            writeln!(result, "{label:<20}: {v}").unwrap();
        }
    }
    result
}

pub fn metadata_cli(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    if args.iter().any(|a| a == "--version") {
        println!("fetch-ebook-metadata (calibre 9.20)");
        return Ok(());
    }
    let options = options(args)?;
    let service = Providers::with_timeout(Duration::from_secs(options.timeout.unwrap_or(30)))?;
    let m = service.lookup_with_cover(&options.query, options.cover.is_some())?;
    if options.verbose {
        for info in &m.notices {
            eprintln!("{info}");
        }
    }
    let mut saved = None;
    if let Some(path) = options.cover.as_deref() {
        if let Some(bytes) = &m.cover {
            let decoded =
                image::load_from_memory(bytes).map_err(|e| format!("Invalid cover: {e}"))?;
            decoded
                .to_rgb8()
                .save_with_format(path, image::ImageFormat::Jpeg)
                .map_err(|e| e.to_string())?;
            saved = Some(path);
        } else if !options.opf {
            eprintln!("No cover found");
        }
    }
    if options.opf {
        println!("{}", opf(&m, saved));
    } else {
        print!("{}", plain(&m));
        if options.cover.is_some() {
            println!(
                "Cover               : {}",
                saved.map_or_else(|| "None".to_owned(), |p| p.display().to_string())
            );
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_source_and_identifier_options() {
        let args = [
            "--source=Google",
            "-p",
            "Amazon.com",
            "--identifier",
            "google:id",
            "--isbn",
            "9780743273565",
            "-o",
            "--timeout=7",
        ]
        .map(str::to_owned);
        let o = options(&args).unwrap();
        assert_eq!(o.query.sources, ["Google", "Amazon.com"]);
        assert_eq!(o.query.identifiers.len(), 2);
        assert!(o.opf);
        assert_eq!(o.timeout, Some(7));
        assert!(options(&["--title".to_owned()]).is_err());
    }
    #[test]
    fn opf_round_trip() {
        let m = BookMetadata {
            values: [
                ("title", "A & B"),
                ("authors", "A & B"),
                ("comments", "<hello>"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
            identifiers: [("google".into(), "id".into())].into(),
            ..Default::default()
        };
        let raw = opf(&m, Some(Path::new("a & b.jpg")));
        let doc = roxmltree::Document::parse(&raw).unwrap();
        assert!(
            doc.descendants()
                .any(|n| n.tag_name().name() == "title" && n.text() == Some("A & B"))
        );
        assert_eq!(
            doc.descendants()
                .filter(|n| n.tag_name().name() == "creator")
                .count(),
            2
        );
        assert!(plain(&m).contains("Title               : A & B"));
    }
}
