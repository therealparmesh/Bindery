//! Library-order sort values used by calibre's book and series database triggers.
use crate::preferences::{read_json, read_tweaks};
use regex::Regex;
use serde_json::Value;

pub(crate) fn articles(tweaks: &Value, global: &Value, language: Option<&str>) -> Option<Regex> {
    let override_lang = std::env::var("CALIBRE_OVERRIDE_LANG").ok();
    let locale = std::env::var("LC_ALL")
        .ok()
        .filter(|x| !x.is_empty())
        .or_else(|| std::env::var("LC_MESSAGES").ok())
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_default();
    let lang = language
        .or(tweaks["default_language_for_title_sort"].as_str())
        .or(override_lang.as_deref())
        .or(global["language"].as_str())
        .unwrap_or(&locale)
        .split('.')
        .next()
        .unwrap_or("");
    let lang = crate::languages::canonical(lang).unwrap_or("eng");
    static DEFAULTS: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("title_articles.json")).expect("title articles")
    });
    let patterns = tweaks["per_language_title_sort_articles"]
        .as_object()
        .unwrap_or_else(|| DEFAULTS.as_object().unwrap());
    let patterns = patterns
        .get(lang)
        .or_else(|| patterns.get("eng"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("|")
        })
        .unwrap_or_else(|| r"(a|an|the)\s+".into());
    if patterns.is_empty() {
        None
    } else {
        Some(
            Regex::new(&format!("(?i)^({patterns})"))
                .unwrap_or_else(|_| Regex::new(r"(?i)^(a|an|the)\s+").unwrap()),
        )
    }
}

fn unquote(value: &str) -> &str {
    let Some(first) = value.chars().next() else {
        return value;
    };
    let closes = match first {
        '"' => "\"",
        '\'' => "'",
        '“' | '„' => "”“",
        '”' => "”",
        '‚' | '’' | '‘' => "’‘",
        '‹' => "›",
        '›' => "‹",
        '《' => "》",
        '〈' => "〉",
        '»' | '«' => "«»",
        '「' => "」",
        '『' => "』",
        _ => return value,
    };
    let body = &value[first.len_utf8()..];
    match body.chars().next_back() {
        Some(last) if closes.contains(last) => &body[..body.len() - last.len_utf8()],
        _ => value,
    }
}

pub(crate) struct TitleOrder {
    strict: bool,
    articles: Option<Regex>,
}
impl TitleOrder {
    pub(crate) fn load() -> Self {
        Self::for_language(None)
    }
    pub(crate) fn for_language(language: Option<&str>) -> Self {
        let tweaks = Value::Object(read_tweaks());
        Self {
            strict: tweaks["title_series_sorting"] == "strictly_alphabetic",
            articles: articles(&tweaks, &read_json("global.py.json"), language),
        }
    }
    pub(crate) fn sort(&self, title: &str) -> String {
        let plain = title.trim();
        if self.strict {
            return plain.into();
        }
        let plain = unquote(plain);
        if let Some(prefix) = self
            .articles
            .as_ref()
            .and_then(|re| re.find(plain))
            .filter(|m| !m.is_empty())
        {
            let rest = unquote(plain[prefix.end()..].trim());
            return format!("{rest}, {}", prefix.as_str().trim());
        }
        plain.trim().into()
    }
}
