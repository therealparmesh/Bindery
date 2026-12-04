use std::{collections::BTreeSet, env, fs, path::Path};
fn paths(prefix: &str, formats: &[&str]) -> Vec<String> {
    let (dir, leaf) = prefix
        .rfind(['/', std::path::MAIN_SEPARATOR])
        .map_or(("", prefix), |i| prefix.split_at(i + 1));
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(if dir.is_empty() { "." } else { dir }) {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().into_string().ok() else {
                continue;
            };
            if !name.starts_with(leaf) || (name.starts_with('.') && !leaf.starts_with('.')) {
                continue;
            }
            if entry.path().is_dir() {
                out.push(format!("{dir}{name}/"))
            } else if entry
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| formats.contains(&s.to_ascii_lowercase().as_str()))
            {
                out.push(format!("{dir}{name} "))
            }
        }
    }
    out
}
pub fn run() -> Option<()> {
    let line = env::var("COMP_LINE").ok()?;
    let point: usize = env::var("COMP_POINT").ok()?.parse().ok()?;
    let typed: String = line.chars().take(point).collect();
    let mut words = shlex::split(&typed)?;
    if typed.ends_with(char::is_whitespace) {
        words.push(String::new())
    }
    if words.first()?.rsplit('/').next()? != "ebook-convert" {
        return None;
    }
    let prefix = words.last()?;
    let mut options = BTreeSet::new();
    match words.len() {
        2 => options.extend(paths(prefix, calibre_formats::INPUT_FORMATS)),
        3 => {
            options.extend(paths(prefix, calibre_formats::OUTPUT_FORMATS));
            options.extend(
                calibre_formats::OUTPUT_FORMATS
                    .iter()
                    .map(|s| format!(".{s} "))
                    .filter(|s| s.starts_with(prefix)),
            );
        }
        n if n > 3 => {
            let input = Path::new(&words[1]).extension()?.to_str()?;
            if !calibre_formats::INPUT_FORMATS.contains(&input) {
                return None;
            }
            options.extend(
                ["--authors", "--title", "--version", "--help"]
                    .iter()
                    .filter(|s| s.starts_with(prefix))
                    .map(|s| format!("{s} ")),
            );
            let out = words[2].to_ascii_lowercase();
            if (out.ends_with(".kepub") || out.ends_with(".epub")) && prefix.starts_with("--") {
                options.extend(
                    super::ebooks::FLOW_OPTIONS
                        .iter()
                        .filter(|v| v.starts_with(prefix))
                        .map(|v| format!("{v} ")),
                );
            }
            if out.ends_with(".kepub") || out.ends_with(".kepub.epub") {
                let values = if words[n - 2] == "--kepub-max-image-size" {
                    &["none", "profile"][..]
                } else {
                    super::ebooks::KEPUB_OPTIONS
                };
                options.extend(
                    values
                        .iter()
                        .filter(|s| s.starts_with(prefix))
                        .map(|s| format!("{s} ")),
                );
            }
            if out.ends_with(".docx") {
                let values: &[&str] = if words[n - 2] == "--docx-notes" {
                    &["footnotes", "endnotes", "links"]
                } else {
                    &["--docx-notes"]
                };
                options.extend(
                    values
                        .iter()
                        .filter(|s| s.starts_with(prefix))
                        .map(|s| format!("{s} ")),
                );
            }
            if out.ends_with(".txt") {
                options.extend(
                    super::ebooks::TEXT_OPTIONS
                        .iter()
                        .filter(|s| s.starts_with(prefix))
                        .map(|s| format!("{s} ")),
                );
            }
            if out.ends_with(".epub") && !out.ends_with(".kepub.epub") {
                options.extend(
                    super::ebooks::EPUB_OPTIONS
                        .iter()
                        .filter(|s| s.starts_with(prefix))
                        .map(|s| format!("{s} ")),
                );
                let values: &[&str] = match words[n - 2].as_str() {
                    "--epub-version" => &["2", "3"],
                    "--epub-max-image-size" => &["none", "profile"],
                    _ => &[],
                };
                options.extend(
                    values
                        .iter()
                        .filter(|s| s.starts_with(prefix))
                        .map(|s| format!("{s} ")),
                );
            }
            if words[n - 2].starts_with('-') {
                options.extend(paths(prefix, &[]));
            }
        }
        _ => return None,
    }
    for opt in options {
        let mut s = String::new();
        for c in opt.trim_end().chars() {
            if !c.is_ascii_alphanumeric() && !"_./-".contains(c) {
                s.push('\\')
            }
            s.push(c)
        }
        if opt.ends_with(' ') {
            s.push(' ')
        }
        println!("{s}");
    }
    Some(())
}
