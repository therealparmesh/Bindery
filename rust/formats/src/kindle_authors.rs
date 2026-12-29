//! Shared author conventions for Kindle EXTH and KFX metadata.
use bindery_shared::py_config::{
    SetEncoding, parse_calibre_config_bytes, parse_py_config, strip_utf8_bom,
};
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

fn read_tweak_json_in(dir: &Path) -> Option<Result<serde_json::Value, io::ErrorKind>> {
    match fs::read(dir.join("tweaks.json")) {
        Ok(data) => {
            let trimmed = strip_utf8_bom(&data);
            Some(Ok(
                serde_json::from_slice(trimmed).unwrap_or(serde_json::Value::Null)
            ))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => Some(Err(e.kind())),
    }
}

fn read_tweak_value_in(dir: &Path, key: &str) -> Option<serde_json::Value> {
    if let Some(res) = read_tweak_json_in(dir) {
        return res.ok()?.get(key).cloned();
    }
    let text = fs::read_to_string(dir.join("tweaks.py")).ok()?;
    parse_py_config(&text, SetEncoding::Array)
        .values
        .remove(key)
}

fn read_tweak_string_in(dir: &Path, key: &str) -> Option<String> {
    read_tweak_value_in(dir, key)?.as_str().map(str::to_owned)
}

fn read_tweak_f32_in(dir: &Path, key: &str) -> Option<f32> {
    read_tweak_value_in(dir, key)?
        .as_f64()
        .map(|n| n as f32)
        .filter(|n| n.is_finite())
}

pub(crate) fn read_tweak_string(key: &str) -> Option<String> {
    crate::config::config_dir().and_then(|dir| read_tweak_string_in(&dir, key))
}

pub(crate) fn read_tweak_f32(key: &str) -> Option<f32> {
    crate::config::config_dir().and_then(|dir| read_tweak_f32_in(&dir, key))
}

fn copy_authors_in(dir: &Path) -> bool {
    read_tweak_string_in(dir, "author_sort_copy_method").as_deref() == Some("copy")
}

pub(crate) fn copy_authors() -> bool {
    crate::config::config_dir().is_some_and(|dir| copy_authors_in(&dir))
}

fn parse_bool_setting(data: &[u8], key: &str) -> Option<bool> {
    parse_calibre_config_bytes(data, SetEncoding::Array)?
        .get(key)?
        .as_bool()
}

fn parse_string_setting(data: &[u8], key: &str) -> Option<Option<String>> {
    match parse_calibre_config_bytes(data, SetEncoding::Array)?.get(key)? {
        serde_json::Value::String(s) => Some(Some(s.clone())),
        serde_json::Value::Null => Some(None),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MobiOutputSettings {
    pub prefer_author_sort: bool,
    pub personal_doc: Option<String>,
    pub share_not_sync: bool,
}

impl Default for MobiOutputSettings {
    fn default() -> Self {
        Self {
            prefer_author_sort: false,
            personal_doc: Some("[PDOC]".to_owned()),
            share_not_sync: false,
        }
    }
}

fn mobi_output_settings_in(dir: &Path, ext: &str) -> MobiOutputSettings {
    let conv = dir.join("conversion");
    let candidates: &[&str] = if ext.eq_ignore_ascii_case("azw3") {
        &["azw3_output.py", "mobi_output.py"]
    } else {
        &["mobi_output.py"]
    };
    let mut settings = MobiOutputSettings::default();
    let mut got_pas = false;
    let mut got_pdoc = false;
    let mut got_sns = false;
    for file in candidates {
        let Ok(data) = fs::read(conv.join(file)) else {
            continue;
        };
        if !got_pas && let Some(flag) = parse_bool_setting(&data, "prefer_author_sort") {
            settings.prefer_author_sort = flag;
            got_pas = true;
        }
        if !got_pdoc && let Some(pdoc) = parse_string_setting(&data, "personal_doc") {
            settings.personal_doc = pdoc.filter(|s| !s.is_empty());
            got_pdoc = true;
        }
        if !got_sns && let Some(flag) = parse_bool_setting(&data, "share_not_sync") {
            settings.share_not_sync = flag;
            got_sns = true;
        }
    }
    settings
}

pub(crate) fn mobi_output_settings(ext: &str) -> MobiOutputSettings {
    crate::config::config_dir()
        .map(|dir| mobi_output_settings_in(&dir, ext))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{
        copy_authors_in, inverted_name, mobi_output_settings_in, parse_bool_setting,
        parse_string_setting, read_tweak_f32_in, read_tweak_string_in,
    };
    use bindery_shared::py_config::{SetEncoding, parse_py_config, parse_py_literal};
    use std::fs;

    fn copy_authors_from_py(text: &str) -> bool {
        parse_py_config(text, SetEncoding::Array)
            .values
            .get("author_sort_copy_method")
            .and_then(serde_json::Value::as_str)
            == Some("copy")
    }

    fn parse_py_string(raw: &str) -> Option<String> {
        parse_py_literal(raw, SetEncoding::Array)?
            .as_str()
            .map(str::to_owned)
    }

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

    #[test]
    fn reads_cover_trim_fuzz_tweak_and_prefer_author_sort_setting() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tweaks.py"),
            "cover_trim_fuzz_value = 15\nauthors_split_regex = r'(?i)\\s+and\\s+'\n",
        )
        .unwrap();
        assert_eq!(
            read_tweak_f32_in(dir.path(), "cover_trim_fuzz_value"),
            Some(15.0)
        );
        assert_eq!(
            read_tweak_string_in(dir.path(), "authors_split_regex").as_deref(),
            Some(r"(?i)\s+and\s+")
        );

        let conv = dir.path().join("conversion");
        fs::create_dir_all(&conv).unwrap();
        fs::write(
            conv.join("mobi_output.py"),
            b"json:{\"prefer_author_sort\": true}",
        )
        .unwrap();
        assert!(mobi_output_settings_in(dir.path(), "mobi").prefer_author_sort);
        assert!(mobi_output_settings_in(dir.path(), "azw3").prefer_author_sort);

        fs::write(
            conv.join("azw3_output.py"),
            b"{'prefer_author_sort': False, 'personal_doc': '*', 'share_not_sync': True}",
        )
        .unwrap();
        let azw3_cfg = mobi_output_settings_in(dir.path(), "azw3");
        assert!(!azw3_cfg.prefer_author_sort);
        assert_eq!(azw3_cfg.personal_doc.as_deref(), Some("*"));
        assert!(azw3_cfg.share_not_sync);
        let mobi_cfg = mobi_output_settings_in(dir.path(), "mobi");
        assert!(mobi_cfg.prefer_author_sort);
        assert_eq!(mobi_cfg.personal_doc.as_deref(), Some("[PDOC]"));
        assert!(!mobi_cfg.share_not_sync);
    }

    #[test]
    fn python_parser_is_quote_aware_strips_bom_ignores_comments_and_unescapes() {
        let dir = tempfile::tempdir().unwrap();

        let tweaks_py = concat!(
            "\u{feff}# author_sort_copy_method = 'copy'\n",
            "other = '''\nauthor_sort_copy_method = 'copy'\n'''\n",
            "authors_split_regex = r'(?i),?\\s+(?:and|with|#)\\s+' # trailing comment\n",
            "escaped_str = 'it\\'s\\ta\\n\"test\"\\\\end\\x21\\u00e9\\101' # inline # comment\n",
            "raw_escaped = R'foo\\'bar\\\\#baz' # after raw\n",
            "author_sort_copy_method = 'comma' # final\n",
        );
        fs::write(dir.path().join("tweaks.py"), tweaks_py).unwrap();
        assert!(!copy_authors_in(dir.path()));
        assert_eq!(
            read_tweak_string_in(dir.path(), "authors_split_regex").as_deref(),
            Some(r"(?i),?\s+(?:and|with|#)\s+")
        );
        assert_eq!(
            read_tweak_string_in(dir.path(), "escaped_str").as_deref(),
            Some("it's\ta\n\"test\"\\end!éA")
        );
        assert_eq!(
            read_tweak_string_in(dir.path(), "raw_escaped").as_deref(),
            Some(r"foo\'bar\\#baz")
        );
        assert_eq!(
            parse_py_string(
                r#""hello\
world""#
            )
            .as_deref(),
            Some("helloworld")
        );
        assert_eq!(parse_py_string(r"'\s+\d+'").as_deref(), Some(r"\s+\d+"));

        fs::write(
            dir.path().join("tweaks.json"),
            b"\xef\xbb\xbf{\"cover_trim_fuzz_value\": 12.5}",
        )
        .unwrap();
        assert_eq!(
            read_tweak_f32_in(dir.path(), "cover_trim_fuzz_value"),
            Some(12.5)
        );

        assert_eq!(
            parse_bool_setting(b"# prefer_author_sort = True\n", "prefer_author_sort"),
            None
        );
        assert_eq!(
            parse_bool_setting(
                b"prefer_author_sort = False\n# prefer_author_sort = True\n",
                "prefer_author_sort"
            ),
            Some(false)
        );
        assert_eq!(
            parse_bool_setting(
                b"other = \"prefer_author_sort = True\"\n",
                "prefer_author_sort"
            ),
            None
        );
        assert_eq!(
            parse_bool_setting(
                b"\xef\xbb\xbf  json:{\"prefer_author_sort\": true}",
                "prefer_author_sort"
            ),
            Some(true)
        );
        assert_eq!(
            parse_string_setting(b"# personal_doc = '*'\n", "personal_doc"),
            None
        );
        assert_eq!(
            parse_string_setting(
                b"{'personal_doc': 'it\\'s #1', 'other': 'x'} # comment",
                "personal_doc"
            ),
            Some(Some("it's #1".into()))
        );
        assert_eq!(
            parse_string_setting(b"personal_doc = \"end\\\\\" # comment\n", "personal_doc"),
            Some(Some("end\\".into()))
        );
        assert_eq!(
            parse_string_setting(b"personal_doc = None # cleared\n", "personal_doc"),
            Some(None)
        );
    }
}
