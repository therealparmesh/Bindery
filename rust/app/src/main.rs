#![forbid(unsafe_code)]
mod completion;
mod device;
mod ebooks;
mod remote;
use calibre_catalogue::{Result, library::Library};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{Read, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    process::ExitCode,
};
const PUBLIC: &[&str] = &[
    "calibredb",
    "ebook-convert",
    "ebook-meta",
    "fetch-ebook-metadata",
    "calibre-server",
    "calibre-smtp",
    "ebook-device",
    "markdown-calibre",
    "calibre-complete",
];
fn pop_value(args: &mut Vec<String>, names: &[&str]) -> Result<Option<String>> {
    if let Some(pos) = args.iter().position(|a| names.contains(&a.as_str())) {
        if pos + 1 >= args.len() {
            return Err(format!("Missing value for {}", args[pos]).into());
        }
        args.remove(pos);
        return Ok(Some(args.remove(pos)));
    }
    Ok(None)
}
fn flag(args: &mut Vec<String>, names: &[&str]) -> bool {
    if let Some(i) = args.iter().position(|a| names.contains(&a.as_str())) {
        args.remove(i);
        true
    } else {
        false
    }
}
fn source(args: &[String]) -> Result<&str> {
    args.first()
        .map(String::as_str)
        .ok_or_else(|| "Specify an input file or book ID".into())
}
fn db(mut args: Vec<String>) -> Result<()> {
    let root = pop_value(&mut args, &["--with-library", "--library-path"])?
        .or_else(|| env::var("CALIBRE_RUNE_LIBRARY").ok())
        .or_else(|| {
            calibre_catalogue::preferences::last_library().map(|p| p.to_string_lossy().into_owned())
        });
    let sub = if args.is_empty() {
        "list".into()
    } else {
        args.remove(0)
    };
    if flag(&mut args, &["--help", "-h"]) {
        println!(
            "Usage: calibredb {sub} --with-library FOLDER [arguments]\nCommands: create, list, add, add_format, show_metadata, set_metadata, add_custom_column, custom_columns, set_custom, search, check_library, backup_metadata, embed_metadata, export, remove, trash, restore"
        );
        return Ok(());
    }
    let root = root.ok_or("Specify --with-library FOLDER")?;
    if root.starts_with("http://") || root.starts_with("https://") {
        return remote::run(&root, &sub, args);
    }
    let root = PathBuf::from(root);
    flag(&mut args, &["--"]);
    match sub.as_str() {
        "create" => calibre_catalogue::create(&root)?,
        "list" => {
            let json = flag(&mut args, &["--for-machine"]);
            let fields = pop_value(&mut args, &["--fields", "-f"])?
                .unwrap_or_else(|| "id,title,authors".into());
            let filter = pop_value(&mut args, &["--search", "-s"])?
                .unwrap_or_default()
                .to_lowercase();
            let limit = pop_value(&mut args, &["--limit"])?
                .map(|v| v.parse::<i64>())
                .transpose()?
                .unwrap_or(-1);
            let sort = pop_value(&mut args, &["--sort-by"])?;
            let ascending = flag(&mut args, &["--ascending"]) || sort.is_none();
            let sort = sort.unwrap_or_else(|| "id".into());
            let separator = pop_value(&mut args, &["--separator"])?.unwrap_or_else(|| "\t".into());
            if !args.is_empty() {
                return Err(format!("Unknown list argument {}", args[0]).into());
            }
            let filter = calibre_catalogue::search::Search::parse(&filter);
            let lib = Library::open(&root)?;
            let ids = lib.books.iter().filter(|b| filter.matches(b)).map(|b| b.id);
            let mut result = calibre_catalogue::metadata_for_books(&root, ids)?;
            if let Some(first) = result.first() {
                for key in sort.split(',').chain(fields.split(',')) {
                    if key != "all" && first.get(key.trim()).is_none() {
                        return Err(format!("Unknown metadata field: {key}").into());
                    }
                }
            }
            result.sort_by(|a, b| {
                let mut order = std::cmp::Ordering::Equal;
                for key in sort.split(',').map(str::trim) {
                    let (x, y) = (&a[key], &b[key]);
                    order = match (x.as_f64(), y.as_f64()) {
                        (Some(x), Some(y)) => x.total_cmp(&y),
                        _ => display(x).to_lowercase().cmp(&display(y).to_lowercase()),
                    };
                    if !order.is_eq() {
                        break;
                    }
                }
                if ascending { order } else { order.reverse() }
            });
            if limit >= 0 {
                result.truncate(usize::try_from(limit)?);
            }
            if fields != "all" {
                for m in &mut result {
                    if let Some(row) = m.as_object_mut() {
                        row.retain(|k, _| k == "id" || fields.split(',').any(|f| f.trim() == k));
                    }
                }
            }
            if json {
                println!("{}", serde_json::to_string(&result)?)
            } else {
                let cols: Vec<_> = fields.split(',').collect();
                if fields != "all" {
                    println!("{}", cols.join(&separator))
                }
                for item in result {
                    if fields == "all" {
                        println!("{}", item)
                    } else {
                        println!(
                            "{}",
                            cols.iter()
                                .map(|k| display(&item[*k]))
                                .collect::<Vec<_>>()
                                .join(&separator)
                        )
                    }
                }
            }
        }
        "add" => {
            let empty = flag(&mut args, &["--empty", "-e"]);
            let duplicates = flag(&mut args, &["--duplicates", "-d"]);
            let title = pop_value(&mut args, &["--title", "-t"])?;
            let authors = pop_value(&mut args, &["--authors", "-a"])?;
            let cover = pop_value(&mut args, &["--cover"])?
                .map(fs::read)
                .transpose()?;
            let mut fields = BTreeMap::new();
            for (k, names) in [
                ("tags", &["--tags", "-T"][..]),
                ("series", &["--series", "-s"]),
                ("series_index", &["--series-index", "-S"]),
                ("languages", &["--languages", "-l"]),
            ] {
                if let Some(v) = pop_value(&mut args, names)? {
                    fields.insert(k.to_owned(), v);
                }
            }
            let mut identifiers = BTreeMap::new();
            while let Some(pair) = pop_value(&mut args, &["--identifier", "-I"])? {
                let (k, v) = pair
                    .split_once(':')
                    .ok_or("Expected identifier type:value")?;
                identifiers.insert(k.trim().to_lowercase(), v.to_owned());
            }
            if let Some(isbn) = pop_value(&mut args, &["--isbn", "-i"])? {
                identifiers.insert("isbn".into(), isbn);
            }
            let files: Vec<_> = if empty {
                if !args.is_empty() {
                    return Err("An empty book cannot have an input file".into());
                }
                vec![None]
            } else {
                if args.is_empty() {
                    return Err("Specify a book file or --empty".into());
                }
                args.iter().map(|file| Some(Path::new(file))).collect()
            };
            for source in files {
                let (mut mi, warning) = source
                    .map(calibre_catalogue::read_import)
                    .unwrap_or_default();
                if let Some(t) = &title {
                    mi.title = t.clone();
                }
                if let Some(a) = &authors {
                    mi.authors = calibre_catalogue::split_authors(a);
                }
                if let Some(c) = &cover {
                    mi.cover = Some(c.clone());
                }
                mi.fields.extend(fields.clone());
                if !identifiers.is_empty() {
                    let mut ids: BTreeMap<_, _> = mi
                        .fields
                        .get("identifiers")
                        .into_iter()
                        .flat_map(|s| s.split(','))
                        .filter_map(|s| s.trim().split_once(':'))
                        .map(|(k, v)| (k.to_owned(), v.to_owned()))
                        .collect();
                    ids.extend(identifiers.clone());
                    mi.fields.insert(
                        "identifiers".into(),
                        ids.into_iter()
                            .map(|(k, v)| format!("{k}:{v}"))
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                }
                match calibre_catalogue::add_checked(&root, source, &mi, duplicates)? {
                    Some(id) => println!("Added book id: {id}"),
                    None => eprintln!("Skipped duplicate: {}", mi.title),
                }
                if let Some(note) = warning {
                    eprintln!("{note}");
                }
            }
        }
        "check_library" => {
            let csv = flag(&mut args, &["--csv", "-c"]);
            let selected = pop_value(&mut args, &["--report", "-r"])?;
            if !args.is_empty() {
                return Err("Usage: calibredb check_library [--csv] [--report NAMES]".into());
            }
            let wanted: Vec<_> = selected
                .as_deref()
                .into_iter()
                .flat_map(|s| s.split(','))
                .map(str::trim)
                .collect();
            for name in &wanted {
                if !calibre_catalogue::check::REPORTS
                    .iter()
                    .any(|(k, _)| k == name)
                {
                    return Err(format!("Unknown report {name}").into());
                }
            }
            let findings = calibre_catalogue::check::library(&root)?;
            for &(key, label) in calibre_catalogue::check::REPORTS {
                if !wanted.is_empty() && !wanted.contains(&key) {
                    continue;
                }
                if !csv {
                    println!("{label}");
                }
                for (name, path) in findings.get(key).into_iter().flatten() {
                    if csv {
                        println!(
                            "{}",
                            [label, name, path]
                                .iter()
                                .map(|s| {
                                    if s.contains([',', '\n', '\r', '"']) {
                                        format!("\"{}\"", s.replace('"', "\"\""))
                                    } else {
                                        s.to_string()
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join(",")
                        );
                    } else {
                        println!("    {name:<40.40} -{path:<40.40}");
                    }
                }
            }
        }
        "embed_metadata" => {
            let mut formats = Vec::new();
            while let Some(fmt) = pop_value(&mut args, &["--only-formats", "-f"])? {
                if !matches!(fmt.to_uppercase().as_str(), "EPUB" | "KEPUB") {
                    return Err(
                        format!("Embedded metadata writing is unavailable for {fmt}").into(),
                    );
                }
                formats.push(fmt);
            }
            if args.is_empty() {
                return Err("Specify book IDs, ranges, or all".into());
            }
            let mut ids = std::collections::BTreeSet::new();
            if args == ["all"] {
                ids.extend(Library::open(&root)?.books.iter().map(|book| book.id));
            } else {
                let ranges: Vec<_> = args
                    .iter()
                    .flat_map(|s| s.split(','))
                    .map(|s| {
                        let (a, b) = s.split_once('-').unwrap_or((s, s));
                        let a = a.parse::<i64>()?;
                        let b = b.parse::<i64>()?;
                        if a < 1 || b < a {
                            return Err("Invalid book ID range".into());
                        }
                        Ok(a..=b)
                    })
                    .collect::<Result<_>>()?;
                ids.extend(
                    Library::open(&root)?
                        .books
                        .iter()
                        .map(|book| book.id)
                        .filter(|id| ranges.iter().any(|r| r.contains(id))),
                );
            }
            for id in ids {
                let count = calibre_catalogue::conversion::embed_attached(&root, id, &formats)?;
                println!("Updated {count} EPUB/KEPUB files for book {id}");
            }
        }
        "backup_metadata" => {
            let all = flag(&mut args, &["--all"]);
            if !args.is_empty() {
                return Err("Usage: calibredb backup_metadata [--all]".into());
            }
            let saved = calibre_catalogue::backup_metadata(&root, all)?;
            let total = saved.len() as f64;
            for (i, (id, title)) in saved.into_iter().enumerate() {
                println!("{:.1}% {id} - {title}", (i + 1) as f64 * 100.0 / total);
            }
        }
        "add_custom_column" => {
            let multiple = flag(&mut args, &["--is-multiple"]);
            let display = pop_value(&mut args, &["--display"])?
                .map(|v| serde_json::from_str(&v))
                .transpose()?
                .unwrap_or_else(|| serde_json::json!({}));
            if args.len() != 3 {
                return Err("Usage: calibredb add_custom_column LABEL NAME TYPE [--is-multiple] [--display JSON]".into());
            }
            println!(
                "Custom column {}",
                calibre_catalogue::custom::create(
                    &root, &args[0], &args[1], &args[2], multiple, display
                )?
            );
        }
        "custom_columns" => println!(
            "{}",
            serde_json::to_string_pretty(&calibre_catalogue::custom::descriptions(&root)?)?
        ),
        "set_custom" => {
            if args.len() != 3 {
                return Err("Usage: calibredb set_custom LABEL ID VALUE".into());
            }
            calibre_catalogue::edit(
                &root,
                args[1].parse()?,
                &BTreeMap::from([(
                    format!("#{}", args[0].trim_start_matches('#')),
                    args[2].clone(),
                )]),
                None,
            )?;
        }
        "add_format" => {
            let replace = !flag(&mut args, &["--dont-replace"]);
            if args.len() != 2 {
                return Err("Usage: calibredb add_format BOOK_ID FILE [--dont-replace]".into());
            }
            calibre_catalogue::attach_format(
                &root,
                args[0].parse()?,
                Path::new(&args[1]),
                replace,
            )?;
        }
        "show_metadata" => {
            let opf = flag(&mut args, &["--as-opf"]);
            let id = source(&args)?.parse()?;
            if opf {
                std::io::stdout().write_all(&calibre_catalogue::backup_opf(&root, id)?)?;
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&calibre_catalogue::metadata(&root, id)?)?
                );
            }
        }
        "set_metadata" => {
            let mut fields = BTreeMap::new();
            let mut cover = None;
            while let Some(v) = pop_value(&mut args, &["--field", "-f"])? {
                let (k, v) = v.split_once(':').ok_or("Expected field:value")?;
                if k == "cover" {
                    cover = Some(if v.is_empty() {
                        None
                    } else {
                        Some(fs::read(v)?)
                    });
                } else {
                    fields.insert(k.into(), v.into());
                }
            }
            if !(1..=2).contains(&args.len()) {
                return Err(
                    "Usage: calibredb set_metadata ID [METADATA.opf] [--field NAME:VALUE]".into(),
                );
            }
            let id = args[0].parse()?;
            if args.len() == 2 {
                let opf = calibre_formats::read_opf_metadata(Path::new(&args[1]))?;
                let (mut defaults, image) = calibre_catalogue::Import::from(opf).into_edit();
                defaults.extend(fields);
                fields = defaults;
                if cover.is_none() {
                    cover = image.map(Some);
                }
            } else if fields.is_empty() && cover.is_none() {
                return Err("Specify a metadata file or at least one field".into());
            }
            calibre_catalogue::edit(&root, id, &fields, cover.as_ref().map(|v| v.as_deref()))?;
        }
        "search" => {
            let query = calibre_catalogue::search::Search::parse(&args.join(" "));
            println!(
                "{}",
                Library::open(&root)?
                    .books
                    .iter()
                    .filter(|b| query.matches(b))
                    .map(|b| b.id.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
        "remove" | "restore" => {
            for id in args.iter().flat_map(|s| s.split(',')) {
                if sub == "remove" {
                    calibre_catalogue::remove(&root, id.parse()?)?
                } else {
                    calibre_catalogue::restore_book(&root, id.parse()?)?
                }
            }
        }
        "trash" => println!(
            "{}",
            serde_json::to_string(&calibre_catalogue::removed(&root)?)?
        ),
        "export" => {
            let update = !flag(&mut args, &["--dont-update-metadata"]);
            let export_cover = !flag(&mut args, &["--dont-save-cover"]);
            let export_opf = !flag(&mut args, &["--dont-write-opf"]);
            let selected = pop_value(&mut args, &["--formats"])?.unwrap_or_else(|| "all".into());
            let out = PathBuf::from(
                pop_value(&mut args, &["--to-dir"])?.ok_or("Specify --to-dir FOLDER")?,
            );
            fs::create_dir_all(&out)?;
            if out.canonicalize()?.starts_with(root.canonicalize()?) {
                return Err("Choose an export directory outside the library".into());
            }
            let ids = args
                .iter()
                .flat_map(|s| s.split(','))
                .map(str::parse::<i64>)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for b in Library::open(&root)?
                .books
                .iter()
                .filter(|b| ids.is_empty() || ids.contains(&b.id))
            {
                let dir = out.join(b.id.to_string());
                fs::create_dir_all(&dir)?;
                if !dir.canonicalize()?.starts_with(out.canonicalize()?) {
                    return Err("Invalid export destination".into());
                }
                let staged = tempfile::tempdir_in(&dir)?;
                for f in &b.formats {
                    if !selected.eq_ignore_ascii_case("all")
                        && !selected
                            .split(',')
                            .any(|v| v.trim().eq_ignore_ascii_case(&f.name))
                    {
                        continue;
                    }
                    let path = b.file(&root, f)?;
                    let dst = staged
                        .path()
                        .join(path.file_name().ok_or("Invalid format path")?);
                    fs::copy(&path, &dst)?;
                    if update && calibre_catalogue::conversion::is_epub(&dst) {
                        calibre_catalogue::conversion::embed(&root, b.id, &dst)?;
                    }
                }
                if export_opf {
                    fs::write(
                        staged.path().join("metadata.opf"),
                        calibre_catalogue::backup_opf(&root, b.id)?,
                    )?;
                }
                if export_cover && let Some(c) = b.cover(&root) {
                    fs::copy(c, staged.path().join("cover.jpg"))?;
                }
                for entry in fs::read_dir(staged.path())? {
                    let entry = entry?;
                    fs::rename(entry.path(), dir.join(entry.file_name()))?;
                }
            }
        }
        _ => return Err(format!("Unknown database command {sub}").into()),
    }
    Ok(())
}
fn display(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(v) => v.clone(),
        serde_json::Value::Array(a) => a.iter().map(display).collect::<Vec<_>>().join(", "),
        v => v.to_string(),
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
fn run() -> Result<()> {
    let mut args: Vec<String> = env::args().collect();
    let bin = args.remove(0);
    let invoked = Path::new(&bin)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let tool = if PUBLIC.contains(&invoked) {
        invoked.to_owned()
    } else if args.is_empty() {
        "--help".into()
    } else {
        args.remove(0)
    };
    match tool.as_str() {
        "--list-tools" | "--help" | "-h" => println!("{}", PUBLIC.join("\n")),
        "calibredb" => db(args)?,
        "calibre-complete" => {
            if completion::run().is_none() {
                std::process::exit(1)
            }
        }
        "ebook-convert" => ebooks::convert(args)?,
        "ebook-meta" => ebooks::metadata(args)?,
        "markdown-calibre" => {
            let dest = pop_value(&mut args, &["-f", "--file"])?;
            let mut text = String::new();
            if let Some(f) = args.first() {
                text = fs::read_to_string(f)?;
            } else {
                std::io::stdin().read_to_string(&mut text)?;
            }
            let mut html = String::new();
            pulldown_cmark::html::push_html(&mut html, pulldown_cmark::Parser::new(&text));
            let data = html.trim_end_matches('\n');
            if let Some(f) = dest {
                fs::write(f, data)?
            } else {
                std::io::stdout().write_all(data.as_bytes())?;
            }
        }
        "calibre-smtp" => calibre_mail::mail_cli(&args)?,
        "fetch-ebook-metadata" => calibre_providers::metadata_cli(&args)?,
        "calibre-server" => {
            if flag(&mut args, &["--help", "-h"]) {
                println!(
                    "Usage: calibre-server [--listen-on ADDRESS] [--port NUMBER] LIBRARY\nServes a read-only HTML and OPDS library."
                );
                return Ok(());
            }
            let address: IpAddr = pop_value(&mut args, &["--listen-on"])?
                .unwrap_or_else(|| "127.0.0.1".into())
                .parse()?;
            let port = pop_value(&mut args, &["--port"])?
                .unwrap_or_else(|| "8080".into())
                .parse()?;
            let local_writes = flag(&mut args, &["--enable-local-write"]);
            flag(&mut args, &["--disable-use-bonjour"]);
            if args.len() != 1 {
                return Err("Specify one library folder".into());
            }
            let server = calibre_catalogue::server::Sharing::start_with_access(
                Path::new(source(&args)?),
                (address, port).into(),
                local_writes,
            )?;
            println!("Listening at http://{}/opds", server.address);
            loop {
                std::thread::park()
            }
        }
        "ebook-device" => device::run(args)?,
        _ => return Err(format!("Unknown command {tool}").into()),
    }
    Ok(())
}
