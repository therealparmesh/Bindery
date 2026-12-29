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
fn is_minor_word(lower: &str) -> bool {
    matches!(
        lower,
        "a" | "an"
            | "and"
            | "as"
            | "at"
            | "but"
            | "by"
            | "en"
            | "for"
            | "if"
            | "in"
            | "of"
            | "on"
            | "or"
            | "the"
            | "to"
            | "v"
            | "v."
            | "via"
            | "vs"
            | "vs."
    )
}
fn is_titlecase_opener(c: char) -> bool {
    matches!(c, '(' | '[' | '"' | '\u{201c}')
}
fn is_titlecase_delimiter(c: char) -> bool {
    matches!(c, ':' | '-' | '(' | '[' | '"' | '\u{201c}')
}
fn titlecase_segment(seg: &str, force_cap: bool) -> String {
    if seg.is_empty() {
        return String::new();
    }
    let lead_end = seg
        .char_indices()
        .find(|&(_, c)| !matches!(c, '(' | '[' | '{' | '"' | '\'' | '\u{201c}' | '\u{2018}'))
        .map_or(seg.len(), |(i, _)| i);
    let leading = &seg[..lead_end];
    let rest = &seg[lead_end..];
    if rest.is_empty() {
        return seg.to_owned();
    }
    let mut trail_start = rest.len();
    for (i, c) in rest.char_indices().rev() {
        if matches!(
            c,
            ',' | ';' | '?' | '!' | ')' | ']' | '}' | '"' | '\'' | '\u{201d}' | '\u{2019}'
        ) {
            trail_start = i;
        } else if c == '.' {
            let candidate = &rest[..trail_start];
            let lower = candidate.to_lowercase();
            if matches!(lower.as_str(), "v." | "vs.") {
                break;
            }
            trail_start = i;
        } else {
            break;
        }
    }
    let core = &rest[..trail_start];
    let trailing = &rest[trail_start..];
    if core.is_empty() {
        return seg.to_owned();
    }
    let cap = force_cap || leading.chars().any(is_titlecase_opener);
    let has_internal_upper = core.chars().skip(1).any(char::is_uppercase);
    let has_inline_period = core
        .as_bytes()
        .windows(3)
        .any(|w| w[0].is_ascii_alphabetic() && w[1] == b'.' && w[2].is_ascii_alphabetic());
    let core_out = if has_internal_upper || has_inline_period {
        core.to_owned()
    } else {
        let lower = core.to_lowercase();
        if !cap && is_minor_word(&lower) {
            lower
        } else {
            capitalize(core)
        }
    };
    format!("{leading}{core_out}{trailing}")
}
fn titlecase(s: &str) -> String {
    let words: Vec<&str> = s.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }
    let mut out = Vec::with_capacity(words.len());
    let mut after_delim = false;
    for (word_idx, word) in words.iter().enumerate() {
        let is_first_word = word_idx == 0;
        let is_last_word = word_idx + 1 == words.len();
        let mut pieces: Vec<&str> = Vec::new();
        let mut start = 0;
        for (i, c) in word.char_indices() {
            if matches!(c, ':' | '-') {
                if i > start {
                    pieces.push(&word[start..i]);
                }
                pieces.push(&word[i..i + c.len_utf8()]);
                start = i + c.len_utf8();
            }
        }
        if start < word.len() {
            pieces.push(&word[start..]);
        }
        let mut built = String::with_capacity(word.len());
        let mut seg_after_delim = after_delim;
        let last_non_delim = pieces.iter().rposition(|p| !matches!(*p, ":" | "-"));
        for (piece_idx, piece) in pieces.iter().enumerate() {
            if matches!(*piece, ":" | "-") {
                built.push_str(piece);
                seg_after_delim = true;
                continue;
            }
            let force_cap = seg_after_delim
                || (is_first_word && piece_idx == 0)
                || (is_last_word && Some(piece_idx) == last_non_delim);
            built.push_str(&titlecase_segment(piece, force_cap));
            seg_after_delim = false;
        }
        after_delim = word.chars().last().is_some_and(is_titlecase_delimiter);
        out.push(built);
    }
    out.join(" ")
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
    let mut output = if let Some(rules) = rules.as_array().filter(|r| !r.is_empty()) {
        const MAX_DEPTH: usize = 20;
        const MAX_ITER: usize = 1000;
        let compiled_patterns: Vec<Option<Regex>> = rules
            .iter()
            .map(|rule| {
                let kind = rule["match_type"].as_str().unwrap_or("");
                if matches!(kind, "matches" | "not_matches") {
                    let query = rule["query"].as_str().unwrap_or("");
                    Regex::new(&format!("(?i){query}")).ok()
                } else {
                    None
                }
            })
            .collect();
        let mut output = Vec::new();
        for initial in input {
            let mut queue = VecDeque::from([(initial, 0usize)]);
            let mut remaining = MAX_ITER;
            while remaining > 0
                && let Some((value, depth)) = queue.pop_front()
            {
                if depth >= MAX_DEPTH {
                    output.push(value);
                    continue;
                }
                remaining -= 1;
                let lower = value.to_lowercase();
                let mut matched = false;
                for (rule, pattern) in rules.iter().zip(&compiled_patterns) {
                    let get = |key: &str| rule[key].as_str().unwrap_or("");
                    let query = get("query");
                    let kind = get("match_type");
                    let matches = match kind {
                        "one_of" | "not_one_of" => {
                            let hit = separator.map_or_else(
                                || lower == query.trim().to_lowercase(),
                                |c| query.split(c).any(|s| s.trim().to_lowercase() == lower),
                            );
                            hit == (kind == "one_of")
                        }
                        "matches" | "not_matches" => pattern.as_ref().is_some_and(|p| {
                            p.find(&value)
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
                                && let Some(regex) = pattern.as_ref()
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
                                queue.push_front((v, depth + 1))
                            }
                        }
                        "capitalize" if authors => output.push(author_cap(&value)),
                        "capitalize" => output.push(capitalize(&value)),
                        "titlecase" => output.push(titlecase(&value)),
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
                                    queue.push_front((v.to_string(), depth + 1))
                                }
                            }
                        }
                        _ => matched = false,
                    }
                    break;
                }
                if !matched {
                    output.push(value);
                }
            }
            output.extend(queue.into_iter().map(|(v, _)| v));
        }
        output
    } else {
        input
    };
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

    #[test]
    fn titlecase_matches_calibre_minor_words_delimiters_and_acronyms() {
        assert_eq!(titlecase("the lord of the rings"), "The Lord of the Rings");
        assert_eq!(titlecase("Lord Of The Rings"), "Lord of the Rings");
        assert_eq!(titlecase("a tale of two cities"), "A Tale of Two Cities");
        assert_eq!(titlecase("what it is for"), "What It Is For");
        assert_eq!(titlecase("roe v. wade"), "Roe v. Wade");
        assert_eq!(titlecase("roe v. the state"), "Roe v. the State");
        assert_eq!(titlecase("alien vs. predator"), "Alien vs. Predator");
        assert_eq!(titlecase("travel via train"), "Travel via Train");
        assert_eq!(titlecase("passant en route"), "Passant en Route");
        assert_eq!(
            titlecase("guide to the galaxy: a primer"),
            "Guide to the Galaxy: A Primer"
        );
        assert_eq!(
            titlecase("part one - the beginning"),
            "Part One - The Beginning"
        );
        assert_eq!(titlecase("sci-fi"), "Sci-Fi");
        assert_eq!(titlecase("non-fiction"), "Non-Fiction");
        assert_eq!(
            titlecase("notes (the [a] \"of\" guide)"),
            "Notes (The [A] \"Of\" Guide)"
        );
        assert_eq!(
            titlecase("building an iPhone app at NASA for a PhD on eBay in the USA"),
            "Building an iPhone App at NASA for a PhD on eBay in the USA"
        );
        assert_eq!(titlecase("iPhone-based"), "iPhone-Based");
        assert_eq!(titlecase("don't stop"), "Don't Stop");
        assert_eq!(titlecase("2nd edition"), "2nd Edition");
        assert_eq!(
            titlecase("visit example.com today"),
            "Visit example.com Today"
        );

        let rules = json!([
            {
                "match_type": "matches",
                "query": ".*",
                "action": "titlecase"
            }
        ]);
        assert_eq!(
            map(
                vec!["history of the USA: a NASA primer".into()],
                &rules,
                Some(','),
                false
            ),
            vec!["History of the USA: A NASA Primer"]
        );
    }

    #[test]
    fn split_and_chained_rules_process_all_items_with_per_item_depth_and_outer_cap() {
        // 1. Splitting 25 tags + chained `upper` processes all 25 items cleanly (Calibre 9.21).
        let split_and_upper = json!([
            {
                "match_type": "has",
                "query": "/",
                "action": "split",
                "replace": "/"
            },
            {
                "match_type": "matches",
                "query": ".*",
                "action": "upper",
                "replace": ""
            }
        ]);
        let joined_25 = (0..25)
            .map(|i| format!("t{i}"))
            .collect::<Vec<_>>()
            .join("/");
        let expected_25: Vec<String> = (0..25).map(|i| format!("T{i}")).collect();
        assert_eq!(
            map(vec![joined_25], &split_and_upper, Some(','), false),
            expected_25
        );

        // 2. Replacement chain stops at per-item max_depth = 20.
        let chain_rules = Value::Array(
            (0..25)
                .map(|i| {
                    json!({
                        "match_type": "one_of",
                        "query": format!("a{i}"),
                        "action": "replace",
                        "replace": format!("a{}", i + 1)
                    })
                })
                .collect(),
        );
        assert_eq!(
            map(vec!["a0".into()], &chain_rules, Some(','), false),
            vec!["a20"]
        );

        // 3. Replacement cycle a <-> b terminates at depth 20 -> "a".
        let cycle_rules = json!([
            {
                "match_type": "one_of",
                "query": "a",
                "action": "replace",
                "replace": "b"
            },
            {
                "match_type": "one_of",
                "query": "b",
                "action": "replace",
                "replace": "a"
            }
        ]);
        assert_eq!(
            map(vec!["a".into()], &cycle_rules, Some(','), false),
            vec!["a"]
        );

        // 4. Outer maxiter = 1000 cap bounds total work and preserves remaining tail items.
        let joined_1005 = (0..1005)
            .map(|i| format!("x{i}"))
            .collect::<Vec<_>>()
            .join("/");
        let out = map(vec![joined_1005], &split_and_upper, Some(','), false);
        assert_eq!(out.len(), 1005);
        assert_eq!(out[0], "X0");
        assert_eq!(out[998], "X998");
        assert_eq!(out[999], "x999");
        assert_eq!(out[1004], "x1004");
    }

    #[test]
    fn split_without_delimiter_and_unknown_action_keep_value() {
        let split_empty = json!([
            {
                "match_type": "matches",
                "query": ".*",
                "action": "split",
                "replace": ""
            }
        ]);
        assert_eq!(
            map(vec!["SciFi".into()], &split_empty, Some(','), false),
            vec!["SciFi"]
        );

        let split_omitted = json!([
            {
                "match_type": "matches",
                "query": ".*",
                "action": "split"
            }
        ]);
        assert_eq!(
            map(vec!["SciFi".into()], &split_omitted, Some(','), false),
            vec!["SciFi"]
        );

        let unknown_action = json!([
            {
                "match_type": "matches",
                "query": ".*",
                "action": "unknown_action"
            }
        ]);
        assert_eq!(
            map(vec!["SciFi".into()], &unknown_action, Some(','), false),
            vec!["SciFi"]
        );

        let followed_by_remove = json!([
            {
                "match_type": "one_of",
                "query": "SciFi",
                "action": "split",
                "replace": ""
            },
            {
                "match_type": "one_of",
                "query": "Fantasy",
                "action": "unknown_action"
            },
            {
                "match_type": "matches",
                "query": ".*",
                "action": "remove"
            }
        ]);
        assert_eq!(
            map(
                vec!["SciFi".into(), "Fantasy".into(), "Other".into()],
                &followed_by_remove,
                Some(','),
                false
            ),
            vec!["SciFi", "Fantasy"]
        );

        // Deduplicates tags case-insensitively even when tag_map_rules is empty.
        assert_eq!(
            map(
                vec!["SciFi".into(), "scifi".into(), "".into(), "Fantasy".into()],
                &json!([]),
                Some(','),
                false
            ),
            vec!["SciFi", "Fantasy"]
        );

        // Inline case-sensitive regex flags (?-i:...) match against original case, not lowercased text.
        let case_sensitive = json!([
            {
                "match_type": "matches",
                "query": "(?-i:NASA)",
                "action": "replace",
                "replace": "Space Agency"
            }
        ]);
        assert_eq!(
            map(
                vec!["NASA".into(), "nasa".into()],
                &case_sensitive,
                Some(','),
                false
            ),
            vec!["Space Agency", "nasa"]
        );

        // Verbose (?x) regex ending in a # comment without trailing newline must still compile.
        let verbose_comment = json!([
            {
                "match_type": "matches",
                "query": "(?x)sci-fi # match genre",
                "action": "replace",
                "replace": "Science Fiction"
            }
        ]);
        assert_eq!(
            map(vec!["Sci-Fi".into()], &verbose_comment, Some(','), false),
            vec!["Science Fiction"]
        );
    }
}
