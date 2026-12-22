//! Shared author conventions for Kindle EXTH and KFX metadata.
use regex::Regex;
use std::{fs, sync::LazyLock};

static AUTHOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^,]+?)\s*,\s+([^,]+)$").unwrap());

/// Return a display name only when calibre recognizes a surname-first author.
pub(crate) fn inverted_name(author: &str, copy: bool) -> Option<String> {
    let c = AUTHOR.captures(author.trim())?;
    Some(if copy {
        author.to_owned()
    } else {
        format!("{} {}", &c[2], &c[1])
    })
}

pub(crate) fn copy_authors() -> bool {
    let Some(dir) = crate::config::config_dir() else {
        return false;
    };
    if let Ok(data) = fs::read(dir.join("tweaks.json"))
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&data)
        && let Some(method) = v.get("author_sort_copy_method")
    {
        return method == "copy";
    }
    if let Ok(text) = fs::read_to_string(dir.join("tweaks.py")) {
        for line in text.lines() {
            let trimmed = line.split('#').next().unwrap_or_default().trim();
            if let Some((k, v)) = trimmed.split_once('=')
                && k.trim() == "author_sort_copy_method"
            {
                let val = v.trim().trim_matches(|c| c == '\'' || c == '"');
                return val == "copy";
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::inverted_name;
    #[test]
    fn calibre_author_order_respects_copy_and_ambiguous_names() {
        assert_eq!(
            inverted_name("Doe, Jane", false).as_deref(),
            Some("Jane Doe")
        );
        assert_eq!(
            inverted_name("Doe, Jane", true).as_deref(),
            Some("Doe, Jane")
        );
        for name in ["Jane Doe", "Doe,Jane", "Doe, Jane, Jr."] {
            assert_eq!(inverted_name(name, false), None);
        }
    }
}
