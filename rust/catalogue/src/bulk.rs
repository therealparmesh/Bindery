//! Bulk metadata editing matching stock calibre's MetadataBulkDialog operations.
mod ops;
use crate::{Result, edit, metadata, metadata_with_definitions};
pub use ops::*;
use regex::{Captures, Regex, RegexBuilder};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleCase {
    Title,
    Sentence,
    Upper,
    Lower,
    SwapCase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverAction {
    Remove,
    Generate,
    FromEbook,
    Trim,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplaceMode {
    #[default]
    Replace,
    Prepend,
    Append,
}

/// Match condition for Calibre-compatible bulk category Transform rules (`tag_mapper` / `author_mapper`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformMatch {
    OneOf,
    NotOneOf,
    Matches,
    NotMatches,
    Has,
    NotHas,
}

/// Action for Calibre-compatible bulk category Transform rules (`tag_mapper` / `author_mapper`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformAction {
    Remove,
    Keep,
    Replace,
    Split,
    Lower,
    Upper,
    Capitalize,
    TitleCase,
}

/// Single category transformation rule matching Calibre 9.21 Bulk Edit Transform tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransformRule {
    pub action: TransformAction,
    pub match_type: TransformMatch,
    pub query: String,
    pub replace: String,
}

/// Merge Book Records mode matching all 3 Calibre 9.21 merge actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeMode {
    DeleteOthers,
    KeepOthers,
    OnlyFormatsDeleteOthers,
}

/// Full Calibre 9.21 Search & Replace step specification supporting chained execution,
/// `{template}` sources, case-change functions, identifier sub-keys, and split results.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchReplaceStep {
    pub field: String,
    pub destination: Option<String>,
    pub mode: ReplaceMode,
    pub search: String,
    pub replace: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub template: Option<String>,
    pub replace_func: Option<TitleCase>,
    pub src_ident: Option<String>,
    pub dst_ident: Option<String>,
    pub split_result: bool,
}

/// Named preset persisted in Calibre's `search_replace_queries.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedSearchReplace {
    pub name: String,
    pub step: SearchReplaceStep,
}

#[derive(Debug, Clone, Default)]
pub struct BulkEdit {
    pub authors: Option<String>,
    pub author_sort: Option<String>,
    pub auto_author_sort: bool,
    pub auto_title_sort: bool,
    pub publisher: Option<String>,
    pub clear_publisher: bool,
    pub series: Option<String>,
    pub clear_series: bool,
    pub auto_number_series: bool,
    pub series_start: Option<f64>,
    pub series_step: Option<f64>,
    pub rating: Option<String>,
    pub languages: Option<String>,
    pub clear_languages: bool,
    pub pubdate: Option<String>,
    pub clear_pubdate: bool,
    pub timestamp: Option<String>,
    pub clear_timestamp: bool,
    pub comments: Option<String>,
    pub clear_comments: bool,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
    pub clear_tags: bool,
    pub swap_title_author: bool,
    pub title_case: Option<TitleCase>,
    pub cover: Option<CoverAction>,
    pub custom: BTreeMap<String, String>,
    pub transform_tags: Vec<TransformRule>,
    pub transform_authors: Vec<TransformRule>,
    pub transform_publisher: Vec<TransformRule>,
    pub transform_series: Vec<TransformRule>,
    pub search_replace_steps: Vec<SearchReplaceStep>,
}

#[derive(Debug, Clone, Default)]
pub struct BulkReport {
    pub updated: usize,
    pub errors: Vec<String>,
}

fn is_minor_title_word(lower: &str) -> bool {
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
            | "nor"
            | "of"
            | "on"
            | "or"
            | "per"
            | "the"
            | "to"
            | "v"
            | "v."
            | "via"
            | "vs"
            | "vs."
    )
}

fn capitalize_after_leading_punct(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut capitalized = false;
    for ch in word.chars() {
        if !capitalized && ch.is_alphanumeric() {
            for up in ch.to_uppercase() {
                out.push(up);
            }
            capitalized = true;
        } else {
            for lo in ch.to_lowercase() {
                out.push(lo);
            }
        }
    }
    out
}

fn has_preserved_case(part: &str, input_is_all_caps: bool) -> bool {
    if input_is_all_caps {
        return false;
    }
    // Keep acronyms and internal caps, including titles such as 1Q84.
    part.chars()
        .filter(|c| c.is_alphanumeric())
        .skip(1)
        .any(char::is_uppercase)
}

fn has_inline_period(part: &str) -> bool {
    let chars: Vec<char> = part.chars().collect();
    chars
        .windows(3)
        .any(|w| w[0].is_alphabetic() && w[1] == '.' && w[2].is_alphabetic())
}

fn is_dotted_initials(part: &str) -> bool {
    let core = part.trim_matches(|c: char| !c.is_alphanumeric() && c != '.');
    let trimmed = core.trim_end_matches('.');
    let mut count = 0usize;
    for seg in trimmed.split('.') {
        let mut chars = seg.chars();
        if !matches!((chars.next(), chars.next()), (Some(c), None) if c.is_alphabetic()) {
            return false;
        }
        count += 1;
    }
    count >= 2 && !matches!(core.to_ascii_lowercase().as_str(), "e.g." | "i.e.")
}

fn titlecase_segment(part: &str, force_cap: bool, input_is_all_caps: bool) -> String {
    if part.is_empty() {
        return String::new();
    }
    if has_preserved_case(part, input_is_all_caps) {
        return part.to_owned();
    }
    if has_inline_period(part) {
        return if input_is_all_caps && !is_dotted_initials(part) {
            part.to_lowercase()
        } else {
            part.to_owned()
        };
    }
    let has_leading_open = part.chars().next().is_some_and(|c| {
        matches!(
            c,
            '(' | '[' | '{' | '"' | '\'' | '“' | '‘' | '«' | '¡' | '¿'
        )
    });
    let core = part
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .trim_end_matches(|c: char| !c.is_alphanumeric() && c != '.');
    let lower_core = core.to_lowercase();
    let lower_no_dot = lower_core.trim_end_matches('.');
    if !force_cap
        && !has_leading_open
        && (is_minor_title_word(&lower_core) || is_minor_title_word(lower_no_dot))
    {
        part.to_lowercase()
    } else {
        capitalize_after_leading_punct(part)
    }
}

fn calibre_titlecase(input: &str) -> String {
    let has_alpha = input.chars().any(char::is_alphabetic);
    let input_is_all_caps = has_alpha && !input.chars().any(char::is_lowercase);
    let words: Vec<&str> = input.split_whitespace().collect();
    let last_idx = words.len().saturating_sub(1);
    let mut after_major_punct = false;
    words
        .into_iter()
        .enumerate()
        .map(|(i, raw_word)| {
            let force_word = i == 0 || i == last_idx || after_major_punct;
            let trimmed_end = raw_word.trim_end_matches(['"', '\'', ')', ']', '}', '”', '’', '»']);
            let next_major = trimmed_end
                .chars()
                .next_back()
                .is_some_and(|c| matches!(c, ':' | '.' | ';' | '?' | '!'));
            let result = if raw_word.contains('-') && raw_word.len() > 1 {
                raw_word
                    .split('-')
                    .map(|p| titlecase_segment(p, true, input_is_all_caps))
                    .collect::<Vec<_>>()
                    .join("-")
            } else {
                titlecase_segment(raw_word, force_word, input_is_all_caps)
            };
            after_major_punct = next_major;
            result
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn format_title_case(input: &str, mode: TitleCase) -> String {
    match mode {
        TitleCase::Upper => input.to_uppercase(),
        TitleCase::Lower => input.to_lowercase(),
        TitleCase::Sentence => {
            let lower = input.to_lowercase();
            let mut chars = lower.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
        TitleCase::Title => calibre_titlecase(input),
        TitleCase::SwapCase => {
            let mut out = String::with_capacity(input.len());
            for ch in input.chars() {
                if ch.is_uppercase() {
                    for lo in ch.to_lowercase() {
                        out.push(lo);
                    }
                } else if ch.is_lowercase() {
                    for up in ch.to_uppercase() {
                        out.push(up);
                    }
                } else {
                    out.push(ch);
                }
            }
            out
        }
    }
}

fn capitalize_author_name(input: &str) -> String {
    input
        .split_whitespace()
        .map(capitalize_after_leading_punct)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Target category kind for [`apply_transform_rules`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformTarget {
    /// Comma-separated multi-value category (e.g. `tags`).
    Tags,
    /// Ampersand-separated author names (`authors`).
    Authors,
    /// Single-value category (e.g. `publisher`, `series`): never splits `Replace` values
    /// or `OneOf`/`NotOneOf` match queries on `,`.
    Single,
}

/// Apply Calibre-compatible category Transform rules (`tag_mapper` / `author_mapper`) to a list
/// of category values, preserving case-insensitive deduplication order.
pub fn apply_transform_rules(
    items: &[String],
    rules: &[TransformRule],
    target: TransformTarget,
) -> Result<Vec<String>> {
    if rules.is_empty() {
        return Ok(items.to_vec());
    }
    struct CompiledRule<'a> {
        rule: &'a TransformRule,
        match_regex: Option<Regex>,
        replace_regex: Option<Regex>,
        terms: Vec<String>,
    }
    let mut compiled = Vec::with_capacity(rules.len());
    for rule in rules {
        let (match_regex, replace_regex) = if matches!(
            rule.match_type,
            TransformMatch::Matches | TransformMatch::NotMatches
        ) {
            let replace_re = RegexBuilder::new(&rule.query)
                .case_insensitive(true)
                .build()
                .map_err(|e| format!("Invalid transform rule regex '{}': {e}", rule.query))?;
            let match_re = RegexBuilder::new(&format!("^(?:{})", rule.query))
                .case_insensitive(true)
                .build()
                .map_err(|e| format!("Invalid transform rule regex '{}': {e}", rule.query))?;
            (Some(match_re), Some(replace_re))
        } else {
            (None, None)
        };
        let terms: Vec<String> = if matches!(
            rule.match_type,
            TransformMatch::OneOf | TransformMatch::NotOneOf
        ) {
            match target {
                TransformTarget::Tags => rule
                    .query
                    .split(',')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect(),
                TransformTarget::Authors => rule
                    .query
                    .split('&')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect(),
                TransformTarget::Single => {
                    let t = rule.query.trim().to_lowercase();
                    if t.is_empty() { Vec::new() } else { vec![t] }
                }
            }
        } else {
            Vec::new()
        };
        compiled.push(CompiledRule {
            rule,
            match_regex,
            replace_regex,
            terms,
        });
    }

    fn matches_rule(val: &str, cr: &CompiledRule<'_>) -> bool {
        let low = val.trim().to_lowercase();
        match cr.rule.match_type {
            TransformMatch::OneOf => cr.terms.iter().any(|t| t == &low),
            TransformMatch::NotOneOf => !cr.terms.iter().any(|t| t == &low),
            TransformMatch::Matches => cr.match_regex.as_ref().is_some_and(|re| re.is_match(val)),
            TransformMatch::NotMatches => {
                cr.match_regex.as_ref().is_none_or(|re| !re.is_match(val))
            }
            TransformMatch::Has => {
                let needle = cr.rule.query.to_lowercase();
                !needle.is_empty() && low.contains(&needle)
            }
            TransformMatch::NotHas => {
                let needle = cr.rule.query.to_lowercase();
                needle.is_empty() || !low.contains(&needle)
            }
        }
    }

    const MAX_TRANSFORM_DEPTH: usize = 20;
    const MAX_TRANSFORM_ITERS: usize = 1000;

    fn apply_rules_to_item(
        val: String,
        compiled: &[CompiledRule<'_>],
        target: TransformTarget,
        depth: usize,
        remaining_iters: &mut usize,
        out: &mut Vec<String>,
    ) {
        if depth >= MAX_TRANSFORM_DEPTH || *remaining_iters == 0 {
            out.push(val);
            return;
        }
        *remaining_iters -= 1;
        for cr in compiled {
            if !matches_rule(&val, cr) {
                continue;
            }
            match cr.rule.action {
                TransformAction::Remove => return,
                TransformAction::Keep => {
                    out.push(val);
                    return;
                }
                TransformAction::Lower => {
                    out.push(val.to_lowercase());
                    return;
                }
                TransformAction::Upper => {
                    out.push(val.to_uppercase());
                    return;
                }
                TransformAction::Capitalize => {
                    let next = if target == TransformTarget::Authors {
                        capitalize_author_name(&val)
                    } else {
                        format_title_case(&val, TitleCase::Sentence)
                    };
                    out.push(next);
                    return;
                }
                TransformAction::TitleCase => {
                    out.push(format_title_case(&val, TitleCase::Title));
                    return;
                }
                TransformAction::Split => {
                    if cr.rule.replace.is_empty() {
                        continue;
                    }
                    let parts: Vec<String> = val
                        .split(&cr.rule.replace)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                    if parts.len() == 1 && parts[0] == val {
                        out.push(val);
                        return;
                    }
                    for part in parts {
                        apply_rules_to_item(
                            part,
                            compiled,
                            target,
                            depth + 1,
                            remaining_iters,
                            out,
                        );
                    }
                    return;
                }
                TransformAction::Replace => {
                    let replaced = if cr.rule.match_type == TransformMatch::Matches
                        && let Some(ref re) = cr.replace_regex
                    {
                        let repl = translate_sr_replacement(&cr.rule.replace);
                        re.replace_all(&val, repl.as_str()).into_owned()
                    } else {
                        cr.rule.replace.clone()
                    };
                    let val_lower = val.to_lowercase();
                    if replaced.trim().to_lowercase() == val_lower {
                        out.push(replaced.trim().to_owned());
                        return;
                    }
                    let parts: Vec<String> = match target {
                        TransformTarget::Authors => bindery_formats::split_authors(&replaced)
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect(),
                        TransformTarget::Tags => replaced
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect(),
                        TransformTarget::Single => {
                            let trimmed = replaced.trim();
                            if trimmed.is_empty() {
                                Vec::new()
                            } else {
                                vec![trimmed.to_owned()]
                            }
                        }
                    };
                    for part in parts {
                        if part.to_lowercase() == val_lower {
                            out.push(part);
                        } else {
                            apply_rules_to_item(
                                part,
                                compiled,
                                target,
                                depth + 1,
                                remaining_iters,
                                out,
                            );
                        }
                    }
                    return;
                }
            }
        }
        out.push(val);
    }

    let mut raw_out = Vec::with_capacity(items.len());
    for item in items {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut remaining_iters = MAX_TRANSFORM_ITERS;
        apply_rules_to_item(
            trimmed.to_owned(),
            &compiled,
            target,
            0,
            &mut remaining_iters,
            &mut raw_out,
        );
    }

    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(raw_out.len());
    for val in raw_out {
        let trimmed = val.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_lowercase()) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

const TEMPLATE_SEARCH_FIELD: &str = "{template}";

/// Validate a Search & Replace step (template syntax, identifier sub-keys,
/// required search pattern, and regex compilation) identically to execution.
pub fn validate_sr_step(step: &SearchReplaceStep) -> Result<()> {
    compile_sr_step(step).map(|_| ())
}

fn compile_sr_step(step: &SearchReplaceStep) -> Result<Option<Regex>> {
    if step.field == TEMPLATE_SEARCH_FIELD {
        let tmpl = step
            .template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("Enter a template when searching {template}.")?;
        crate::template::validate(tmpl)?;
        let dest = sr_step_target_field(step);
        if dest.is_empty() || dest == TEMPLATE_SEARCH_FIELD {
            return Err("Choose a destination field when searching {template}.".into());
        }
    }
    let dest = sr_step_target_field(step);
    if dest == "identifiers" {
        let dst_ident = step
            .dst_ident
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if step.field == "identifiers" && dst_ident == Some("*") {
            return Err(
                "Destination identifier type cannot be '*' when searching identifiers.".into(),
            );
        }
        let src_ident_set = step.field == "identifiers"
            && step
                .src_ident
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty() && s != "*");
        if src_ident_set && dst_ident.is_none() {
            return Err("Enter a destination identifier type.".into());
        }
    }
    if step.search.is_empty() {
        if !step.regex && step.replace_func.is_some() {
            return Ok(None);
        }
        return Err("Enter a search pattern.".into());
    }
    let pattern = if step.regex {
        step.search.clone()
    } else {
        regex::escape(&step.search)
    };
    let re = RegexBuilder::new(&pattern)
        .case_insensitive(!step.case_sensitive)
        .build()
        .map_err(|e| format!("Invalid search pattern: {e}"))?;
    Ok(Some(re))
}

fn read_field_text(meta: &serde_json::Value, field: &str) -> String {
    let val = meta
        .get(field)
        .or_else(|| {
            meta.get("user_metadata")
                .and_then(|u| u.get(field))
                .and_then(|c| c.get("#value#"))
        })
        .unwrap_or(&serde_json::Value::Null);
    let val = if val.get("__class__").is_some() {
        val.get("__value__").unwrap_or(val)
    } else {
        val
    };
    match val {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => {
            let is_names = meta
                .get("user_metadata")
                .and_then(|u| u.get(field))
                .is_some_and(|c| c["display"]["is_names"] == true);
            let escape_amp = field == "authors" || is_names;
            let vals = items.iter().filter_map(serde_json::Value::as_str);
            if escape_amp {
                bindery_formats::join_authors(vals)
            } else {
                vals.collect::<Vec<_>>().join(", ")
            }
        }
        serde_json::Value::Object(map) if field == "identifiers" => map
            .iter()
            .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
            .collect::<Vec<_>>()
            .join(", "),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn field_list_separator<'a>(meta: &'a serde_json::Value, field: &str) -> Option<&'a str> {
    match field {
        "tags" | "languages" | "identifiers" => Some(", "),
        "authors" => Some(" & "),
        _ => {
            let custom = meta.get("user_metadata").and_then(|u| u.get(field))?;
            if let Some(sep) = custom
                .get("is_multiple")
                .and_then(|m| m.get("list_to_ui"))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Some(sep);
            }
            if meta.get(field).is_some_and(serde_json::Value::is_array)
                || custom
                    .get("#value#")
                    .is_some_and(serde_json::Value::is_array)
            {
                return Some(if custom["display"]["is_names"] == true {
                    " & "
                } else {
                    ", "
                });
            }
            None
        }
    }
}

fn combine_sr_target(
    existing: &str,
    produced: &str,
    mode: ReplaceMode,
    sep: Option<&str>,
) -> String {
    let sep = sep.unwrap_or("");
    match mode {
        ReplaceMode::Replace => produced.to_owned(),
        ReplaceMode::Prepend => {
            if existing.is_empty() {
                produced.to_owned()
            } else if produced.is_empty() {
                existing.to_owned()
            } else {
                format!("{produced}{sep}{existing}")
            }
        }
        ReplaceMode::Append => {
            if existing.is_empty() {
                produced.to_owned()
            } else if produced.is_empty() {
                existing.to_owned()
            } else {
                format!("{existing}{sep}{produced}")
            }
        }
    }
}

fn sr_step_target_field(step: &SearchReplaceStep) -> &str {
    step.destination
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&step.field)
}

/// Translate Python-style `\1` / `\g<name>` backreferences to Rust regex `$`
/// syntax while escaping literal `$` (`$` -> `$$`) so dollar amounts like `$5`
/// or `$USD` are preserved literally.
fn translate_sr_replacement(replacement: &str) -> String {
    let chars: Vec<char> = replacement.chars().collect();
    let mut out = String::with_capacity(replacement.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' {
            out.push_str("$$");
            i += 1;
        } else if chars[i] == '\\' && i + 1 < chars.len() {
            match chars[i + 1] {
                '\\' => {
                    out.push('\\');
                    i += 2;
                }
                'n' => {
                    out.push('\n');
                    i += 2;
                }
                'r' => {
                    out.push('\r');
                    i += 2;
                }
                't' => {
                    out.push('\t');
                    i += 2;
                }
                'g' if i + 2 < chars.len() && chars[i + 2] == '<' => {
                    if let Some(close) = chars[i + 3..].iter().position(|&c| c == '>') {
                        let name: String = chars[i + 3..i + 3 + close].iter().collect();
                        if !name.is_empty()
                            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        {
                            out.push_str("${");
                            out.push_str(&name);
                            out.push('}');
                            i += 4 + close;
                            continue;
                        }
                    }
                    out.push('\\');
                    i += 1;
                }
                c if c.is_ascii_digit() => {
                    let mut j = i + 1;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                    let digits: String = chars[i + 1..j].iter().collect();
                    out.push_str("${");
                    out.push_str(&digits);
                    out.push('}');
                    i = j;
                }
                _ => {
                    out.push('\\');
                    i += 1;
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn apply_sr_step_value(re: Option<&Regex>, current: &str, step: &SearchReplaceStep) -> String {
    if step.regex {
        let Some(re) = re else {
            return current.to_owned();
        };
        let rep = translate_sr_replacement(&step.replace);
        if let Some(func) = step.replace_func {
            re.replace_all(current, |caps: &Captures<'_>| {
                let mut expanded = String::new();
                caps.expand(&rep, &mut expanded);
                format_title_case(&expanded, func)
            })
            .into_owned()
        } else {
            re.replace_all(current, rep.as_str()).into_owned()
        }
    } else {
        let replaced = if let Some(re) = re {
            re.replace_all(current, regex::NoExpand(step.replace.as_str()))
                .into_owned()
        } else {
            current.to_owned()
        };
        if let Some(func) = step.replace_func {
            format_title_case(&replaced, func)
        } else {
            replaced
        }
    }
}

fn parse_identifiers_map(
    meta: &Value,
    fields: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(raw) = fields.get("identifiers") {
        for (k, v) in bindery_formats::split_identifier_pairs(raw)
            .into_iter()
            .flatten()
        {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if !key.is_empty() && !val.is_empty() {
                map.insert(key, val.to_owned());
            }
        }
        return map;
    }
    if let Some(obj) = meta.get("identifiers").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(val) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                map.insert(k.to_ascii_lowercase(), val.to_owned());
            }
        }
    }
    map
}

fn format_identifiers_map(map: &BTreeMap<String, String>) -> String {
    map.iter()
        .map(|(k, v)| format!("{k}:{v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn metadata_with_pending_fields(meta: &Value, fields: &BTreeMap<String, String>) -> Value {
    if fields.is_empty() {
        return meta.clone();
    }
    let mut updated = meta.clone();
    for (k, v) in fields {
        match k.as_str() {
            "authors" => {
                let mut authors = bindery_formats::split_authors(v);
                if authors.is_empty() {
                    authors.push("Unknown".into());
                }
                updated["authors"] = Value::Array(authors.into_iter().map(Value::String).collect());
            }
            "tags" => {
                updated[k] = Value::Array(
                    v.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| Value::String(s.to_owned()))
                        .collect(),
                );
            }
            "languages" => {
                let mut seen = BTreeSet::new();
                let langs: Vec<Value> = v
                    .split(',')
                    .filter_map(crate::languages::canonical)
                    .filter(|code| !matches!(*code, "und" | "zxx" | "mis" | "mul"))
                    .filter(|code| seen.insert(*code))
                    .map(|code| Value::String(code.to_owned()))
                    .collect();
                updated["languages"] = Value::Array(langs);
            }
            "identifiers" => {
                let obj: serde_json::Map<String, Value> = parse_identifiers_map(meta, fields)
                    .into_iter()
                    .map(|(ik, iv)| (ik, Value::String(iv)))
                    .collect();
                updated["identifiers"] = Value::Object(obj);
            }
            "series_index" => {
                if let Ok(n) = v.trim().parse::<f64>()
                    && n.is_finite()
                {
                    updated["series_index"] = serde_json::json!(n);
                }
            }
            "rating" => {
                if v.trim().is_empty() {
                    updated["rating"] = serde_json::json!(0.0);
                } else if let Ok(n) = v.trim().parse::<f64>()
                    && n.is_finite()
                {
                    updated["rating"] = serde_json::json!(n);
                }
            }
            custom if custom.starts_with('#') => {
                if let Some(base) = custom.strip_suffix("_index") {
                    let trimmed = v.trim();
                    let val = if trimmed.is_empty() {
                        Value::Null
                    } else if let Ok(n) = trimmed.parse::<f64>()
                        && n.is_finite()
                    {
                        serde_json::json!(n)
                    } else {
                        Value::String(v.clone())
                    };
                    updated[custom] = val.clone();
                    if updated["user_metadata"].get(base).is_some() {
                        updated["user_metadata"][base]["#extra#"] = val;
                    }
                } else if let Some(sep) = field_list_separator(meta, custom) {
                    let items: Vec<Value> = if is_names_field(meta, custom) {
                        bindery_formats::split_authors(v)
                            .into_iter()
                            .map(Value::String)
                            .collect()
                    } else {
                        v.split(sep.trim())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|s| Value::String(s.to_owned()))
                            .collect()
                    };
                    updated[custom] = Value::Array(items.clone());
                    if updated["user_metadata"].get(custom).is_some() {
                        updated["user_metadata"][custom]["#value#"] = Value::Array(items);
                    }
                } else {
                    let datatype = meta["user_metadata"]
                        .get(custom)
                        .and_then(|d| d.get("datatype"))
                        .and_then(Value::as_str);
                    let trimmed = v.trim();
                    let val = match datatype {
                        Some("bool") => {
                            if trimmed.is_empty() {
                                Value::Null
                            } else {
                                match trimmed.to_ascii_lowercase().as_str() {
                                    "true" | "yes" | "1" => Value::Bool(true),
                                    "false" | "no" | "0" => Value::Bool(false),
                                    _ => Value::String(v.clone()),
                                }
                            }
                        }
                        Some("rating") => {
                            if trimmed.is_empty() {
                                Value::Null
                            } else if let Ok(n) = trimmed.parse::<i64>() {
                                serde_json::json!(n)
                            } else if let Ok(n) = trimmed.parse::<f64>()
                                && n.is_finite()
                            {
                                serde_json::json!(n)
                            } else {
                                Value::String(v.clone())
                            }
                        }
                        Some("int") => {
                            if trimmed.is_empty() {
                                Value::Null
                            } else if let Ok(n) = trimmed.parse::<i64>() {
                                serde_json::json!(n)
                            } else {
                                Value::String(v.clone())
                            }
                        }
                        Some("float") => {
                            if trimmed.is_empty() {
                                Value::Null
                            } else if let Ok(n) = trimmed.parse::<f64>()
                                && n.is_finite()
                            {
                                serde_json::json!(n)
                            } else {
                                Value::String(v.clone())
                            }
                        }
                        _ => {
                            if trimmed.is_empty() {
                                Value::Null
                            } else {
                                Value::String(v.clone())
                            }
                        }
                    };
                    updated[custom] = val.clone();
                    if updated["user_metadata"].get(custom).is_some() {
                        updated["user_metadata"][custom]["#value#"] = val;
                        if datatype == Some("series") {
                            let idx_key = format!("{custom}_index");
                            if !fields.contains_key(&idx_key) {
                                if trimmed.is_empty() {
                                    updated[&idx_key] = Value::Null;
                                    updated["user_metadata"][custom]["#extra#"] = Value::Null;
                                } else if updated.get(&idx_key).is_none_or(Value::is_null) {
                                    updated[&idx_key] = serde_json::json!(1.0);
                                    updated["user_metadata"][custom]["#extra#"] =
                                        serde_json::json!(1.0);
                                }
                            }
                        }
                    }
                }
            }
            other => {
                updated[other] = Value::String(v.clone());
            }
        }
    }
    let first_lang = updated["languages"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .map(str::to_owned);
    if fields.contains_key("title") && !fields.contains_key("title_sort") {
        let title_str = updated["title"].as_str().unwrap_or_default();
        updated["title_sort"] = Value::String(crate::title_sort_for_language(
            title_str,
            first_lang.as_deref(),
        ));
    }
    if fields.contains_key("authors") && !fields.contains_key("author_sort") {
        let authors_vec: Vec<String> = updated["authors"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        updated["author_sort"] = Value::String(crate::default_author_sort(&authors_vec));
    }
    if fields.contains_key("series") || fields.contains_key("languages") {
        let series_name = updated["series"].as_str().unwrap_or_default().trim();
        updated["series_sort"] = if series_name.is_empty() {
            Value::String(String::new())
        } else {
            Value::String(crate::title_sort_for_language(
                series_name,
                first_lang.as_deref(),
            ))
        };
    }
    // Invalidate pre-rendered composite columns so template S&R re-evaluates them against
    // the pending edits (matching Calibre's cache invalidation before bulk S&R runs).
    let composite_keys: Vec<String> = updated["user_metadata"]
        .as_object()
        .map(|um| {
            um.iter()
                .filter(|(_, def)| def.get("datatype").and_then(Value::as_str) == Some("composite"))
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    for key in composite_keys {
        updated[&key] = Value::Null;
        if let Some(def) = updated["user_metadata"].get_mut(&key) {
            def["#value#"] = Value::Null;
        }
    }
    updated
}

fn split_produced_items(
    meta: &Value,
    dest: &str,
    produced: &str,
    split_result: bool,
) -> Vec<String> {
    let trimmed = produced.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if !split_result {
        if dest != "identifiers"
            && !is_names_field(meta, dest)
            && field_list_separator(meta, dest).is_some_and(|s| s.trim() == ",")
        {
            let stripped = trimmed.replace(',', "");
            let stripped = stripped.trim();
            return if stripped.is_empty() {
                Vec::new()
            } else {
                vec![stripped.to_owned()]
            };
        }
        return vec![trimmed.to_owned()];
    }
    if is_names_field(meta, dest) {
        return bindery_formats::split_authors(trimmed);
    }
    if let Some(sep) = field_list_separator(meta, dest) {
        return trimmed
            .split(sep.trim())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    }
    vec![trimmed.to_owned()]
}

fn is_names_field(meta: &Value, field: &str) -> bool {
    field == "authors"
        || meta
            .get("user_metadata")
            .and_then(|u| u.get(field))
            .is_some_and(|c| c["display"]["is_names"] == true)
}

fn read_field_items(
    meta: &Value,
    fields: &BTreeMap<String, String>,
    field: &str,
) -> Option<Vec<String>> {
    let sep = field_list_separator(meta, field)?;
    let is_names = is_names_field(meta, field);
    if let Some(raw) = fields.get(field) {
        if field == "identifiers"
            && let Ok(pairs) = bindery_formats::split_identifier_pairs(raw)
        {
            return Some(pairs.into_iter().map(|(k, v)| format!("{k}:{v}")).collect());
        }
        if is_names {
            return Some(bindery_formats::split_authors(raw));
        }
        return Some(
            raw.split(sep.trim())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        );
    }
    let val = meta
        .get(field)
        .or_else(|| {
            meta.get("user_metadata")
                .and_then(|u| u.get(field))
                .and_then(|c| c.get("#value#"))
        })
        .unwrap_or(&Value::Null);
    match val {
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        ),
        Value::Object(map) if field == "identifiers" => Some(
            map.iter()
                .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
                .collect(),
        ),
        Value::String(raw) => {
            if is_names {
                Some(bindery_formats::split_authors(raw))
            } else {
                Some(
                    raw.split(sep.trim())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                )
            }
        }
        _ => Some(Vec::new()),
    }
}

fn join_field_items(meta: &Value, field: &str, items: &[String]) -> String {
    if is_names_field(meta, field) {
        bindery_formats::join_authors(items)
    } else {
        let sep = field_list_separator(meta, field).unwrap_or(", ");
        items.join(sep)
    }
}

fn read_pending_field(meta: &Value, fields: &BTreeMap<String, String>, field: &str) -> String {
    if let Some(val) = fields.get(field) {
        return val.clone();
    }
    let derived_pending = !fields.is_empty()
        && (matches!(field, "title_sort" | "author_sort" | "series_sort")
            || (field.starts_with('#')
                && field
                    .strip_suffix("_index")
                    .is_some_and(|base| fields.contains_key(base))));
    if derived_pending {
        let overlay = metadata_with_pending_fields(meta, fields);
        read_field_text(&overlay, field)
    } else {
        read_field_text(meta, field)
    }
}

/// Evaluate a single Search & Replace step against one book's pending fields,
/// returning `(dest_before, after)`.
fn evaluate_sr_step(
    meta: &Value,
    fields: &BTreeMap<String, String>,
    step: &SearchReplaceStep,
    re: Option<&Regex>,
    columns: &[crate::custom::Column],
    stored: Option<&crate::template::Stored>,
) -> Result<(String, String)> {
    let dest = sr_step_target_field(step);
    let dest_is_composite = meta["user_metadata"]
        .get(dest)
        .and_then(|d| d.get("datatype"))
        .and_then(Value::as_str)
        == Some("composite")
        || columns
            .iter()
            .any(|c| c.key == dest && c.kind == "composite");
    if dest_is_composite {
        return Err(format!("Custom column '{dest}' is read-only.").into());
    }
    let dest_before = read_pending_field(meta, fields, dest);
    let dest_sep = field_list_separator(meta, dest);
    let src_ident = (step.field == "identifiers")
        .then(|| {
            step.src_ident
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "*")
        })
        .flatten();
    let dst_ident = (dest == "identifiers")
        .then(|| {
            step.dst_ident
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "*")
        })
        .flatten();
    let effective_split = !step.regex || step.split_result;

    let update_dst_ident = |dk: &str, produced: &str| -> String {
        let mut ident_map = parse_identifiers_map(meta, fields);
        let key = dk.to_ascii_lowercase();
        let existing_val = ident_map.get(&key).cloned().unwrap_or_default();
        let next_val = combine_sr_target(&existing_val, produced, step.mode, None);
        let trimmed = next_val.trim();
        if trimmed.is_empty() {
            ident_map.remove(&key);
        } else {
            ident_map.insert(key, trimmed.to_owned());
        }
        format_identifiers_map(&ident_map)
    };

    let finalize = |val: String| -> String {
        if dest == "title" && val.trim().is_empty() {
            "Unknown".into()
        } else {
            val
        }
    };

    // Helper to apply a single produced string to `dest`, honoring `dst_ident` and `split_result`.
    let apply_to_dest = |produced: &str| -> String {
        if let Some(dk) = dst_ident {
            return update_dst_ident(dk, produced);
        }
        if dest_sep.is_some() && dest != "identifiers" {
            let items = split_produced_items(meta, dest, produced, effective_split);
            let formatted = join_field_items(meta, dest, &items);
            return if dest == step.field && step.mode == ReplaceMode::Replace {
                formatted
            } else {
                combine_sr_target(&dest_before, &formatted, step.mode, dest_sep)
            };
        }
        if dest == step.field && step.mode == ReplaceMode::Replace {
            produced.to_owned()
        } else {
            combine_sr_target(&dest_before, produced, step.mode, dest_sep)
        }
    };

    let should_apply =
        |s: &str| (!step.regex && step.replace_func.is_some()) || re.is_some_and(|r| r.is_match(s));

    if step.field == TEMPLATE_SEARCH_FIELD {
        let tmpl = step.template.as_deref().unwrap_or_default();
        let overlay = metadata_with_pending_fields(meta, fields);
        let src_val = crate::composite::render_book_template(&overlay, columns, stored, tmpl)?;
        let after = if should_apply(&src_val) {
            let produced = apply_sr_step_value(re, &src_val, step);
            finalize(apply_to_dest(&produced))
        } else {
            dest_before.clone()
        };
        return Ok((dest_before, after));
    }

    let is_composite_src = meta["user_metadata"]
        .get(&step.field)
        .and_then(|d| d.get("datatype"))
        .and_then(Value::as_str)
        == Some("composite");
    if is_composite_src {
        let overlay = metadata_with_pending_fields(meta, fields);
        let src_val = if !fields.is_empty() && !columns.is_empty() {
            crate::composite::format_metadata_field(&overlay, columns, stored, None, &step.field)?
        } else {
            read_field_text(meta, &step.field)
        };
        if let Some(sep) = field_list_separator(meta, &step.field) {
            let src_items: Vec<String> = if is_names_field(meta, &step.field) {
                bindery_formats::split_authors(&src_val)
            } else {
                src_val
                    .split(sep.trim())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            };
            let mut any_matched = false;
            let mut produced_items = Vec::new();
            for item in &src_items {
                if should_apply(item) {
                    any_matched = true;
                    let replaced = apply_sr_step_value(re, item, step);
                    if dst_ident.is_some() {
                        let trimmed = replaced.trim();
                        if !trimmed.is_empty() {
                            produced_items.push(trimmed.to_owned());
                        }
                    } else {
                        produced_items.extend(split_produced_items(
                            meta,
                            dest,
                            &replaced,
                            effective_split,
                        ));
                    }
                }
            }
            let after = if any_matched {
                if let Some(dk) = dst_ident {
                    update_dst_ident(dk, &produced_items.join(", "))
                } else {
                    let produced = join_field_items(meta, dest, &produced_items);
                    finalize(combine_sr_target(
                        &dest_before,
                        &produced,
                        step.mode,
                        dest_sep,
                    ))
                }
            } else {
                dest_before.clone()
            };
            return Ok((dest_before, after));
        }
        let after = if should_apply(&src_val) {
            let produced = apply_sr_step_value(re, &src_val, step);
            finalize(apply_to_dest(&produced))
        } else {
            dest_before.clone()
        };
        return Ok((dest_before, after));
    }

    if let Some(sk) = src_ident {
        let ident_map = parse_identifiers_map(meta, fields);
        let src_val = ident_map
            .get(&sk.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        let after = if should_apply(&src_val) {
            let produced = apply_sr_step_value(re, &src_val, step);
            finalize(apply_to_dest(&produced))
        } else {
            dest_before.clone()
        };
        return Ok((dest_before, after));
    }

    if let Some(src_items) = read_field_items(meta, fields, &step.field) {
        let mut any_matched = false;
        if dest == step.field && step.mode == ReplaceMode::Replace && dst_ident.is_none() {
            let mut next_items = Vec::with_capacity(src_items.len());
            for item in &src_items {
                if should_apply(item) {
                    any_matched = true;
                    let replaced = apply_sr_step_value(re, item, step);
                    next_items.extend(split_produced_items(meta, dest, &replaced, effective_split));
                } else {
                    next_items.push(item.clone());
                }
            }
            let after = if any_matched {
                finalize(join_field_items(meta, dest, &next_items))
            } else {
                dest_before.clone()
            };
            return Ok((dest_before, after));
        }
        let mut produced_items = Vec::new();
        for item in &src_items {
            if should_apply(item) {
                any_matched = true;
                let replaced = apply_sr_step_value(re, item, step);
                if dst_ident.is_some() {
                    let trimmed = replaced.trim();
                    if !trimmed.is_empty() {
                        produced_items.push(trimmed.to_owned());
                    }
                } else {
                    produced_items.extend(split_produced_items(
                        meta,
                        dest,
                        &replaced,
                        effective_split,
                    ));
                }
            }
        }
        let after = if any_matched {
            if let Some(dk) = dst_ident {
                update_dst_ident(dk, &produced_items.join(", "))
            } else {
                let produced = join_field_items(meta, dest, &produced_items);
                finalize(combine_sr_target(
                    &dest_before,
                    &produced,
                    step.mode,
                    dest_sep,
                ))
            }
        } else {
            dest_before.clone()
        };
        return Ok((dest_before, after));
    }

    let src_val = read_pending_field(meta, fields, &step.field);
    let after = if should_apply(&src_val) {
        let produced = apply_sr_step_value(re, &src_val, step);
        finalize(apply_to_dest(&produced))
    } else {
        dest_before.clone()
    };
    Ok((dest_before, after))
}

fn replace_func_to_calibre(func: Option<TitleCase>) -> &'static str {
    match func {
        None => "",
        Some(TitleCase::Lower) => "Lower Case",
        Some(TitleCase::Upper) => "Upper Case",
        Some(TitleCase::Title) => "Title Case",
        Some(TitleCase::Sentence) => "Capitalize",
        Some(TitleCase::SwapCase) => "Swap Case",
    }
}

fn replace_func_from_calibre(raw: &str) -> Option<TitleCase> {
    match raw.trim() {
        "Lower Case" => Some(TitleCase::Lower),
        "Upper Case" => Some(TitleCase::Upper),
        "Title Case" => Some(TitleCase::Title),
        "Capitalize" => Some(TitleCase::Sentence),
        "Swap Case" => Some(TitleCase::SwapCase),
        _ => None,
    }
}

/// Load saved Bulk Search & Replace presets from Calibre's `search_replace_queries.json`.
pub fn load_search_replace_queries() -> Vec<SavedSearchReplace> {
    let raw = crate::preferences::read_json("search_replace_queries.json");
    let Some(map) = raw.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(map.len());
    for (name, val) in map {
        let Some(obj) = val.as_object() else {
            continue;
        };
        let str_key = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let opt_str = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let field = str_key("search_field");
        let regex = str_key("search_mode") == "Regular expression";
        let (dest, mode, split_result) = if regex {
            let dest = opt_str("destination_field");
            let mode = match str_key("replace_mode").as_str() {
                "Prepend to field" => ReplaceMode::Prepend,
                "Append to field" => ReplaceMode::Append,
                _ => ReplaceMode::Replace,
            };
            let split_result = obj
                .get("comma_separated")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            (dest, mode, split_result)
        } else {
            // Calibre ignores residual destination_field/replace_mode and always splits
            // in Character match mode (bulk_search_replace.py:160-163, 219-234).
            (None, ReplaceMode::Replace, true)
        };
        let step = SearchReplaceStep {
            field,
            destination: dest,
            mode,
            search: str_key("search_for"),
            replace: str_key("replace_with"),
            regex,
            case_sensitive: obj
                .get("case_sensitive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            template: opt_str("s_r_template"),
            replace_func: replace_func_from_calibre(&str_key("replace_func")),
            src_ident: opt_str("s_r_src_ident"),
            dst_ident: opt_str("s_r_dst_ident"),
            split_result,
        };
        out.push(SavedSearchReplace {
            name: name.clone(),
            step,
        });
    }
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.name.cmp(&b.name))
    });
    out
}

/// Save named Bulk Search & Replace presets to Calibre's `search_replace_queries.json`,
/// merging into any existing file to preserve Calibre-specific fields (`name`,
/// `results_count`, `starting_from`, `multiple_separator`) and non-object entries.
pub fn save_search_replace_queries(queries: &[SavedSearchReplace]) -> Result<()> {
    let dir = crate::preferences::config_dir().ok_or("No Bindery settings directory")?;
    std::fs::create_dir_all(&dir)?;
    let _lock = crate::preferences::config_lock(&dir, ".bindery-search_replace_queries.json.lock")?;
    let path = dir.join("search_replace_queries.json");
    let existing_map: serde_json::Map<String, Value> = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();

    let mut map = serde_json::Map::new();
    // Preserve any non-object top-level entries from existing Calibre files.
    for (k, v) in &existing_map {
        if !v.is_object() {
            map.insert(k.clone(), v.clone());
        }
    }
    for q in queries {
        let name = q.name.trim();
        if name.is_empty() {
            continue;
        }
        let s = &q.step;
        let search_mode = if s.regex {
            "Regular expression"
        } else {
            "Character match"
        };
        let replace_mode = match s.mode {
            ReplaceMode::Replace => "Replace field",
            ReplaceMode::Prepend => "Prepend to field",
            ReplaceMode::Append => "Append to field",
        };
        let dest = s
            .destination
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(if s.field == TEMPLATE_SEARCH_FIELD {
                ""
            } else {
                &s.field
            });
        // Preserve untouched Calibre keys (`name`, `results_count`, `starting_from`,
        // `multiple_separator`, etc.) when updating an existing preset.
        let mut entry = existing_map
            .get(name)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        entry.insert("search_field".into(), Value::String(s.field.clone()));
        entry.insert("search_mode".into(), Value::String(search_mode.into()));
        entry.insert("search_for".into(), Value::String(s.search.clone()));
        entry.insert(
            "s_r_template".into(),
            Value::String(s.template.as_deref().unwrap_or("").into()),
        );
        let src_ident = s
            .src_ident
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty() && *v != "*")
            .unwrap_or("");
        entry.insert("s_r_src_ident".into(), Value::String(src_ident.into()));
        entry.insert("case_sensitive".into(), Value::Bool(s.case_sensitive));
        entry.insert("replace_with".into(), Value::String(s.replace.clone()));
        entry.insert(
            "replace_func".into(),
            Value::String(replace_func_to_calibre(s.replace_func).into()),
        );
        entry.insert("destination_field".into(), Value::String(dest.into()));
        entry.insert(
            "s_r_dst_ident".into(),
            Value::String(s.dst_ident.as_deref().unwrap_or("").into()),
        );
        entry.insert("replace_mode".into(), Value::String(replace_mode.into()));
        entry.insert("comma_separated".into(), Value::Bool(s.split_result));
        map.insert(name.to_owned(), Value::Object(entry));
    }
    crate::preferences::write_json_atomic(&dir, &path, b"", &map)?;
    Ok(())
}

enum SeriesSequence {
    Linear { next: f64, step: f64 },
    Tweak { tweak: Value, existing: Vec<f64> },
    NoChange,
}

impl SeriesSequence {
    fn new(db: Option<&rusqlite::Connection>, spec: &BulkEdit) -> Self {
        let explicit_step = spec.series_step.filter(|v| v.is_finite());
        if let Some(start) = spec.series_start.filter(|v| v.is_finite()) {
            return Self::Linear {
                next: start,
                step: explicit_step.unwrap_or(1.0),
            };
        }
        if !spec.auto_number_series {
            return Self::Linear {
                next: 1.0,
                step: explicit_step.unwrap_or(1.0),
            };
        }
        let tweak = crate::metadata::series_index_tweak();
        if tweak.as_str() == Some("no_change") {
            return Self::NoChange;
        }
        let existing = db
            .zip(
                spec.series
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            )
            .and_then(|(conn, series)| {
                crate::metadata::existing_series_indices_on_db(conn, series).ok()
            })
            .unwrap_or_default();
        if let Some(step) = explicit_step {
            let start = crate::metadata::compute_next_series_index(&existing, &tweak);
            Self::Linear { next: start, step }
        } else {
            Self::Tweak { tweak, existing }
        }
    }

    fn next(&mut self) -> Option<f64> {
        match self {
            Self::NoChange => None,
            Self::Linear { next, step } => {
                let val = *next;
                *next += *step;
                Some(val)
            }
            Self::Tweak { tweak, existing } => {
                let val = crate::metadata::compute_next_series_index(existing, tweak);
                existing.push(val);
                Some(val)
            }
        }
    }
}

fn pending_authors(meta: &Value, fields: &BTreeMap<String, String>) -> Vec<String> {
    let authors: Vec<String> = if let Some(raw) = fields.get("authors") {
        bindery_formats::split_authors(raw)
    } else {
        meta["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    if authors.is_empty() {
        vec!["Unknown".into()]
    } else {
        authors
    }
}

/// Compute pending Basic/Custom/Transform field mutations for a single book before Search & Replace.
fn pending_fields_before_sr(
    meta: &serde_json::Value,
    spec: &BulkEdit,
    series_seq: &mut SeriesSequence,
) -> Result<BTreeMap<String, String>> {
    let mut fields = BTreeMap::<String, String>::new();

    if spec.swap_title_author {
        let cur_title = read_field_text(meta, "title");
        let cur_authors = meta["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join(" & ");
        if !cur_authors.trim().is_empty() {
            fields.insert("title".into(), cur_authors);
            fields.insert(
                "authors".into(),
                bindery_formats::join_authors([cur_title.as_str()]),
            );
        }
    }
    if let Some(mode) = spec.title_case {
        let base = fields
            .get("title")
            .cloned()
            .unwrap_or_else(|| read_field_text(meta, "title"));
        fields.insert("title".into(), format_title_case(&base, mode));
    }
    if let Some(authors) = &spec.authors {
        fields.insert("authors".into(), authors.clone());
    }
    if let Some(author_sort) = &spec.author_sort {
        fields.insert("author_sort".into(), author_sort.clone());
    }
    if spec.clear_publisher {
        fields.insert("publisher".into(), String::new());
    } else if let Some(publisher) = &spec.publisher {
        fields.insert("publisher".into(), publisher.clone());
    }
    if spec.clear_series {
        fields.insert("series".into(), String::new());
    } else if let Some(series) = &spec.series {
        fields.insert("series".into(), series.clone());
        if spec.auto_number_series
            && !series.trim().is_empty()
            && let Some(idx) = series_seq.next()
        {
            fields.insert("series_index".into(), idx.to_string());
        }
    }
    if let Some(rating) = &spec.rating {
        fields.insert("rating".into(), rating.clone());
    }
    if spec.clear_languages {
        fields.insert("languages".into(), String::new());
    } else if let Some(languages) = &spec.languages {
        fields.insert("languages".into(), languages.clone());
    }
    if spec.clear_pubdate {
        fields.insert("pubdate".into(), String::new());
    } else if let Some(pubdate) = &spec.pubdate {
        fields.insert("pubdate".into(), pubdate.clone());
    }
    if spec.clear_timestamp {
        fields.insert("timestamp".into(), String::new());
    } else if let Some(ts) = &spec.timestamp {
        fields.insert("timestamp".into(), ts.clone());
    }
    if spec.clear_comments {
        fields.insert("comments".into(), String::new());
    } else if let Some(comments) = &spec.comments {
        fields.insert("comments".into(), comments.clone());
    }
    if spec.clear_tags || !spec.add_tags.is_empty() || !spec.remove_tags.is_empty() {
        let mut tags: Vec<String> = if spec.clear_tags {
            Vec::new()
        } else {
            meta["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        if !spec.remove_tags.is_empty() {
            let remove_lower: Vec<String> = spec
                .remove_tags
                .iter()
                .map(|r| r.trim().to_lowercase())
                .collect();
            tags.retain(|t| {
                let t_lower = t.trim().to_lowercase();
                !remove_lower.iter().any(|r| r == &t_lower)
            });
        }
        for add in &spec.add_tags {
            let trimmed = add.trim();
            let trimmed_lower = trimmed.to_lowercase();
            if !trimmed.is_empty() && !tags.iter().any(|t| t.to_lowercase() == trimmed_lower) {
                tags.push(trimmed.to_owned());
            }
        }
        fields.insert("tags".into(), tags.join(", "));
    }
    for (k, v) in &spec.custom {
        fields.insert(k.clone(), v.clone());
    }

    // Apply Calibre Transform rules (tags, authors, publisher, series) after Basic edits.
    if !spec.transform_tags.is_empty() {
        let current: Vec<String> = if let Some(raw) = fields.get("tags") {
            raw.split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            meta["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        let next = apply_transform_rules(&current, &spec.transform_tags, TransformTarget::Tags)?;
        if next != current {
            fields.insert("tags".into(), next.join(", "));
        }
    }
    if !spec.transform_authors.is_empty() {
        let current = pending_authors(meta, &fields);
        let mut next =
            apply_transform_rules(&current, &spec.transform_authors, TransformTarget::Authors)?;
        if next.is_empty() {
            next.push("Unknown".into());
        }
        if next != current {
            fields.insert("authors".into(), bindery_formats::join_authors(&next));
        }
    }
    for (field_name, rules) in [
        ("publisher", &spec.transform_publisher),
        ("series", &spec.transform_series),
    ] {
        if rules.is_empty() {
            continue;
        }
        let current_val = fields
            .get(field_name)
            .cloned()
            .unwrap_or_else(|| read_field_text(meta, field_name));
        let current_vec: Vec<String> = if current_val.trim().is_empty() {
            Vec::new()
        } else {
            vec![current_val.trim().to_owned()]
        };
        let next_vec = apply_transform_rules(&current_vec, rules, TransformTarget::Single)?;
        let next_val = next_vec.into_iter().next().unwrap_or_default();
        if next_val != current_val.trim() {
            fields.insert(field_name.into(), next_val);
        }
    }

    Ok(fields)
}

fn apply_post_sr_auto_sorts(
    root: &Path,
    meta: &Value,
    spec: &BulkEdit,
    fields: &mut BTreeMap<String, String>,
) {
    if spec.auto_title_sort && !fields.contains_key("title_sort") {
        let title = fields
            .get("title")
            .cloned()
            .unwrap_or_else(|| read_field_text(meta, "title"));
        let lang_text = fields
            .get("languages")
            .cloned()
            .unwrap_or_else(|| read_field_text(meta, "languages"));
        let lang = lang_text
            .split(',')
            .map(str::trim)
            .filter_map(crate::languages::canonical)
            .find(|c| !matches!(*c, "und" | "zxx" | "mis" | "mul"));
        fields.insert(
            "title_sort".into(),
            crate::title_order::TitleOrder::for_language(lang).sort(&title),
        );
    }
    if spec.auto_author_sort && spec.author_sort.is_none() && !fields.contains_key("author_sort") {
        let authors_vec = pending_authors(meta, fields);
        let computed = crate::metadata::sort_authors(root, &authors_vec)
            .unwrap_or_else(|_| crate::default_author_sort(&authors_vec));
        fields.insert("author_sort".into(), computed);
    }
}

fn compile_sr_steps(spec: &BulkEdit) -> Result<Vec<(&SearchReplaceStep, Option<Regex>)>> {
    spec.search_replace_steps
        .iter()
        .map(|step| Ok((step, compile_sr_step(step)?)))
        .collect()
}

fn pending_fields_for_edit(
    root: &Path,
    meta: &Value,
    spec: &BulkEdit,
    series_seq: &mut SeriesSequence,
    steps: &[(&SearchReplaceStep, Option<Regex>)],
    columns: &[crate::custom::Column],
    stored: Option<&crate::template::Stored>,
) -> Result<BTreeMap<String, String>> {
    let mut fields = pending_fields_before_sr(meta, spec, series_seq)?;
    for (step, re) in steps {
        let (before, after) = evaluate_sr_step(meta, &fields, step, re.as_ref(), columns, stored)?;
        if after != before {
            fields.insert(sr_step_target_field(step).to_owned(), after);
        }
    }
    apply_post_sr_auto_sorts(root, meta, spec, &mut fields);
    Ok(fields)
}

fn evaluate_sr_preview(
    root: &Path,
    ids: &[i64],
    spec: &BulkEdit,
    limit: usize,
    all_touched: bool,
) -> Result<Vec<(i64, String, String, String)>> {
    if spec.search_replace_steps.is_empty() {
        return Err("Enter search text to preview search & replace.".into());
    }
    let compiled = compile_sr_steps(spec)?;
    let mut touched_fields = Vec::new();
    if all_touched {
        for (s, _) in &compiled {
            let dest = sr_step_target_field(s).to_owned();
            if !touched_fields.contains(&dest) {
                touched_fields.push(dest);
            }
        }
    } else {
        touched_fields.push(sr_step_target_field(compiled.last().expect("non-empty").0).to_owned());
    }
    crate::journal::recover(root)?;
    let mut db = crate::connect_read(root)?;
    let tx = db.transaction()?;
    let columns = crate::custom::columns(&tx)?;
    let stored = crate::template::Stored::read(&tx)?;
    let mut series_seq = SeriesSequence::new(Some(&tx), spec);
    let mut rows = Vec::new();
    for &id in ids.iter().take(limit) {
        let meta = crate::read_metadata_fields(&tx, id, true)?;
        let fields = pending_fields_for_edit(
            root,
            &meta,
            spec,
            &mut series_seq,
            &compiled,
            &columns,
            Some(&stored),
        )?;
        for dest in &touched_fields {
            let stored_before = read_field_text(&meta, dest);
            let final_after = read_pending_field(&meta, &fields, dest);
            if !all_touched || final_after != stored_before {
                rows.push((id, dest.clone(), stored_before, final_after));
            }
        }
    }
    tx.commit()?;
    Ok(rows)
}

/// Preview Search & Replace using the exact pending Basic/Custom field mutations
/// from `spec` (including chained `search_replace_steps`) so the preview matches
/// what `apply()` will actually write.
pub fn preview_search_replace_for_edit(
    root: &Path,
    ids: &[i64],
    spec: &BulkEdit,
    limit: usize,
) -> Result<Vec<(i64, String, String)>> {
    Ok(evaluate_sr_preview(root, ids, spec, limit, false)?
        .into_iter()
        .map(|(id, _, before, after)| (id, before, after))
        .collect())
}

/// Preview every changed field across all chained Search & Replace steps, returning
/// `(book_id, field, stored_before, final_after)` tuples.
pub fn preview_search_replace_steps(
    root: &Path,
    ids: &[i64],
    spec: &BulkEdit,
    limit: usize,
) -> Result<Vec<(i64, String, String, String)>> {
    evaluate_sr_preview(root, ids, spec, limit, true)
}

fn trim_cover_image(raw: &[u8]) -> Result<Option<image::DynamicImage>> {
    let image = bindery_formats::cover::decode_oriented(raw)?;
    Ok(bindery_formats::cover::trim(&image))
}

pub fn apply(root: &Path, ids: &[i64], spec: &BulkEdit) -> Result<BulkReport> {
    let compiled_steps = compile_sr_steps(spec)?;
    let needs_template_ctx = compiled_steps
        .iter()
        .any(|(s, _)| s.field == TEMPLATE_SEARCH_FIELD || s.field.starts_with('#'));
    let needs_series_db = spec.series_start.is_none()
        && spec.auto_number_series
        && spec.series.as_deref().is_some_and(|s| !s.trim().is_empty());
    let (columns, stored, mut series_seq) = if needs_template_ctx || needs_series_db {
        crate::journal::recover(root)?;
        let db = crate::connect_read(root)?;
        let cols = if needs_template_ctx {
            crate::custom::columns(&db)?
        } else {
            Vec::new()
        };
        let st = if needs_template_ctx {
            Some(crate::template::Stored::read(&db)?)
        } else {
            None
        };
        let seq = SeriesSequence::new(Some(&db), spec);
        (cols, st, seq)
    } else {
        (Vec::new(), None, SeriesSequence::new(None, spec))
    };
    let mut report = BulkReport::default();
    let needs_library = matches!(spec.cover, Some(CoverAction::FromEbook | CoverAction::Trim));
    let lib = if needs_library {
        Some(crate::library::Library::open(root)?)
    } else {
        None
    };
    let input_order = if matches!(spec.cover, Some(CoverAction::FromEbook)) {
        crate::preferences::input_format_order()
    } else {
        Vec::new()
    };

    for &id in ids {
        let meta = match metadata_with_definitions(root, id, true) {
            Ok(m) => m,
            Err(e) => {
                report.errors.push(format!("Book #{id}: {e}"));
                continue;
            }
        };
        let fields = match pending_fields_for_edit(
            root,
            &meta,
            spec,
            &mut series_seq,
            &compiled_steps,
            &columns,
            stored.as_ref(),
        ) {
            Ok(fields) => fields,
            Err(e) => {
                report.errors.push(format!("Book #{id}: {e}"));
                continue;
            }
        };

        let cover_edit = match spec.cover {
            Some(CoverAction::Remove) => Some(crate::metadata::CoverInput::Remove),
            Some(CoverAction::Generate) => {
                let title = fields
                    .get("title")
                    .cloned()
                    .unwrap_or_else(|| read_field_text(&meta, "title"));
                let authors = pending_authors(&meta, &fields).join(" & ");
                match bindery_formats::cover::generate(&title, &authors) {
                    Ok(img) => Some(crate::metadata::CoverInput::Image(
                        image::DynamicImage::ImageRgb8(img),
                    )),
                    Err(e) => {
                        report.errors.push(format!("Book #{id}: {e}"));
                        continue;
                    }
                }
            }
            Some(CoverAction::FromEbook) => {
                let extracted = lib
                    .as_ref()
                    .and_then(|l| l.books.iter().find(|b| b.id == id))
                    .and_then(|book| {
                        let mut fmts: Vec<_> = book.formats.iter().collect();
                        fmts.sort_by_key(|f| {
                            input_order
                                .iter()
                                .position(|p| p.eq_ignore_ascii_case(&f.name))
                                .unwrap_or(usize::MAX)
                        });
                        for fmt in fmts {
                            if let Ok(path) = book.file(root, fmt)
                                && let Ok(mi) = bindery_formats::read_metadata(&path)
                                && let Some(bytes) = mi.cover
                            {
                                return Some(bytes);
                            }
                        }
                        None
                    });
                match extracted
                    .map(|bytes| bindery_formats::cover::decode_oriented(&bytes))
                    .transpose()
                {
                    Ok(image) => image.map(crate::metadata::CoverInput::Image),
                    Err(e) => {
                        report.errors.push(format!("Book #{id}: {e}"));
                        continue;
                    }
                }
            }
            Some(CoverAction::Trim) => {
                let trimmed = lib
                    .as_ref()
                    .and_then(|l| l.books.iter().find(|b| b.id == id))
                    .and_then(|book| book.cover(root))
                    .map(|path| trim_cover_image(&std::fs::read(path)?))
                    .transpose();
                match trimmed {
                    Ok(image) => image.flatten().map(crate::metadata::CoverInput::Image),
                    Err(e) => {
                        report.errors.push(format!("Book #{id}: {e}"));
                        continue;
                    }
                }
            }
            None => None,
        };

        if fields.is_empty() && cover_edit.is_none() {
            continue;
        }
        match crate::metadata::edit_with_cover(root, id, &fields, cover_edit) {
            Ok(()) => report.updated += 1,
            Err(e) => report.errors.push(format!("Book #{id}: {e}")),
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_case_handles_minor_words_and_edges() {
        assert_eq!(
            format_title_case("the lord of the rings", TitleCase::Title),
            "The Lord of the Rings"
        );
        assert_eq!(
            format_title_case("THE SEA AND THE STARS", TitleCase::Sentence),
            "The sea and the stars"
        );
    }

    #[test]
    fn bulk_clear_sorts_series_step_and_destination_search_replace() {
        if !crate::run_with_isolated_config(
            "bulk::tests::bulk_clear_sorts_series_step_and_destination_search_replace",
            "BINDERY_BULK_CLEAR_SORTS_CHILD",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();
        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "The First Volume".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: BTreeMap::from([
                    ("publisher".into(), "Old Press".into()),
                    ("series".into(), "Old Series".into()),
                    ("tags".into(), "SciFi".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "A Second Volume".into(),
                authors: vec!["Grace Hopper".into()],
                fields: BTreeMap::from([("publisher".into(), "Old Press".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        // Series start/step + clear publisher + auto title/author sort + S&R destination append
        let spec = BulkEdit {
            clear_publisher: true,
            series: Some("Saga".into()),
            auto_number_series: true,
            series_start: Some(10.0),
            series_step: Some(0.5),
            auto_title_sort: true,
            auto_author_sort: true,
            search_replace_steps: vec![SearchReplaceStep {
                field: "title".into(),
                destination: Some("tags".into()),
                mode: ReplaceMode::Append,
                search: r".*Volume".into(),
                replace: "VolumeTagged".into(),
                regex: true,
                case_sensitive: false,
                ..Default::default()
            }],
            ..Default::default()
        };
        let rep = apply(&root, &[id1, id2], &spec).unwrap();
        assert_eq!(rep.updated, 2);
        assert!(rep.errors.is_empty());

        let m1 = metadata(&root, id1).unwrap();
        let m2 = metadata(&root, id2).unwrap();
        assert_eq!(m1["publisher"], "");
        assert_eq!(m1["series"], "Saga");
        assert_eq!(m1["series_index"], 10.0);
        assert_eq!(m2["series_index"], 10.5);
        assert_eq!(m1["title_sort"], "First Volume, The");
        assert_eq!(m1["author_sort"], "Lovelace, Ada");
        assert_eq!(m2["author_sort"], "Hopper, Grace");
        let tags1: Vec<&str> = m1["tags"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert!(tags1.contains(&"SciFi"));
        assert!(tags1.contains(&"VolumeTagged"));

        // Clear series
        let rep2 = apply(
            &root,
            &[id1],
            &BulkEdit {
                clear_series: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rep2.updated, 1);
        assert_eq!(metadata(&root, id1).unwrap()["series"], "");

        // Duplicate detection (same title & author)
        let dup_id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "The First Volume".into(),
                authors: vec!["Ada Lovelace".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let lib = crate::library::Library::open(&root).unwrap();
        let dups = find_duplicates(&lib);
        assert_eq!(dups.len(), 1);
        assert_eq!(dups[0].book_ids, vec![id1, dup_id]);

        // Remove + empty trash
        crate::remove(&root, dup_id).unwrap();
        assert!(!crate::removed(&root).unwrap().is_empty());
        assert!(empty_trash(&root).unwrap() >= 1);
        assert!(crate::removed(&root).unwrap().is_empty());
    }

    #[test]
    fn bulk_trim_leaves_uniform_covers_and_metadata_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "text").unwrap();
        let mut cover = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(12, 16)
            .write_to(&mut cover, image::ImageFormat::Jpeg)
            .unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Plain".into(),
                cover: Some(cover.into_inner()),
                ..Default::default()
            },
        )
        .unwrap();
        let before = metadata(&root, id).unwrap();
        let report = apply(
            &root,
            &[id],
            &BulkEdit {
                cover: Some(CoverAction::Trim),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(report.errors.is_empty());
        assert_eq!(report.updated, 0);
        assert_eq!(metadata(&root, id).unwrap(), before);
    }

    #[test]
    fn trim_cover_bytes_handles_rgba_png_without_failing_jpeg_encode() {
        let mut rgba = image::RgbaImage::from_pixel(20, 20, image::Rgba([255, 255, 255, 255]));
        for y in 5..15 {
            for x in 4..16 {
                rgba.put_pixel(x, y, image::Rgba([20, 80, 180, 255]));
            }
        }
        let mut png = std::io::Cursor::new(Vec::new());
        rgba.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let decoded = trim_cover_image(&png.into_inner()).unwrap().unwrap();
        assert_eq!(decoded.width(), 12);
        assert_eq!(decoded.height(), 10);
    }

    #[test]
    fn bulk_swap_and_search_replace_preserve_ampersands_and_custom_separators() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        crate::custom::create(&root, "genre", "Genre", "text", true, serde_json::json!({}))
            .unwrap();
        crate::custom::create(
            &root,
            "editors",
            "Editors",
            "text",
            true,
            serde_json::json!({"is_names": true}),
        )
        .unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Original Title".into(),
                authors: vec!["Simon & Schuster".into(), "Alice Smith".into()],
                fields: BTreeMap::from([
                    ("#genre".into(), "Fantasy".into()),
                    ("#editors".into(), "Barnes && Noble & Ada Lovelace".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        // 1. Search & Replace on authors preserves "Simon & Schuster" instead of splitting it.
        let sr_authors = SearchReplaceStep {
            field: "authors".into(),
            destination: None,
            mode: ReplaceMode::Replace,
            search: "Alice Smith".into(),
            replace: "Bob Jones".into(),
            regex: false,
            case_sensitive: true,
            ..Default::default()
        };
        let preview = preview_search_replace_for_edit(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_authors.clone()],
                ..Default::default()
            },
            10,
        )
        .unwrap();
        assert_eq!(preview[0].1, "Simon && Schuster & Alice Smith");
        assert_eq!(preview[0].2, "Simon && Schuster & Bob Jones");
        let rep = apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_authors],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rep.updated, 1);
        assert!(rep.errors.is_empty());
        assert_eq!(
            metadata(&root, id).unwrap()["authors"],
            serde_json::json!(["Simon & Schuster", "Bob Jones"])
        );

        // 2. Prepend/Append on multi-value custom column (#genre) inserts ", ".
        let sr_genre_append = SearchReplaceStep {
            field: "title".into(),
            destination: Some("#genre".into()),
            mode: ReplaceMode::Append,
            search: "Original Title".into(),
            replace: "Classic".into(),
            regex: false,
            case_sensitive: true,
            ..Default::default()
        };
        let preview = preview_search_replace_for_edit(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_genre_append.clone()],
                ..Default::default()
            },
            10,
        )
        .unwrap();
        assert_eq!(preview[0].1, "Fantasy");
        assert_eq!(preview[0].2, "Fantasy, Classic");
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_genre_append],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["#genre"],
            serde_json::json!(["Fantasy", "Classic"])
        );

        let sr_genre_prepend = SearchReplaceStep {
            field: "title".into(),
            destination: Some("#genre".into()),
            mode: ReplaceMode::Prepend,
            search: "Original Title".into(),
            replace: "Award".into(),
            regex: false,
            case_sensitive: true,
            ..Default::default()
        };
        let preview = preview_search_replace_for_edit(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_genre_prepend.clone()],
                ..Default::default()
            },
            10,
        )
        .unwrap();
        assert_eq!(preview[0].2, "Award, Fantasy, Classic");
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_genre_prepend],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["#genre"],
            serde_json::json!(["Award", "Fantasy", "Classic"])
        );

        // 3. is_names custom column (#editors) joins with " & ", escapes "&", and appends with " & ".
        let sr_editors = SearchReplaceStep {
            field: "title".into(),
            destination: Some("#editors".into()),
            mode: ReplaceMode::Append,
            search: "Original Title".into(),
            replace: "Grace Hopper".into(),
            regex: false,
            case_sensitive: true,
            ..Default::default()
        };
        let preview = preview_search_replace_for_edit(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_editors.clone()],
                ..Default::default()
            },
            10,
        )
        .unwrap();
        assert_eq!(preview[0].1, "Barnes && Noble & Ada Lovelace");
        assert_eq!(
            preview[0].2,
            "Barnes && Noble & Ada Lovelace & Grace Hopper"
        );
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_editors],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["#editors"],
            serde_json::json!(["Barnes & Noble", "Ada Lovelace", "Grace Hopper"])
        );

        // 4. swap_title_author turns authors with "&" into a clean title without doubled "&&".
        let id_swap = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Jane Austen".into(),
                authors: vec!["Simon & Schuster".into()],
                ..Default::default()
            },
        )
        .unwrap();
        apply(
            &root,
            &[id_swap],
            &BulkEdit {
                swap_title_author: true,
                ..Default::default()
            },
        )
        .unwrap();
        let swapped = metadata(&root, id_swap).unwrap();
        assert_eq!(swapped["title"], "Simon & Schuster");
        assert_eq!(swapped["authors"], serde_json::json!(["Jane Austen"]));
    }

    #[test]
    fn unicode_case_folding_in_bulk_tags_merge_and_next_series_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("a.txt");
        std::fs::write(&src, b"body").unwrap();

        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Book 1".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([
                    ("series".into(), "Épopée".into()),
                    ("series_index".into(), "2".into()),
                    ("tags".into(), "Été, Sci-Fi".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Book 2".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("tags".into(), "été, Fantasy".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let lib = crate::library::Library::open(&root).unwrap();
        assert_eq!(lib.next_series_index("épopée"), 3.0);

        // Bulk add/remove tags matches Unicode case-insensitively.
        apply(
            &root,
            &[id1],
            &BulkEdit {
                add_tags: vec!["été".into()],
                remove_tags: vec!["ÉTÉ".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id1).unwrap()["tags"],
            serde_json::json!(["Sci-Fi", "été"])
        );

        // Merge attachments once, even if the selection contains duplicate IDs.
        {
            let data = crate::data_files::BookData::open(&root, id2).unwrap();
            for i in 0..5 {
                data.add(&format!("f{i}.txt"), std::io::Cursor::new(b"hello"), false)
                    .unwrap();
            }
        }
        let report =
            merge_books_with_mode(&root, id1, &[id1, id2, id2], MergeMode::KeepOthers).unwrap();
        assert_eq!(report.merged_books, 1);
        assert_eq!(report.removed_books, 0);
        assert_eq!(
            metadata(&root, id1).unwrap()["tags"],
            serde_json::json!(["Sci-Fi", "été", "Fantasy"])
        );
        let merged_data = crate::data_files::BookData::open(&root, id1)
            .unwrap()
            .list()
            .unwrap();
        assert_eq!(merged_data.len(), 5);
    }

    #[cfg(unix)]
    #[test]
    fn empty_trash_rejects_symlinked_subdirectories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let sentinel = outside.join("keep.txt");
        std::fs::write(&sentinel, b"do not delete").unwrap();

        let caltrash = root.join(".caltrash");
        std::fs::create_dir_all(&caltrash).unwrap();
        std::os::unix::fs::symlink(&outside, caltrash.join("b")).unwrap();

        assert!(empty_trash(&root).is_err());
        assert!(sentinel.is_file());
    }

    #[test]
    fn merge_books_ignores_undefined_custom_datetime_and_linked_fk_update_aborts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();

        crate::custom::create(
            &root,
            "read_date",
            "Read date",
            "datetime",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        let shelf_id = crate::custom::create(
            &root,
            "shelf",
            "Shelf",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();

        let target_src = dir.path().join("Target.txt");
        let source_src = dir.path().join("Source.txt");
        std::fs::write(&target_src, b"target").unwrap();
        std::fs::write(&source_src, b"source").unwrap();
        let (target, _) = crate::import_file(&root, &target_src).unwrap();
        let (source, _) = crate::import_file(&root, &source_src).unwrap();

        // Target has Calibre's undefined date sentinel; source has a valid date.
        let target_fields = BTreeMap::from([
            ("#read_date".to_owned(), "0101-01-01".to_owned()),
            ("#shelf".to_owned(), "Favorites".to_owned()),
        ]);
        crate::edit(&root, target, &target_fields, None).unwrap();
        let source_fields = BTreeMap::from([("#read_date".to_owned(), "2024-05-01".to_owned())]);
        crate::edit(&root, source, &source_fields, None).unwrap();

        merge_books_with_mode(&root, target, &[source], MergeMode::DeleteOthers).unwrap();
        let merged = metadata(&root, target).unwrap();
        assert_eq!(
            crate::display_date(merged["#read_date"].as_str().unwrap_or_default()),
            "2024-05-01",
            "undefined custom datetime sentinel on target must not block real date from source"
        );

        // Linked custom column UPDATE trigger must enforce FK on `value`, not a nonexistent `author` column.
        let db = rusqlite::Connection::open(root.join("metadata.db")).unwrap();
        let link_table = format!("books_custom_column_{shelf_id}_link");
        let err = db
            .execute(
                &format!("UPDATE {link_table} SET value = 999999 WHERE book = ?1"),
                [target],
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("Foreign key violation"),
            "expected FK violation from update trigger, got: {err}"
        );
    }

    #[test]
    fn bulk_search_replace_append_and_prepend_identifiers_with_separator() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Identifiers".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("identifiers".into(), "isbn:9780140449136".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let sr_append = SearchReplaceStep {
            field: "title".into(),
            destination: Some("identifiers".into()),
            mode: ReplaceMode::Append,
            search: "Identifiers".into(),
            replace: "doi:10.1234/abc".into(),
            regex: false,
            case_sensitive: true,
            ..Default::default()
        };
        let preview = preview_search_replace_for_edit(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_append.clone()],
                ..Default::default()
            },
            10,
        )
        .unwrap();
        assert_eq!(preview[0].1, "isbn:9780140449136");
        assert_eq!(preview[0].2, "isbn:9780140449136, doi:10.1234/abc");
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_append],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["identifiers"],
            serde_json::json!({
                "isbn": "9780140449136",
                "doi": "10.1234/abc"
            })
        );

        let sr_prepend = SearchReplaceStep {
            field: "title".into(),
            destination: Some("identifiers".into()),
            mode: ReplaceMode::Prepend,
            search: "Identifiers".into(),
            replace: "asin:B001234567".into(),
            regex: false,
            case_sensitive: true,
            ..Default::default()
        };
        let preview = preview_search_replace_for_edit(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_prepend.clone()],
                ..Default::default()
            },
            10,
        )
        .unwrap();
        assert_eq!(
            preview[0].2,
            "asin:B001234567, doi:10.1234/abc, isbn:9780140449136"
        );
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![sr_prepend],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["identifiers"],
            serde_json::json!({
                "asin": "B001234567",
                "doi": "10.1234/abc",
                "isbn": "9780140449136"
            })
        );
    }

    #[test]
    fn merge_books_skips_os_file_manager_metadata_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Target".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Source".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let dir1 = root.join(metadata(&root, id1).unwrap()["path"].as_str().unwrap());
        let dir2 = root.join(metadata(&root, id2).unwrap()["path"].as_str().unwrap());
        for d in [&dir1, &dir2] {
            for meta_file in [".DS_Store", "._sidecar", "Thumbs.db", "desktop.ini"] {
                std::fs::write(d.join(meta_file), b"junk").unwrap();
            }
        }
        std::fs::create_dir_all(dir2.join("data")).unwrap();
        std::fs::write(dir2.join("data/notes.txt"), b"keep").unwrap();
        std::fs::write(dir2.join("data/.DS_Store"), b"junk").unwrap();

        merge_books_with_mode(&root, id1, &[id2], MergeMode::KeepOthers).unwrap();
        assert!(!dir1.join("merge conflict").exists());
        assert_eq!(std::fs::read(dir1.join("data/notes.txt")).unwrap(), b"keep");
        assert!(!dir1.join("data/.DS_Store").exists());
        let report = crate::check::library(&root).unwrap();
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn copy_extras_skips_mixed_case_root_sidecars_and_keeps_nested_data_files() {
        let dir = tempfile::tempdir().unwrap();
        let src_lib = dir.path().join("SrcLib");
        let dst_lib = dir.path().join("DstLib");
        crate::create(&src_lib).unwrap();
        crate::create(&dst_lib).unwrap();
        crate::custom::create(
            &src_lib,
            "tags2",
            "Tags2",
            "text",
            true,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(
            &dst_lib,
            "tags2",
            "Tags2",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let mut cover = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut cover, image::ImageFormat::Jpeg)
            .unwrap();
        let jpeg = cover.into_inner();

        let target_id = crate::add(
            &src_lib,
            &src,
            &crate::Import {
                title: "Target".into(),
                authors: vec!["Author".into()],
                cover: Some(jpeg.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let source_id = crate::add(
            &src_lib,
            &src,
            &crate::Import {
                title: "Source".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("#tags2".into(), "One, Two".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let target_rel = metadata(&src_lib, target_id).unwrap()["path"]
            .as_str()
            .unwrap()
            .to_owned();
        let target_dir = src_lib.join(&target_rel);
        let source_dir = src_lib.join(
            metadata(&src_lib, source_id).unwrap()["path"]
                .as_str()
                .unwrap(),
        );
        std::fs::rename(
            source_dir.join("metadata.opf"),
            source_dir.join("Metadata.opf"),
        )
        .unwrap();
        std::fs::rename(
            source_dir.join("Source - Author.txt"),
            source_dir.join("Source - Author.TXT"),
        )
        .unwrap();
        std::fs::write(source_dir.join("COVER.JPG"), &jpeg).unwrap();
        std::fs::create_dir_all(source_dir.join("data")).unwrap();
        std::fs::write(source_dir.join("data/cover.jpg"), b"nested-cover").unwrap();
        std::fs::write(source_dir.join("data/metadata.opf"), b"nested-opf").unwrap();

        let copied = copy_to_library(&src_lib, &dst_lib, &[source_id], false).unwrap();
        assert_eq!(copied.copied_books, 1);
        assert!(copied.errors.is_empty(), "{:?}", copied.errors);
        let dst_opened = crate::library::Library::open(&dst_lib).unwrap();
        let dst_id = dst_opened.books[0].id;
        let dst_meta = metadata(&dst_lib, dst_id).unwrap();
        assert_eq!(dst_meta["#tags2"], "One, Two");
        let dst_dir = dst_lib.join(dst_meta["path"].as_str().unwrap());
        assert!(!dst_dir.join("merge conflict").exists());
        let dst_names: Vec<String> = std::fs::read_dir(&dst_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !dst_names
                .iter()
                .any(|n| n == "COVER.JPG" || n == "Metadata.opf" || n == "Source - Author.TXT"),
            "unexpected mixed-case sidecars or duplicate format in copied book: {dst_names:?}"
        );
        assert_eq!(
            std::fs::read(dst_dir.join("data/cover.jpg")).unwrap(),
            b"nested-cover"
        );
        assert_eq!(
            std::fs::read(dst_dir.join("data/metadata.opf")).unwrap(),
            b"nested-opf"
        );
        let report = crate::check::library(&dst_lib).unwrap();
        assert!(report.is_empty(), "{report:?}");

        merge_books_with_mode(&src_lib, target_id, &[source_id], MergeMode::KeepOthers).unwrap();
        assert!(!target_dir.join("merge conflict").exists());
        let target_names: Vec<String> = std::fs::read_dir(&target_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !target_names
                .iter()
                .any(|n| n == "COVER.JPG" || n == "Metadata.opf" || n == "Source - Author.TXT"),
            "unexpected mixed-case sidecars or duplicate format in merged target: {target_names:?}"
        );
        assert_eq!(
            std::fs::read(target_dir.join("data/cover.jpg")).unwrap(),
            b"nested-cover"
        );
        assert_eq!(
            std::fs::read(target_dir.join("data/metadata.opf")).unwrap(),
            b"nested-opf"
        );
        let src_report = crate::check::library(&src_lib).unwrap();
        let target_label = format!("Target ({target_id})");
        let target_issues: Vec<_> = src_report
            .iter()
            .flat_map(|(kind, rows)| {
                rows.iter()
                    .filter(|(label, path)| {
                        label == &target_label || Path::new(path).starts_with(&target_rel)
                    })
                    .map(move |row| (kind, row))
            })
            .collect();
        assert!(target_issues.is_empty(), "{target_issues:?}");
    }

    #[test]
    fn calibre_921_chained_search_replace_options_preview_and_saved_queries() {
        if !crate::run_with_isolated_config(
            "bulk::tests::calibre_921_chained_search_replace_options_preview_and_saved_queries",
            "BINDERY_BULK_921_SR_CHILD",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "alpha beta".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: BTreeMap::from([
                    ("identifiers".into(), "isbn:9780140449136, keep:ok".into()),
                    ("tags".into(), "Initial".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        // Chained execution:
        // Step 0: replace "beta" -> "gamma" in title ("alpha gamma").
        // Step 1: `{template}` `{title}` -> Upper case into tags with split_result!
        // Step 2: `src_ident="isbn"` -> `dst_ident="doi"` preserving `keep:ok`.
        let spec = BulkEdit {
            search_replace_steps: vec![
                SearchReplaceStep {
                    field: "title".into(),
                    destination: None,
                    mode: ReplaceMode::Replace,
                    search: "beta".into(),
                    replace: "gamma".into(),
                    regex: false,
                    case_sensitive: false,
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "{template}".into(),
                    destination: Some("tags".into()),
                    mode: ReplaceMode::Append,
                    search: r"(\w+)\s+(\w+)".into(),
                    replace: r"\1, \2".into(),
                    regex: true,
                    case_sensitive: false,
                    template: Some("{title}".into()),
                    replace_func: Some(TitleCase::Upper),
                    split_result: true,
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "identifiers".into(),
                    destination: Some("identifiers".into()),
                    mode: ReplaceMode::Replace,
                    search: r"^978(.*)$".into(),
                    replace: r"10.1000/\1".into(),
                    regex: true,
                    src_ident: Some("isbn".into()),
                    dst_ident: Some("doi".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let preview = preview_search_replace_for_edit(&lib, &[id], &spec, 5).unwrap();
        assert_eq!(preview.len(), 1);
        assert!(preview[0].2.contains("doi:10.1000/0140449136"));
        assert!(preview[0].2.contains("keep:ok"));

        let multi_preview = preview_search_replace_steps(&lib, &[id], &spec, 5).unwrap();
        assert_eq!(multi_preview.len(), 3);
        assert_eq!(multi_preview[0].1, "title");
        assert_eq!(multi_preview[0].3, "alpha gamma");
        assert_eq!(multi_preview[1].1, "tags");
        assert_eq!(multi_preview[1].3, "Initial, ALPHA, GAMMA");
        assert_eq!(multi_preview[2].1, "identifiers");

        let report = apply(&lib, &[id], &spec).unwrap();
        assert_eq!(report.updated, 1);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let meta = metadata(&lib, id).unwrap();
        assert_eq!(meta["title"], "alpha gamma");
        let tags: Vec<&str> = meta["tags"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(tags, vec!["Initial", "ALPHA", "GAMMA"]);
        assert_eq!(meta["identifiers"]["isbn"], "9780140449136");
        assert_eq!(meta["identifiers"]["doi"], "10.1000/0140449136");
        assert_eq!(meta["identifiers"]["keep"], "ok");

        // Saved search & replace queries roundtrip in Calibre's `search_replace_queries.json` format.
        let presets = vec![
            SavedSearchReplace {
                name: "TemplateToTags".into(),
                step: spec.search_replace_steps[1].clone(),
            },
            SavedSearchReplace {
                name: "IsbnToDoi".into(),
                step: spec.search_replace_steps[2].clone(),
            },
        ];
        save_search_replace_queries(&presets).unwrap();
        let loaded = load_search_replace_queries();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].name, "IsbnToDoi");
        assert_eq!(loaded[0].step, presets[1].step);
        assert_eq!(loaded[1].name, "TemplateToTags");
        assert_eq!(loaded[1].step, presets[0].step);
    }

    #[test]
    fn rename_category_series_merge_honors_series_index_auto_increment_tweak() {
        if !crate::run_with_isolated_config(
            "bulk::tests::rename_category_series_merge_honors_series_index_auto_increment_tweak",
            "BINDERY_BULK_921_SERIES_MERGE_CHILD",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();

        let add_series_book = |title: &str, series: &str, idx: &str| {
            crate::add(
                &lib,
                &src,
                &crate::Import {
                    title: title.into(),
                    authors: vec!["Author".into()],
                    fields: BTreeMap::from([
                        ("series".into(), series.into()),
                        ("series_index".into(), idx.into()),
                    ]),
                    ..Default::default()
                },
            )
            .unwrap()
        };

        let _a1 = add_series_book("A1", "SerA", "2.0");
        let b1 = add_series_book("B1", "SerB", "1.0");
        // Default tweak (`next`): merging SerB into existing SerA sets index to floor(2.0)+1 = 3.0.
        assert_eq!(
            rename_category(&lib, "series", "SerB", Some("SerA")).unwrap(),
            1
        );
        assert_eq!(metadata(&lib, b1).unwrap()["series"], "SerA");
        assert_eq!(metadata(&lib, b1).unwrap()["series_index"], 3.0);

        // Non-merge rename to a brand-new series preserves original series_index.
        let c1 = add_series_book("C1", "SerC", "5.5");
        assert_eq!(
            rename_category(&lib, "series", "SerC", Some("BrandNew")).unwrap(),
            1
        );
        assert_eq!(metadata(&lib, c1).unwrap()["series_index"], 5.5);

        // With `series_index_auto_increment = "no_change"`, merge keeps original index.
        let cfg = crate::preferences::config_dir().unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("tweaks.json"),
            r#"{"series_index_auto_increment": "no_change"}"#,
        )
        .unwrap();
        let d1 = add_series_book("D1", "SerD", "1.5");
        assert_eq!(
            rename_category(&lib, "series", "SerD", Some("SerA")).unwrap(),
            1
        );
        assert_eq!(metadata(&lib, d1).unwrap()["series_index"], 1.5);

        // With `series_index_auto_increment = "first_free"`, SerA has [1.5, 2.0, 3.0] -> picks 1.0!
        std::fs::write(
            cfg.join("tweaks.json"),
            r#"{"series_index_auto_increment": "first_free"}"#,
        )
        .unwrap();
        let e1 = add_series_book("E1", "SerE", "9.0");
        assert_eq!(
            rename_category(&lib, "series", "SerE", Some("SerA")).unwrap(),
            1
        );
        assert_eq!(metadata(&lib, e1).unwrap()["series_index"], 1.0);

        // With `series_index_auto_increment = "const"`, merge sets 1.0.
        std::fs::write(
            cfg.join("tweaks.json"),
            r#"{"series_index_auto_increment": "const"}"#,
        )
        .unwrap();
        let f1 = add_series_book("F1", "SerF", "7.0");
        assert_eq!(
            rename_category(&lib, "series", "SerF", Some("SerA")).unwrap(),
            1
        );
        assert_eq!(metadata(&lib, f1).unwrap()["series_index"], 1.0);
    }

    #[test]
    fn author_merge_keeps_the_first_credit_and_deduplicates_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "test").unwrap();
        let add = |title: &str, authors: &[&str]| {
            crate::add(
                &lib,
                &src,
                &crate::Import {
                    title: title.into(),
                    authors: authors.iter().map(|s| s.to_string()).collect(),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let first = add("One", &["Ada", "Bob"]);
        let both = add("Two", &["Ada", "Bob", "Grace"]);
        let reversed = add("Three", &["Grace", "Bob", "Ada"]);
        assert_eq!(
            rename_category(&lib, "authors", "Ada", Some("Grace")).unwrap(),
            3
        );
        for id in [first, both, reversed] {
            assert_eq!(
                metadata(&lib, id).unwrap()["authors"],
                serde_json::json!(["Grace", "Bob"])
            );
        }
    }

    #[test]
    fn rename_category_preserves_id_link_notes_custom_and_user_categories() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        crate::custom::create(&lib, "genre", "Genre", "text", true, serde_json::json!({})).unwrap();
        let src = dir.path().join("b.txt");
        std::fs::write(&src, b"text").unwrap();
        let id1 = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "One".into(),
                authors: vec!["Ada".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "Solar".into()),
                    ("#genre".into(), "OldGenre".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Two".into(),
                authors: vec!["Grace".into()],
                fields: BTreeMap::from([("tags".into(), "Light".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let solar_id_before: i64 = {
            let db = crate::connect(&lib).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', ?1)",
                [r##"{"Favs": [["Solar", "tags", 0], ["OldGenre", "#genre", 0]]}"##],
            )
            .unwrap();
            db.query_row("SELECT id FROM tags WHERE name='Solar'", [], |r| r.get(0))
                .unwrap()
        };
        crate::links::set(&lib, "tags", "Solar", "https://example.org/solar").unwrap();
        crate::notes::set(&lib, "tags", "Solar", "<p>Solar note</p>", None).unwrap();

        let backups = lib.join(".calnotes/backup/tags");
        let old_backup = backups.join(solar_id_before.to_string());
        let original = std::fs::read(&old_backup).unwrap();
        // A failed note write must roll the category and its links back too.
        std::fs::rename(&backups, backups.with_extension("saved")).unwrap();
        std::fs::write(&backups, b"not a directory").unwrap();
        assert!(rename_category(&lib, "tags", "Solar", Some("Helios")).is_err());
        assert_eq!(
            metadata(&lib, id1).unwrap()["tags"],
            serde_json::json!(["Solar"])
        );
        std::fs::remove_file(&backups).unwrap();
        std::fs::rename(backups.with_extension("saved"), &backups).unwrap();
        assert_eq!(std::fs::read(&old_backup).unwrap(), original);

        // 1) In-place rename Solar -> Helios preserves row id, link, note, and updates user_categories.
        assert_eq!(
            rename_category(&lib, "tags", "Solar", Some("Helios")).unwrap(),
            1
        );
        let helios_id: i64 = crate::connect_read(&lib)
            .unwrap()
            .query_row("SELECT id FROM tags WHERE name='Helios'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(helios_id, solar_id_before);
        assert!(
            std::fs::read_to_string(&old_backup)
                .unwrap()
                .ends_with("\0\x1c\0Helios")
        );
        assert_eq!(
            crate::links::get(&lib, "tags", "Helios")
                .unwrap()
                .as_deref(),
            Some("https://example.org/solar")
        );
        assert_eq!(
            crate::notes::get(&lib, "tags", "Helios")
                .unwrap()
                .unwrap()
                .html,
            "<p>Solar note</p>"
        );
        let opened = crate::library::Library::open(&lib).unwrap();
        assert!(
            opened.user_categories["Favs"]
                .iter()
                .any(|(v, c, _)| v == "Helios" && c == "tags")
        );

        // 2) Merge Helios -> Light transfers link & note when Light has neither.
        assert_eq!(
            rename_category(&lib, "tags", "Helios", Some("Light")).unwrap(),
            1
        );
        assert_eq!(
            crate::links::get(&lib, "tags", "Light").unwrap().as_deref(),
            Some("https://example.org/solar")
        );
        assert_eq!(
            crate::notes::get(&lib, "tags", "Light")
                .unwrap()
                .unwrap()
                .html,
            "<p>Solar note</p>"
        );
        assert_eq!(
            metadata(&lib, id1).unwrap()["tags"],
            serde_json::json!(["Light"])
        );
        assert_eq!(
            metadata(&lib, id2).unwrap()["tags"],
            serde_json::json!(["Light"])
        );

        assert!(!old_backup.exists());
        let moved = std::fs::read_dir(&backups)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(
            std::fs::read_to_string(&moved)
                .unwrap()
                .ends_with("\0\x1c\0Light")
        );
        assert!(crate::notes::delete(&lib, "tags", "Light").unwrap());
        assert!(!moved.exists());

        // 3) Normalized custom column rename updates book + user_categories.
        assert_eq!(
            rename_category(&lib, "#genre", "OldGenre", Some("NewGenre")).unwrap(),
            1
        );
        assert_eq!(
            metadata(&lib, id1).unwrap()["#genre"],
            serde_json::json!(["NewGenre"])
        );
        let opened2 = crate::library::Library::open(&lib).unwrap();
        assert!(
            opened2.user_categories["Favs"]
                .iter()
                .any(|(v, c, _)| v == "NewGenre" && c == "#genre")
        );
    }

    #[test]
    fn bulk_edit_timestamp_comments_swapcase_transforms_and_merge_only_formats() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let f_txt = dir.path().join("a.txt");
        let f_md = dir.path().join("b.md");
        std::fs::write(&f_txt, b"txt").unwrap();
        std::fs::write(&f_md, b"md").unwrap();

        let id1 = crate::add(
            &lib,
            &f_txt,
            &crate::Import {
                title: "Hello World".into(),
                authors: vec!["ada lovelace".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "sci-fi/space, Old, keepme".into()),
                    ("publisher".into(), "old press".into()),
                    ("series".into(), "my-series".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &lib,
            &f_md,
            &crate::Import {
                title: "Source Book".into(),
                authors: vec!["Other Author".into()],
                fields: BTreeMap::from([("tags".into(), "SourceOnlyTag".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let spec = BulkEdit {
            timestamp: Some("2025-07-04 12:00:00+00:00".into()),
            comments: Some("<p>Bulk comment</p>".into()),
            title_case: Some(TitleCase::SwapCase),
            transform_tags: vec![
                TransformRule {
                    action: TransformAction::Keep,
                    match_type: TransformMatch::OneOf,
                    query: "keepme".into(),
                    replace: String::new(),
                },
                TransformRule {
                    action: TransformAction::Split,
                    match_type: TransformMatch::Has,
                    query: "/".into(),
                    replace: "/".into(),
                },
                TransformRule {
                    action: TransformAction::Remove,
                    match_type: TransformMatch::OneOf,
                    query: "old".into(),
                    replace: String::new(),
                },
                TransformRule {
                    action: TransformAction::Upper,
                    match_type: TransformMatch::OneOf,
                    query: "space".into(),
                    replace: String::new(),
                },
            ],
            transform_authors: vec![TransformRule {
                action: TransformAction::Capitalize,
                match_type: TransformMatch::Has,
                query: "ada".into(),
                replace: String::new(),
            }],
            transform_publisher: vec![TransformRule {
                action: TransformAction::TitleCase,
                match_type: TransformMatch::Has,
                query: "press".into(),
                replace: String::new(),
            }],
            transform_series: vec![TransformRule {
                action: TransformAction::Replace,
                match_type: TransformMatch::Matches,
                query: r"my-(\w+)".into(),
                replace: r"The \1".into(),
            }],
            ..Default::default()
        };
        let rep = apply(&lib, &[id1], &spec).unwrap();
        assert_eq!(rep.updated, 1);
        assert!(rep.errors.is_empty(), "{:?}", rep.errors);
        let m1 = metadata(&lib, id1).unwrap();
        assert_eq!(m1["title"], "hELLO wORLD");
        assert_eq!(m1["timestamp"], "2025-07-04 12:00:00+00:00");
        assert_eq!(m1["comments"], "<p>Bulk comment</p>");
        assert_eq!(m1["authors"], serde_json::json!(["Ada Lovelace"]));
        assert_eq!(m1["tags"], serde_json::json!(["sci-fi", "SPACE", "keepme"]));
        assert_eq!(m1["publisher"], "Old Press");
        assert_eq!(m1["series"], "The series");

        // Clear timestamp works too.
        apply(
            &lib,
            &[id1],
            &BulkEdit {
                clear_timestamp: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&lib, id1).unwrap()["timestamp"],
            crate::UNDEFINED_DATE
        );

        // MergeMode::OnlyFormatsDeleteOthers merges MD format into id1 WITHOUT adding SourceOnlyTag,
        // and deletes id2 to trash.
        let mrep =
            merge_books_with_mode(&lib, id1, &[id2], MergeMode::OnlyFormatsDeleteOthers).unwrap();
        assert_eq!(mrep.added_formats, 1);
        assert_eq!(mrep.removed_books, 1);
        let after = metadata(&lib, id1).unwrap();
        assert_eq!(after["formats"], serde_json::json!(["MD", "TXT"]));
        assert_eq!(
            after["tags"],
            serde_json::json!(["sci-fi", "SPACE", "keepme"])
        );
        assert_eq!(crate::library::Library::open(&lib).unwrap().books.len(), 1);
    }

    #[test]
    fn save_search_replace_queries_preserves_calibre_fields_and_non_object_entries() {
        if !crate::run_with_isolated_config(
            "bulk::tests::save_search_replace_queries_preserves_calibre_fields_and_non_object_entries",
            "BINDERY_SR_MERGE_PRESERVE_CHILD",
        ) {
            return;
        }
        let cfg = crate::preferences::config_dir().unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("search_replace_queries.json"),
            serde_json::json!({
                "__version__": 1,
                "KeepMe": {
                    "name": "KeepMe",
                    "results_count": 25,
                    "starting_from": 3,
                    "multiple_separator": " ::: ",
                    "search_field": "title",
                    "search_mode": "Character match",
                    "search_for": "old",
                    "replace_with": "new",
                    "destination_field": "title",
                    "replace_mode": "Replace field"
                }
            })
            .to_string(),
        )
        .unwrap();

        let mut loaded = load_search_replace_queries();
        assert_eq!(loaded.len(), 1);
        loaded[0].step.replace = "newer".into();
        save_search_replace_queries(&loaded).unwrap();

        let raw: Value = serde_json::from_str(
            &std::fs::read_to_string(cfg.join("search_replace_queries.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(raw["__version__"], 1);
        assert_eq!(raw["KeepMe"]["name"], "KeepMe");
        assert_eq!(raw["KeepMe"]["results_count"], 25);
        assert_eq!(raw["KeepMe"]["starting_from"], 3);
        assert_eq!(raw["KeepMe"]["multiple_separator"], " ::: ");
        assert_eq!(raw["KeepMe"]["replace_with"], "newer");
    }

    #[test]
    fn transform_single_value_fields_preserve_commas_in_replace_and_one_of() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Rust Systems".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: BTreeMap::from([
                    ("publisher".into(), "OReilly".into()),
                    ("series".into(), "Part 1, The Beginning".into()),
                    ("tags".into(), "OldTag".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        // Single-value Replace must not split comma-containing publisher/series names,
        // and OneOf/NotOneOf must match comma-containing single values verbatim.
        apply(
            &lib,
            &[id],
            &BulkEdit {
                transform_publisher: vec![TransformRule {
                    action: TransformAction::Replace,
                    match_type: TransformMatch::OneOf,
                    query: "OReilly".into(),
                    replace: "O'Reilly Media, Inc.".into(),
                }],
                transform_series: vec![TransformRule {
                    action: TransformAction::Replace,
                    match_type: TransformMatch::OneOf,
                    query: "Part 1, The Beginning".into(),
                    replace: "Book One, Revised Edition".into(),
                }],
                transform_tags: vec![TransformRule {
                    action: TransformAction::Replace,
                    match_type: TransformMatch::OneOf,
                    query: "OldTag, OtherTag".into(),
                    replace: "Tech, Systems".into(),
                }],
                ..Default::default()
            },
        )
        .unwrap();

        let meta = metadata(&lib, id).unwrap();
        assert_eq!(meta["publisher"], "O'Reilly Media, Inc.");
        assert_eq!(meta["series"], "Book One, Revised Edition");
        assert_eq!(meta["tags"], serde_json::json!(["Tech", "Systems"]));

        // OneOf & NotOneOf on comma-containing publisher match verbatim in Single mode.
        let not_one_of_out = apply_transform_rules(
            &["Little, Brown".to_owned()],
            &[TransformRule {
                action: TransformAction::Replace,
                match_type: TransformMatch::NotOneOf,
                query: "Little, Brown".into(),
                replace: "WRONG".into(),
            }],
            TransformTarget::Single,
        )
        .unwrap();
        assert_eq!(not_one_of_out, vec!["Little, Brown".to_owned()]);

        let one_of_out = apply_transform_rules(
            &["Little, Brown".to_owned()],
            &[TransformRule {
                action: TransformAction::Replace,
                match_type: TransformMatch::OneOf,
                query: "Little, Brown".into(),
                replace: "Little, Brown and Company".into(),
            }],
            TransformTarget::Single,
        )
        .unwrap();
        assert_eq!(one_of_out, vec!["Little, Brown and Company".to_owned()]);
    }

    #[test]
    fn pass2_transform_anchoring_terminal_case_self_retrigger_titlecase_and_ident_commas() {
        // 3. Start-anchored Matches/NotMatches + unanchored replace_all.
        let regex_out = apply_transform_rules(
            &["foo baz foo".to_owned(), "baz foo".to_owned()],
            &[TransformRule {
                action: TransformAction::Replace,
                match_type: TransformMatch::Matches,
                query: "foo".into(),
                replace: "bar".into(),
            }],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(regex_out, vec!["bar baz bar", "baz foo"]);

        let not_matches_out = apply_transform_rules(
            &["foo baz".to_owned(), "baz foo".to_owned()],
            &[TransformRule {
                action: TransformAction::Remove,
                match_type: TransformMatch::NotMatches,
                query: "foo".into(),
                replace: String::new(),
            }],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(not_matches_out, vec!["foo baz"]);

        // 11. Terminal case actions stop before later rules.
        let terminal_out = apply_transform_rules(
            &["SciFi".to_owned(), "History".to_owned()],
            &[
                TransformRule {
                    action: TransformAction::Lower,
                    match_type: TransformMatch::OneOf,
                    query: "scifi".into(),
                    replace: String::new(),
                },
                TransformRule {
                    action: TransformAction::Upper,
                    match_type: TransformMatch::OneOf,
                    query: "history".into(),
                    replace: String::new(),
                },
                TransformRule {
                    action: TransformAction::Remove,
                    match_type: TransformMatch::Has,
                    query: "i".into(),
                    replace: String::new(),
                },
            ],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(terminal_out, vec!["scifi", "HISTORY"]);

        // 11. Self-retriggering Replace strips repeated prefixes, caps depth at 20,
        // and emits immediately when case-folded output equals input.
        let retrigger_out = apply_transform_rules(
            &["aaab".to_owned()],
            &[TransformRule {
                action: TransformAction::Replace,
                match_type: TransformMatch::Matches,
                query: "^a".into(),
                replace: String::new(),
            }],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(retrigger_out, vec!["b"]);

        let case_same_out = apply_transform_rules(
            &["scifi".to_owned()],
            &[
                TransformRule {
                    action: TransformAction::Replace,
                    match_type: TransformMatch::OneOf,
                    query: "scifi".into(),
                    replace: "SciFi".into(),
                },
                TransformRule {
                    action: TransformAction::Remove,
                    match_type: TransformMatch::OneOf,
                    query: "scifi".into(),
                    replace: String::new(),
                },
            ],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(case_same_out, vec!["SciFi"]);

        let depth_cap_out = apply_transform_rules(
            &["a".to_owned()],
            &[TransformRule {
                action: TransformAction::Replace,
                match_type: TransformMatch::Matches,
                query: "^a".into(),
                replace: "aa".into(),
            }],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(depth_cap_out, vec!["a".repeat(21)]);

        // 13. calibre_titlecase preserves ALL-CAPS dotted initials while handling lowercase abbrevs.
        assert_eq!(
            format_title_case("THE F.B.I. STORY", TitleCase::Title),
            "The F.B.I. Story"
        );
        assert_eq!(
            format_title_case("J.R.R. TOLKIEN", TitleCase::Title),
            "J.R.R. Tolkien"
        );
        assert_eq!(
            format_title_case("a guide, e.g. this", TitleCase::Title),
            "A Guide, e.g. This"
        );
        assert_eq!(
            format_title_case("A GUIDE, E.G. THIS", TitleCase::Title),
            "A Guide, e.g. This"
        );

        // 6. evaluate_sr_step preserves commas for single-identifier destination.
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Book".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("tags".into(), "https://example.com/a".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        apply(
            &lib,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![SearchReplaceStep {
                    field: "tags".into(),
                    search: r"(.+)".into(),
                    replace: r"\1,b".into(),
                    destination: Some("identifiers".into()),
                    dst_ident: Some("url".into()),
                    regex: true,
                    split_result: false,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let m = metadata(&lib, id).unwrap();
        assert_eq!(m["identifiers"]["url"], "https://example.com/a,b");
    }

    #[test]
    fn pass3_transform_iter_cap_split_retrigger_whitespace_has_and_whole_ident_commas() {
        // 1. Multiplying rule terminates immediately under the 1000-iteration budget.
        let exploding_out = apply_transform_rules(
            &["a".to_owned()],
            &[TransformRule {
                action: TransformAction::Replace,
                match_type: TransformMatch::Matches,
                query: "^a".into(),
                replace: "aa, aa, aa".into(),
            }],
            TransformTarget::Tags,
        )
        .unwrap();
        assert!(!exploding_out.is_empty());

        // 1. Split with delimiter absent emits tag unchanged and stops before later rules.
        let split_noop = apply_transform_rules(
            &["foo".to_owned()],
            &[
                TransformRule {
                    action: TransformAction::Split,
                    match_type: TransformMatch::OneOf,
                    query: "foo".into(),
                    replace: "/".into(),
                },
                TransformRule {
                    action: TransformAction::Upper,
                    match_type: TransformMatch::OneOf,
                    query: "foo".into(),
                    replace: String::new(),
                },
            ],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(split_noop, vec!["foo"]);

        // 1. Split parts remain eligible for all rules, including the Split rule itself.
        let split_retrigger = apply_transform_rules(
            &["a/b".to_owned()],
            &[
                TransformRule {
                    action: TransformAction::Split,
                    match_type: TransformMatch::Has,
                    query: "/".into(),
                    replace: "/".into(),
                },
                TransformRule {
                    action: TransformAction::Replace,
                    match_type: TransformMatch::OneOf,
                    query: "a".into(),
                    replace: "x/y".into(),
                },
            ],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(split_retrigger, vec!["x", "y", "b"]);

        // 2. Has / NotHas preserve whitespace in rule.query (no .trim()).
        let space_split = apply_transform_rules(
            &["sci fi".to_owned(), "fantasy".to_owned()],
            &[TransformRule {
                action: TransformAction::Split,
                match_type: TransformMatch::Has,
                query: " ".into(),
                replace: " ".into(),
            }],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(space_split, vec!["sci", "fi", "fantasy"]);

        let spaced_dash = apply_transform_rules(
            &["a - b".to_owned(), "a-b".to_owned()],
            &[TransformRule {
                action: TransformAction::Split,
                match_type: TransformMatch::Has,
                query: " - ".into(),
                replace: " - ".into(),
            }],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(spaced_dash, vec!["a", "b", "a-b"]);

        let not_has_space = apply_transform_rules(
            &["sci fi".to_owned(), "fantasy".to_owned()],
            &[TransformRule {
                action: TransformAction::Upper,
                match_type: TransformMatch::NotHas,
                query: " ".into(),
                replace: String::new(),
            }],
            TransformTarget::Tags,
        )
        .unwrap();
        assert_eq!(not_has_space, vec!["sci fi", "FANTASY"]);

        // 4. Whole-field in-place identifiers S&R preserves commas when split_result == false.
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Book".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([(
                    "identifiers".into(),
                    "isbn:9780143127741, url:https://example.com/a".into(),
                )]),
                ..Default::default()
            },
        )
        .unwrap();
        apply(
            &lib,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![SearchReplaceStep {
                    field: "identifiers".into(),
                    search: r"^url:(.+)$".into(),
                    replace: r"url:\1,b".into(),
                    destination: None,
                    regex: true,
                    split_result: false,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let m = metadata(&lib, id).unwrap();
        assert_eq!(m["identifiers"]["url"], "https://example.com/a,b");
        assert_eq!(m["identifiers"]["isbn"], "9780143127741");
    }

    #[test]
    fn pass5_copy_to_library_src_gt_dst_prunes_destination_notes_without_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        let dst_lib = dir.path().join("a_dst");
        let src_lib = dir.path().join("z_src");
        crate::create(&dst_lib).unwrap();
        crate::create(&src_lib).unwrap();
        assert!(
            src_lib.canonicalize().unwrap() > dst_lib.canonicalize().unwrap(),
            "test requires src_root > dst_root to exercise canonical lock ordering"
        );

        let src_file = dir.path().join("book.txt");
        std::fs::write(&src_file, b"body").unwrap();

        // Seed an unreferenced tag with a note and backup in dst_lib so copy_book prunes it.
        let dst_seed_id = crate::add(
            &dst_lib,
            &src_file,
            &crate::Import {
                title: "Seed".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("tags".into(), "OrphanDst".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            crate::notes::set(&dst_lib, "tags", "OrphanDst", "<p>Orphan dst</p>", None).unwrap()
        );
        let orphan_dst_id: i64 = {
            let db = crate::connect(&dst_lib).unwrap();
            let id: i64 = db
                .query_row("SELECT id FROM tags WHERE name='OrphanDst'", [], |r| {
                    r.get(0)
                })
                .unwrap();
            db.execute("DELETE FROM books_tags_link WHERE book = ?1", [dst_seed_id])
                .unwrap();
            id
        };
        let orphan_dst_backup = dst_lib.join(format!(".calnotes/backup/tags/{orphan_dst_id}"));
        assert!(orphan_dst_backup.is_file());

        // Seed a book in src_lib with a tag and note, then move (delete_after = true) to dst_lib.
        let src_id = crate::add(
            &src_lib,
            &src_file,
            &crate::Import {
                title: "Moved Book".into(),
                authors: vec!["Ada".into()],
                fields: BTreeMap::from([("tags".into(), "FreshTag".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            crate::notes::set(&src_lib, "tags", "FreshTag", "<p>Source note</p>", None).unwrap()
        );
        let src_tag_id: i64 = crate::connect_read(&src_lib)
            .unwrap()
            .query_row("SELECT id FROM tags WHERE name='FreshTag'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let src_backup = src_lib.join(format!(".calnotes/backup/tags/{src_tag_id}"));
        assert!(src_backup.is_file());

        let report = copy_to_library(&src_lib, &dst_lib, &[src_id], true).unwrap();
        assert_eq!(report.copied_books, 1);
        assert_eq!(report.deleted_books, 1);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        // Both destination and source orphaned notes/backups were cleaned up under their locks.
        assert!(!orphan_dst_backup.exists());
        assert_eq!(
            crate::notes::get(&dst_lib, "tags", "OrphanDst").unwrap(),
            None
        );
        let dst_notes_count: i64 = rusqlite::Connection::open(dst_lib.join(".calnotes/notes.db"))
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM notes WHERE colname='tags' AND item=?1",
                [orphan_dst_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dst_notes_count, 0);
        assert!(!src_backup.exists());
        assert_eq!(
            crate::notes::get(&src_lib, "tags", "FreshTag").unwrap(),
            None
        );
    }

    #[test]
    fn pass10_bulk_pending_custom_fields_preserve_typed_json_for_template_sr() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        crate::custom::create(&lib, "read", "Read", "bool", false, serde_json::json!({})).unwrap();
        crate::custom::create(
            &lib,
            "myrating",
            "My Rating",
            "rating",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(
            &lib,
            "score",
            "Score",
            "int",
            false,
            serde_json::json!({"number_format": "{0:04d}"}),
        )
        .unwrap();
        crate::custom::create(
            &lib,
            "ratio",
            "Ratio",
            "float",
            false,
            serde_json::json!({"number_format": "{0:.2f}"}),
        )
        .unwrap();
        crate::custom::create(&lib, "note", "Note", "text", false, serde_json::json!({})).unwrap();
        crate::custom::create(&lib, "arc", "Arc", "series", false, serde_json::json!({})).unwrap();
        crate::custom::create(
            &lib,
            "summary",
            "Summary",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Typed Bulk Book".into(),
                authors: vec!["Ada".into()],
                fields: BTreeMap::from([
                    ("#note".into(), "Initial note".into()),
                    ("#arc".into(), "Foundation".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        let spec = BulkEdit {
            custom: BTreeMap::from([
                ("#read".into(), "true".into()),
                ("#myrating".into(), "8".into()),
                ("#score".into(), "42".into()),
                ("#ratio".into(), "3.5".into()),
                ("#note".into(), String::new()),
                ("#arc_index".into(), "2.5".into()),
            ]),
            search_replace_steps: vec![SearchReplaceStep {
                field: "{template}".into(),
                destination: Some("#summary".into()),
                template: Some(
                    "program: strcat(check_yes_no('#read', 0, 0, 1), '|', field('#read'), '|', field('#myrating'), '|', raw_field('#note', 'MISSING'), '|', field('#score'), '|', field('#ratio'), '|', field('#arc_index'))".into(),
                ),
                search: r"^(.+)$".into(),
                replace: r"\1".into(),
                regex: true,
                ..Default::default()
            }],
            ..Default::default()
        };

        let preview = preview_search_replace_for_edit(&lib, &[id], &spec, 10).unwrap();
        assert_eq!(
            preview,
            vec![(id, String::new(), "Yes|Yes|4|MISSING|0042|3.50|2.5".into())]
        );

        let report = apply(&lib, &[id], &spec).unwrap();
        assert_eq!(report.updated, 1);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        let m = metadata_with_definitions(&lib, id, true).unwrap();
        assert_eq!(m["#summary"], "Yes|Yes|4|MISSING|0042|3.50|2.5");
        assert_eq!(m["#read"], serde_json::json!(true));
        assert_eq!(m["#myrating"], serde_json::json!(8));
        assert_eq!(m["#score"], serde_json::json!(42));
        assert_eq!(m["#note"], serde_json::Value::Null);
        assert_eq!(m["#arc_index"], serde_json::json!(2.5));

        // Verify direct metadata_with_pending_fields updates #extra# on custom series index.
        let overlay = metadata_with_pending_fields(
            &m,
            &BTreeMap::from([
                ("#read".into(), "NO".into()),
                ("#arc_index".into(), "7.5".into()),
            ]),
        );
        assert_eq!(overlay["#read"], serde_json::json!(false));
        assert_eq!(
            overlay["user_metadata"]["#read"]["#value#"],
            serde_json::json!(false)
        );
        assert_eq!(overlay["#arc_index"], serde_json::json!(7.5));
        assert_eq!(
            overlay["user_metadata"]["#arc"]["#extra#"],
            serde_json::json!(7.5)
        );
        let cleared = metadata_with_pending_fields(
            &m,
            &BTreeMap::from([("#arc_index".into(), String::new())]),
        );
        assert_eq!(cleared["#arc_index"], serde_json::Value::Null);
        assert_eq!(
            cleared["user_metadata"]["#arc"]["#extra#"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn pass11_bulk_pending_invalidates_composites_and_clears_custom_series_index() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        crate::custom::create(&lib, "arc", "Arc", "series", false, serde_json::json!({})).unwrap();
        crate::custom::create(
            &lib,
            "badge",
            "Badge",
            "composite",
            false,
            serde_json::json!({"composite_template": "{title}|{#arc}|{#arc_index}"}),
        )
        .unwrap();
        crate::custom::create(&lib, "out", "Out", "text", false, serde_json::json!({})).unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Old Title".into(),
                authors: vec!["Ada".into()],
                fields: BTreeMap::from([
                    ("#arc".into(), "Foundation".into()),
                    ("#arc_index".into(), "3.0".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        let spec = BulkEdit {
            custom: BTreeMap::from([("#arc".into(), String::new())]),
            search_replace_steps: vec![
                SearchReplaceStep {
                    field: "title".into(),
                    search: "Old".into(),
                    replace: "New".into(),
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "{template}".into(),
                    destination: Some("#out".into()),
                    template: Some(
                        "program: strcat(field('#badge'), '::', raw_field('#badge'), '::', raw_field('#arc_index', 'NONE'))".into(),
                    ),
                    search: r"^(.+)$".into(),
                    replace: r"\1".into(),
                    regex: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let preview = preview_search_replace_for_edit(&lib, &[id], &spec, 10).unwrap();
        assert_eq!(
            preview,
            vec![(id, String::new(), "New Title||::New Title||::NONE".into())]
        );

        let report = apply(&lib, &[id], &spec).unwrap();
        assert_eq!(report.updated, 1);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let m = metadata_with_definitions(&lib, id, true).unwrap();
        assert_eq!(m["#out"], "New Title||::New Title||::NONE");
    }

    #[test]
    fn pass12_direct_composite_sr_sources_and_pending_series_sort_and_custom_series_default() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        crate::custom::create(&lib, "arc", "Arc", "series", false, serde_json::json!({})).unwrap();
        crate::custom::create(
            &lib,
            "multi_comp",
            "MultiComp",
            "composite",
            true,
            serde_json::json!({"composite_template": "{tags}"}),
        )
        .unwrap();
        crate::custom::create(
            &lib,
            "single_comp",
            "SingleComp",
            "composite",
            false,
            serde_json::json!({"composite_template": "{title}|{series_sort}|{#arc_index}"}),
        )
        .unwrap();
        crate::custom::create(
            &lib,
            "out_tags",
            "OutTags",
            "text",
            true,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(&lib, "out", "Out", "text", false, serde_json::json!({})).unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Old".into(),
                authors: vec!["Ada".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "Alpha, Beta".into()),
                    ("series".into(), "The Expanse".into()),
                    ("languages".into(), "eng".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        // Direct multi-valued composite source + direct single-valued composite source after
        // pending title/series/custom-series edits.
        let spec = BulkEdit {
            series: Some("The Culture".into()),
            custom: BTreeMap::from([("#arc".into(), "Orbit".into())]),
            search_replace_steps: vec![
                SearchReplaceStep {
                    field: "title".into(),
                    search: "Old".into(),
                    replace: "New".into(),
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "#multi_comp".into(),
                    destination: Some("#out_tags".into()),
                    search: r"^(.+)$".into(),
                    replace: r"tag-\1".into(),
                    regex: true,
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "#single_comp".into(),
                    destination: Some("#out".into()),
                    search: r"^(.+)$".into(),
                    replace: r"\1".into(),
                    regex: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let report = apply(&lib, &[id], &spec).unwrap();
        assert_eq!(report.updated, 1);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let m = metadata_with_definitions(&lib, id, true).unwrap();
        assert_eq!(m["#out_tags"], serde_json::json!(["tag-Alpha", "tag-Beta"]));
        assert_eq!(m["#out"], "New|Culture, The|1");

        // Clearing series clears pending series_sort as well.
        let overlay =
            metadata_with_pending_fields(&m, &BTreeMap::from([("series".into(), String::new())]));
        assert_eq!(overlay["series_sort"], "");
    }

    #[test]
    fn pass13_composite_dest_rejected_pending_title_author_sort_and_composite_db_guard() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        crate::custom::create(
            &lib,
            "sorts",
            "Sorts",
            "composite",
            false,
            serde_json::json!({"composite_template": "{title_sort}|{author_sort}"}),
        )
        .unwrap();
        crate::custom::create(
            &lib,
            "db_comp",
            "DbComp",
            "composite",
            false,
            serde_json::json!({"composite_template": "program: book_count('all', 0)"}),
        )
        .unwrap();
        crate::custom::create(&lib, "out", "Out", "text", false, serde_json::json!({})).unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "The Old Book".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: BTreeMap::from([("languages".into(), "eng".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        // 1. Composite destination is rejected in preview (not only on apply).
        let bad_spec = BulkEdit {
            search_replace_steps: vec![SearchReplaceStep {
                field: "#sorts".into(),
                destination: None,
                search: "Old".into(),
                replace: "New".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let err = preview_search_replace_for_edit(&lib, &[id], &bad_spec, 10).unwrap_err();
        assert!(
            err.to_string().contains("read-only"),
            "unexpected error: {err}"
        );

        // 2. Pending title/authors edits update title_sort/author_sort for subsequent direct
        // and composite S&R steps.
        let sort_spec = BulkEdit {
            authors: Some("Frank Herbert".into()),
            search_replace_steps: vec![
                SearchReplaceStep {
                    field: "title".into(),
                    search: "The Old Book".into(),
                    replace: "The Dune".into(),
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "#sorts".into(),
                    destination: Some("#out".into()),
                    search: r"^(.+)$".into(),
                    replace: r"\1".into(),
                    regex: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let preview = preview_search_replace_for_edit(&lib, &[id], &sort_spec, 10).unwrap();
        assert_eq!(
            preview,
            vec![(id, String::new(), "Dune, The|Herbert, Frank".into())]
        );

        // Direct S&R reading title_sort sees freshly recomputed title_sort too.
        let direct_sort_spec = BulkEdit {
            search_replace_steps: vec![
                SearchReplaceStep {
                    field: "title".into(),
                    search: "The Old Book".into(),
                    replace: "The Dune".into(),
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "title_sort".into(),
                    destination: Some("#out".into()),
                    search: r"^(.+)$".into(),
                    replace: r"\1".into(),
                    regex: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let direct_preview =
            preview_search_replace_for_edit(&lib, &[id], &direct_sort_spec, 10).unwrap();
        assert_eq!(
            direct_preview,
            vec![(id, String::new(), "Dune, The".into())]
        );

        // 3. Re-evaluating a composite with pending edits still enforces Stored::for_composite()
        // so book_count() fails with TEMPLATE ERROR under default tweaks.
        let db_comp_spec = BulkEdit {
            search_replace_steps: vec![
                SearchReplaceStep {
                    field: "title".into(),
                    search: "Old".into(),
                    replace: "New".into(),
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "#db_comp".into(),
                    destination: Some("#out".into()),
                    search: r"^(.+)$".into(),
                    replace: r"\1".into(),
                    regex: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let db_preview = preview_search_replace_for_edit(&lib, &[id], &db_comp_spec, 10).unwrap();
        assert!(
            db_preview[0].2.starts_with("TEMPLATE ERROR"),
            "composite re-evaluation must keep in_composite=true guard, got: {:?}",
            db_preview
        );
    }

    #[test]
    fn pass14_languages_only_preserves_title_sort_and_pending_dest_and_custom_series_index() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        crate::custom::create(&lib, "arc", "Arc", "series", false, serde_json::json!({})).unwrap();
        crate::custom::create(&lib, "out", "Out", "text", false, serde_json::json!({})).unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "The Old Book".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: BTreeMap::from([
                    ("languages".into(), "eng".into()),
                    ("#arc".into(), "Foundation".into()),
                    ("#arc_index".into(), "4.0".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        // 1. Languages-only edit must NOT rewrite pending title_sort.
        let lang_only_spec = BulkEdit {
            languages: Some("fra".into()),
            search_replace_steps: vec![SearchReplaceStep {
                field: "title_sort".into(),
                destination: Some("#out".into()),
                search: r"^(.+)$".into(),
                replace: r"\1".into(),
                regex: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let lang_preview =
            preview_search_replace_for_edit(&lib, &[id], &lang_only_spec, 10).unwrap();
        assert_eq!(
            lang_preview,
            vec![(id, String::new(), "Old Book, The".into())]
        );

        // 2. Restoring old title_sort after title edit is not dropped as a no-op.
        let restore_spec = BulkEdit {
            search_replace_steps: vec![
                SearchReplaceStep {
                    field: "title".into(),
                    search: "The Old Book".into(),
                    replace: "The Dune".into(),
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "title_sort".into(),
                    destination: Some("title_sort".into()),
                    search: "Dune, The".into(),
                    replace: "Old Book, The".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let report = apply(&lib, &[id], &restore_spec).unwrap();
        assert_eq!(report.updated, 1);
        let m = metadata_with_definitions(&lib, id, true).unwrap();
        assert_eq!(m["title"], "The Dune");
        assert_eq!(m["title_sort"], "Old Book, The");

        // 3. Direct S&R on #arc_index sees cleared value after clearing #arc.
        let clear_arc_spec = BulkEdit {
            custom: BTreeMap::from([("#arc".into(), String::new())]),
            search_replace_steps: vec![SearchReplaceStep {
                field: "#arc_index".into(),
                destination: Some("#out".into()),
                search: r"^$".into(),
                replace: "CLEARED".into(),
                regex: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let clear_preview =
            preview_search_replace_for_edit(&lib, &[id], &clear_arc_spec, 10).unwrap();
        assert_eq!(clear_preview, vec![(id, String::new(), "CLEARED".into())]);

        // 4. Preview reports derived final_after when an S&R step targeting title_sort or
        // #arc_index did not match, matching what apply() commits.
        let non_matching_title_sort = BulkEdit {
            search_replace_steps: vec![
                SearchReplaceStep {
                    field: "title".into(),
                    search: "The Dune".into(),
                    replace: "The Foundation".into(),
                    ..Default::default()
                },
                SearchReplaceStep {
                    field: "title_sort".into(),
                    destination: Some("title_sort".into()),
                    search: "NO_SUCH_MATCH".into(),
                    replace: "X".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let ts_preview =
            preview_search_replace_for_edit(&lib, &[id], &non_matching_title_sort, 10).unwrap();
        assert_eq!(
            ts_preview,
            vec![(id, "Old Book, The".into(), "Foundation, The".into())]
        );

        let non_matching_arc_idx = BulkEdit {
            custom: BTreeMap::from([("#arc".into(), String::new())]),
            search_replace_steps: vec![SearchReplaceStep {
                field: "#arc_index".into(),
                destination: Some("#arc_index".into()),
                search: "NO_SUCH_MATCH".into(),
                replace: "9".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let arc_preview =
            preview_search_replace_for_edit(&lib, &[id], &non_matching_arc_idx, 10).unwrap();
        assert_eq!(arc_preview, vec![(id, "4.0".into(), String::new())]);

        // 5. Preview mirrors apply()'s post-S&R auto_title_sort / auto_author_sort recomputation.
        let id2 = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Le Monde".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: BTreeMap::from([
                    ("languages".into(), "eng".into()),
                    ("title_sort".into(), "Le Monde".into()),
                    ("author_sort".into(), "Custom Sort".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let auto_ts_spec = BulkEdit {
            languages: Some("fra".into()),
            auto_title_sort: true,
            search_replace_steps: vec![SearchReplaceStep {
                field: "title_sort".into(),
                destination: Some("title_sort".into()),
                search: "NO_SUCH_MATCH".into(),
                replace: "X".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            preview_search_replace_for_edit(&lib, &[id2], &auto_ts_spec, 10).unwrap(),
            vec![(id2, "Le Monde".into(), "Monde, Le".into())]
        );
        let auto_as_spec = BulkEdit {
            auto_author_sort: true,
            search_replace_steps: vec![SearchReplaceStep {
                field: "author_sort".into(),
                destination: Some("author_sort".into()),
                search: "NO_SUCH_MATCH".into(),
                replace: "X".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            preview_search_replace_for_edit(&lib, &[id2], &auto_as_spec, 10).unwrap(),
            vec![(id2, "Custom Sort".into(), "Lovelace, Ada".into())]
        );

        // Clearing authors with auto_author_sort must compute "Unknown" rather than "".
        let clear_authors_spec = BulkEdit {
            authors: Some(String::new()),
            auto_author_sort: true,
            ..Default::default()
        };
        let rep = apply(&lib, &[id2], &clear_authors_spec).unwrap();
        assert!(rep.errors.is_empty(), "{:?}", rep.errors);
        let cleared = crate::metadata(&lib, id2).unwrap();
        assert_eq!(cleared["authors"], serde_json::json!(["Unknown"]));
        assert_eq!(cleared["author_sort"], "Unknown");
    }

    #[test]
    fn rename_category_updates_enumeration_allowed_values() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Lib");
        crate::create(&lib).unwrap();
        crate::custom::create(
            &lib,
            "status",
            "Status",
            "enumeration",
            false,
            serde_json::json!({"enum_values": ["Draft", "Published"]}),
        )
        .unwrap();
        let src = tmp.path().join("book.txt");
        std::fs::write(&src, b"hello").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Book".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("#status".into(), "Draft".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let renamed = rename_category(&lib, "#status", "Draft", Some("Archived")).unwrap();
        assert_eq!(renamed, 1);
        assert_eq!(crate::metadata(&lib, id).unwrap()["#status"], "Archived");

        // Column definition must now allow "Archived" for subsequent edits/parses.
        crate::edit(
            &lib,
            id,
            &BTreeMap::from([("#status".into(), "Archived".into())]),
            None,
        )
        .unwrap();
        let db = crate::connect_read(&lib).unwrap();
        let cols = crate::custom::columns(&db).unwrap();
        let status_col = cols.iter().find(|c| c.key == "#status").unwrap();
        assert_eq!(
            status_col.display["enum_values"],
            serde_json::json!(["Archived", "Published"])
        );

        // Case-differing merge into existing enum value keeps canonical spelling without duplicates.
        let id2 = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Book 2".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("#status".into(), "Published".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        rename_category(&lib, "#status", "Archived", Some("published")).unwrap();
        assert_eq!(crate::metadata(&lib, id).unwrap()["#status"], "Published");
        assert_eq!(crate::metadata(&lib, id2).unwrap()["#status"], "Published");
        let db2 = crate::connect_read(&lib).unwrap();
        let cols2 = crate::custom::columns(&db2).unwrap();
        let status_col2 = cols2.iter().find(|c| c.key == "#status").unwrap();
        assert_eq!(
            status_col2.display["enum_values"],
            serde_json::json!(["Archived", "Published"])
        );

        // Non-ASCII case-insensitive rename replaces the existing entry rather than appending.
        crate::custom::create(
            &lib,
            "etat",
            "État",
            "enumeration",
            false,
            serde_json::json!({"enum_values": ["Ébauche", "Publié"]}),
        )
        .unwrap();
        crate::edit(
            &lib,
            id,
            &BTreeMap::from([("#etat".into(), "Ébauche".into())]),
            None,
        )
        .unwrap();
        rename_category(&lib, "#etat", "ébauche", Some("Fini")).unwrap();
        let db3 = crate::connect_read(&lib).unwrap();
        let cols3 = crate::custom::columns(&db3).unwrap();
        let etat_col = cols3.iter().find(|c| c.key == "#etat").unwrap();
        assert_eq!(
            etat_col.display["enum_values"],
            serde_json::json!(["Fini", "Publié"])
        );

        // Case-only enum rename updates enum_values spelling so subsequent edits remain valid.
        rename_category(&lib, "#etat", "Fini", Some("FINI")).unwrap();
        assert_eq!(crate::metadata(&lib, id).unwrap()["#etat"], "FINI");
        crate::edit(
            &lib,
            id,
            &BTreeMap::from([("#etat".into(), "FINI".into())]),
            None,
        )
        .unwrap();
        let db4 = crate::connect_read(&lib).unwrap();
        let cols4 = crate::custom::columns(&db4).unwrap();
        let etat_col2 = cols4.iter().find(|c| c.key == "#etat").unwrap();
        assert_eq!(
            etat_col2.display["enum_values"],
            serde_json::json!(["FINI", "Publié"])
        );

        // Appending a new value to an enum column with enum_colors keeps enum_colors aligned.
        crate::custom::create(
            &lib,
            "priority",
            "Priority",
            "enumeration",
            false,
            serde_json::json!({
                "enum_values": ["Low", "High"],
                "enum_colors": ["green", "red"]
            }),
        )
        .unwrap();
        let db_raw = crate::connect(&lib).unwrap();
        let prio_col_id: i64 = db_raw
            .query_row(
                "SELECT id FROM custom_columns WHERE label = 'priority'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        db_raw
            .execute(
                &format!("INSERT INTO custom_column_{prio_col_id}(value) VALUES ('Legacy')"),
                [],
            )
            .unwrap();
        let legacy_val_id = db_raw.last_insert_rowid();
        db_raw
            .execute(
                &format!("INSERT INTO books_custom_column_{prio_col_id}_link(book, value) VALUES (?1, ?2)"),
                rusqlite::params![id, legacy_val_id],
            )
            .unwrap();
        drop(db_raw);
        rename_category(&lib, "#priority", "Legacy", Some("Medium")).unwrap();
        let db5 = crate::connect_read(&lib).unwrap();
        let cols5 = crate::custom::columns(&db5).unwrap();
        let prio_col = cols5.iter().find(|c| c.key == "#priority").unwrap();
        assert_eq!(
            prio_col.display["enum_values"],
            serde_json::json!(["Low", "High", "Medium"])
        );
        assert_eq!(
            prio_col.display["enum_colors"],
            serde_json::json!(["green", "red", ""])
        );

        // Renaming to a different-cased existing enum value with no DB row keeps enum_values
        // aligned with the newly written SQLite casing so subsequent edits remain valid.
        rename_category(&lib, "#priority", "Medium", Some("HIGH")).unwrap();
        assert_eq!(crate::metadata(&lib, id).unwrap()["#priority"], "HIGH");
        crate::edit(
            &lib,
            id,
            &BTreeMap::from([("#priority".into(), "HIGH".into())]),
            None,
        )
        .unwrap();
        let db6 = crate::connect_read(&lib).unwrap();
        let cols6 = crate::custom::columns(&db6).unwrap();
        let prio_col2 = cols6.iter().find(|c| c.key == "#priority").unwrap();
        assert_eq!(
            prio_col2.display["enum_values"],
            serde_json::json!(["Low", "HIGH", "Medium"])
        );
    }

    #[test]
    fn convergence_sr_dst_star_character_match_and_src_ident_star() {
        if !crate::run_with_isolated_config(
            "bulk::tests::convergence_sr_dst_star_character_match_and_src_ident_star",
            "BINDERY_CONVERGENCE_SR_CHILD",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "isbn:9780143127741, doi:10.1000/xyz".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("tags".into(), "Old".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        // dst_ident == "*" from a non-identifiers field replaces the full identifier map like Calibre.
        apply(
            &lib,
            &[id],
            &BulkEdit {
                search_replace_steps: vec![SearchReplaceStep {
                    field: "title".into(),
                    destination: Some("identifiers".into()),
                    dst_ident: Some("*".into()),
                    search: r"^(.*)$".into(),
                    replace: r"\1".into(),
                    regex: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let m = metadata(&lib, id).unwrap();
        assert_eq!(m["identifiers"]["isbn"], "9780143127741");
        assert_eq!(m["identifiers"]["doi"], "10.1000/xyz");

        // dst_ident == "*" when source is identifiers is still rejected.
        let err = validate_sr_step(&SearchReplaceStep {
            field: "identifiers".into(),
            destination: Some("identifiers".into()),
            dst_ident: Some("*".into()),
            search: "a".into(),
            regex: true,
            ..Default::default()
        });
        assert!(err.is_err());

        // Character match splits results even when split_result is false, and saved queries default
        // comma_separated=true and ignore residual destination_field/replace_mode in Character match.
        let cfg = crate::preferences::config_dir().unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("search_replace_queries.json"),
            serde_json::to_vec(&serde_json::json!({
                "CharMode": {
                    "search_field": "tags",
                    "search_mode": "Character match",
                    "search_for": "Old",
                    "replace_with": "One, Two",
                    "destination_field": "publisher",
                    "replace_mode": "Append to field",
                    "comma_separated": false
                },
                "RegexDefaultSplit": {
                    "search_field": "tags",
                    "search_mode": "Regular expression",
                    "search_for": ".*",
                    "replace_with": "A, B"
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let loaded = load_search_replace_queries();
        let cm = loaded.iter().find(|q| q.name == "CharMode").unwrap();
        assert!(cm.step.destination.is_none());
        assert_eq!(cm.step.mode, ReplaceMode::Replace);
        assert!(cm.step.split_result);
        let rs = loaded
            .iter()
            .find(|q| q.name == "RegexDefaultSplit")
            .unwrap();
        assert!(rs.step.split_result);

        // Saving a preset with src_ident="*" normalizes s_r_src_ident to "".
        save_search_replace_queries(&[SavedSearchReplace {
            name: "StarSrc".into(),
            step: SearchReplaceStep {
                field: "identifiers".into(),
                destination: Some("identifiers".into()),
                src_ident: Some("*".into()),
                dst_ident: Some("isbn".into()),
                search: "a".into(),
                replace: "b".into(),
                regex: true,
                ..Default::default()
            },
        }])
        .unwrap();
        let raw_json: Value = serde_json::from_slice(
            &std::fs::read(cfg.join("search_replace_queries.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(raw_json["StarSrc"]["s_r_src_ident"], "");
    }
}
