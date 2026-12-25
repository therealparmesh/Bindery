//! Shared author conventions for Kindle EXTH and KFX metadata.
use regex::Regex;
use std::{fs, io, path::Path, sync::LazyLock};

static AUTHOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^,]+?)\s*,\s+([^,]+)$").unwrap());

/// Return a display name only when calibre recognizes a surname-first author.
pub(crate) fn inverted_name(author: &str, copy: bool) -> Option<String> {
    let author = author.trim();
    let c = AUTHOR.captures(author)?;
    Some(if copy {
        author.to_owned()
    } else {
        format!("{} {}", &c[2], &c[1])
    })
}

fn strip_py_string_quotes(raw: &str) -> Option<&str> {
    let s = raw.trim();
    let quote_idx = s.find(['\'', '"'])?;
    let valid_prefix = matches!(
        &s.as_bytes()[..quote_idx],
        [] | [b'r' | b'R' | b'u' | b'U'] | [b'r' | b'R', b'u' | b'U'] | [b'u' | b'U', b'r' | b'R']
    );
    if !valid_prefix {
        return None;
    }
    let rest = &s[quote_idx..];
    let delim = if rest.starts_with("'''") {
        "'''"
    } else if rest.starts_with("\"\"\"") {
        "\"\"\""
    } else if rest.starts_with('\'') {
        "'"
    } else {
        "\""
    };
    rest.strip_prefix(delim)?.strip_suffix(delim)
}

fn copy_authors_from_py(text: &str) -> bool {
    let mut copy = false;
    for line in text.lines() {
        let trimmed = line.split('#').next().unwrap_or_default().trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == "author_sort_copy_method"
        {
            copy = strip_py_string_quotes(v) == Some("copy");
        }
    }
    copy
}

fn copy_authors_in(dir: &Path) -> bool {
    match fs::read(dir.join("tweaks.json")) {
        Ok(data) => serde_json::from_slice::<serde_json::Value>(&data)
            .ok()
            .and_then(|v| v.get("author_sort_copy_method").map(|m| m == "copy"))
            .unwrap_or(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::read_to_string(dir.join("tweaks.py"))
            .map(|text| copy_authors_from_py(&text))
            .unwrap_or(false),
        Err(_) => false,
    }
}

pub(crate) fn copy_authors() -> bool {
    crate::config::config_dir().is_some_and(|dir| copy_authors_in(&dir))
}

#[cfg(test)]
mod tests {
    use super::{copy_authors_from_py, copy_authors_in, inverted_name};
    use std::fs;

    #[test]
    fn calibre_author_order_respects_copy_and_ambiguous_names() {
        assert_eq!(
            inverted_name("  Doe, Jane  ", false).as_deref(),
            Some("Jane Doe")
        );
        assert_eq!(
            inverted_name("  Doe, Jane  ", true).as_deref(),
            Some("Doe, Jane")
        );
        for name in ["Jane Doe", "Doe,Jane", "Doe, Jane, Jr."] {
            assert_eq!(inverted_name(name, false), None);
        }
    }

    #[test]
    fn tweaks_py_uses_last_author_sort_copy_method_assignment() {
        assert!(!copy_authors_from_py(
            "author_sort_copy_method = 'copy'\nauthor_sort_copy_method = 'comma'\n"
        ));
        assert!(copy_authors_from_py(
            "author_sort_copy_method = 'comma'\nauthor_sort_copy_method = \"copy\"\n"
        ));
        assert!(copy_authors_from_py(
            "author_sort_copy_method = 'copy' # active\n# author_sort_copy_method = 'comma'\n"
        ));
        assert!(copy_authors_from_py("author_sort_copy_method = u'copy'\n"));
        assert!(copy_authors_from_py(
            "author_sort_copy_method = R\"copy\"\n"
        ));
        assert!(copy_authors_from_py(
            "author_sort_copy_method = '''copy'''\n"
        ));
        assert!(!copy_authors_from_py("author_sort_copy_method = b'copy'\n"));
    }

    #[test]
    fn tweaks_json_overrides_stale_tweaks_py() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tweaks.py"),
            "author_sort_copy_method = u'copy'\n",
        )
        .unwrap();
        assert!(copy_authors_in(dir.path()));

        // Empty tweaks.json takes full precedence over a stale legacy tweaks.py.
        fs::write(dir.path().join("tweaks.json"), "{}").unwrap();
        assert!(!copy_authors_in(dir.path()));

        fs::write(
            dir.path().join("tweaks.json"),
            r#"{"author_sort_copy_method":"copy"}"#,
        )
        .unwrap();
        assert!(copy_authors_in(dir.path()));
    }
}
