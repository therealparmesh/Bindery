//! Catalogue filtering, sort keys and page selection.
use crate::{Book, Library, PAGE_SIZE, State};
use bindery_catalogue::search::Search;
use rune::TextEdit;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
};

#[derive(Clone, Default)]
pub(crate) struct ExtraCategories {
    pub(crate) identifiers: Vec<(String, usize)>,
    pub(crate) user_categories: Vec<(String, usize)>,
    pub(crate) hierarchical_counts: BTreeMap<(String, String), usize>,
}

pub(crate) struct HierarchyRow {
    pub(crate) full_path: String,
    pub(crate) label: String,
    pub(crate) depth: u8,
    pub(crate) direct_count: usize,
    pub(crate) total_count: usize,
    pub(crate) has_children: bool,
}

struct HierarchyNode {
    segment: String,
    full_path: String,
    direct_count: usize,
    total_count: usize,
    children: Vec<HierarchyNode>,
}

fn hierarchy_split<'a>(item: &'a str, sep: &str) -> Vec<&'a str> {
    if sep.is_empty() || !item.contains(sep) {
        return vec![item];
    }
    let parts: Vec<&str> = item
        .split(sep)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() || parts.join(sep) != item {
        vec![item]
    } else {
        parts
    }
}

fn has_proper_hierarchy_prefix(item: &str, prefix_lower: &str, sep: &str) -> bool {
    let parts = hierarchy_split(item, sep);
    if parts.len() <= 1 {
        return false;
    }
    let mut current = String::new();
    for (idx, part) in parts.iter().take(parts.len() - 1).enumerate() {
        if idx > 0 {
            current.push_str(sep);
        }
        current.push_str(part);
        if current.to_lowercase() == prefix_lower {
            return true;
        }
    }
    false
}

pub(crate) fn has_hierarchical_descendant(
    items: &[(String, usize)],
    prefix: &str,
    sep: &str,
) -> bool {
    let prefix_lower = prefix.to_lowercase();
    items
        .iter()
        .any(|(value, _)| has_proper_hierarchy_prefix(value, &prefix_lower, sep))
}

fn book_field_values<'a>(book: &'a Book, field: &str) -> Vec<&'a str> {
    match field {
        "authors" => book.authors.iter().map(String::as_str).collect(),
        "tags" => book.tags.iter().map(String::as_str).collect(),
        "series" => book.series.as_deref().into_iter().collect(),
        other => book
            .extra
            .get(other)
            .map(|vals| vals.iter().map(String::as_str).collect())
            .unwrap_or_default(),
    }
}

pub(crate) fn is_category_hierarchical(
    lib: &Library,
    field: &str,
    custom_col: Option<&bindery_catalogue::library::CustomColumnSummary>,
) -> bool {
    lib.is_hierarchical(field)
        && !matches!(
            field,
            "authors" | "publisher" | "languages" | "rating" | "formats" | "identifiers" | "news"
        )
        && custom_col.is_none_or(|c| {
            !lib.is_names_column(&c.key)
                && !matches!(
                    c.kind.as_str(),
                    "bool" | "rating" | "datetime" | "int" | "float"
                )
                && !(c.kind == "composite"
                    && matches!(c.composite_sort.as_deref(), Some("number" | "date")))
        })
}

fn is_hierarchical_parent(lib: &Library, field: &str, value: &str) -> bool {
    let custom_col = field
        .starts_with('#')
        .then(|| lib.custom_columns.iter().find(|c| c.key == field))
        .flatten();
    if !is_category_hierarchical(lib, field, custom_col) {
        return false;
    }
    let sep = lib.hierarchy_separator(field);
    let prefix_lower = value.to_lowercase();
    if field == "user_categories" {
        return read_user_category_names(lib)
            .iter()
            .any(|name| has_proper_hierarchy_prefix(name, &prefix_lower, sep));
    }
    lib.books.iter().any(|book| {
        book_field_values(book, field)
            .into_iter()
            .any(|val| has_proper_hierarchy_prefix(val, &prefix_lower, sep))
    })
}

fn finalize_hierarchy_nodes(
    nodes: &mut [HierarchyNode],
    field: &str,
    hierarchical_counts: &BTreeMap<(String, String), usize>,
    sort_by_count: bool,
) {
    for node in nodes.iter_mut() {
        finalize_hierarchy_nodes(
            &mut node.children,
            field,
            hierarchical_counts,
            sort_by_count,
        );
        if node.children.is_empty() {
            node.total_count = node.direct_count;
        } else {
            node.total_count = hierarchical_counts
                .get(&(field.to_owned(), node.full_path.to_lowercase()))
                .copied()
                .unwrap_or_else(|| {
                    node.direct_count + node.children.iter().map(|c| c.total_count).sum::<usize>()
                });
        }
    }
    if sort_by_count {
        nodes.sort_by_key(|a| std::cmp::Reverse(a.total_count));
    }
}

fn filter_hierarchy_nodes(
    nodes: Vec<HierarchyNode>,
    needle: &str,
    ancestor_matched: bool,
) -> Vec<HierarchyNode> {
    if needle.is_empty() || ancestor_matched {
        return nodes;
    }
    let mut out = Vec::new();
    for mut node in nodes {
        let self_matches = node.segment.to_lowercase().contains(needle)
            || node.full_path.to_lowercase().contains(needle);
        node.children = filter_hierarchy_nodes(node.children, needle, self_matches);
        if self_matches || !node.children.is_empty() {
            out.push(node);
        }
    }
    out
}

fn count_hierarchy_values(nodes: &[HierarchyNode]) -> usize {
    nodes
        .iter()
        .map(|n| usize::from(n.direct_count > 0) + count_hierarchy_values(&n.children))
        .sum()
}

fn flatten_hierarchy_nodes(
    nodes: &[HierarchyNode],
    field: &str,
    depth: u8,
    force_expand: bool,
    collapsed: &BTreeSet<(String, String)>,
    out: &mut Vec<HierarchyRow>,
) {
    for node in nodes {
        let has_children = !node.children.is_empty();
        out.push(HierarchyRow {
            full_path: node.full_path.clone(),
            label: node.segment.clone(),
            depth,
            direct_count: node.direct_count,
            total_count: node.total_count,
            has_children,
        });
        if has_children
            && (force_expand || !collapsed.contains(&(field.to_owned(), node.full_path.clone())))
        {
            flatten_hierarchy_nodes(
                &node.children,
                field,
                depth.saturating_add(1),
                force_expand,
                collapsed,
                out,
            );
        }
    }
}

pub(crate) fn build_hierarchy_rows(
    field: &str,
    items: &[(String, usize)],
    sep: &str,
    hierarchical_counts: &BTreeMap<(String, String), usize>,
    needle: &str,
    sort_by_count: bool,
    collapsed: &BTreeSet<(String, String)>,
) -> (Vec<HierarchyRow>, usize) {
    let mut roots: Vec<HierarchyNode> = Vec::new();
    for (val, count) in items {
        let parts = hierarchy_split(val, sep);
        let mut siblings = &mut roots;
        let mut current_path = String::new();
        for (idx, seg) in parts.iter().enumerate() {
            if idx > 0 {
                current_path.push_str(sep);
            }
            current_path.push_str(seg);
            let seg_lower = seg.to_lowercase();
            let pos = if let Some(pos) = siblings
                .iter()
                .position(|n| n.segment.to_lowercase() == seg_lower)
            {
                pos
            } else {
                siblings.push(HierarchyNode {
                    segment: (*seg).to_owned(),
                    full_path: current_path.clone(),
                    direct_count: 0,
                    total_count: 0,
                    children: Vec::new(),
                });
                siblings.len() - 1
            };
            let node = &mut siblings[pos];
            if idx + 1 == parts.len() {
                node.direct_count += *count;
                node.full_path = val.clone();
            }
            siblings = &mut node.children;
        }
    }
    finalize_hierarchy_nodes(&mut roots, field, hierarchical_counts, sort_by_count);
    let filtered = filter_hierarchy_nodes(roots, needle, false);
    let item_count = count_hierarchy_values(&filtered);
    let mut rows = Vec::new();
    flatten_hierarchy_nodes(
        &filtered,
        field,
        0,
        !needle.is_empty(),
        collapsed,
        &mut rows,
    );
    (rows, item_count)
}

pub(crate) fn book_pages(book: &Book) -> Option<i64> {
    book.extra
        .get("pages")?
        .first()?
        .parse::<i64>()
        .ok()
        .filter(|&n| n > 0)
}

fn bare_query_matches_pages(raw: &str) -> bool {
    raw.eq_ignore_ascii_case("true")
        || raw.eq_ignore_ascii_case("false")
        || raw
            .trim_start_matches('=')
            .parse::<i64>()
            .is_ok_and(|n| n > 0)
}

fn lookup_saved_query<'a>(
    map: &'a bindery_catalogue::saved::Searches,
    name: &str,
) -> Option<&'a str> {
    if let Some(q) = map.get(name) {
        return Some(q.as_str());
    }
    let folded = name.to_lowercase();
    map.iter()
        .find(|(k, _)| k.to_lowercase() == folded)
        .map(|(_, v)| v.as_str())
}

fn query_references_pages_inner(
    lib: &Library,
    query: &str,
    visited: &mut BTreeSet<String>,
) -> bool {
    if query.trim().is_empty() {
        return false;
    }
    let mut words: Vec<(String, Option<usize>, bool)> = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut literal = false;
    let mut colon_pos: Option<usize> = None;
    let finish = |word: &mut String,
                  literal: bool,
                  colon_pos: &mut Option<usize>,
                  words: &mut Vec<(String, Option<usize>, bool)>| {
        if !word.is_empty() {
            words.push((std::mem::take(word), colon_pos.take(), literal));
        }
        *colon_pos = None;
    };
    let mut chars = query.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek().is_some_and(|next| {
                matches!(next, '\\' | '"') || (!quoted && matches!(next, '(' | ')'))
            }) =>
            {
                if let Some(escaped) = chars.next() {
                    word.push(escaped);
                }
                literal = true;
            }
            '"' => {
                quoted = !quoted;
                literal = true;
            }
            '(' | ')' if !quoted => {
                finish(&mut word, literal, &mut colon_pos, &mut words);
                literal = false;
            }
            c if c.is_whitespace() && !quoted => {
                finish(&mut word, literal, &mut colon_pos, &mut words);
                literal = false;
            }
            ':' if !quoted => {
                if colon_pos.is_none() {
                    colon_pos = Some(word.len());
                }
                word.push(':');
            }
            c => word.push(c),
        }
    }
    finish(&mut word, literal, &mut colon_pos, &mut words);

    for (text, colon, was_literal) in words {
        if let Some(idx) = colon {
            let field = text[..idx].to_ascii_lowercase();
            let val = &text[idx + 1..];
            match field.as_str() {
                "pages" => return true,
                "all" if bare_query_matches_pages(val) => return true,
                "template" if val.to_ascii_lowercase().contains("pages") => return true,
                "search" => {
                    let name = val.strip_prefix('=').unwrap_or(val);
                    let key = format!("search:{}", name.to_lowercase());
                    if visited.insert(key)
                        && let Some(expanded) = lookup_saved_query(&lib.saved_searches, name)
                        && query_references_pages_inner(lib, expanded, visited)
                    {
                        return true;
                    }
                }
                "vl" => {
                    let name = val.strip_prefix('=').unwrap_or(val);
                    let key = format!("vl:{}", name.to_lowercase());
                    if visited.insert(key)
                        && let Some(expanded) = lookup_saved_query(&lib.virtual_libraries, name)
                        && query_references_pages_inner(lib, expanded, visited)
                    {
                        return true;
                    }
                }
                _ => {}
            }
        } else {
            if !was_literal
                && (text.eq_ignore_ascii_case("and")
                    || text.eq_ignore_ascii_case("or")
                    || text.eq_ignore_ascii_case("not"))
            {
                continue;
            }
            if bare_query_matches_pages(&text) {
                return true;
            }
        }
    }
    false
}

fn query_references_pages(lib: &Library, query: &str) -> bool {
    query_references_pages_inner(lib, query, &mut BTreeSet::new())
}

fn user_category_query(name: &str) -> String {
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"@{escaped}\":true")
}

fn user_category_hierarchical_query(name: &str) -> String {
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"@{escaped}\":.true")
}

fn read_user_category_names(lib: &Library) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut names = Vec::new();
    for key in lib.user_categories.keys() {
        let trimmed = key.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_lowercase()) {
            names.push(trimmed.to_owned());
        }
    }
    for raw in &lib.grouped_search_make_user_categories {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_lowercase()) {
            names.push(trimmed.to_owned());
        }
    }
    names
}

pub(crate) fn collect_extra_categories(lib: &Library, indices: &[usize]) -> ExtraCategories {
    let mut id_counts = BTreeMap::<String, usize>::new();
    for &i in indices {
        let Some(book) = lib.books.get(i) else {
            continue;
        };
        if let Some(ids) = book.extra.get("identifiers") {
            let mut book_schemes = BTreeSet::new();
            for entry in ids {
                if let Some((scheme, _)) = entry.split_once(':') {
                    let key = scheme.trim().to_ascii_lowercase();
                    if !key.is_empty() && book_schemes.insert(key.clone()) {
                        *id_counts.entry(key).or_default() += 1;
                    }
                }
            }
        }
    }
    let mut identifiers: Vec<(String, usize)> = id_counts.into_iter().collect();
    identifiers.sort_by(|(a, _), (b, _)| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));

    let mut user_categories = Vec::new();
    let user_category_names = read_user_category_names(lib);
    for name in &user_category_names {
        let query = lib.search(&user_category_query(name));
        let count = indices
            .iter()
            .filter_map(|&i| lib.books.get(i))
            .filter(|b| query.matches(b))
            .count();
        if count > 0 {
            user_categories.push((name.clone(), count));
        }
    }
    user_categories
        .sort_by(|(a, _), (b, _)| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));

    let mut hierarchical_counts = BTreeMap::<(String, String), usize>::new();
    let mut hierarchical_fields: Vec<String> = ["series", "tags"]
        .into_iter()
        .filter(|f| is_category_hierarchical(lib, f, None))
        .map(str::to_owned)
        .collect();
    for col in &lib.custom_columns {
        if is_category_hierarchical(lib, &col.key, Some(col)) {
            hierarchical_fields.push(col.key.clone());
        }
    }
    for field in &hierarchical_fields {
        let sep = lib.hierarchy_separator(field);
        for &i in indices {
            let Some(book) = lib.books.get(i) else {
                continue;
            };
            let mut book_prefixes = BTreeSet::new();
            for val in book_field_values(book, field) {
                if val.is_empty() {
                    continue;
                }
                let parts = hierarchy_split(val, sep);
                let mut prefix = String::new();
                for (idx, seg) in parts.iter().enumerate() {
                    if idx > 0 {
                        prefix.push_str(sep);
                    }
                    prefix.push_str(seg);
                    book_prefixes.insert(prefix.to_lowercase());
                }
            }
            for pref in book_prefixes {
                *hierarchical_counts
                    .entry((field.clone(), pref))
                    .or_default() += 1;
            }
        }
    }
    if lib.is_hierarchical("user_categories") {
        let sep = lib.hierarchy_separator("user_categories");
        let mut parent_prefixes = BTreeSet::new();
        for (name, _) in &user_categories {
            let parts = hierarchy_split(name, sep);
            if parts.len() > 1 {
                let mut prefix = String::new();
                for (idx, seg) in parts.iter().take(parts.len() - 1).enumerate() {
                    if idx > 0 {
                        prefix.push_str(sep);
                    }
                    prefix.push_str(seg);
                    parent_prefixes.insert(prefix.clone());
                }
            }
        }
        for prefix in parent_prefixes {
            let query = lib.search(&user_category_hierarchical_query(&prefix));
            let count = indices
                .iter()
                .filter_map(|&i| lib.books.get(i))
                .filter(|b| query.matches(b))
                .count();
            hierarchical_counts.insert(("user_categories".into(), prefix.to_lowercase()), count);
        }
    }

    ExtraCategories {
        identifiers,
        user_categories,
        hierarchical_counts,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sort {
    Title,
    Author,
    Series,
    Date,
    Rating,
    Pages,
    Format,
}

impl Sort {
    pub(crate) const ALL: [Self; 7] = [
        Self::Title,
        Self::Author,
        Self::Series,
        Self::Date,
        Self::Rating,
        Self::Pages,
        Self::Format,
    ];

    // Table identifiers remain stable even if display labels change.
    pub(crate) fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Title => ("title", "Title"),
            Self::Author => ("author", "Author"),
            Self::Series => ("series", "Series"),
            Self::Date => ("date", "Date added"),
            Self::Rating => ("rating", "Rating"),
            Self::Pages => ("pages", "Pages"),
            Self::Format => ("format", "Format"),
        }
    }

    pub(crate) fn label(self) -> &'static str {
        self.names().1
    }

    pub(crate) fn descending_by_default(self) -> bool {
        matches!(self, Self::Date | Self::Rating | Self::Pages)
    }

    fn sort(self, books: &[Book], indices: &mut [usize]) {
        match self {
            Self::Title => indices.sort_by_cached_key(|&i| {
                let book = &books[i];
                field(book, "title_sort")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&book.title)
                    .to_lowercase()
            }),
            Self::Author => indices.sort_by_cached_key(|&i| {
                let book = &books[i];
                field(book, "author_sort")
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_lowercase)
                    .unwrap_or_else(|| book.authors.join(" & ").to_lowercase())
            }),
            Self::Series => indices.sort_by(|&a, &b| compare_series(&books[a], &books[b])),
            Self::Date => indices.sort_by_cached_key(|&i| field(&books[i], "date")),
            Self::Rating => indices.sort_by(|&a, &b| {
                let (a, b) = (&books[a], &books[b]);
                number(a, "rating", 0.)
                    .total_cmp(&number(b, "rating", 0.))
                    .then_with(|| compare_titles(a, b))
            }),
            Self::Pages => indices.sort_by(|&a, &b| {
                let (a, b) = (&books[a], &books[b]);
                book_pages(a)
                    .unwrap_or(0)
                    .cmp(&book_pages(b).unwrap_or(0))
                    .then_with(|| compare_titles(a, b))
            }),
            Self::Format => indices.sort_by_cached_key(|&i| {
                books[i]
                    .formats
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
                    .to_lowercase()
            }),
        }
    }
}

fn field<'a>(book: &'a Book, key: &str) -> Option<&'a str> {
    book.extra.get(key)?.first().map(String::as_str)
}

fn number(book: &Book, key: &str, default: f64) -> f64 {
    field(book, key)
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn compare_titles(a: &Book, b: &Book) -> Ordering {
    a.title.to_lowercase().cmp(&b.title.to_lowercase())
}

fn compare_series(a: &Book, b: &Book) -> Ordering {
    let key = |book: &Book, name: &str| {
        field(book, "series_sort")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(name)
            .to_lowercase()
    };
    let index = |book: &Book| number(book, "series_index", f64::INFINITY);
    match (&a.series, &b.series) {
        (Some(sa), Some(sb)) => key(a, sa)
            .cmp(&key(b, sb))
            .then_with(|| index(a).total_cmp(&index(b)))
            .then_with(|| compare_titles(a, b)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => compare_titles(a, b),
    }
}

fn escape_regex(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 4);
    for ch in value.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub(crate) fn exact_match(field: &str, value: &str) -> String {
    if value.starts_with('.') {
        let escaped = escape_regex(value)
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        return format!("{field}:\"~^{escaped}$\"");
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("{field}:\"={escaped}\"")
}

fn hierarchical_match(field: &str, value: &str, sep: &str) -> String {
    if value.starts_with('.') {
        let v_re = escape_regex(value);
        let s_re = escape_regex(sep);
        let escaped = format!("~^{v_re}(?:{s_re}|$)")
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        return format!("{field}:\"{escaped}\"");
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("{field}:\"=.{escaped}\"")
}

pub(crate) fn tag_query(lib: &Library, field: &str, value: &str) -> String {
    if field == "rating" {
        return format!("rating:={value}");
    }
    if field == "identifiers" {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
        return format!("identifiers:\"={escaped}:true\"");
    }
    if field == "user_categories" {
        if is_hierarchical_parent(lib, field, value) {
            return user_category_hierarchical_query(value);
        }
        return user_category_query(value);
    }
    if !field.starts_with('#') {
        if is_hierarchical_parent(lib, field, value) {
            return hierarchical_match(field, value, lib.hierarchy_separator(field));
        }
        return exact_match(field, value);
    }
    let col = lib.custom_columns.iter().find(|c| c.key == field);
    let kind = col.map(|c| c.kind.as_str());
    match kind {
        Some("bool") => match value {
            "1" | "true" | "True" => format!("{field}:yes"),
            "0" | "false" | "False" => format!("{field}:no"),
            _ => format!("{field}:blank"),
        },
        Some("int" | "float") => format!("{field}:={value}"),
        Some("composite")
            if col
                .and_then(|c| c.composite_sort.as_deref())
                .is_some_and(|s| s == "number") =>
        {
            let trimmed = value.trim();
            let trimmed_lower = trimmed.to_lowercase();
            if !trimmed.is_empty()
                && !trimmed.chars().any(char::is_whitespace)
                && trimmed.parse::<f64>().is_ok_and(f64::is_finite)
            {
                format!("{field}:={trimmed}")
            } else if trimmed_lower.len() > 1
                && trimmed_lower
                    .as_bytes()
                    .last()
                    .is_some_and(|b| matches!(b, b'k' | b'm' | b'g'))
                && trimmed_lower[..trimmed_lower.len() - 1]
                    .trim()
                    .parse::<f64>()
                    .is_ok_and(f64::is_finite)
            {
                // Avoid `Number::parse` interpreting `k`/`m`/`g` (including Unicode Kelvin `K`)
                // as KiB/MiB/GiB multipliers.
                let escaped = format!("~^{}$", escape_regex(value))
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"");
                format!("{field}:\"{escaped}\"")
            } else {
                exact_match(field, value)
            }
        }
        Some("composite")
            if col
                .and_then(|c| c.composite_sort.as_deref())
                .is_some_and(|s| s == "date") =>
        {
            if bindery_catalogue::is_valid_composite_date(value) {
                exact_match(field, value)
            } else {
                // Anchor literal non-date or date-keyword values (e.g. `today`, `05-2024`, `TBD`)
                // as a regex so `Date::parse` does not hijack them as relative/calendar dates.
                let escaped = format!("~^{}$", escape_regex(value))
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"");
                format!("{field}:\"{escaped}\"")
            }
        }
        Some("rating") => match value.parse::<f64>() {
            Ok(n) if n.is_finite() => {
                let stars = n / 2.0;
                if stars.fract() == 0.0 {
                    format!("{field}:={}", stars as i64)
                } else {
                    let half = format!("{field}:={stars}");
                    if lib.search_checked(&half).is_ok() {
                        half
                    } else {
                        format!("{field}:={}", stars.floor() as i64)
                    }
                }
            }
            _ => format!("{field}:={value}"),
        },
        Some("datetime") => {
            let date = bindery_catalogue::display_date(value);
            if date.is_empty() {
                format!("{field}:false")
            } else {
                format!("{field}:={date}")
            }
        }
        _ => {
            if is_hierarchical_parent(lib, field, value) {
                hierarchical_match(field, value, lib.hierarchy_separator(field))
            } else {
                exact_match(field, value)
            }
        }
    }
}

impl State {
    pub(crate) fn sync_table_selection(&mut self) {
        match self.selected {
            Some(bid) => self.book_table.select(format!("book-{bid}")),
            None => self.book_table.clear_selection(),
        }
    }

    pub(crate) fn sync_table_sort(&mut self) {
        self.book_table.set_sort(
            self.order.names().0,
            if self.sort_desc {
                rune_kit::SortDir::Descending
            } else {
                rune_kit::SortDir::Ascending
            },
        );
    }

    pub(crate) fn set_sort(&mut self, column: Sort, desc: bool) {
        self.order = column;
        self.sort_desc = desc;
        self.sync_table_sort();
        self.filter();
    }

    pub(crate) fn page_items(&self) -> &[usize] {
        self.matches
            .chunks(PAGE_SIZE)
            .nth(self.page)
            .unwrap_or_default()
    }

    pub(crate) fn virtual_library_indices(&self) -> Vec<usize> {
        let Some(lib) = &self.library else {
            return Vec::new();
        };
        if let Some(vl_name) = &self.active_virtual_library
            && let Some(expr) = lib.virtual_libraries.get(vl_name)
        {
            let vl_query = lib.search(expr);
            return lib
                .books
                .iter()
                .enumerate()
                .filter(|(_, b)| vl_query.matches(b))
                .map(|(i, _)| i)
                .collect();
        }
        (0..lib.books.len()).collect()
    }

    pub(crate) fn toggle_tag_filter(&mut self, field: &str, value: &str) {
        let key = (field.to_owned(), value.to_owned());
        match self.tag_filters.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(true);
            }
            Entry::Occupied(mut entry) if *entry.get() => {
                entry.insert(false);
            }
            Entry::Occupied(entry) => {
                entry.remove();
            }
        }
        self.filter();
    }

    pub(crate) fn filter_by_field(&mut self, field: &str, value: &str) {
        self.query = TextEdit::new(exact_match(field, value));
        self.filter();
    }

    fn tag_searches(&self, lib: &Library) -> (Vec<Search>, Vec<Search>) {
        let mut include = Vec::new();
        let mut exclude = Vec::new();
        for ((field, value), &positive) in &self.tag_filters {
            let expr = tag_query(lib, field, value);
            if positive {
                include.push(lib.search(&expr));
            } else {
                exclude.push(lib.search(&format!("not ({expr})")));
            }
        }
        (include, exclude)
    }

    /// Reveal a single result even when the previous library filters excluded it.
    pub(crate) fn reveal_library_book(&mut self, id: i64) {
        self.leave_transient_screens();
        self.close_devices();
        self.close_tools();
        self.bulk_panel = None;
        self.query = TextEdit::new("");
        self.tag_filters.clear();
        self.active_virtual_library = None;
        self.on_device_only = false;
        self.select(Some(id));
        self.filter();
        self.clear_message();
    }

    pub(crate) fn active_virtual_library_references_pages(&self) -> bool {
        let Some(lib) = &self.library else {
            return false;
        };
        self.active_virtual_library
            .as_deref()
            .and_then(|vl| lib.virtual_libraries.get(vl))
            .is_some_and(|expr| query_references_pages(lib, expr))
    }

    pub(crate) fn active_filters_reference_pages(&self) -> bool {
        let Some(lib) = &self.library else {
            return false;
        };
        query_references_pages(lib, &self.query.text)
            || self.active_virtual_library_references_pages()
    }

    pub(crate) fn filter(&mut self) {
        let Some(lib) = &self.library else { return };
        let base = self.virtual_library_indices();
        if let Some(vl) = &self.active_virtual_library {
            if self.scoped_categories.as_ref().is_none_or(|(k, _)| k != vl) {
                self.scoped_categories = Some((vl.clone(), lib.categories(&base)));
            }
            if self
                .scoped_extra_categories
                .as_ref()
                .is_none_or(|(k, _)| k != vl)
            {
                self.scoped_extra_categories =
                    Some((vl.clone(), collect_extra_categories(lib, &base)));
            }
        } else {
            self.scoped_categories = None;
            self.scoped_extra_categories = None;
        }
        let user_query = lib.search(&self.query.text);
        let (include, exclude) = self.tag_searches(lib);
        let on_device = self.on_device_only && self.devices.is_connected();
        self.matches = base
            .into_iter()
            .filter(|&i| {
                let b = &lib.books[i];
                let included = if self.tag_browser_match_any {
                    include.is_empty() || include.iter().any(|q| q.matches(b))
                } else {
                    include.iter().all(|q| q.matches(b))
                };
                included
                    && user_query.matches(b)
                    && exclude.iter().all(|q| q.matches(b))
                    && (!on_device || self.on_device_book_ids.contains(&b.id))
            })
            .collect();
        self.order.sort(&lib.books, &mut self.matches);
        if self.sort_desc {
            self.matches.reverse();
        }
        let pos = self
            .matches
            .iter()
            .position(|&i| Some(lib.books[i].id) == self.selected)
            .unwrap_or_default();
        self.page = pos / PAGE_SIZE;
        let next_id = self.matches.get(pos).map(|&i| lib.books[i].id);
        if next_id != self.selected {
            self.select(next_id);
        } else {
            self.sync_table_selection();
        }
        self.refresh_grid_covers();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PartitionMethod {
    #[default]
    FirstLetter,
    Partition,
    Disable,
}

/// Calibre 9.21.0 Tag Browser partitioning settings loaded from `metadata.db` (`db.prefs`),
/// `gui.json` / `gui.py.json`, and tweaks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TagBrowserPartitionConfig {
    pub(crate) method: PartitionMethod,
    pub(crate) collapse_at: usize,
    pub(crate) collapse_fl_at: usize,
    pub(crate) dont_collapse: BTreeSet<String>,
}

impl Default for TagBrowserPartitionConfig {
    fn default() -> Self {
        Self {
            method: PartitionMethod::FirstLetter,
            collapse_at: 100,
            collapse_fl_at: 5,
            dont_collapse: BTreeSet::new(),
        }
    }
}

fn read_gui_json_object() -> serde_json::Map<String, serde_json::Value> {
    let Some(dir) = bindery_catalogue::preferences::config_dir() else {
        return serde_json::Map::new();
    };
    for name in ["gui.json", "gui.py.json"] {
        let Ok(bytes) = std::fs::read(dir.join(name)) else {
            continue;
        };
        let trimmed = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        if let Ok(serde_json::Value::Object(map)) = serde_json::from_slice(trimmed) {
            return map;
        }
    }
    serde_json::Map::new()
}

fn normalize_dont_collapse_key(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "publishers" => "publisher".into(),
        "ratings" => "rating".into(),
        other => other.to_owned(),
    }
}

impl TagBrowserPartitionConfig {
    pub(crate) fn load(db_dont_collapse: Option<&[String]>) -> Self {
        let gui = read_gui_json_object();
        let tweaks = bindery_catalogue::preferences::read_tweaks();
        Self::from_maps(&gui, &tweaks, db_dont_collapse)
    }

    fn from_maps(
        gui: &serde_json::Map<String, serde_json::Value>,
        tweaks: &serde_json::Map<String, serde_json::Value>,
        db_dont_collapse: Option<&[String]>,
    ) -> Self {
        let get = |key: &str| gui.get(key).or_else(|| tweaks.get(key));
        let mut cfg = Self::default();
        if let Some(raw) = get("tags_browser_partition_method").and_then(serde_json::Value::as_str)
        {
            cfg.method = match raw.trim().to_ascii_lowercase().as_str() {
                "partition" => PartitionMethod::Partition,
                "disable" => PartitionMethod::Disable,
                "first letter" => PartitionMethod::FirstLetter,
                _ => PartitionMethod::FirstLetter,
            };
        }
        if let Some(n) = get("tags_browser_collapse_at").and_then(serde_json::Value::as_u64) {
            cfg.collapse_at = usize::try_from(n).unwrap_or(usize::MAX);
        }
        if let Some(n) = get("tags_browser_collapse_fl_at").and_then(serde_json::Value::as_u64) {
            cfg.collapse_fl_at = usize::try_from(n).unwrap_or(usize::MAX);
        }
        if let Some(items) = db_dont_collapse {
            for s in items {
                let norm = normalize_dont_collapse_key(s);
                if !norm.is_empty() {
                    cfg.dont_collapse.insert(norm);
                }
            }
        } else if let Some(arr) =
            get("tag_browser_dont_collapse").and_then(serde_json::Value::as_array)
        {
            for val in arr {
                if let Some(s) = val.as_str() {
                    let norm = normalize_dont_collapse_key(s);
                    if !norm.is_empty() {
                        cfg.dont_collapse.insert(norm);
                    }
                }
            }
        }
        cfg
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PartitionBucket {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) range: std::ops::Range<usize>,
}

/// Choose the key used to partition Tag Browser rows so `authors` and `is_names`
/// custom columns partition monotonically on their Calibre sort key (honoring
/// `categories_sort_authors_by_name`) while preserving display labels for other
/// columns and count-sorted lists.
pub(crate) fn partition_key<'a>(
    cats: &'a bindery_catalogue::library::Categories,
    field: &str,
    val: &'a str,
    display: &'a str,
    sort_by_count: bool,
) -> &'a str {
    if sort_by_count {
        return display;
    }
    let key = cats.sort_key(field, val);
    if key == val { display } else { key }
}

fn first_letter_bucket_key(label: &str) -> String {
    match label.trim().chars().next() {
        Some(ch) => ch.to_uppercase().collect(),
        None => " ".into(),
    }
}

fn short_range_end(label: &str) -> String {
    let trimmed = label.trim();
    if trimmed.chars().count() <= 14 {
        trimmed.to_owned()
    } else {
        let prefix: String = trimmed.chars().take(13).collect();
        format!("{prefix}…")
    }
}

/// Group category items into collapsible letter or equal-size range buckets matching
/// Calibre 9.21.0's `TagsModel` partitioning behavior. Returns `None` when the section
/// should remain flat (disabled, in `tag_browser_dont_collapse`, or `<= collapse_at`).
pub(crate) fn partition_ranges(
    field: &str,
    labels: &[&str],
    sort_by_count: bool,
    config: &TagBrowserPartitionConfig,
) -> Option<Vec<PartitionBucket>> {
    if config.method == PartitionMethod::Disable
        || config.collapse_at == 0
        || labels.len() <= config.collapse_at
        || matches!(
            field,
            "rating" | "formats" | "identifiers" | "user_categories"
        )
        || config
            .dont_collapse
            .contains(&normalize_dont_collapse_key(field))
    {
        return None;
    }

    if config.method == PartitionMethod::FirstLetter && !sort_by_count {
        #[derive(Clone)]
        struct FlInterval {
            first: String,
            last: String,
            start: usize,
            len: usize,
        }
        let mut intervals: Vec<FlInterval> = Vec::new();
        for (idx, label) in labels.iter().enumerate() {
            let key = first_letter_bucket_key(label);
            if let Some(prev) = intervals.last_mut()
                && prev.last == key
            {
                prev.len += 1;
            } else {
                intervals.push(FlInterval {
                    first: key.clone(),
                    last: key,
                    start: idx,
                    len: 1,
                });
            }
        }
        if config.collapse_fl_at > 1 && intervals.len() > 1 {
            let mut merged = intervals.clone();
            while merged.len() > 1 {
                let Some(idx) = merged.iter().position(|iv| iv.len < config.collapse_fl_at) else {
                    break;
                };
                let prev_len = if idx > 0 {
                    merged[idx - 1].len
                } else {
                    usize::MAX
                };
                let next_len = if idx + 1 < merged.len() {
                    merged[idx + 1].len
                } else {
                    usize::MAX
                };
                if prev_len < next_len {
                    let cur = merged.remove(idx);
                    let prev = &mut merged[idx - 1];
                    prev.last = cur.last;
                    prev.len += cur.len;
                } else {
                    let cur = merged.remove(idx);
                    let next = &mut merged[idx];
                    next.first = cur.first;
                    next.start = cur.start;
                    next.len += cur.len;
                }
            }
            // Calibre `TagsModel`: if combining letters reduced the category to a
            // single bucket, discard the merge and revert to unmerged first-letter buckets.
            if merged.len() > 1 {
                intervals = merged;
            }
        }
        let buckets = intervals
            .into_iter()
            .map(|iv| {
                let end = iv.start + iv.len;
                let label = if iv.first == iv.last {
                    iv.first
                } else {
                    format!("{} – {}", iv.first, iv.last)
                };
                PartitionBucket {
                    id: format!("fl-{}-{end}", iv.start),
                    label,
                    range: iv.start..end,
                }
            })
            .collect();
        return Some(buckets);
    }

    let step = config.collapse_at.max(1);
    let mut buckets = Vec::new();
    let mut start = 0;
    while start < labels.len() {
        let end = (start + step).min(labels.len());
        let first = short_range_end(labels[start]);
        let last = short_range_end(labels[end - 1]);
        let label = if start + 1 == end || first == last {
            first
        } else {
            format!("{first} – {last}")
        };
        buckets.push(PartitionBucket {
            id: format!("part-{start}-{end}"),
            label,
            range: start..end,
        });
        start = end;
    }
    Some(buckets)
}

#[cfg(test)]
mod partition_tests {
    use super::*;

    #[test]
    fn first_letter_partition_merges_small_intervals_and_honors_disable_and_dont_collapse() {
        let labels = [
            "Alpha", "Amber", "Beta", "Cinder", "Delta", "Echo", "Foxtrot", "Gamma", "Harbor",
            "Ivory",
        ];
        let cfg = TagBrowserPartitionConfig {
            method: PartitionMethod::FirstLetter,
            collapse_at: 5,
            collapse_fl_at: 3,
            dont_collapse: BTreeSet::new(),
        };
        let buckets = partition_ranges("tags", &labels, false, &cfg).unwrap();
        assert!(buckets.len() >= 2);
        assert!(buckets.iter().all(|b| b.range.len() >= 3));
        assert_eq!(buckets.first().unwrap().range.start, 0);
        assert_eq!(buckets.last().unwrap().range.end, labels.len());

        // Disable method returns None.
        let disabled = TagBrowserPartitionConfig {
            method: PartitionMethod::Disable,
            ..cfg.clone()
        };
        assert!(partition_ranges("tags", &labels, false, &disabled).is_none());

        // tag_browser_dont_collapse skips matching category (including publisher/publishers alias).
        let mut dont = cfg;
        dont.dont_collapse.insert("publisher".into());
        assert!(partition_ranges("publisher", &labels, false, &dont).is_none());
        assert!(partition_ranges("tags", &labels, false, &dont).is_some());

        // Partition method chunks by collapse_at.
        let part_cfg = TagBrowserPartitionConfig {
            method: PartitionMethod::Partition,
            collapse_at: 4,
            collapse_fl_at: 5,
            dont_collapse: BTreeSet::new(),
        };
        let chunks = partition_ranges("tags", &labels, false, &part_cfg).unwrap();
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].range, 0..4);
        assert_eq!(chunks[0].label, "Alpha – Cinder");
        assert_eq!(chunks[1].range, 4..8);
        assert_eq!(chunks[2].range, 8..10);
    }

    #[test]
    fn partition_config_prefers_gui_json_over_tweaks_and_normalizes_aliases() {
        let gui: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
            r##"{
                "tags_browser_partition_method": "partition",
                "tags_browser_collapse_at": 25,
                "tag_browser_dont_collapse": ["Publishers", "#genre"]
            }"##,
        )
        .unwrap();
        let tweaks: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
            r#"{
                "tags_browser_partition_method": "disable",
                "tags_browser_collapse_fl_at": 8
            }"#,
        )
        .unwrap();
        let cfg = TagBrowserPartitionConfig::from_maps(&gui, &tweaks, None);
        assert_eq!(cfg.method, PartitionMethod::Partition);
        assert_eq!(cfg.collapse_at, 25);
        assert_eq!(cfg.collapse_fl_at, 8);
        assert!(cfg.dont_collapse.contains("publisher"));
        assert!(cfg.dont_collapse.contains("#genre"));

        // Per-library metadata.db list overrides gui.json / tweaks.
        let db_list = vec!["Tags".to_owned(), "Series".to_owned()];
        let cfg_db = TagBrowserPartitionConfig::from_maps(&gui, &tweaks, Some(&db_list));
        assert!(cfg_db.dont_collapse.contains("tags"));
        assert!(cfg_db.dont_collapse.contains("series"));
        assert!(!cfg_db.dont_collapse.contains("publisher"));
        assert!(!cfg_db.dont_collapse.contains("#genre"));

        // Explicit empty `[]` in metadata.db overrides non-empty gui.json list.
        let cfg_empty_db = TagBrowserPartitionConfig::from_maps(&gui, &tweaks, Some(&[]));
        assert!(cfg_empty_db.dont_collapse.is_empty());
    }

    #[test]
    fn first_letter_partition_reverts_when_merging_collapses_to_single_bucket() {
        let labels = ["Alpha", "Beta", "Delta", "Gamma"];
        let cfg = TagBrowserPartitionConfig {
            method: PartitionMethod::FirstLetter,
            collapse_at: 3,
            collapse_fl_at: 5,
            dont_collapse: BTreeSet::new(),
        };
        let buckets = partition_ranges("tags", &labels, false, &cfg).unwrap();
        let summary: Vec<(&str, std::ops::Range<usize>)> = buckets
            .iter()
            .map(|b| (b.label.as_str(), b.range.clone()))
            .collect();
        assert_eq!(
            summary,
            vec![("A", 0..1), ("B", 1..2), ("D", 2..3), ("G", 3..4)]
        );

        // When merging still leaves >= 2 buckets, merged ranges are preserved.
        let six_labels = ["Alpha", "Beta", "Cinder", "Delta", "Echo", "Foxtrot"];
        let merge_cfg = TagBrowserPartitionConfig {
            method: PartitionMethod::FirstLetter,
            collapse_at: 3,
            collapse_fl_at: 3,
            dont_collapse: BTreeSet::new(),
        };
        let merged_buckets = partition_ranges("tags", &six_labels, false, &merge_cfg).unwrap();
        let merged_summary: Vec<(&str, std::ops::Range<usize>)> = merged_buckets
            .iter()
            .map(|b| (b.label.as_str(), b.range.clone()))
            .collect();
        assert_eq!(merged_summary, vec![("A – C", 0..3), ("D – F", 3..6)]);
    }

    #[test]
    fn partition_key_uses_sort_key_for_authors_and_preserves_display_for_others_and_count_sort() {
        let mut cats = bindery_catalogue::library::Categories::default();
        cats.sort_keys.insert(
            "authors".into(),
            std::collections::HashMap::from([
                ("Alice Zebra".into(), "Zebra, Alice".into()),
                ("Zoe Adams".into(), "Adams, Zoe".into()),
            ]),
        );
        assert_eq!(
            partition_key(&cats, "authors", "Alice Zebra", "Alice Zebra", false),
            "Zebra, Alice"
        );
        assert_eq!(
            partition_key(&cats, "authors", "Zoe Adams", "Zoe Adams", false),
            "Adams, Zoe"
        );
        // Count-sorted lists use display labels.
        assert_eq!(
            partition_key(&cats, "authors", "Alice Zebra", "Alice Zebra", true),
            "Alice Zebra"
        );
        // Columns without sort_keys preserve formatted display labels (e.g. bool/datetime).
        assert_eq!(partition_key(&cats, "#flag", "1", "Yes", false), "Yes");
    }

    #[test]
    fn query_references_pages_handles_direct_saved_vl_template_and_cycles() {
        let dir = tempfile::tempdir().unwrap();
        let lib_path = dir.path().join("Lib");
        bindery_catalogue::create(&lib_path).unwrap();
        bindery_catalogue::saved::update(&lib_path, "Unscanned", Some("pages:false")).unwrap();
        bindery_catalogue::saved::update(&lib_path, "OnlyTitle", Some("title:pages")).unwrap();
        bindery_catalogue::saved::update(&lib_path, "LoopA", Some("search:LoopB")).unwrap();
        bindery_catalogue::saved::update(&lib_path, "LoopB", Some("search:LoopA")).unwrap();
        bindery_catalogue::saved::update_virtual_library(
            &lib_path,
            "ShortBooks",
            Some("pages:<100"),
        )
        .unwrap();
        let lib = Library::open(&lib_path).unwrap();

        for q in [
            "pages:false",
            "PAGES:>100",
            "\"pages\":true",
            "not (pages:>=10)",
            "search:Unscanned",
            "search:=unscanned",
            "vl:ShortBooks",
            "template:\"{pages}#@#:n:>10\"",
            "all:42",
            "42",
        ] {
            assert!(
                query_references_pages(&lib, q),
                "query `{q}` must be detected as referencing pages"
            );
        }
        for q in [
            "",
            "title:pages",
            "title:\"pages:100\"",
            "\"pages:false\"",
            "search:OnlyTitle",
            "search:LoopA",
            "template:\"{title}#@#:t:foo\"",
            "tags:SciFi",
        ] {
            assert!(
                !query_references_pages(&lib, q),
                "query `{q}` must not falsely reference pages"
            );
        }
    }
}
