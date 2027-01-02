//! Compile library queries once against the catalogue's registered field types.
mod predicate;
use crate::library::{Book, Format};
use predicate::{Date, Number, NumberKind, Text};
use rusqlite::Connection;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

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
    CompositeNumber,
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
    hierarchy_separators: HashMap<String, String>,
    limits: Vec<String>,
    columns: Vec<crate::custom::Column>,
    stored: Option<crate::template::Stored>,
    notes: BTreeMap<String, BTreeMap<i64, Vec<String>>>,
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
                &["id", "size", "cover"][..],
            ),
            (Kind::Number(NumberKind::Pages), &["pages"][..]),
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
            hierarchy_separators: HashMap::new(),
            columns: Vec::new(),
            stored: None,
            notes: BTreeMap::new(),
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
        let backup = db
            .path()
            .and_then(|p| Path::new(p).parent())
            .and_then(crate::library::read_prefs_backup);
        f.tristate = crate::library::load_db_pref(db, backup.as_ref(), "bools_are_tristate")?
            .unwrap_or(true);
        f.virtual_libraries =
            crate::saved::read_virtual_libraries_with_backup(db, backup.as_ref())?;
        f.groups = crate::library::load_db_pref::<BTreeMap<String, Vec<String>>>(
            db,
            backup.as_ref(),
            "grouped_search_terms",
        )?
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| {
            (
                k.to_lowercase(),
                v.into_iter().map(|c| c.to_lowercase()).collect(),
            )
        })
        .collect();
        f.categories = crate::library::load_user_categories(db, backup.as_ref())?;
        f.grouped_categories = crate::library::load_db_pref(
            db,
            backup.as_ref(),
            "grouped_search_make_user_categories",
        )?
        .unwrap_or_default();
        f.hierarchy_separators = crate::library::load_hierarchy_separators(db, backup.as_ref())?;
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
                "composite" if c.display["composite_sort"] == "number" => Kind::CompositeNumber,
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
        f.notes = crate::notes::load_notes_index(db, columns);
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
        key: Option<Text>,
        present: bool,
    },
    BookSet {
        ids: BTreeSet<i64>,
        negated: bool,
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
                _ => v.any(|s| s.trim().parse::<f64>().is_ok_and(|x| n.test(x))),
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
                                | NumberKind::CustomRating
                                | NumberKind::Pages,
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
                            key.as_ref().is_none_or(|t| t.test(k)) && !v.is_empty()
                        })
                    })
            }
            Test::BookSet { ids, negated } => *negated != ids.contains(&book.id),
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
                        let is_true = !trimmed.is_empty();
                        match wanted.as_str() {
                            "true" | "yes" | "checked" => is_true,
                            "blank" | "empty" => !is_true,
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
    pub(crate) fn referenced_fields(&self, fields: &mut BTreeSet<String>, has_template: &mut bool) {
        match self {
            Self::All | Self::None => {}
            Self::Term(term) => {
                if matches!(term.test, Test::Template(_)) {
                    *has_template = true;
                } else {
                    fields.insert(term.field.to_lowercase());
                }
            }
            Self::And(a, b) | Self::Or(a, b) => {
                a.referenced_fields(fields, has_template);
                b.referenced_fields(fields, has_template);
            }
            Self::Not(inner) => inner.referenced_fields(fields, has_template),
            Self::Any(items) => {
                for item in items {
                    item.referenced_fields(fields, has_template);
                }
            }
        }
    }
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
        if let Some(wanted) = bool_word(&normalized) {
            let mut ids = BTreeSet::new();
            for book_map in f.notes.values() {
                ids.extend(book_map.keys().copied());
            }
            return Ok(if ids.is_empty() {
                if wanted { Search::None } else { Search::All }
            } else {
                Search::Term(Term {
                    field: "has_note".to_owned(),
                    test: Test::BookSet {
                        ids,
                        negated: !wanted,
                    },
                })
            });
        }
        let (col_raw, item_pat) = match raw.split_once(':') {
            Some((c, p)) => (c, Some(p)),
            None => (raw, None),
        };
        let col = crate::links::CategoryTable::normalize_colname(col_raw);
        let Some(book_map) = f.notes.get(&col) else {
            return Ok(
                if item_pat.is_some_and(|p| p.eq_ignore_ascii_case("false")) {
                    Search::All
                } else {
                    Search::None
                },
            );
        };
        if let Some(pat) = item_pat {
            if let Some(wanted) = bool_word(&pat.to_lowercase()) {
                let ids: BTreeSet<i64> = book_map.keys().copied().collect();
                return Ok(Search::Term(Term {
                    field: "has_note".to_owned(),
                    test: Test::BookSet {
                        ids,
                        negated: !wanted,
                    },
                }));
            }
            let matcher = Text::new(pat, f.sensitive, f.primary)?;
            let ids: BTreeSet<i64> = book_map
                .iter()
                .filter_map(|(&bid, names)| names.iter().any(|n| matcher.test(n)).then_some(bid))
                .collect();
            return Ok(if ids.is_empty() {
                Search::None
            } else {
                Search::Term(Term {
                    field: "has_note".to_owned(),
                    test: Test::BookSet {
                        ids,
                        negated: false,
                    },
                })
            });
        }
        let ids: BTreeSet<i64> = book_map.keys().copied().collect();
        return Ok(if ids.is_empty() {
            Search::None
        } else {
            Search::Term(Term {
                field: "has_note".to_owned(),
                test: Test::BookSet {
                    ids,
                    negated: false,
                },
            })
        });
    }
    if canonical == "template" {
        const INVALID_SEP: &str =
            "search template: missing or invalid separator. Valid separators are: #@#:[tdnb]:";
        let mut found = None;
        let mut offset = 0usize;
        let raw_bytes = raw.as_bytes();
        while let Some(rel) = raw[offset..].find("#@#:") {
            let start = offset + rel;
            if start + 6 <= raw_bytes.len()
                && matches!(
                    raw_bytes[start + 4],
                    b't' | b'd' | b'n' | b'b' | b'T' | b'D' | b'N' | b'B'
                )
                && raw_bytes[start + 5] == b':'
            {
                if found.is_some() {
                    return Err(INVALID_SEP.to_owned());
                }
                found = Some((start, raw_bytes[start + 4].to_ascii_lowercase()));
                offset = start + 6;
            } else {
                offset = start + 4;
            }
        }
        let (sep_start, ty) = found.ok_or_else(|| INVALID_SEP.to_owned())?;
        let template_str = &raw[..sep_start];
        let val = &raw[sep_start + 6..];
        let val_lower = val.to_lowercase();
        let matcher = match ty {
            b'n' => {
                if let Some(b) = bool_word(&val_lower) {
                    TemplateMatch::NumberPresence(b)
                } else {
                    TemplateMatch::Number(Number::parse(&val_lower, NumberKind::Float)?)
                }
            }
            b'd' => {
                if let Some(b) = bool_word(&val_lower) {
                    TemplateMatch::DatePresence(b)
                } else {
                    TemplateMatch::Date(Date::parse(&val_lower)?)
                }
            }
            b'b' => {
                let wanted = val_lower.trim_start_matches('_');
                if !is_bool_query_word(wanted) {
                    return Err(format!("Invalid boolean template query: {val}"));
                }
                TemplateMatch::Bool(wanted.to_owned())
            }
            b't' => TemplateMatch::Text(Text::new(val, f.sensitive, f.primary)?),
            _ => return Err(INVALID_SEP.to_owned()),
        };
        if template_str.trim().is_empty() {
            return Err("Empty template search expression".into());
        }
        crate::template::validate(template_str).map_err(|e| e.to_string())?;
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
        && !name.is_empty()
    {
        let sep = f
            .hierarchy_separators
            .get("user_categories")
            .filter(|s| !s.is_empty())
            .map_or(".", String::as_str);
        let (sub, raw_q) = raw.strip_prefix('.').map_or((false, raw), |s| (true, s));
        let prefix = format!("{name}{}", sep.to_lowercase());
        let has_exact = f.categories.keys().any(|k| k.to_lowercase() == name);
        let has_descendant = sub
            && f.categories
                .keys()
                .any(|k| k.to_lowercase().starts_with(&prefix));
        if has_exact || has_descendant {
            if !expand {
                return Err(format!("Recursive user category: {name}"));
            }
            if raw_q.is_empty() {
                return Ok(Search::None);
            }
            let q = raw_q.to_lowercase();
            let value_matcher = if matches!(q.as_str(), "true" | "false") {
                None
            } else {
                Some(Text::new(raw_q, f.sensitive, f.primary)?)
            };
            let mut members = Vec::new();
            for (category, values) in &f.categories {
                let cat_lower = category.to_lowercase();
                if cat_lower == name || (sub && cat_lower.starts_with(&prefix)) {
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
                            members.push(compile_field(
                                &col_lower,
                                &format!("={value}"),
                                f,
                                false,
                            )?);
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
            } else if matches!(
                kind,
                Kind::Text | Kind::Multiple | Kind::CompositeNumber | Kind::CompositeDate
            ) {
                Test::Text(matcher.clone())
            } else if let Kind::Number(ty) = kind
                && let Ok(n) = literal.trim_start_matches('=').parse::<f64>()
            {
                if matches!(ty, NumberKind::Pages) && n <= 0. {
                    continue;
                }
                if matches!(
                    ty,
                    NumberKind::Integer
                        | NumberKind::Pages
                        | NumberKind::CustomRating
                        | NumberKind::Rating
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
        let val_is_contains = !val.starts_with(['=', '~', '^', '\\']);
        if val_is_contains && let Some(present) = bool_word(&val.to_lowercase()) {
            Test::PairPresence {
                key: (!key.is_empty())
                    .then(|| {
                        if key.len() > 1 && key.starts_with('~') {
                            Text::new(key, false, f.primary)
                        } else {
                            let exact_key = if key.len() > 1 {
                                key.strip_prefix('=').unwrap_or(key)
                            } else {
                                key
                            };
                            Ok(Text::exact(exact_key, false))
                        }
                    })
                    .transpose()?,
                present,
            }
        } else {
            Test::Pair {
                key: (!key.is_empty())
                    .then(|| Text::new(key, false, f.primary))
                    .transpose()?,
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
            Kind::CompositeNumber => match Number::parse(&normalized, NumberKind::Float) {
                Ok(num) => Test::Number(num),
                Err(err) => {
                    let numeric_op =
                        normalized.starts_with(['<', '>']) || normalized.starts_with("!=");
                    if numeric_op {
                        return Err(err);
                    }
                    Test::Text(Text::new(raw, f.sensitive, f.primary)?)
                }
            },
            Kind::Date => Test::Date(Date::parse(&normalized)?),
            Kind::CompositeDate => match Date::parse(&normalized) {
                Ok(d) => Test::CompositeDate(d),
                Err(err) => {
                    let date_op =
                        normalized.starts_with(['<', '>']) || normalized.starts_with("!=");
                    if date_op {
                        return Err(err);
                    }
                    Test::Text(Text::new(raw, f.sensitive, f.primary)?)
                }
            },
            _ => {
                let lang = (canonical == "languages")
                    .then(|| language_pattern(raw))
                    .flatten();
                let sep = f
                    .hierarchy_separators
                    .get(canonical)
                    .map_or(".", String::as_str);
                Test::Text(Text::with_hierarchy(
                    lang.as_deref().unwrap_or(raw),
                    f.sensitive,
                    f.primary,
                    sep,
                )?)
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

        // Calibre 9.21 `template:` `b:` uses Python non-empty-string truthiness:
        // `'0'`, `'False'`, `'No'`, `'None'` are ALL True; only empty/whitespace is False.
        for truthy in [
            r#"template:"program: '0'#@#:b:true""#,
            r#"template:"program: 'False'#@#:b:true""#,
            r#"template:"program: 'No'#@#:b:true""#,
            r#"template:"program: 'None'#@#:b:true""#,
            r#"template:"program: 'True'#@#:b:true""#,
        ] {
            assert!(Search::parse(truthy).matches(&book), "{truthy}");
        }
        assert!(!Search::parse(r#"template:"program: ''#@#:b:true""#).matches(&book));
        assert!(!Search::parse(r#"template:"program: '   '#@#:b:true""#).matches(&book));
        assert!(Search::parse(r#"template:"program: ''#@#:b:false""#).matches(&book));
        assert!(Search::parse(r#"template:"program: ''#@#:b:blank""#).matches(&book));
        assert!(Search::parse(r#"template:"program: ''#@#:b:empty""#).matches(&book));
        assert!(!Search::parse(r#"template:"program: '0'#@#:b:false""#).matches(&book));
        assert!(!Search::parse(r#"template:"program: 'None'#@#:b:blank""#).matches(&book));

        // Strict `#@#:([tdnb]):` grammar rejects missing `#@#`, `#@#t:`, `#@#:s:`, `#@#:x:`.
        for bad in [
            r#"template:"program: 'x'""#,
            r#"template:"program: 'x'#@#t:x""#,
            r#"template:"program: 'x'#@#:s:x""#,
            r#"template:"program: 'x'#@#:x:foo""#,
        ] {
            assert!(
                Search::checked(bad, &fields, &saved).is_err(),
                "{bad} must fail strict #@#:[tdnb]: grammar"
            );
        }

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

    #[test]
    fn calibre_921_keypair_half_rating_and_custom_hierarchy_separators() {
        let book1 = crate::library::Book {
            id: 1,
            title: "One".into(),
            authors: vec!["Ada".into()],
            tags: vec!["Fiction/SciFi/Space".into()],
            series: None,
            modified: "2024-01-01T00:00:00Z".into(),
            formats: vec![],
            directory: std::path::PathBuf::from("Ada/One (1)"),
            extra: std::collections::BTreeMap::from([
                (
                    "identifiers".into(),
                    vec!["isbn:9780140449136".into(), "my_flag:hello".into()],
                ),
                ("#hr".into(), vec!["5".into()]),
                ("#path".into(), vec!["A > B > C".into()]),
            ]),
        };
        let book2 = crate::library::Book {
            id: 2,
            title: "Two".into(),
            authors: vec!["Bob".into()],
            tags: vec!["History/Ancient".into()],
            series: None,
            modified: "2024-01-01T00:00:00Z".into(),
            formats: vec![],
            directory: std::path::PathBuf::from("Bob/Two (2)"),
            extra: std::collections::BTreeMap::from([
                ("identifiers".into(), vec!["my_flag:true".into()]),
                ("#hr".into(), vec!["4".into()]),
                ("#path".into(), vec!["X > Y".into()]),
            ]),
        };

        let mut fields = super::Fields::default();
        fields.types.insert(
            "#hr".into(),
            super::Kind::Number(super::NumberKind::HalfRating),
        );
        fields.types.insert("#path".into(), super::Kind::Multiple);
        fields
            .hierarchy_separators
            .insert("tags".into(), "/".into());
        fields
            .hierarchy_separators
            .insert("#path".into(), " > ".into());
        let saved = crate::saved::Searches::new();
        let books = [&book1, &book2];
        let matched = |q: &str| -> Vec<i64> {
            let s = Search::checked(q, &fields, &saved).unwrap();
            books
                .iter()
                .filter(|b| s.matches(b))
                .map(|b| b.id)
                .collect()
        };

        // #10 KeyPairSearch: regex key presence + `=true`/`=false` literal matching.
        assert_eq!(matched("identifiers:~^is:true"), vec![1]);
        assert_eq!(matched("identifiers:~^is:false"), vec![2]);
        assert_eq!(matched("identifiers:my_flag:=true"), vec![2]);
        assert_eq!(matched("identifiers:my_flag:=false"), Vec::<i64>::new());
        assert_eq!(matched("identifiers:my_flag:true"), vec![1, 2]);

        // #11 Half-rating inequalities use exact unrounded float * 2.0, while = / != round_ties_even.
        assert_eq!(matched("#hr:>2.3"), vec![1]);
        assert_eq!(matched("#hr:<2.25"), vec![2]);
        assert_eq!(matched("#hr:>=2.25"), vec![1]);
        assert_eq!(matched("#hr:=2.25"), vec![2]);
        assert_eq!(matched("#hr:!=2.25"), vec![1]);

        // #15 Per-category custom hierarchy separators in =. and =.. searches.
        assert_eq!(matched("tags:=.Fiction"), vec![1]);
        assert_eq!(matched("tags:=.Fiction/SciFi"), vec![1]);
        assert_eq!(matched("tags:=..SciFi"), vec![1]);
        assert_eq!(matched("tags:=..Space"), vec![1]);
        assert_eq!(matched("tags:=.Fiction.SciFi"), Vec::<i64>::new());
        assert_eq!(matched("#path:=.A"), vec![1]);
        assert_eq!(matched("#path:\"=.A > B\""), vec![1]);
        assert_eq!(matched("#path:=..B"), vec![1]);
        assert_eq!(matched("#path:=..C"), vec![1]);
    }

    #[test]
    fn keypair_presence_uses_exact_key_matching_and_virtual_user_categories_respect_separators() {
        let book_isbn13 = crate::library::Book {
            id: 1,
            title: "One".into(),
            authors: vec!["Ada".into()],
            tags: vec!["SciFi".into()],
            series: None,
            modified: "2024-01-01T00:00:00Z".into(),
            formats: vec![],
            directory: std::path::PathBuf::from("Ada/One (1)"),
            extra: std::collections::BTreeMap::from([(
                "identifiers".into(),
                vec!["isbn13:9780140449136".into(), "my_id:1".into()],
            )]),
        };
        let book_plain = crate::library::Book {
            id: 2,
            title: "Two".into(),
            authors: vec!["Bob".into()],
            tags: vec!["History".into()],
            series: None,
            modified: "2024-01-01T00:00:00Z".into(),
            formats: vec![],
            directory: std::path::PathBuf::from("Bob/Two (2)"),
            extra: std::collections::BTreeMap::from([(
                "identifiers".into(),
                vec!["isbn:0140449132".into()],
            )]),
        };

        // Bug #7: bare key presence queries match exact keys, not substring / stripped-punct.
        assert!(!Search::parse("identifiers:isbn:true").matches(&book_isbn13));
        assert!(Search::parse("identifiers:isbn:false").matches(&book_isbn13));
        assert!(!Search::parse("identifiers:myid:true").matches(&book_isbn13));
        assert!(Search::parse("identifiers:myid:false").matches(&book_isbn13));
        assert!(Search::parse("identifiers:isbn13:true").matches(&book_isbn13));
        assert!(Search::parse("identifiers:ISBN13:true").matches(&book_isbn13));
        assert!(Search::parse("identifiers:=isbn13:true").matches(&book_isbn13));
        assert!(Search::parse("identifiers:my_id:true").matches(&book_isbn13));
        assert!(Search::parse("identifiers:~isbn.*:true").matches(&book_isbn13));
        assert!(!Search::parse("identifiers:~isbn.*:false").matches(&book_isbn13));
        assert!(Search::parse("identifiers:isbn:true").matches(&book_plain));
        assert!(!Search::parse("identifiers:isbn:false").matches(&book_plain));

        // Bug #8 + #38 item 8: virtual parent user_categories with default "." and custom separators.
        let saved = crate::saved::Searches::new();
        let mut fields = super::Fields::default();
        fields.categories.insert(
            "Fiction.SciFi".into(),
            vec![("SciFi".into(), "tags".into(), 0)],
        );
        let q_true = Search::checked("@Fiction:.true", &fields, &saved).unwrap();
        let q_false = Search::checked("@Fiction:.false", &fields, &saved).unwrap();
        let q_val = Search::checked("@Fiction:.Sci", &fields, &saved).unwrap();
        let q_direct = Search::checked("@Fiction:true", &fields, &saved).unwrap();
        assert!(q_true.matches(&book_isbn13));
        assert!(!q_true.matches(&book_plain));
        assert!(!q_false.matches(&book_isbn13));
        assert!(q_false.matches(&book_plain));
        assert!(q_val.matches(&book_isbn13));
        assert!(!q_val.matches(&book_plain));
        assert!(!q_direct.matches(&book_isbn13));

        let mut custom_fields = super::Fields::default();
        custom_fields
            .hierarchy_separators
            .insert("user_categories".into(), " > ".into());
        custom_fields.categories.insert(
            "Books > SciFi".into(),
            vec![("SciFi".into(), "tags".into(), 0)],
        );
        custom_fields.categories.insert(
            "Wrong.SciFi".into(),
            vec![("SciFi".into(), "tags".into(), 0)],
        );
        let cq_true = Search::checked("\"@Books\":.true", &custom_fields, &saved).unwrap();
        let cq_false = Search::checked("\"@Books\":.false", &custom_fields, &saved).unwrap();
        let cq_wrong = Search::checked("@Wrong:.true", &custom_fields, &saved).unwrap();
        assert!(cq_true.matches(&book_isbn13));
        assert!(!cq_true.matches(&book_plain));
        assert!(!cq_false.matches(&book_isbn13));
        assert!(cq_false.matches(&book_plain));
        assert!(!cq_wrong.matches(&book_isbn13));
    }
}
