//! Compile library queries once against the catalogue's registered field types.
mod predicate;
use crate::library::{Book, Format};
use predicate::{Date, Number, NumberKind, Text};
use rusqlite::{Connection, OptionalExtension};
use std::cell::Cell;
use std::collections::BTreeMap;

const MAX_TEMPLATE_SEARCH_DEPTH: usize = 8;

thread_local! {
    static TEMPLATE_SEARCH_DEPTH: Cell<usize> = const { Cell::new(0) };
}

pub(crate) struct TemplateSearchGuard;

impl TemplateSearchGuard {
    pub(crate) fn enter() -> Option<Self> {
        TEMPLATE_SEARCH_DEPTH.with(|depth| {
            let current = depth.get();
            if current >= MAX_TEMPLATE_SEARCH_DEPTH {
                None
            } else {
                depth.set(current + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for TemplateSearchGuard {
    fn drop(&mut self) {
        TEMPLATE_SEARCH_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Text,
    Multiple,
    Number(NumberKind),
    Date,
    CompositeDate,
    Bool,
    Identifiers,
}
#[derive(Debug)]
pub(crate) struct Fields {
    types: BTreeMap<String, Kind>,
    virtual_libraries: BTreeMap<String, String>,
    groups: BTreeMap<String, Vec<String>>,
    categories: BTreeMap<String, Vec<(String, String, u32)>>,
    grouped_categories: Vec<String>,
    limits: Vec<String>,
    columns: Vec<crate::custom::Column>,
    stored: Option<crate::template::Stored>,
    tristate: bool,
    sensitive: bool,
    primary: bool,
}
impl Default for Fields {
    fn default() -> Self {
        let mut types = BTreeMap::new();
        for (kind, fields) in [
            (
                Kind::Text,
                &[
                    "title",
                    "author_sort",
                    "title_sort",
                    "publisher",
                    "series",
                    "series_sort",
                    "comments",
                    "uuid",
                ][..],
            ),
            (
                Kind::Multiple,
                &["authors", "tags", "formats", "languages", "annotations"][..],
            ),
            (
                Kind::Number(NumberKind::Integer),
                &["id", "size", "cover", "pages"][..],
            ),
            (Kind::Number(NumberKind::Float), &["series_index"][..]),
            (Kind::Number(NumberKind::Rating), &["rating"][..]),
            (Kind::Identifiers, &["identifiers"][..]),
            (Kind::Date, &["date", "pubdate", "last_modified"][..]),
        ] {
            for field in fields {
                types.insert((*field).into(), kind);
            }
        }
        Self {
            types,
            groups: BTreeMap::new(),
            categories: BTreeMap::new(),
            virtual_libraries: BTreeMap::new(),
            limits: Vec::new(),
            grouped_categories: Vec::new(),
            columns: Vec::new(),
            stored: None,
            tristate: true,
            sensitive: false,
            primary: true,
        }
    }
}
impl Fields {
    pub(crate) fn load(db: &Connection, columns: &[crate::custom::Column]) -> crate::Result<Self> {
        let global = crate::preferences::read_json("global.py.json");
        let mut f = Self {
            primary: global["use_primary_find_in_search"]
                .as_bool()
                .unwrap_or(true),
            sensitive: global["case_sensitive"].as_bool().unwrap_or(false),
            ..Self::default()
        };
        fn preference<T: serde::de::DeserializeOwned>(
            db: &Connection,
            key: &str,
        ) -> crate::Result<Option<T>> {
            let val: Option<String> = db
                .query_row("SELECT val FROM preferences WHERE key=?", [key], |r| {
                    r.get(0)
                })
                .optional()?;
            Ok(val.and_then(|s| serde_json::from_str(&s).ok()))
        }
        f.tristate = preference(db, "bools_are_tristate")?.unwrap_or(true);
        f.virtual_libraries = preference(db, "virtual_libraries")?.unwrap_or_default();
        f.groups = preference::<BTreeMap<String, Vec<String>>>(db, "grouped_search_terms")?
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| {
                (
                    k.to_lowercase(),
                    v.into_iter().map(|c| c.to_lowercase()).collect(),
                )
            })
            .collect();
        f.categories = preference(db, "user_categories")?.unwrap_or_default();
        f.grouped_categories =
            preference(db, "grouped_search_make_user_categories")?.unwrap_or_default();
        if global["limit_search_columns"].as_bool() == Some(true) {
            f.limits = if global["limit_search_columns_to"].is_null() {
                ["title", "authors", "tags", "series", "publisher"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            } else {
                global["limit_search_columns_to"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .map(|v| v.trim().to_lowercase())
                    .collect()
            };
        }
        for c in columns {
            let kind = match c.kind.as_str() {
                "int" => Kind::Number(NumberKind::Integer),
                "float" => Kind::Number(NumberKind::Float),
                "rating" if c.display["allow_half_stars"] == true => {
                    Kind::Number(NumberKind::HalfRating)
                }
                "rating" => Kind::Number(NumberKind::CustomRating),
                "datetime" => Kind::Date,
                "bool" => Kind::Bool,
                "composite" if c.display["composite_sort"] == "date" => Kind::CompositeDate,
                "composite" if c.display["composite_sort"] == "number" => {
                    Kind::Number(NumberKind::Float)
                }
                _ if c.multiple => Kind::Multiple,
                _ => Kind::Text,
            };
            f.types.insert(c.key.clone(), kind);
            if c.kind == "series" {
                f.types
                    .insert(format!("{}_index", c.key), Kind::Number(NumberKind::Float));
            }
        }
        f.columns = columns.to_vec();
        Ok(f)
    }
    pub(crate) fn set_stored(&mut self, stored: crate::template::Stored) {
        self.stored = Some(stored);
    }
}

enum Values<'a> {
    One(&'a str),
    Many(&'a [String]),
    Formats(&'a [Format]),
    Empty,
}
impl Values<'_> {
    fn len(&self) -> usize {
        match self {
            Self::One(s) => usize::from(!s.trim().is_empty()),
            Self::Many(s) => s.len(),
            Self::Formats(s) => s.len(),
            Self::Empty => 0,
        }
    }
    fn any(&self, mut f: impl FnMut(&str) -> bool) -> bool {
        match self {
            Self::One(s) => f(s),
            Self::Many(a) => a.iter().any(|s| f(s)),
            Self::Formats(a) => a.iter().any(|x| f(&x.name)),
            Self::Empty => false,
        }
    }
}
fn values<'a>(book: &'a Book, field: &str) -> Values<'a> {
    match field {
        "title" => Values::One(&book.title),
        "authors" => Values::Many(&book.authors),
        "tags" => Values::Many(&book.tags),
        "formats" => Values::Formats(&book.formats),
        "series" => book
            .series
            .as_deref()
            .map(Values::One)
            .unwrap_or(Values::Empty),
        "series_index" if book.series.as_deref().is_none_or(|s| s.trim().is_empty()) => {
            Values::Empty
        }
        "last_modified" => Values::One(&book.modified),
        _ => book
            .extra
            .get(field)
            .map(|v| Values::Many(v))
            .unwrap_or(Values::Empty),
    }
}

#[derive(Debug)]
enum TemplateMatch {
    Truthy,
    Presence(bool),
    NumberPresence(bool),
    DatePresence(bool),
    Text(Text),
    Number(Number),
    Date(Date),
    Bool(String),
}
#[derive(Debug)]
struct TemplateTest {
    template: String,
    matcher: TemplateMatch,
    columns: Vec<crate::custom::Column>,
    stored: Option<crate::template::Stored>,
}
#[derive(Debug)]
enum Test {
    Text(Text),
    Presence(bool, Kind),
    Number(Number),
    Date(Date),
    CompositeDate(Date),
    Count(Number),
    Bool {
        wanted: String,
        tristate: bool,
    },
    Pair {
        key: Option<Text>,
        value: Option<Text>,
    },
    PairPresence {
        key: String,
        present: bool,
    },
    Template(Box<TemplateTest>),
}
#[derive(Debug)]
pub struct Term {
    field: String,
    test: Test,
}
impl Term {
    fn matches(&self, book: &Book) -> bool {
        let field = self.field.as_str();
        let v = values(book, field);
        match &self.test {
            Test::Text(t) => v.any(|s| t.test(s)),
            Test::Date(d) => v.any(|s| d.test(s)),
            Test::CompositeDate(d) => v.any(|s| d.test_template(s)),
            Test::Number(n) => match field {
                "id" => n.test(book.id as f64),
                "cover" => n.test(if v.len() > 0 { 1. } else { 0. }),
                _ => v.any(|s| s.parse::<f64>().is_ok_and(|x| n.test(x))),
            },
            Test::Presence(wanted, kind) => {
                *wanted
                    == match (field, kind) {
                        ("id", _) => true,
                        (_, Kind::Date) => v.any(predicate::defined_date),
                        (_, Kind::CompositeDate) => v.any(predicate::defined_template_date),
                        (
                            _,
                            Kind::Number(
                                NumberKind::Rating
                                | NumberKind::HalfRating
                                | NumberKind::CustomRating,
                            ),
                        ) => v.any(|s| s.parse::<f64>().is_ok_and(|v| v > 0.)),
                        _ => v.len() > 0,
                    }
            }
            Test::Count(n) => n.test(v.len() as f64),
            Test::Bool { wanted, tristate } => {
                let is_true = v.any(|x| matches!(x, "1" | "true" | "True"));
                let defined = v.len() > 0;
                match wanted.as_str() {
                    "true" if *tristate => defined,
                    "false" if *tristate => !defined,
                    "blank" | "empty" => *tristate && !defined,
                    "true" | "checked" | "yes" => is_true,
                    _ => !is_true && (!*tristate || defined),
                }
            }
            Test::Pair { key, value } => v.any(|s| {
                s.split_once(':').is_some_and(|(k, v)| {
                    key.as_ref().is_none_or(|t| t.test(k))
                        && value.as_ref().is_none_or(|t| t.test(v))
                })
            }),
            Test::PairPresence { key, present } => {
                *present
                    == v.any(|s| {
                        s.split_once(':').is_some_and(|(k, v)| {
                            (key.is_empty() || key.eq_ignore_ascii_case(k)) && !v.is_empty()
                        })
                    })
            }
            Test::Template(t) => {
                let Some(_guard) = TemplateSearchGuard::enter() else {
                    return false;
                };
                let data = crate::composite::book_value(book, &t.columns, true);
                let Ok(rendered) = crate::composite::render_book_template(
                    &data,
                    &t.columns,
                    t.stored.as_ref(),
                    &t.template,
                ) else {
                    return false;
                };
                let trimmed = rendered.trim();
                match &t.matcher {
                    TemplateMatch::Truthy => !trimmed.is_empty(),
                    TemplateMatch::Presence(wanted) => *wanted == !trimmed.is_empty(),
                    TemplateMatch::NumberPresence(wanted) => {
                        *wanted == trimmed.parse::<f64>().is_ok_and(f64::is_finite)
                    }
                    TemplateMatch::DatePresence(wanted) => {
                        *wanted == predicate::defined_template_date(trimmed)
                    }
                    TemplateMatch::Text(m) => m.test(trimmed),
                    TemplateMatch::Number(n) => trimmed.parse::<f64>().is_ok_and(|x| n.test(x)),
                    TemplateMatch::Date(d) => d.test_template(trimmed),
                    TemplateMatch::Bool(wanted) => {
                        let low = trimmed.to_ascii_lowercase();
                        let is_blank = trimmed.is_empty() || low == "none";
                        let is_true = !is_blank && !matches!(low.as_str(), "false" | "no" | "0");
                        match wanted.as_str() {
                            "true" | "yes" | "checked" => is_true,
                            "blank" | "empty" => is_blank,
                            _ => !is_true,
                        }
                    }
                }
            }
        }
    }
}
#[derive(Debug)]
pub enum Search {
    All,
    None,
    Term(Term),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
    Any(Vec<Self>),
}
fn bool_word(q: &str) -> Option<bool> {
    match q {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

impl Search {
    #[cfg(test)]
    fn parse(query: &str) -> Self {
        Self::checked(query, &Fields::default(), &BTreeMap::new()).unwrap_or(Self::None)
    }
    pub(crate) fn checked(
        query: &str,
        fields: &Fields,
        saved: &crate::saved::Searches,
    ) -> Result<Self, String> {
        fn bind(
            node: Node,
            fields: &Fields,
            saved: &crate::saved::Searches,
            stack: &mut Vec<String>,
            budget: &mut usize,
        ) -> Result<Search, String> {
            Ok(match node {
                Node::And(a, b) => Search::And(
                    Box::new(bind(*a, fields, saved, stack, budget)?),
                    Box::new(bind(*b, fields, saved, stack, budget)?),
                ),
                Node::Or(a, b) => Search::Or(
                    Box::new(bind(*a, fields, saved, stack, budget)?),
                    Box::new(bind(*b, fields, saved, stack, budget)?),
                ),
                Node::Not(a) => Search::Not(Box::new(bind(*a, fields, saved, stack, budget)?)),
                Node::Term(field, raw) if matches!(field.as_str(), "search" | "vl") => {
                    let name = raw.strip_prefix('=').unwrap_or(&raw);
                    let (queries, label) = if field == "search" {
                        (saved, "saved search")
                    } else {
                        (&fields.virtual_libraries, "virtual library")
                    };
                    let folded = name.to_lowercase();
                    let (resolved, q) = queries
                        .get_key_value(name)
                        .or_else(|| queries.iter().find(|(k, _)| k.to_lowercase() == folded))
                        .filter(|(_, q)| field == "search" || !q.trim().is_empty())
                        .ok_or_else(|| format!("No such {label}: {name}"))?;
                    let reference = format!("{field}:{resolved}");
                    if stack.contains(&reference) || stack.len() >= 32 || *budget == 0 {
                        return Err(format!("Recursive library search: {reference}"));
                    }
                    *budget -= 1;
                    stack.push(reference);
                    let result = bind(parse(q)?, fields, saved, stack, budget)?;
                    stack.pop();
                    result
                }
                Node::Term(field, raw) => compile(&field, &raw, fields)?,
                Node::All => Search::All,
            })
        }
        bind(parse(query)?, fields, saved, &mut vec![], &mut 256)
    }
    pub fn matches(&self, b: &Book) -> bool {
        match self {
            Self::All => true,
            Self::None => false,
            Self::Term(t) => t.matches(b),
            Self::Any(v) => v.iter().any(|q| q.matches(b)),
            Self::And(a, c) => a.matches(b) && c.matches(b),
            Self::Or(a, c) => a.matches(b) || c.matches(b),
            Self::Not(t) => !t.matches(b),
        }
    }
}
fn canonical(field: &str) -> &str {
    match field {
        "author" => "authors",
        "tag" => "tags",
        "format" => "formats",
        "language" => "languages",
        "identifier" | "isbn" => "identifiers",
        "comment" => "comments",
        "timestamp" => "date",
        v => v,
    }
}
fn language_pattern(raw: &str) -> Option<String> {
    let (prefix, value) = raw.strip_prefix('=').map_or(("", raw), |s| ("=", s));
    crate::languages::canonical(value).map(|c| format!("{prefix}{c}"))
}
fn compile(field: &str, raw: &str, f: &Fields) -> Result<Search, String> {
    compile_field(field, raw, f, true)
}
fn compile_field(field: &str, raw: &str, f: &Fields, expand: bool) -> Result<Search, String> {
    let normalized = raw.to_lowercase();
    let canonical = canonical(field);
    if canonical == "has_note" {
        return Ok(if normalized == "false" {
            Search::All
        } else {
            Search::None
        });
    }
    if canonical == "template" {
        let (template_str, matcher) = if let Some((tmpl, spec)) = raw.split_once("#@#") {
            let spec = spec.strip_prefix(':').unwrap_or(spec);
            let matcher = if let Some((ty, val)) = spec.split_once(':') {
                let val_lower = val.to_lowercase();
                match ty.to_ascii_lowercase().as_str() {
                    "n" => {
                        if let Some(b) = bool_word(&val_lower) {
                            TemplateMatch::NumberPresence(b)
                        } else {
                            TemplateMatch::Number(Number::parse(&val_lower, NumberKind::Float)?)
                        }
                    }
                    "d" => {
                        if let Some(b) = bool_word(&val_lower) {
                            TemplateMatch::DatePresence(b)
                        } else {
                            TemplateMatch::Date(Date::parse(&val_lower)?)
                        }
                    }
                    "b" => {
                        let wanted = val_lower.trim_start_matches('_');
                        if !is_bool_query_word(wanted) {
                            return Err(format!("Invalid boolean template query: {val}"));
                        }
                        TemplateMatch::Bool(wanted.to_owned())
                    }
                    "t" | "s" => {
                        if let Some(b) = bool_word(&val_lower) {
                            TemplateMatch::Presence(b)
                        } else {
                            TemplateMatch::Text(Text::new(val, f.sensitive, f.primary)?)
                        }
                    }
                    _ => TemplateMatch::Text(Text::new(spec, f.sensitive, f.primary)?),
                }
            } else if let Some(b) = bool_word(&spec.to_lowercase()) {
                TemplateMatch::Presence(b)
            } else {
                TemplateMatch::Text(Text::new(spec, f.sensitive, f.primary)?)
            };
            (tmpl, matcher)
        } else {
            (raw, TemplateMatch::Truthy)
        };
        if template_str.trim().is_empty() {
            return Err("Empty template search expression".into());
        }
        crate::template::validate_template(template_str).map_err(|e| e.to_string())?;
        return Ok(Search::Term(Term {
            field: "template".to_owned(),
            test: Test::Template(Box::new(TemplateTest {
                template: template_str.to_owned(),
                matcher,
                columns: f.columns.clone(),
                stored: f.stored.clone(),
            })),
        }));
    }
    let mut group = canonical;
    if let Some(name) = canonical.strip_prefix('@')
        && f.grouped_categories
            .iter()
            .any(|n| n.to_lowercase() == name)
    {
        group = name;
    }
    if let Some(columns) = f.groups.get(group) {
        if !expand {
            return Err(format!("Recursive search group: {group}"));
        }
        let invert = normalized == "false";
        let query = if invert { "true" } else { raw };
        let any = Search::Any(
            columns
                .iter()
                .map(|c| compile_field(c, query, f, false))
                .collect::<Result<_, _>>()?,
        );
        return Ok(if invert {
            Search::Not(Box::new(any))
        } else {
            any
        });
    }
    if let Some(name) = canonical.strip_prefix('@')
        && let Some(key) = f.categories.keys().find(|k| k.to_lowercase() == name)
    {
        if !expand {
            return Err(format!("Recursive user category: {key}"));
        }
        let (sub, raw_q) = raw.strip_prefix('.').map_or((false, raw), |s| (true, s));
        if raw_q.is_empty() {
            return Ok(Search::None);
        }
        let q = raw_q.to_lowercase();
        let value_matcher = if matches!(q.as_str(), "true" | "false") {
            None
        } else {
            Some(Text::new(raw_q, f.sensitive, f.primary)?)
        };
        let prefix = format!("{}.", key.to_lowercase());
        let mut members = Vec::new();
        for (category, values) in &f.categories {
            if category == key || (sub && category.to_lowercase().starts_with(&prefix)) {
                for (value, col, _) in values {
                    if let Some(ref m) = value_matcher
                        && !m.test(value)
                    {
                        continue;
                    }
                    let col_lower = col.to_lowercase();
                    let col_canon = self::canonical(&col_lower);
                    if value.starts_with('.')
                        && matches!(f.types.get(col_canon), Some(Kind::Text | Kind::Multiple))
                    {
                        members.push(Search::Term(Term {
                            field: col_canon.to_owned(),
                            test: Test::Text(Text::exact(value, f.sensitive)),
                        }));
                    } else {
                        members.push(compile_field(&col_lower, &format!("={value}"), f, false)?);
                    }
                }
            }
        }
        let any = Search::Any(members);
        return Ok(if q == "false" {
            Search::Not(Box::new(any))
        } else {
            any
        });
    }
    let text = |q: &str| Text::new(q, f.sensitive, f.primary);
    let as_term = |k: &str, test| {
        Search::Term(Term {
            field: k.to_owned(),
            test,
        })
    };
    let Some(&kind) = f.types.get(canonical) else {
        let known = matches!(field, "all" | "");
        let literal = if known {
            raw.to_owned()
        } else {
            format!("{field}:{raw}")
        };
        if known && expand && !f.limits.is_empty() {
            let allowed: Vec<_> = f
                .limits
                .iter()
                .filter(|col| {
                    f.types.contains_key(self::canonical(col)) || f.groups.contains_key(*col)
                })
                .collect();
            if !allowed.is_empty() {
                if literal.len() > 1 && literal.starts_with('~') {
                    text(&literal)?;
                }
                return Ok(Search::Any(
                    allowed
                        .into_iter()
                        .filter_map(|col| compile_field(col, &literal, f, true).ok())
                        .collect(),
                ));
            }
        }
        // Compile the shared text matcher once even if the library has many text columns.
        let matcher = text(&literal)?;
        let presence = bool_word(&literal.to_lowercase());
        let mut terms = Vec::new();
        for (key, kind) in &f.types {
            if matches!(key.as_str(), "id" | "uuid" | "series_sort" | "cover") {
                continue;
            }
            let test = if let Some(v) = presence {
                Test::Presence(v, *kind)
            } else if matches!(kind, Kind::Identifiers) {
                // calibre iterates the identifier map's keys in an unqualified text search.
                Test::Pair {
                    key: Some(matcher.clone()),
                    value: None,
                }
            } else if key == "languages" {
                Test::Text(match language_pattern(&literal) {
                    Some(pattern) => text(&pattern)?,
                    None => matcher.clone(),
                })
            } else if matches!(kind, Kind::Text | Kind::Multiple) {
                Test::Text(matcher.clone())
            } else if let Kind::Number(ty) = kind
                && let Ok(n) = literal.trim_start_matches('=').parse::<f64>()
            {
                if matches!(
                    ty,
                    NumberKind::Integer | NumberKind::CustomRating | NumberKind::Rating
                ) && n.fract() != 0.
                {
                    continue;
                }
                let Ok(number) = Number::parse(&n.to_string(), *ty) else {
                    continue;
                };
                Test::Number(number)
            } else {
                continue;
            };
            terms.push(as_term(key, test));
        }
        return Ok(Search::Any(terms));
    };
    let test = if field != "isbn"
        && matches!(kind, Kind::Identifiers | Kind::Multiple)
        && raw
            .strip_prefix('#')
            .is_some_and(|n| n.starts_with(['<', '>', '=']) || n.starts_with("!="))
    {
        Test::Count(Number::parse(&raw[1..], NumberKind::Integer)?)
    } else if matches!(kind, Kind::Identifiers) {
        let (key, val) = if field == "isbn" {
            ("=isbn", raw)
        } else {
            raw.split_once(':').unwrap_or(("", raw))
        };
        let key = key.trim();
        let val = val.trim();
        if let Some(present) = bool_word(val.trim_start_matches('=').to_lowercase().as_str()) {
            Test::PairPresence {
                key: key.trim_start_matches('=').to_lowercase(),
                present,
            }
        } else {
            Test::Pair {
                key: (!key.is_empty()).then(|| text(key)).transpose()?,
                value: (!val.is_empty()).then(|| text(val)).transpose()?,
            }
        }
    } else if matches!(kind, Kind::Bool) {
        let wanted = normalized.trim_start_matches('_');
        if !is_bool_query_word(wanted) {
            return Err(format!("Invalid boolean query: {raw}"));
        }
        Test::Bool {
            wanted: wanted.to_string(),
            tristate: f.tristate,
        }
    } else if let Some(b) = bool_word(&normalized) {
        Test::Presence(b, kind)
    } else {
        match kind {
            Kind::Number(k) => Test::Number(Number::parse(&normalized, k)?),
            Kind::Date => Test::Date(Date::parse(&normalized)?),
            Kind::CompositeDate => Test::CompositeDate(Date::parse(&normalized)?),
            _ => {
                let lang = (canonical == "languages")
                    .then(|| language_pattern(raw))
                    .flatten();
                Test::Text(text(lang.as_deref().unwrap_or(raw))?)
            }
        }
    };
    Ok(as_term(canonical, test))
}

fn is_bool_query_word(s: &str) -> bool {
    matches!(
        s,
        "true" | "false" | "yes" | "no" | "checked" | "unchecked" | "blank" | "empty"
    )
}

enum Node {
    All,
    Term(String, String),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
}
enum Token {
    And,
    Or,
    Not,
    LParen,
    RParen,
    Word {
        text: String,
        colon_pos: Option<usize>,
    },
}

fn parse(query: &str) -> Result<Node, String> {
    if query.trim().is_empty() {
        return Ok(Node::All);
    }
    let mut tokens = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut literal = false;
    let mut colon_pos: Option<usize> = None;
    let finish = |word: &mut String,
                  literal: bool,
                  colon_pos: &mut Option<usize>,
                  tokens: &mut Vec<Token>| {
        if !word.is_empty() {
            if !literal {
                match word.to_lowercase().as_str() {
                    "and" => {
                        tokens.push(Token::And);
                        word.clear();
                    }
                    "or" => {
                        tokens.push(Token::Or);
                        word.clear();
                    }
                    "not" => {
                        tokens.push(Token::Not);
                        word.clear();
                    }
                    _ => tokens.push(Token::Word {
                        text: std::mem::take(word),
                        colon_pos: colon_pos.take(),
                    }),
                }
            } else {
                tokens.push(Token::Word {
                    text: std::mem::take(word),
                    colon_pos: colon_pos.take(),
                });
            }
        }
        *colon_pos = None;
    };
    let mut chars = query.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek().is_some_and(|c| {
                matches!(c, '\\' | '"') || (!quoted && matches!(c, '(' | ')'))
            }) =>
            {
                word.push(chars.next().unwrap());
                literal = true;
            }
            '"' => {
                quoted = !quoted;
                literal = true;
            }
            '(' | ')' if !quoted => {
                finish(&mut word, literal, &mut colon_pos, &mut tokens);
                literal = false;
                tokens.push(if c == '(' {
                    Token::LParen
                } else {
                    Token::RParen
                });
            }
            c if c.is_whitespace() && !quoted => {
                finish(&mut word, literal, &mut colon_pos, &mut tokens);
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
    finish(&mut word, literal, &mut colon_pos, &mut tokens);
    if quoted || tokens.len() > 256 {
        return Err("Invalid search expression".into());
    }
    let mut p = Parser {
        tokens: &tokens,
        pos: 0,
    };
    let node = p
        .or()
        .filter(|_| p.peek().is_none())
        .ok_or("Invalid search expression")?;
    Ok(node)
}
struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}
impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }
    fn or(&mut self) -> Option<Node> {
        let mut left = self.and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.pos += 1;
            let right = self.and()?;
            left = Node::Or(Box::new(left), Box::new(right));
        }
        Some(left)
    }
    fn and(&mut self) -> Option<Node> {
        let mut left = self.term()?;
        while !matches!(self.peek(), None | Some(Token::Or | Token::RParen)) {
            if matches!(self.peek(), Some(Token::And)) {
                self.pos += 1;
            }
            let right = self.term()?;
            left = Node::And(Box::new(left), Box::new(right));
        }
        Some(left)
    }
    fn term(&mut self) -> Option<Node> {
        match self.tokens.get(self.pos)? {
            Token::And | Token::Or | Token::RParen => None,
            Token::Not => {
                self.pos += 1;
                Some(Node::Not(Box::new(self.term()?)))
            }
            Token::LParen => {
                self.pos += 1;
                let inner = self.or()?;
                if !matches!(self.peek(), Some(Token::RParen)) {
                    return None;
                }
                self.pos += 1;
                Some(inner)
            }
            Token::Word { text, colon_pos } => {
                self.pos += 1;
                let (field, needle) = match colon_pos {
                    Some(i) => (&text[..*i], &text[*i + 1..]),
                    None => ("", text.as_str()),
                };
                if needle.is_empty() {
                    return None;
                }
                Some(Node::Term(field.to_lowercase(), needle.into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Search;
    #[test]
    fn malformed_and_recursive_references_fail_under_negation() {
        let mut fields = super::Fields::default();
        fields
            .virtual_libraries
            .insert("loop".into(), "search:again".into());
        let saved = crate::saved::Searches::from([("again".into(), "vl:loop".into())]);
        for q in [
            "not vl:loop",
            "not search:missing",
            "not date:nope",
            "not id:>nope",
            "not title:~[",
        ] {
            assert!(Search::checked(q, &fields, &saved).is_err(), "{q}");
        }
    }

    #[test]
    fn invalid_filters_never_select_the_whole_library() {
        assert!(matches!(Search::parse("  "), Search::All));
        for invalid in [
            "(",
            ")",
            "()",
            "title:",
            "title:book)",
            "(title:book",
            "x and",
            "x or",
            "not",
            "x and or y",
            "title:\"unfinished",
        ] {
            assert!(
                matches!(Search::parse(invalid), Search::None),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn undefined_dates_and_non_finite_numbers_and_limited_regex_errors() {
        let mut book = crate::library::Book {
            id: 1,
            title: "Test".into(),
            authors: vec!["Author".into()],
            tags: vec![],
            series: None,
            modified: "2024-01-01T00:00:00Z".into(),
            formats: vec![],
            directory: std::path::PathBuf::from("Author/Test (1)"),
            extra: std::collections::BTreeMap::from([(
                "pubdate".into(),
                vec![crate::UNDEFINED_DATE.into()],
            )]),
        };
        assert!(!Search::parse("pubdate:<2020").matches(&book));
        assert!(!Search::parse("pubdate:!=2020").matches(&book));
        assert!(!Search::parse("pubdate:>100").matches(&book));
        book.extra
            .insert("pubdate".into(), vec!["2019-05-01 12:00:00+00:00".into()]);
        assert!(Search::parse("pubdate:<2020").matches(&book));

        let mut fields = super::Fields::default();
        let saved = crate::saved::Searches::new();
        for q in [
            "series_index:NaN",
            "series_index:!=NaN",
            "series_index:inf",
            "series_index:-inf",
        ] {
            assert!(Search::checked(q, &fields, &saved).is_err(), "{q}");
        }
        fields.limits = vec!["title".into(), "rating".into()];
        assert!(Search::checked("not ~[", &fields, &saved).is_err());
        assert!(
            Search::checked("Test", &fields, &saved)
                .unwrap()
                .matches(&book)
        );

        // NaN stored/template values must not match `!=` numeric predicates.
        book.series = Some("S".into());
        book.extra.insert("series_index".into(), vec!["NaN".into()]);
        assert!(!Search::parse("series_index:!=1").matches(&book));
        assert!(!Search::parse("template:\"NaN#@#:n:!=1\"").matches(&book));

        // HalfRating scaling overflow (1e308 * 2 -> inf) must be rejected.
        fields.types.insert(
            "#hr".into(),
            super::Kind::Number(super::NumberKind::HalfRating),
        );
        assert!(Search::checked("#hr:1e308", &fields, &saved).is_err());
    }

    #[test]
    fn series_index_quoted_regex_pair_presence_count_size_suffix_and_template_validation() {
        let mut book = crate::library::Book {
            id: 1,
            title: "Alpha".into(),
            authors: vec!["Author".into()],
            tags: vec!["#!important".into()],
            series: None,
            modified: "2024-01-01T00:00:00Z".into(),
            formats: vec![],
            directory: std::path::PathBuf::from("Author/Alpha (1)"),
            extra: std::collections::BTreeMap::from([
                ("series_index".into(), vec!["1".into()]),
                ("identifiers".into(), vec!["ISBN:9780441172719".into()]),
                ("size".into(), vec!["2097152".into()]),
            ]),
        };

        // (#1) Books without a series must not match series_index queries or unqualified `1`.
        assert!(!Search::parse("series_index:1").matches(&book));
        assert!(!Search::parse("series_index:true").matches(&book));
        assert!(Search::parse("series_index:false").matches(&book));
        assert!(!Search::parse("1").matches(&book));
        book.series = Some("Saga".into());
        assert!(Search::parse("series_index:1").matches(&book));
        assert!(Search::parse("series_index:true").matches(&book));
        assert!(Search::parse("1").matches(&book));

        // (#13) Quoted regexes preserve backslash-escaped parens; unquoted parens still unescape.
        book.title = "Foo (1)".into();
        assert!(Search::parse(r#"title:"~Foo \(1\)""#).matches(&book));
        book.title = "Foo 1".into();
        assert!(!Search::parse(r#"title:"~Foo \(1\)""#).matches(&book));
        book.title = "a(".into();
        assert!(Search::parse(r#"title:"~a\(""#).matches(&book));
        book.title = "Foo(1)".into();
        assert!(Search::parse(r"title:=Foo\(1\)").matches(&book));
        book.title = r"Foo\(1\)".into();
        assert!(!Search::parse(r"title:=Foo\(1\)").matches(&book));
        book.title = "Foo (1)".into();

        // (#30) Mixed-case identifier keys match PairPresence; tags:#!important is text, #!= is count.
        assert!(Search::parse("identifiers:isbn:true").matches(&book));
        assert!(Search::parse("isbn:true").matches(&book));
        assert!(Search::parse("tags:#!important").matches(&book));
        assert!(Search::parse("tags:#!=2").matches(&book));
        assert!(!Search::parse("tags:#!=1").matches(&book));

        // (#33) Fractional k/m/g suffixes work on size (Integer) and are rejected on ratings.
        assert!(Search::parse("size:>1.5m").matches(&book));
        assert!(!Search::parse("size:>2.5m").matches(&book));
        let mut fields = super::Fields::default();
        fields.types.insert(
            "#hr".into(),
            super::Kind::Number(super::NumberKind::HalfRating),
        );
        let saved = crate::saved::Searches::new();
        assert!(Search::checked("rating:1k", &fields, &saved).is_err());
        assert!(Search::checked("#hr:1k", &fields, &saved).is_err());

        // (#16) Non-program template syntax errors fail at compile time even under negation.
        for bad in [
            r#"not template:"{unclosed""#,
            r#"not template:"broken }""#,
            r#"not template:"python: 1""#,
            r#"not template:"{:program: invalid((}""#,
            r#"not template:"{:program: if 1 then 'x'}""#,
            r#"not template:"{title:'invalid(('}""#,
        ] {
            assert!(Search::checked(bad, &fields, &saved).is_err(), "{bad}");
        }
        assert!(
            Search::checked(r#"template:"{title}#@#:t:=Foo (1)""#, &fields, &saved)
                .unwrap()
                .matches(&book)
        );
        assert!(
            Search::checked(
                r#"template:"{:program: $title}#@#:t:=Foo (1)""#,
                &fields,
                &saved
            )
            .unwrap()
            .matches(&book)
        );
        assert!(
            Search::checked(
                r#"template:"{title:'$title'}#@#:t:=Foo (1)""#,
                &fields,
                &saved
            )
            .unwrap()
            .matches(&book)
        );
    }

    #[test]
    fn cover_all_exclusion_date_presence_rfc3339_user_category_case_and_template_specs() {
        let mut book = crate::library::Book {
            id: 2,
            title: "Nebula".into(),
            authors: vec!["Ada".into()],
            tags: vec!["SciFi".into(), ".Hidden".into()],
            series: None,
            modified: "2024-05-10T00:00:00Z".into(),
            formats: vec![],
            directory: std::path::PathBuf::from("Ada/Nebula (2)"),
            extra: std::collections::BTreeMap::from([
                ("cover".into(), vec!["1".into()]),
                ("pubdate".into(), vec![crate::UNDEFINED_DATE.into()]),
            ]),
        };

        // (#1) Unqualified searches exclude cover, while explicit cover queries still work.
        assert!(!Search::parse("1").matches(&book));
        assert!(!Search::parse("all:1").matches(&book));
        assert!(Search::parse("cover:true").matches(&book));
        assert!(Search::parse("cover:1").matches(&book));
        assert!(!Search::parse("cover:false").matches(&book));
        assert!(!Search::parse("cover:0").matches(&book));
        book.extra.remove("cover");
        assert!(!Search::parse("0").matches(&book));
        assert!(!Search::parse("all:0").matches(&book));
        assert!(Search::parse("cover:false").matches(&book));
        assert!(Search::parse("cover:0").matches(&book));
        assert!(!Search::parse("cover:true").matches(&book));
        assert!(!Search::parse("cover:1").matches(&book));

        // (#14) Template date presence ignores undefined dates / "None", and RFC3339 UTC-midnight matches.
        assert!(!Search::parse(r#"template:"program: $$pubdate#@#:d:true""#).matches(&book));
        assert!(Search::parse(r#"template:"program: $$pubdate#@#:d:false""#).matches(&book));
        assert!(!Search::parse(r#"template:"program: 'None'#@#:d:true""#).matches(&book));
        assert!(Search::parse(r#"template:"program: 'None'#@#:d:false""#).matches(&book));
        book.extra
            .insert("pubdate".into(), vec!["2024-05-10 00:00:00+00:00".into()]);
        assert!(Search::parse(r#"template:"program: $$pubdate#@#:d:true""#).matches(&book));
        assert!(!Search::parse(r#"template:"program: $$pubdate#@#:d:false""#).matches(&book));
        assert!(Search::parse("pubdate:=2024-05-10T00:00:00Z").matches(&book));

        // (#15) Mixed-case column names in user_categories resolve to their canonical field.
        let mut fields = super::Fields::default();
        fields.categories.insert(
            "Shelf".into(),
            vec![
                ("SciFi".into(), "Tags".into(), 0),
                (".Hidden".into(), "TAGS".into(), 0),
            ],
        );
        let saved = crate::saved::Searches::new();
        assert!(
            Search::checked("@shelf:=SciFi", &fields, &saved)
                .unwrap()
                .matches(&book)
        );
        assert!(
            Search::checked("@shelf:Hidden", &fields, &saved)
                .unwrap()
                .matches(&book)
        );
        book.tags = vec!["Hidden".into()];
        assert!(
            !Search::checked("@shelf:Hidden", &fields, &saved)
                .unwrap()
                .matches(&book)
        );

        // (#6) Embedded python:, unclosed inline GPM, and invalid display specs fail under negation.
        for bad in [
            r#"not template:"{title:python: 1}""#,
            r#"not template:"{title:'unclosed}""#,
            r#"not template:"{title:0>5s:'unclosed}""#,
            r#"not template:"{title:badfmt}""#,
            r#"not template:"{title:0>9999s}""#,
        ] {
            assert!(Search::checked(bad, &fields, &saved).is_err(), "{bad}");
        }
        assert!(
            Search::checked(
                r#"template:"{title:0>7s:uppercase()}#@#:t:=0NEBULA""#,
                &fields,
                &saved
            )
            .unwrap()
            .matches(&book)
        );

        // Template numeric presence requires a finite number (rejecting "None"/NaN/inf/text),
        // and template bool treats "None" from unset raw fields as blank/false.
        for non_num in [
            r#"template:"program: $$rating#@#:n:true""#,
            r#"template:"program: 'None'#@#:n:true""#,
            r#"template:"program: 'NaN'#@#:n:true""#,
            r#"template:"program: 'inf'#@#:n:true""#,
            r#"template:"{title}#@#:n:true""#,
        ] {
            assert!(!Search::parse(non_num).matches(&book), "{non_num}");
            let neg = non_num.replace(":n:true", ":n:false");
            assert!(Search::parse(&neg).matches(&book), "{neg}");
        }
        book.extra.insert("rating".into(), vec!["4.5".into()]);
        assert!(Search::parse(r#"template:"program: $$rating#@#:n:true""#).matches(&book));
        assert!(!Search::parse(r#"template:"program: $$rating#@#:n:false""#).matches(&book));
        assert!(Search::parse(r#"template:"0#@#:n:true""#).matches(&book));
        assert!(!Search::parse(r#"template:"0#@#:n:false""#).matches(&book));

        assert!(!Search::parse(r#"template:"program: 'None'#@#:b:true""#).matches(&book));
        assert!(Search::parse(r#"template:"program: 'None'#@#:b:false""#).matches(&book));
        assert!(Search::parse(r#"template:"program: 'None'#@#:b:blank""#).matches(&book));
        assert!(Search::parse(r#"template:"program: 'None'#@#:b:empty""#).matches(&book));
        assert!(Search::parse(r#"template:"program: 'True'#@#:b:true""#).matches(&book));
        assert!(!Search::parse(r#"template:"program: 'True'#@#:b:blank""#).matches(&book));
        assert!(!Search::parse(r#"template:"program: 'False'#@#:b:true""#).matches(&book));
        assert!(!Search::parse(r#"template:"program: 'False'#@#:b:blank""#).matches(&book));

        // Punctuation-, whitespace-, and combining-mark-only queries must not fold to empty and match everything.
        for q in [
            r#"title:"-""#,
            r#"title:"?""#,
            r#"title:" ""#,
            r#"tags:".""#,
            r#""-""#,
            "title:\"^\u{0301}\"",
        ] {
            assert!(!Search::parse(q).matches(&book), "{q}");
        }
        book.title = "Catch-22".into();
        assert!(Search::parse(r#"title:"-""#).matches(&book));
        assert!(Search::parse(r#""-""#).matches(&book));
        assert!(!Search::parse(r#"title:"?""#).matches(&book));
        book.title = "Cafe\u{0301}".into();
        assert!(Search::parse("title:\"^\u{0301}\"").matches(&book));
    }
}
