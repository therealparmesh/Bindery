//! Port of calibre.utils.complete.EbookConvert for ordinary paths and cached option sets.
//! Quoting, glob patterns, dynamic plugin options and unfamiliar caches use the original parser.
use rmpv::Value;
use std::collections::BTreeSet;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{MAIN_SEPARATOR, Path};
use std::process::Command;

const CACHE: &str = "ebook-convert-complete.calibre_msgpack";

fn strings(value: &Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(Value::as_str).collect()
}

fn formats(value: &Value) -> Option<Vec<String>> {
    // calibre.utils.serialize encodes sets in MessagePack extension 1.
    let Value::Ext(1, bytes) = value else {
        return None;
    };
    let array = rmpv::decode::read_value(&mut bytes.as_slice()).ok()?;
    Some(strings(&array)?.into_iter().map(str::to_owned).collect())
}

fn matching_paths(prefix: &str, extensions: &[String]) -> Option<Vec<String>> {
    if prefix.starts_with('~') || prefix.contains(['*', '?', '[']) {
        return None;
    }
    let (dir, leaf) = prefix
        .rfind(MAIN_SEPARATOR)
        .map_or(("", prefix), |i| prefix.split_at(i + 1));
    let mut found = vec![];
    let entries = match fs::read_dir(if dir.is_empty() { "." } else { dir }) {
        Ok(entries) => entries,
        Err(_) => return Some(found), // glob silently skips unreadable or absent directories
    };
    for entry in entries.flatten() {
        let name = entry.file_name().into_string().ok()?;
        if !name.starts_with(leaf) || (name.starts_with('.') && !leaf.starts_with('.')) {
            continue;
        }
        if entry.path().is_dir() {
            found.push(format!("{dir}{name}{MAIN_SEPARATOR}"));
        } else if entry
            .path()
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|ext| extensions.contains(&ext.to_lowercase()))
        {
            found.push(format!("{dir}{name} "));
        }
    }
    Some(found)
}

fn find_cache(command: &Command) -> Option<Value> {
    let executable = Path::new(command.get_program()).canonicalize().ok()?;
    let bin = executable.parent()?;
    let dirs = [
        bin.join("../Resources/resources"),
        bin.join("app/resources"),
        bin.join("resources"),
        bin.join("../share/calibre"),
    ];
    let file = dirs
        .iter()
        .find_map(|dir| fs::File::open(dir.join(CACHE)).ok())?;
    rmpv::decode::read_value(&mut std::io::BufReader::new(file)).ok()
}

fn escaped(value: &str) -> String {
    let (word, trailing) = value.strip_suffix(' ').map_or((value, ""), |s| (s, " "));
    let mut out = String::new();
    for ch in word.chars() {
        if !ch.is_ascii_alphanumeric() && !"_./-".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push_str(trailing);
    out
}

fn simple_format(path: &str) -> Option<String> {
    // Unusual dotfiles and compound pseudo-format names use Python's splitext logic.
    if let Some(format) = path.strip_prefix('.') {
        if format.contains(['.', '/', '\\']) {
            return None;
        }
        return Some(format.to_lowercase());
    }
    Some(
        Path::new(path)
            .extension()
            .unwrap_or_default()
            .to_str()?
            .to_lowercase(),
    )
}

pub fn complete(command: &Command) -> Option<String> {
    let line = env::var("COMP_LINE").ok()?;
    let pos: usize = env::var("COMP_POINT").ok()?.parse().ok()?;
    if pos == 0 || line.contains(['\'', '"', '\\']) {
        return None;
    }
    if line
        .chars()
        .any(|ch| ch.is_whitespace() && !matches!(ch, ' ' | '\t' | '\n' | '\r'))
    {
        return None;
    }
    let end = line
        .char_indices()
        .map(|(i, _)| i)
        .chain(Some(line.len()))
        .nth(pos)?;
    let typed = &line[..end];
    let words: Vec<_> = typed.split_ascii_whitespace().collect();
    if Path::new(words.first()?).file_name()? != "ebook-convert" {
        return None;
    }
    let last = words.last()?;
    let prefix = if typed.ends_with([' ', '\t', '\n', '\r']) {
        ""
    } else {
        last
    };
    let count = words.len() + usize::from(prefix.is_empty());
    if count < 2 {
        return None;
    }
    let cache = find_cache(command)?;
    let entries = cache.as_map()?;
    let field = |name| {
        entries
            .iter()
            .find(|(k, _)| k.as_str() == Some(name))
            .map(|(_, v)| v)
    };
    let mut options = Vec::new();
    match count {
        2 => {
            let mut input = formats(field("input_fmts")?)?;
            input.retain(|fmt| fmt != "recipe" && fmt != "downloaded_recipe");
            options.extend(matching_paths(prefix, &input)?);
        }
        3 => {
            let output = formats(field("output")?)?;
            options.extend(matching_paths(prefix, &output)?);
            options.extend(
                output
                    .iter()
                    .map(|f| format!(".{f} "))
                    .filter(|f| f.trim_end().starts_with(prefix)),
            );
        }
        _ => {
            let input = simple_format(words[1])?;
            if matches!(input.as_str(), "recipe" | "downloaded_recipe") {
                return Some(String::new());
            }
            let output = simple_format(words[2])?;
            let output = if output.is_empty() { "oeb" } else { &output };
            let (_, values) = entries.iter().find(|(key, _)| {
                key.as_array().is_some_and(|v| {
                    v.len() == 2 && v[0].as_str() == Some(&input) && v[1].as_str() == Some(output)
                })
            })?;
            options.extend(
                strings(values)?
                    .into_iter()
                    .filter(|s| s.starts_with(prefix) && !s.contains("recipe"))
                    .map(str::to_owned),
            );
            if words.get(count - 2)?.starts_with('-') {
                options.extend(matching_paths(prefix, &[])?);
            }
        }
    }
    let mut text = String::new();
    for opt in options.into_iter().collect::<BTreeSet<_>>() {
        text.push_str(&escaped(&opt));
        text.push('\n');
    }
    Some(text)
}
