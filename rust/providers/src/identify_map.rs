//! Saved preferences applied after edition grouping.
use crate::BookMetadata;
use ego_tree::NodeRef;
use fancy_regex::Regex;
use scraper::{Html, Node};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::sync::LazyLock;

static BACKREFERENCE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\\(?:\\|g<([^>]+)>|([0-9]+))").unwrap());

fn markdown(node: NodeRef<'_, Node>) -> String {
    if let Some(t) = node.value().as_text() {
        return t.to_string();
    }
    let content = node.children().map(markdown).collect::<String>();
    let Some(e) = node.value().as_element() else {
        return content;
    };
    match e.name() {
        "script" | "style" => String::new(),
        "em" | "i" => format!("*{content}*"),
        "b" | "strong" => format!("**{content}**"),
        "br" => "\n".into(),
        "p" | "div" => format!("{content}\n"),
        "a" if e.attr("href").is_some_and(|s| !s.starts_with('#')) => {
            format!("[{content}]({})", e.attr("href").unwrap_or_default())
        }
        "img" => format!(
            "![{}]({})",
            e.attr("alt")
                .filter(|s| !s.is_empty())
                .unwrap_or("Unnamed image"),
            e.attr("src").unwrap_or_default()
        ),
        _ => content,
    }
}

pub(crate) fn plain_comments(s: &str) -> String {
    let doc = Html::parse_fragment(s);
    let body = markdown(doc.tree.root());
    let lines: Vec<_> = body
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
}
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase())
        .unwrap_or_default()
}
fn author_cap(s: &str) -> String {
    s.split_whitespace()
        .map(|word| {
            let lower = word.to_lowercase();
            if matches!(lower.as_str(), "von" | "de" | "el" | "van" | "le") {
                return lower;
            }
            if word.ends_with('.')
                && word.matches('.').count() > 1
                && word
                    .trim_end_matches('.')
                    .split('.')
                    .all(|p| p.chars().count() == 1)
            {
                return word
                    .trim_end_matches('.')
                    .split('.')
                    .map(|p| capitalize(p) + ".")
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            let mut out = capitalize(word).chars().collect::<Vec<_>>();
            let original: Vec<_> = word.chars().collect();
            for prefix in ["mc", "mac"] {
                if lower.starts_with(prefix)
                    && original
                        .get(prefix.len())
                        .is_some_and(|c| c.is_uppercase() || lower == word)
                {
                    let i = prefix.len();
                    out[i] = out[i].to_uppercase().next().unwrap_or(out[i]);
                    break;
                }
            }
            for c in ['-', '\''] {
                if let Some(i) = out.iter().position(|x| *x == c)
                    && i + 2 < out.len()
                {
                    out[i + 1] = out[i + 1].to_uppercase().next().unwrap_or(out[i + 1]);
                }
            }
            out.into_iter().collect()
        })
        .collect::<Vec<_>>()
        .join(" ")
}
fn swap(s: &str) -> String {
    if s.contains(',') {
        return s.into();
    }
    let words: Vec<_> = s.split_whitespace().collect();
    if words.len() < 2 {
        return s.into();
    }
    format!(
        "{}, {}",
        words[words.len() - 1],
        words[..words.len() - 1].join(" ")
    )
}
fn map(input: Vec<String>, rules: &Value, separator: Option<char>, authors: bool) -> Vec<String> {
    let Some(rules) = rules.as_array().filter(|r| !r.is_empty()) else {
        return input;
    };
    let mut output = Vec::new();
    for initial in input {
        let mut queue = VecDeque::from([initial]);
        for _ in 0..20 {
            let Some(value) = queue.pop_front() else {
                break;
            };
            let lower = value.to_lowercase();
            let mut matched = false;
            for rule in rules {
                let get = |key: &str| rule[key].as_str().unwrap_or("");
                let query = get("query");
                let kind = get("match_type");
                let pattern = if matches!(kind, "matches" | "not_matches") {
                    Regex::new(&format!("(?i:{query})")).ok()
                } else {
                    None
                };
                let matches = match kind {
                    "one_of" | "not_one_of" => {
                        let hit = separator.map_or_else(
                            || lower == query.trim().to_lowercase(),
                            |c| query.split(c).any(|s| s.trim().to_lowercase() == lower),
                        );
                        hit == (kind == "one_of")
                    }
                    "matches" | "not_matches" => pattern.as_ref().is_some_and(|p| {
                        p.find(&lower)
                            .ok()
                            .flatten()
                            .is_some_and(|m| m.start() == 0)
                            == (kind == "matches")
                    }),
                    "has" => lower.contains(&query.to_lowercase()),
                    _ => false,
                };
                if !matches {
                    continue;
                }
                matched = true;
                match get("action") {
                    "replace" => {
                        let raw = get("replace");
                        let replacement = if kind == "matches"
                            && let Some(regex) = pattern
                        {
                            // Escape literal '$' before translating Python \1 / \g<name> backreferences.
                            let escaped = raw.replace('$', "$$");
                            let replacement =
                                BACKREFERENCE.replace_all(&escaped, |cap: &regex::Captures| {
                                    if let Some(group) = cap.get(1).or(cap.get(2)) {
                                        format!("${{{}}}", group.as_str())
                                    } else {
                                        "\\".to_owned()
                                    }
                                });
                            regex.replace_all(&value, replacement.as_ref()).into_owned()
                        } else {
                            raw.to_owned()
                        };
                        let pieces: Vec<_> = separator.map_or_else(
                            || vec![replacement.as_str()],
                            |c| replacement.split(c).map(str::trim).collect(),
                        );
                        let mut inserted = false;
                        let mut others = vec![];
                        for s in pieces {
                            if s.to_lowercase() == lower {
                                if !inserted {
                                    output.push(s.to_string());
                                    inserted = true
                                }
                            } else {
                                others.push(s.to_string())
                            }
                        }
                        for v in others.into_iter().rev() {
                            queue.push_front(v)
                        }
                    }
                    "capitalize" if authors => output.push(author_cap(&value)),
                    "capitalize" => output.push(capitalize(&value)),
                    "titlecase" => output.push(
                        value
                            .split_whitespace()
                            .map(capitalize)
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                    "lower" => output.push(lower),
                    "upper" => output.push(value.to_uppercase()),
                    "keep" => output.push(value.clone()),
                    "remove" => {}
                    "split" if !get("replace").is_empty() => {
                        let pieces: Vec<_> = value
                            .split(get("replace"))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .collect();
                        if pieces.first().copied() == Some(value.as_str()) {
                            output.push(value.clone())
                        } else {
                            for v in pieces.into_iter().rev() {
                                queue.push_front(v.to_string())
                            }
                        }
                    }
                    _ => {}
                }
                break;
            }
            if !matched {
                output.push(value);
            }
        }
        output.extend(queue);
    }
    let mut seen = HashSet::new();
    output.retain(|s| !s.is_empty() && seen.insert(s.to_lowercase()));
    output
}
pub(crate) fn finish(book: &mut BookMetadata, prefs: &Value) {
    if let Some(tags) = book.values.get_mut("tags") {
        let mut values = map(
            tags.split(", ").map(str::to_string).collect(),
            &prefs["tag_map_rules"],
            Some(','),
            false,
        );
        let n = prefs["max_tags"].as_i64().unwrap_or(20);
        values.truncate(if n >= 0 {
            usize::try_from(n).unwrap_or(usize::MAX)
        } else {
            values
                .len()
                .saturating_sub(usize::try_from(n.unsigned_abs()).unwrap_or(usize::MAX))
        });
        *tags = values.join(", ");
    }
    for (key, rules) in [
        ("publisher", "publisher_map_rules"),
        ("series", "series_map_rules"),
    ] {
        if let Some(value) = book.values.get_mut(key) {
            *value = map(vec![value.clone()], &prefs[rules], None, false)
                .into_iter()
                .next()
                .unwrap_or_default();
        }
    }
    if let Some(authors) = book.values.get_mut("authors") {
        let values = crate::metadata::split_authors_escaped(authors)
            .into_iter()
            .map(|s| {
                if prefs["swap_author_names"] == true {
                    swap(&s)
                } else {
                    s
                }
            })
            .collect();
        *authors =
            crate::metadata::join_authors(map(values, &prefs["author_map_rules"], Some('&'), true));
    }
    book.values.retain(|_, v| !v.is_empty());
    if !book.values.contains_key("series") {
        book.values.remove("series_index");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn not_matches_replace_replaces_entire_value_literally() {
        let rules = json!([
            {
                "match_type": "not_matches",
                "query": "^sci-fi",
                "action": "replace",
                "replace": "General Fiction"
            }
        ]);
        assert_eq!(
            map(vec!["Mystery".into()], &rules, Some(','), false),
            vec!["General Fiction"]
        );
        assert_eq!(
            map(vec!["Sci-Fi Space".into()], &rules, Some(','), false),
            vec!["Sci-Fi Space"]
        );
        // Even if the pattern appears mid-string (so start() != 0 and not_matches fires),
        // the entire value must be replaced rather than running regex.replace_all.
        assert_eq!(
            map(vec!["Classic Sci-Fi".into()], &rules, Some(','), false),
            vec!["General Fiction"]
        );
    }

    #[test]
    fn matches_replace_preserves_literal_dollars_and_expands_python_backreferences() {
        let rules = json!([
            {
                "match_type": "matches",
                "query": "^(?P<kind>[a-z]+)-([0-9]+)$",
                "action": "replace",
                "replace": "$100 \\g<kind> $tag #\\2 $$ \\\\2"
            }
        ]);
        assert_eq!(
            map(vec!["book-42".into()], &rules, None, false),
            vec!["$100 book $tag #42 $$ \\2"]
        );
    }
}
