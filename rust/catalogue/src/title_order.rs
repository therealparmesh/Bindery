//! Library-order sort values used by calibre's book and series database triggers.
use crate::preferences::{read_json, read_tweaks};
use regex::Regex;
use serde_json::Value;

pub(crate) fn articles(tweaks: &Value, global: &Value, language: Option<&str>) -> Option<Regex> {
    fn non_empty(s: &str) -> Option<&str> {
        let trimmed = s.trim();
        let base = trimmed.split('.').next().unwrap_or("");
        (!trimmed.is_empty() && crate::languages::canonical(base) != Some("und")).then_some(trimmed)
    }
    let override_lang = std::env::var("CALIBRE_OVERRIDE_LANG").ok();
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|key| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_default();
    let lang = language
        .and_then(non_empty)
        .or_else(|| {
            tweaks["default_language_for_title_sort"]
                .as_str()
                .and_then(non_empty)
        })
        .or_else(|| override_lang.as_deref().and_then(non_empty))
        .or_else(|| global["language"].as_str().and_then(non_empty))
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

fn strip_quotes(value: &str) -> &str {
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
        _ => body,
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
        self.sort_with_strict(title, self.strict)
    }
    pub(crate) fn sort_with_order(&self, title: &str, order: Option<&str>) -> String {
        let strict = match order {
            Some(o) => o == "strictly_alphabetic",
            None => self.strict,
        };
        self.sort_with_strict(title, strict)
    }
    fn sort_with_strict(&self, title: &str, strict: bool) -> String {
        let plain = title.trim();
        if strict {
            return plain.into();
        }
        let mut current = strip_quotes(plain).to_owned();
        if let Some(prefix) = self
            .articles
            .as_ref()
            .and_then(|re| re.find(&current))
            .filter(|m| !m.is_empty())
        {
            let prep = prefix.as_str();
            let rest = &current[prep.len()..];
            if !rest.trim().is_empty() {
                let moved = format!("{rest}, {}", prep.trim());
                current = strip_quotes(&moved).to_owned();
            }
        }
        current.trim().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_language_falls_back_to_configured_language() {
        let tweaks = json!({"default_language_for_title_sort": "fra"});
        let empty_global = json!({});
        let re = articles(&tweaks, &empty_global, Some("   ")).unwrap();
        assert!(re.is_match("Le Comte"));
        assert!(!re.is_match("The Count"));

        let re_und = articles(&tweaks, &empty_global, Some("und")).unwrap();
        assert!(re_und.is_match("Le Comte"));
        assert!(!re_und.is_match("The Count"));

        let order = TitleOrder {
            strict: false,
            articles: Some(re_und),
        };
        assert_eq!(order.sort("L'"), "L'");
        assert_eq!(order.sort("L'Étranger"), "Étranger, L'");
        assert_eq!(order.sort("«Le» Livre"), "Le» Livre");

        let en_order = TitleOrder {
            strict: false,
            articles: articles(&json!({}), &empty_global, Some("eng")),
        };
        assert_eq!(en_order.sort("\"The\" Book"), "The\" Book");
        assert_eq!(en_order.sort("The \"Book\""), "Book\", The");
        assert_eq!(en_order.sort("\"The Book\""), "Book, The");
        assert_eq!(en_order.sort("The \"A\" Book"), "A\" Book, The");
        assert_eq!(en_order.sort("'A' Tale"), "A' Tale");
        assert_eq!(en_order.sort("The"), "The");
    }
}
