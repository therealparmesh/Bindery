//! General Program Mode and field functions shared by filename and reader templates.
use crate::Result;
use serde_json::Value;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
};
mod functions;
pub(crate) use functions::format_number_template;
mod stored;
pub use stored::Stored;
mod syntax;
use syntax::Expr;

const MAX_TEMPLATE_NESTING_DEPTH: usize = 32;
const MAX_TEMPLATE_ARG_BYTES: usize = 4 * 1024 * 1024;

thread_local! {
    static TEMPLATE_NESTING_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct TemplateDepthGuard;

impl TemplateDepthGuard {
    fn enter() -> Result<Self> {
        TEMPLATE_NESTING_DEPTH.with(|depth| {
            let current = depth.get();
            if current >= MAX_TEMPLATE_NESTING_DEPTH {
                Err("Template nesting is too deep".into())
            } else {
                depth.set(current + 1);
                Ok(Self)
            }
        })
    }
}

impl Drop for TemplateDepthGuard {
    fn drop(&mut self) {
        TEMPLATE_NESTING_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

enum FieldAction<'a> {
    Plain,
    Program(&'a str),
    SimpleCall { name: &'a str, args: &'a str },
}

struct FieldSpec<'a> {
    display: &'a str,
    action: FieldAction<'a>,
    prefix: &'a str,
    suffix: &'a str,
}

fn parse_field_spec(spec: &str) -> Result<FieldSpec<'_>> {
    if spec.trim_start().starts_with("python:") {
        return Err("Python templates are not supported".into());
    }
    // The first top-level bar begins literal prefix, and the next bar begins literal suffix.
    let (fmt, prefix, suffix) = split_prefix_suffix(spec);
    if let Some(program) = fmt.trim_start().strip_prefix("program:") {
        return Ok(FieldSpec {
            display: "",
            action: FieldAction::Program(program),
            prefix,
            suffix,
        });
    }
    let starts_with_fill_quote = fmt
        .strip_prefix('\'')
        .and_then(|s| s.chars().next())
        .is_some_and(is_align);
    if !starts_with_fill_quote && let Some(after) = fmt.strip_prefix('\'') {
        let program = after
            .strip_suffix('\'')
            .ok_or("Unclosed template expression")?;
        return Ok(FieldSpec {
            display: "",
            action: FieldAction::Program(program),
            prefix,
            suffix,
        });
    }
    if let Some((head, rest)) = fmt.split_once('(').filter(|_| fmt.ends_with(')')) {
        let (display, name) = head.split_once(':').unwrap_or(("", head));
        let name = name.trim();
        if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Ok(FieldSpec {
                display,
                action: FieldAction::SimpleCall {
                    name,
                    args: &rest[..rest.len() - 1],
                },
                prefix,
                suffix,
            });
        }
    }
    if let Some((display, after)) = fmt.split_once(":'") {
        let program = after
            .strip_suffix('\'')
            .ok_or("Unclosed template expression")?;
        return Ok(FieldSpec {
            display,
            action: FieldAction::Program(program),
            prefix,
            suffix,
        });
    }
    Ok(FieldSpec {
        display: fmt,
        action: FieldAction::Plain,
        prefix,
        suffix,
    })
}

/// Validate template syntax without executing arbitrary program logic against a live book.
pub fn validate(template: &str) -> Result<()> {
    if template.trim().is_empty() {
        return Err("Template cannot be empty".into());
    }
    if template.trim_start().starts_with("python:") {
        return Err("Python templates are not supported".into());
    }
    if let Some(program) = template.trim_start().strip_prefix("program:") {
        return syntax::parse(program).map(|_| ());
    }
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        rest = &rest[i..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            rest = &rest[2..];
            continue;
        }
        if !rest.starts_with('{') {
            return Err("Unmatched } in template".into());
        }
        let close = find_closing_brace(&rest[1..]).ok_or("Unclosed field in template")?;
        let spec = &rest[1..1 + close];
        let (_, fmt_spec) = spec.split_once(':').unwrap_or((spec, ""));
        let parsed = parse_field_spec(fmt_spec)?;
        if let FieldAction::Program(program) = parsed.action {
            syntax::parse(program)?;
        }
        crate::export::display(parsed.display, "0")?;
        rest = &rest[1 + close + 1..];
    }
    Ok(())
}

pub(super) fn normalize_field_key(key: &str) -> String {
    let key = key.trim().to_lowercase();
    match key.as_str() {
        "date" => "timestamp".to_owned(),
        "sort" => "title_sort".to_owned(),
        _ => key,
    }
}

pub struct Context<'a> {
    pub metadata: &'a Value,
    pub stored: Option<&'a Stored>,
    pub field: &'a dyn Fn(&str) -> Result<String>,
}
impl Context<'_> {
    fn has_book_field(&self, normalized_key: &str) -> bool {
        !normalized_key.is_empty()
            && normalized_key != "user_metadata"
            && (normalized_key == "isbn"
                || self.metadata.get(normalized_key).is_some()
                || self.metadata["user_metadata"].get(normalized_key).is_some())
    }
    fn value_normalized(&self, key: &str) -> &Value {
        self.metadata
            .get(key)
            .unwrap_or(&self.metadata["user_metadata"][key]["#value#"])
    }
    fn value(&self, key: &str) -> &Value {
        let key = normalize_field_key(key);
        self.value_normalized(&key)
    }
    fn series_is_unset(&self) -> bool {
        self.value_normalized("series")
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
    }
    fn isbn_value(&self) -> Option<&str> {
        self.value_normalized("isbn")
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.metadata["identifiers"]["isbn"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
    }
    fn rating_raw_value(&self, key: &str, scale: f64) -> Option<String> {
        let raw = match self.value_normalized(key) {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        raw.filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| ((v * scale).round() as i64).to_string())
    }
    fn is_custom_rating(&self, key: &str) -> bool {
        key.starts_with('#')
            && self.metadata["user_metadata"]
                .get(key)
                .is_some_and(|d| d["datatype"] == "rating")
    }
    fn raw(&self, key: &str, default: Option<&str>) -> String {
        let key = normalize_field_key(key);
        let key = key.as_str();
        if key == "series_index" && self.series_is_unset() {
            return default.unwrap_or("None").into();
        }
        if key == "rating" {
            return self
                .rating_raw_value(key, 2.0)
                .unwrap_or_else(|| default.unwrap_or("None").into());
        }
        if self.is_custom_rating(key) {
            return self
                .rating_raw_value(key, 1.0)
                .unwrap_or_else(|| default.unwrap_or("None").into());
        }
        if key == "isbn" {
            return self
                .isbn_value()
                .map(str::to_owned)
                .unwrap_or_else(|| default.unwrap_or("None").into());
        }
        match self.value_normalized(key) {
            Value::Null
                if key.starts_with('#')
                    && self.metadata["user_metadata"]
                        .get(key)
                        .is_some_and(|d| d["datatype"] == "composite") =>
            {
                (self.field)(key).unwrap_or_default()
            }
            Value::Null => default.unwrap_or("None").into(),
            Value::String(s)
                if s.is_empty() && matches!(key, "series" | "publisher" | "comments") =>
            {
                default.unwrap_or("None").into()
            }
            Value::Array(items) => {
                let is_names = key == "authors"
                    || self.metadata["user_metadata"]
                        .get(key)
                        .is_some_and(|d| d["display"]["is_names"] == true);
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(if is_names { " & " } else { ", " })
            }
            Value::String(s) => s.clone(),
            Value::Bool(b) => if *b { "True" } else { "False" }.into(),
            Value::Object(map)
                if map.get("__class__").and_then(Value::as_str) == Some("datetime.datetime") =>
            {
                map.get("__value__")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| default.unwrap_or("None"))
                    .into()
            }
            v => v.to_string(),
        }
    }
    pub(super) fn program_with_db(
        &self,
        source: &str,
        current: &str,
        db: Option<&rusqlite::Connection>,
    ) -> Result<String> {
        self.program_with_globals(source, current, None, db)
    }
    fn program_with_globals(
        &self,
        source: &str,
        current: &str,
        initial_globals: Option<&BTreeMap<String, String>>,
        db: Option<&rusqlite::Connection>,
    ) -> Result<String> {
        let _guard = TemplateDepthGuard::enter()?;
        let tree = syntax::parse(source)?;
        let globals = initial_globals
            .map(|g| g.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        let mut state = State {
            ctx: self,
            db,
            vars: HashMap::from([("$".to_owned(), current.to_owned())]),
            steps: 0,
            functions: HashMap::new(),
            call_depth: 0,
            globals,
        };
        returned(state.eval(&tree))
    }
    /// Simple template mode supplies the current field as the first function parameter.
    fn simple_call(
        &self,
        name: &str,
        key: &str,
        current: &str,
        args: &str,
        initial_globals: Option<&BTreeMap<String, String>>,
        db: Option<&rusqlite::Connection>,
    ) -> Result<String> {
        let values = if functions::is_zero_arg(name) && args.is_empty() {
            Vec::new()
        } else if name == "field" {
            vec![args.trim().to_owned()]
        } else if name == "format_date_field" {
            let has_field = |candidate: &str| {
                let k = normalize_field_key(candidate);
                !k.is_empty()
                    && (self.metadata.get(&k).is_some()
                        || self.metadata["user_metadata"].get(&k).is_some())
            };
            if let Some((field_name, fmt)) = args.split_once(',')
                && (key.trim().is_empty() || has_field(field_name))
            {
                vec![field_name.trim().to_owned(), fmt.trim_start().to_owned()]
            } else if key.trim().is_empty() {
                vec![args.trim().to_owned()]
            } else {
                vec![key.trim().to_owned(), args.to_owned()]
            }
        } else {
            let mut values = vec![current.to_owned()];
            if matches!(
                name,
                "ifempty"
                    | "list_count"
                    | "list_remove_duplicates"
                    | "count"
                    | "select"
                    | "format_number"
                    | "format_date"
            ) {
                values.push(args.into());
            } else if !args.is_empty() || functions::has_empty_argument(name) {
                let mut text = String::new();
                let mut chars = args.chars().peekable();
                while let Some(c) = chars.next() {
                    if c == '\\' && chars.peek() == Some(&',') {
                        chars.next();
                        text.push(',');
                    } else if c == ',' {
                        values.push(std::mem::take(&mut text));
                    } else {
                        text.push(c);
                    }
                }
                values.push(text);
            }
            values
        };
        if self.stored.and_then(|s| s.get(name)).is_some() {
            let call = Expr::Call(
                name.to_string(),
                values.into_iter().map(Expr::Literal).collect(),
            );
            let globals = initial_globals
                .map(|g| g.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            let mut state = State {
                ctx: self,
                db,
                vars: HashMap::new(),
                globals,
                steps: 0,
                functions: HashMap::new(),
                call_depth: 0,
            };
            return returned(state.eval(&call));
        }
        functions::apply(self, db, name, &values)
    }
}

fn number(s: &str) -> Result<f64> {
    Ok(if matches!(s, "" | "None") {
        0.0
    } else {
        s.trim().parse()?
    })
}
fn strict_number(s: &str) -> Result<f64> {
    let n: f64 = s.trim().parse()?;
    if !n.is_finite() {
        return Err(format!("could not convert string to float: {s:?}").into());
    }
    Ok(n)
}
fn truth(b: bool) -> String {
    if b { "1" } else { "" }.into()
}
fn regex(pattern: &str) -> Result<fancy_regex::Regex> {
    Ok(fancy_regex::Regex::new(&format!("(?i){pattern}"))?)
}
type FileStamp = Option<(u64, std::time::SystemTime)>;
type CollatorStamp = (Option<std::path::PathBuf>, FileStamp, FileStamp, FileStamp);

struct CachedCollator {
    stamp: CollatorStamp,
    collator: Option<std::sync::Arc<icu_collator::CollatorBorrowed<'static>>>,
}

fn file_stamp(path: &std::path::Path) -> FileStamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

pub(super) fn collator() -> Option<std::sync::Arc<icu_collator::CollatorBorrowed<'static>>> {
    use icu_collator::{
        Collator,
        options::{CollatorOptions, Strength},
    };
    use std::sync::{Arc, Mutex};

    static CACHE: Mutex<Option<CachedCollator>> = Mutex::new(None);
    let dir = crate::preferences::config_dir();
    let stamp: CollatorStamp = match &dir {
        Some(d) => (
            Some(d.clone()),
            file_stamp(&d.join("global.py.json")),
            file_stamp(&d.join("tweaks.json")),
            file_stamp(&d.join("tweaks.py")),
        ),
        None => (None, None, None, None),
    };
    if let Ok(guard) = CACHE.lock()
        && let Some(cached) = guard.as_ref()
        && cached.stamp == stamp
    {
        return cached.collator.clone();
    }

    // calibre's strcmp uses the case-insensitive sort collator.
    let mut opts = CollatorOptions::default();
    opts.strength = Some(Strength::Secondary);
    let settings = crate::preferences::read_json("global.py.json");
    let tweaks = crate::preferences::read_tweaks();
    let locale = tweaks
        .get("locale_for_sorting")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| settings["language"].as_str())
        .unwrap_or("en")
        .replace('_', "-");
    let locale = locale
        .parse::<icu_locale_core::Locale>()
        .unwrap_or(icu_locale_core::Locale::UNKNOWN);
    let mut prefs: icu_collator::CollatorPreferences = locale.into();
    if settings["numeric_collation"] == true {
        prefs.numeric_ordering = Some(icu_collator::preferences::CollationNumericOrdering::True);
    }
    let built = Collator::try_new(prefs, opts).ok().map(Arc::new);
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some(CachedCollator {
            stamp,
            collator: built.clone(),
        });
    }
    built
}

fn compare_with(
    collator: Option<&icu_collator::CollatorBorrowed<'static>>,
    a: &str,
    b: &str,
) -> Ordering {
    collator
        .map(|c| c.compare(a, b))
        .unwrap_or_else(|| a.to_lowercase().cmp(&b.to_lowercase()))
}

fn compare(a: &str, b: &str) -> Ordering {
    let c = collator();
    compare_with(c.as_deref(), a, b)
}

pub(super) fn compare_case(a: &str, b: &str) -> Ordering {
    use icu_collator::{
        Collator, CollatorPreferences,
        options::{CollatorOptions, Strength},
        preferences::CollationCaseFirst,
    };
    use std::sync::LazyLock;
    static COLLATOR: LazyLock<Option<icu_collator::CollatorBorrowed<'static>>> =
        LazyLock::new(|| {
            let mut prefs = CollatorPreferences::default();
            prefs.case_first = Some(CollationCaseFirst::Upper);
            let mut opts = CollatorOptions::default();
            opts.strength = Some(Strength::Tertiary);
            Collator::try_new(prefs, opts).ok()
        });
    COLLATOR
        .as_ref()
        .map(|c| c.compare(a, b))
        .unwrap_or_else(|| a.cmp(b))
}

fn unknown_book_metadata(book_id: i64) -> Value {
    serde_json::json!({
        "id": book_id,
        "title": "Unknown",
        "title_sort": "Unknown",
        "authors": [],
        "author_sort": "",
        "tags": [],
        "series": "",
        "series_index": 1.0,
        "series_sort": "",
        "publisher": "",
        "comments": "",
        "rating": 0.0,
        "languages": [],
        "formats": [],
        "identifiers": {},
        "has_cover": false,
        "size": 0,
        "pages": Value::Null,
        "timestamp": Value::Null,
        "pubdate": Value::Null,
        "last_modified": Value::Null,
        "uuid": Value::Null,
        "path": "",
        "annotation_count": 0,
        "user_metadata": {},
    })
}
fn test_order(op: &str, order: Option<Ordering>) -> bool {
    match op {
        "==" => order == Some(Ordering::Equal),
        "!=" => order != Some(Ordering::Equal),
        "<" => order == Some(Ordering::Less),
        "<=" => matches!(order, Some(Ordering::Less | Ordering::Equal)),
        ">" => order == Some(Ordering::Greater),
        _ => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
    }
}

#[derive(Debug)]
enum Flow {
    Return(String),
    Break(Option<String>),
    Continue(Option<String>),
}
impl std::fmt::Display for Flow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Return(_) => "Return outside program",
            Self::Break(_) => "Break outside loop",
            Self::Continue(_) => "Continue outside loop",
        })
    }
}
impl std::error::Error for Flow {}
fn returned(result: Result<String>) -> Result<String> {
    match result {
        Err(e) => match e.downcast::<Flow>() {
            Ok(flow) => match *flow {
                Flow::Return(v) => Ok(v),
                other => Err(other.into()),
            },
            Err(e) => Err(e),
        },
        ok => ok,
    }
}
struct State<'a, 'b> {
    ctx: &'a Context<'b>,
    db: Option<&'a rusqlite::Connection>,
    vars: HashMap<String, String>,
    steps: usize,
    functions: HashMap<String, std::sync::Arc<syntax::Function>>,
    call_depth: usize,
    globals: HashMap<String, String>,
}
impl State<'_, '_> {
    fn eval(&mut self, e: &Expr) -> Result<String> {
        self.steps += 1;
        if self.steps > 100_000 {
            return Err("Template evaluation exceeded the operation limit".into());
        }
        let value = match e {
            Expr::Literal(v) => v.clone(),
            Expr::Define(name, f) => {
                self.functions.insert(name.clone(), f.clone());
                String::new()
            }
            Expr::Return(expr) => return Err(Flow::Return(self.eval(expr)?).into()),
            Expr::Continue => return Err(Flow::Continue(None).into()),
            Expr::Break => return Err(Flow::Break(None).into()),
            Expr::Field(k, raw) => {
                if *raw {
                    self.ctx.raw(k, None)
                } else {
                    (self.ctx.field)(k)?
                }
            }
            Expr::Variable(k) => self
                .vars
                .get(k)
                .ok_or_else(|| format!("Unknown template variable {k}"))?
                .clone(),
            Expr::Assign(k, expr) => {
                let v = self.eval(expr)?;
                self.vars.insert(k.clone(), v.clone());
                v
            }
            Expr::Block(items) => {
                let mut last = String::new();
                let mut has_last = false;
                for x in items {
                    match self.eval(x) {
                        Ok(v) => {
                            last = v;
                            has_last = true;
                        }
                        Err(e) => {
                            return match e.downcast::<Flow>() {
                                Ok(flow) => Err(match *flow {
                                    Flow::Continue(None) if has_last => Flow::Continue(Some(last)),
                                    Flow::Break(None) if has_last => Flow::Break(Some(last)),
                                    f => f,
                                }
                                .into()),
                                Err(e) => Err(e),
                            };
                        }
                    }
                }
                last
            }
            Expr::If(test, yes, no) => {
                if self.eval(test)?.is_empty() {
                    self.eval(no)?
                } else {
                    self.eval(yes)?
                }
            }
            Expr::For(var, source, separator, body) => {
                if let Expr::Call(name, args) = source.as_ref()
                    && name == "range"
                {
                    let evaluated = args
                        .iter()
                        .map(|e| self.eval(e))
                        .collect::<Result<Vec<_>>>()?;
                    let refs: Vec<&str> = evaluated.iter().map(String::as_str).collect();
                    let values = functions::eval_range_values(&refs)?;
                    return self.iterate(var, values.into_iter().map(|v| v.to_string()), body);
                }
                let sep = match separator {
                    Some(s) => self.eval(s)?,
                    None => ",".to_owned(),
                };
                if sep.is_empty() {
                    return Err("Empty template list separator".into());
                }
                let split_list = |s: &str| -> Vec<String> {
                    s.split(&sep)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                };
                let field_items = |field_key: &str| -> Result<Vec<String>> {
                    if field_key == "isbn" {
                        return Ok(self.ctx.isbn_value().map(split_list).unwrap_or_default());
                    }
                    if field_key == "series_index" && self.ctx.series_is_unset() {
                        return Ok(Vec::new());
                    }
                    if field_key == "rating" {
                        return Ok(self
                            .ctx
                            .rating_raw_value(field_key, 2.0)
                            .map(|s| split_list(&s))
                            .unwrap_or_default());
                    }
                    if self.ctx.is_custom_rating(field_key) {
                        return Ok(self
                            .ctx
                            .rating_raw_value(field_key, 1.0)
                            .map(|s| split_list(&s))
                            .unwrap_or_default());
                    }
                    match self.ctx.value_normalized(field_key) {
                        Value::Null => {
                            if field_key.starts_with('#')
                                && self.ctx.metadata["user_metadata"]
                                    .get(field_key)
                                    .and_then(|u| u.get("datatype"))
                                    .and_then(Value::as_str)
                                    == Some("composite")
                            {
                                Ok(split_list(&(self.ctx.field)(field_key)?))
                            } else {
                                Ok(Vec::new())
                            }
                        }
                        Value::Array(v) => Ok(v
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()),
                        Value::Object(map)
                            if map.get("__class__").and_then(Value::as_str)
                                == Some("datetime.datetime") =>
                        {
                            Ok(split_list(
                                map.get("__value__").and_then(Value::as_str).unwrap_or(""),
                            ))
                        }
                        Value::Object(map) => Ok(map.keys().cloned().collect()),
                        Value::String(s) => Ok(split_list(s)),
                        Value::Bool(b) => Ok(vec![if *b { "True" } else { "False" }.to_owned()]),
                        other => Ok(split_list(&other.to_string())),
                    }
                };
                let items: Vec<String> = if let Expr::Variable(name) = source.as_ref()
                    && !self.vars.contains_key(name)
                {
                    let norm = normalize_field_key(name);
                    if self.ctx.has_book_field(&norm) {
                        field_items(&norm)?
                    } else {
                        return Err(format!("Unknown template variable {name}").into());
                    }
                } else {
                    let value = self.eval(source)?;
                    let exact = if value == "sort" {
                        "title_sort"
                    } else {
                        value.as_str()
                    };
                    if self.ctx.has_book_field(exact) {
                        field_items(exact)?
                    } else {
                        split_list(&value)
                    }
                };
                self.iterate(var, items.into_iter(), body)?
            }
            Expr::With { book_id, body } => {
                if let Some(stored) = self.ctx.stored {
                    stored.check_database_access("with")?;
                }
                let _guard = TemplateDepthGuard::enter()?;
                let raw_id = self.eval(book_id)?;
                let id: i64 = raw_id
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid literal for int() with base 10: '{raw_id}'"))?;
                let owned_db;
                let conn = if let Some(c) = self.db {
                    c
                } else if let Some(root) = self.ctx.stored.and_then(|s| s.root()) {
                    owned_db = crate::connect_read(root)?;
                    &owned_db
                } else {
                    return Err("The function with statement can be used only in the GUI".into());
                };
                let target_meta =
                    match crate::read_metadata_fields_with_composites(conn, id, true, false) {
                        Ok(meta) => meta,
                        Err(e) => {
                            let is_missing =
                                e.downcast_ref::<rusqlite::Error>().is_some_and(|re| {
                                    matches!(re, rusqlite::Error::QueryReturnedNoRows)
                                });
                            if is_missing {
                                unknown_book_metadata(id)
                            } else {
                                return Err(e);
                            }
                        }
                    };
                let columns = crate::custom::columns(conn)?;
                let stored = self.ctx.stored;
                let lookup = |k: &str| {
                    crate::composite::format_metadata_field(
                        &target_meta,
                        &columns,
                        stored,
                        Some(conn),
                        k,
                    )
                };
                let child_ctx = Context {
                    metadata: &target_meta,
                    stored,
                    field: &lookup,
                };
                let mut child = State {
                    ctx: &child_ctx,
                    db: Some(conn),
                    vars: std::mem::take(&mut self.vars),
                    steps: self.steps,
                    functions: std::mem::take(&mut self.functions),
                    call_depth: self.call_depth,
                    globals: std::mem::take(&mut self.globals),
                };
                let res = child.eval(body);
                self.vars = child.vars;
                self.steps = child.steps;
                self.functions = child.functions;
                self.globals = child.globals;
                res?
            }
            Expr::Unary(op, expr) => {
                let v = self.eval(expr)?;
                match op.as_str() {
                    "!" => truth(v.is_empty()),
                    "-" => {
                        let n = strict_number(&v)?;
                        let val = if n == 0.0 { 0.0 } else { -n };
                        val.to_string()
                    }
                    _ => {
                        let n = strict_number(&v)?;
                        let val = if n == 0.0 { 0.0 } else { n };
                        val.to_string()
                    }
                }
            }
            Expr::Binary(op, a, b) => {
                let a = self.eval(a)?;
                match op.as_str() {
                    "&&" => truth(!a.is_empty() && !self.eval(b)?.is_empty()),
                    "||" => truth(!a.is_empty() || !self.eval(b)?.is_empty()),
                    _ => {
                        let b = self.eval(b)?;
                        match op.as_str() {
                            "&" => a + &b,
                            "+" => (number(&a)? + number(&b)?).to_string(),
                            "-" => (number(&a)? - number(&b)?).to_string(),
                            "*" => (number(&a)? * number(&b)?).to_string(),
                            "/" => {
                                let divisor = number(&b)?;
                                if divisor == 0. {
                                    return Err("Division by zero in template".into());
                                }
                                (number(&a)? / divisor).to_string()
                            }
                            "in" => truth(regex(&a)?.is_match(&b)?),
                            "inlist" | "inlist_field" => {
                                let pattern = regex(&a)?;
                                let list_items: Vec<String> = if op == "inlist_field" {
                                    functions::field_list_items(self.ctx, &b)?
                                } else {
                                    b.split(',')
                                        .map(|s| s.trim().to_owned())
                                        .filter(|s| !s.is_empty())
                                        .collect()
                                };
                                let mut found = false;
                                for item in &list_items {
                                    if pattern.is_match(item)? {
                                        found = true;
                                        break;
                                    }
                                }
                                truth(found)
                            }
                            op if op.ends_with('#') => truth(test_order(
                                &op[..op.len() - 1],
                                number(&a)?.partial_cmp(&number(&b)?),
                            )),
                            _ => truth(test_order(op, Some(compare(&a, &b)))),
                        }
                    }
                }
            }
            Expr::Call(name, args) => self.call(name, args)?,
        };
        if value.len() > 1024 * 1024 {
            return Err("Template result is too long".into());
        }
        Ok(value)
    }
    fn iterate(
        &mut self,
        name: &str,
        items: impl Iterator<Item = String>,
        body: &Expr,
    ) -> Result<String> {
        let mut result = String::new();
        for item in items {
            self.vars.insert(name.to_owned(), item);
            match self.eval(body) {
                Ok(v) => result = v,
                Err(e) => match *e.downcast::<Flow>()? {
                    Flow::Continue(v) => {
                        if let Some(v) = v {
                            result = v;
                        }
                    }
                    Flow::Break(v) => return Ok(v.unwrap_or(result)),
                    f => return Err(f.into()),
                },
            }
        }
        Ok(result)
    }
    fn eval_bounded_arg(&mut self, expr: &Expr, total: &mut usize) -> Result<String> {
        let value = self.eval(expr)?;
        *total = total.saturating_add(value.len());
        if *total > MAX_TEMPLATE_ARG_BYTES {
            return Err("Template arguments are too long".into());
        }
        Ok(value)
    }
    fn call(&mut self, name: &str, args: &[Expr]) -> Result<String> {
        if let Some(f) = self.functions.get(name).cloned() {
            if args.len() > f.parameters.len() {
                return Err(format!("Too many arguments for {name}").into());
            }
            if self.call_depth >= 32 {
                return Err("Template call nesting is too deep".into());
            }
            let mut vars = HashMap::new();
            let mut arg_bytes = 0usize;
            for (i, (key, default)) in f.parameters.iter().enumerate() {
                let value =
                    self.eval_bounded_arg(args.get(i).unwrap_or(default), &mut arg_bytes)?;
                vars.insert(key.clone(), value);
            }
            let outer = std::mem::replace(&mut self.vars, vars);
            self.call_depth += 1;
            let value = returned(self.eval(&f.body));
            self.call_depth -= 1;
            self.vars = outer;
            return value;
        }
        if let Some(program) = self.ctx.stored.and_then(|s| s.get(name)) {
            if self.call_depth >= 32 {
                return Err("Stored template call nesting is too deep".into());
            }
            let program = program.as_ref().map_err(|e| e.to_string())?;
            let mut vars = HashMap::new();
            let mut arg_bytes = 0usize;
            for (i, arg) in args.iter().enumerate() {
                let value = self.eval_bounded_arg(arg, &mut arg_bytes)?;
                vars.insert(format!("*arg_{i}"), value);
            }
            let previous = std::mem::replace(&mut self.vars, vars);
            let local_functions = std::mem::take(&mut self.functions);
            self.call_depth += 1;
            let result = returned(self.eval(program));
            self.call_depth -= 1;
            self.functions = local_functions;
            self.vars = previous;
            return result;
        }
        match (name, args) {
            ("arguments" | "globals" | "set_globals", args) => {
                let mut last = String::new();
                for (i, arg) in args.iter().enumerate() {
                    let arg = match arg {
                        Expr::Block(items) if items.len() == 1 => &items[0],
                        other => other,
                    };
                    let (key, default_expr) = match arg {
                        Expr::Variable(k) => (k, None),
                        Expr::Assign(k, expr) => (k, Some(expr.as_ref())),
                        _ => return Err(format!("Expected a variable in {name}").into()),
                    };
                    last = match name {
                        "arguments" => match self.vars.get(&format!("*arg_{i}")).cloned() {
                            Some(existing) => existing,
                            None => match default_expr {
                                Some(expr) => self.eval(expr)?,
                                None => String::new(),
                            },
                        },
                        "globals" => match self.globals.get(key).cloned() {
                            Some(existing) => existing,
                            None => match default_expr {
                                Some(expr) => self.eval(expr)?,
                                None => String::new(),
                            },
                        },
                        _ => match self.vars.get(key).cloned() {
                            Some(existing) => existing,
                            None => match default_expr {
                                Some(expr) => self.eval(expr)?,
                                None => String::new(),
                            },
                        },
                    };
                    if name == "set_globals" {
                        self.globals.insert(key.clone(), last.clone());
                    } else {
                        self.vars.insert(key.clone(), last.clone());
                    }
                }
                Ok(if name == "arguments" {
                    String::new()
                } else {
                    last
                })
            }
            ("test", [cond, yes, no]) => {
                if self.eval(cond)?.is_empty() {
                    self.eval(no)
                } else {
                    self.eval(yes)
                }
            }
            ("contains", [s, p, yes, no]) => {
                let s = self.eval(s)?;
                let p = regex(&self.eval(p)?)?;
                if p.is_match(&s)? {
                    self.eval(yes)
                } else {
                    self.eval(no)
                }
            }
            ("first_non_empty", items) => {
                for e in items {
                    let v = self.eval(e)?;
                    if !v.is_empty() {
                        return Ok(v);
                    }
                }
                Ok(String::new())
            }
            ("switch_if", items) if items.len() % 2 == 1 => {
                let (default, pairs) = items.split_last().unwrap();
                for pair in pairs.as_chunks::<2>().0 {
                    if !self.eval(&pair[0])?.is_empty() {
                        return self.eval(&pair[1]);
                    }
                }
                self.eval(default)
            }
            ("assign", args) => {
                let [target_expr, value_expr] = args else {
                    return Err("Incorrect number of arguments for function assign".into());
                };
                let target_expr = match target_expr {
                    Expr::Block(items) if items.len() == 1 => &items[0],
                    other => other,
                };
                let target = match target_expr {
                    Expr::Variable(k) => k.clone(),
                    other => self.eval(other)?,
                };
                if self.vars.len() >= 10_000 && !self.vars.contains_key(&target) {
                    return Err("Too many template variables".into());
                }
                let value = self.eval(value_expr)?;
                self.vars.insert(target, value.clone());
                Ok(value)
            }
            ("f_string", args) => {
                let [str_expr] = args else {
                    return Err("Incorrect number of arguments for function f_string".into());
                };
                let _guard = TemplateDepthGuard::enter()?;
                let text = self.eval(str_expr)?;
                let mut out = String::with_capacity(text.len());
                let mut rest = text.as_str();
                while let Some(open) = rest.find('{') {
                    out.push_str(&rest[..open]);
                    let after_open = &rest[open + 1..];
                    let line_end = after_open.find('\n').unwrap_or(after_open.len());
                    if let Some(close) = after_open[..line_end].find('}') {
                        let inner = &after_open[..close];
                        let parsed = syntax::parse(inner)?;
                        let val = self.eval(&parsed)?;
                        if out.len().saturating_add(val.len()) > 1024 * 1024 {
                            return Err("Template result is too long".into());
                        }
                        out.push_str(&val);
                        rest = &after_open[close + 1..];
                    } else {
                        out.push('{');
                        rest = after_open;
                    }
                }
                if out.len().saturating_add(rest.len()) > 1024 * 1024 {
                    return Err("Template result is too long".into());
                }
                out.push_str(rest);
                Ok(out)
            }
            ("eval", args) => {
                let [tmpl_expr] = args else {
                    return Err("Incorrect number of arguments for function eval".into());
                };
                let raw = self.eval(tmpl_expr)?;
                let expanded = raw.replace("[[", "{").replace("]]", "}");
                let mut map = serde_json::Map::with_capacity(self.vars.len());
                for (k, v) in &self.vars {
                    map.insert(k.clone(), Value::String(v.clone()));
                }
                let eval_meta = Value::Object(map);
                let vars = &self.vars;
                let lookup = |k: &str| {
                    if k.is_empty() {
                        return Ok(String::new());
                    }
                    Ok(vars
                        .get(k)
                        .or_else(|| vars.get(&k.to_lowercase()))
                        .cloned()
                        .unwrap_or_else(|| format!("No such variable {k}")))
                };
                let sub_ctx = Context {
                    metadata: &eval_meta,
                    stored: self.ctx.stored,
                    field: &lookup,
                };
                sub_ctx.render_with_db(&expanded, self.db)
            }
            ("template", args) => {
                let [tmpl_expr] = args else {
                    return Err("Incorrect number of arguments for function template".into());
                };
                let raw = self.eval(tmpl_expr)?;
                let expanded = raw.replace("[[", "{").replace("]]", "}");
                self.ctx.render_with_db(&expanded, self.db)
            }
            ("list_split", args) => {
                let [list_expr, sep_expr, prefix_expr] = args else {
                    return Err("Incorrect number of arguments for function list_split".into());
                };
                let list_val = self.eval(list_expr)?;
                let sep = self.eval(sep_expr)?;
                if sep.is_empty() {
                    return Err("Empty template list separator".into());
                }
                let prefix = self.eval(prefix_expr)?;
                if prefix.len() > 256 {
                    return Err("Template variable prefix is too long".into());
                }
                let parts: Vec<&str> = list_val.split(&sep).map(str::trim).collect();
                self.steps = self.steps.saturating_add(parts.len());
                if self.steps > 100_000 {
                    return Err("Template evaluation exceeded the operation limit".into());
                }
                if self.vars.len().saturating_add(parts.len()) > 10_000 {
                    return Err("Too many template variables".into());
                }
                if parts.len().saturating_mul(prefix.len().saturating_add(16)) > 1024 * 1024 {
                    return Err("Template variables are too large".into());
                }
                let mut last = String::new();
                for (idx, item) in parts.iter().enumerate() {
                    let v = (*item).to_owned();
                    self.vars.insert(format!("{prefix}_{idx}"), v.clone());
                    last = v;
                }
                Ok(last)
            }
            ("switch", [value, rest @ ..]) if rest.len() % 2 == 1 => {
                let value = self.eval(value)?;
                let (default, pairs) = rest.split_last().unwrap();
                for pair in pairs.as_chunks::<2>().0 {
                    if regex(&self.eval(&pair[0])?)?.is_match(&value)? {
                        return self.eval(&pair[1]);
                    }
                }
                self.eval(default)
            }
            _ => {
                let mut evaluated = Vec::with_capacity(args.len());
                let mut arg_bytes = 0usize;
                for e in args {
                    evaluated.push(self.eval_bounded_arg(e, &mut arg_bytes)?);
                }
                functions::apply(self.ctx, self.db, name, &evaluated)
            }
        }
    }
}

fn is_align(c: char) -> bool {
    matches!(c, '<' | '>' | '^')
}

fn split_prefix_suffix(spec: &str) -> (&str, &str, &str) {
    if spec.trim_start().starts_with("program:") {
        return (spec, "", "");
    }
    let mut in_single_quote = false;
    let mut inner_double_quote = false;
    let mut parens = 0usize;
    let mut first_bar: Option<usize> = None;
    let mut chars = spec.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if in_single_quote {
            if c == '\\' {
                chars.next();
            } else if inner_double_quote {
                if c == '"' {
                    inner_double_quote = false;
                }
            } else if c == '"' {
                inner_double_quote = true;
            } else if c == '\'' {
                in_single_quote = false;
            }
        } else {
            let is_fill = i == 0 && chars.peek().is_some_and(|(_, next)| is_align(*next));
            match c {
                '\'' if !is_fill && parens == 0 => in_single_quote = true,
                '(' if !is_fill => parens += 1,
                ')' => parens = parens.saturating_sub(1),
                '|' if parens == 0 => {
                    first_bar = Some(i);
                    break;
                }
                _ => {}
            }
        }
    }
    if let Some(first) = first_bar
        && let Some(rel) = spec[first + 1..].find('|')
    {
        let second = first + 1 + rel;
        (
            &spec[..first],
            &spec[first + 1..second],
            &spec[second + 1..],
        )
    } else {
        (spec, "", "")
    }
}

fn find_matching_single_quote(s: &str) -> Option<usize> {
    let mut in_double = false;
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if in_double {
            if c == '"' {
                in_double = false;
            }
        } else if c == '"' {
            in_double = true;
        } else if c == '\'' {
            return Some(i);
        }
    }
    None
}

fn is_non_comment_hash(body: &str, pos: usize) -> bool {
    let before = &body[..pos];
    let after = &body[pos + 1..];
    (before.ends_with('$')
        && after
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_'))
        || before.ends_with("==")
        || before.ends_with("!=")
        || before.ends_with("<=")
        || before.ends_with(">=")
        || before.ends_with('<')
        || before.ends_with('>')
}

fn find_closing_brace(s: &str) -> Option<usize> {
    if let Some((before_colon, after_colon)) = s.split_once(':')
        && !before_colon.contains(['{', '}'])
        && let Some(after_program) = after_colon.trim_start().strip_prefix("program:")
    {
        let body_start = s.len() - after_program.len();
        let body = &s[body_start..];
        let mut quote: Option<char> = None;
        let mut parens = 0usize;
        let mut brace_depth = 0usize;
        let mut chars = body.char_indices();
        while let Some((i, c)) = chars.next() {
            if let Some(q) = quote {
                if c == '\\' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
            } else {
                match c {
                    '#' if !is_non_comment_hash(body, i) => {
                        for (_, ch) in chars.by_ref() {
                            if ch == '\n' {
                                break;
                            }
                        }
                    }
                    '\'' | '"' => quote = Some(c),
                    '(' => parens += 1,
                    ')' => parens = parens.saturating_sub(1),
                    '{' => brace_depth += 1,
                    '}' => {
                        if brace_depth > 0 {
                            brace_depth -= 1;
                        } else if parens == 0 {
                            return Some(body_start + i);
                        }
                    }
                    _ => {}
                }
            }
        }
        return None;
    }

    let mut in_prefix_suffix = false;
    let mut seen_colon = false;
    let mut prev_was_colon = false;
    let mut brace_depth = 0usize;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !in_prefix_suffix {
            if c == '\\' {
                chars.next();
                prev_was_colon = false;
                continue;
            }
            if prev_was_colon
                && c == '\''
                && !chars.peek().is_some_and(|(_, next)| is_align(*next))
                && let Some(rel_end) = find_matching_single_quote(&s[i + 1..])
                && s[i + 1 + rel_end + 1..].starts_with(['}', '|'])
            {
                let end = i + 1 + rel_end;
                while let Some(&(next_i, _)) = chars.peek() {
                    if next_i <= end {
                        chars.next();
                    } else {
                        break;
                    }
                }
                prev_was_colon = false;
                continue;
            }
            if c == ':' {
                seen_colon = true;
                prev_was_colon = true;
                continue;
            }
            if seen_colon && c == '|' {
                in_prefix_suffix = true;
                prev_was_colon = false;
                continue;
            }
        }
        prev_was_colon = false;
        match c {
            '{' => brace_depth += 1,
            '}' => {
                if brace_depth > 0 {
                    brace_depth -= 1;
                } else {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

impl Context<'_> {
    fn formatted(
        &self,
        key: &str,
        spec: &str,
        current: &str,
        globals: Option<&BTreeMap<String, String>>,
        db: Option<&rusqlite::Connection>,
    ) -> Result<String> {
        let parsed = parse_field_spec(spec)?;
        let value = match parsed.action {
            FieldAction::Program(program) => {
                self.program_with_globals(program, current, globals, db)?
            }
            FieldAction::SimpleCall { name, args } => self
                .simple_call(name, key, current, args, globals, db)?
                .trim()
                .to_owned(),
            FieldAction::Plain => current.to_owned(),
        };
        if value.is_empty() {
            return Ok(String::new());
        }
        Ok(format!(
            "{}{}{}",
            parsed.prefix,
            crate::export::display(parsed.display, &value)?,
            parsed.suffix
        ))
    }
    pub fn render(&self, template: &str) -> Result<String> {
        self.render_inner(template, None, None)
    }
    pub(crate) fn render_with_db(
        &self,
        template: &str,
        db: Option<&rusqlite::Connection>,
    ) -> Result<String> {
        self.render_inner(template, None, db)
    }
    /// Render a template with pre-populated GPM globals (accessible via `globals(...)`).
    pub fn render_with_globals(
        &self,
        template: &str,
        globals: &BTreeMap<String, String>,
    ) -> Result<String> {
        self.render_inner(template, Some(globals), None)
    }
    fn render_inner(
        &self,
        template: &str,
        globals: Option<&BTreeMap<String, String>>,
        db: Option<&rusqlite::Connection>,
    ) -> Result<String> {
        let _guard = TemplateDepthGuard::enter()?;
        if template.trim_start().starts_with("python:") {
            return Err("Python templates are not supported".into());
        }
        if let Some(program) = template.trim_start().strip_prefix("program:") {
            return self
                .program_with_globals(program, "", globals, db)
                .map(|v| v.trim_matches(' ').to_owned());
        }
        let mut rest = template;
        let mut output = String::new();
        while let Some(i) = rest.find(['{', '}']) {
            output.push_str(&rest[..i]);
            rest = &rest[i..];
            if rest.starts_with("{{") || rest.starts_with("}}") {
                output.push(char::from(rest.as_bytes()[0]));
                rest = &rest[2..];
                continue;
            }
            if !rest.starts_with('{') {
                return Err("Unmatched } in template".into());
            }
            let close = find_closing_brace(&rest[1..]).ok_or("Unclosed field in template")?;
            let spec = &rest[1..1 + close];
            let remaining = &rest[1 + close + 1..];
            let (key, fmt) = spec.split_once(':').unwrap_or((spec, ""));
            let current = (self.field)(key)?;
            output.push_str(&self.formatted(key, fmt, &current, globals, db)?);
            rest = remaining;
        }
        output.push_str(rest);
        Ok(output.split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Expected strings checked against calibre 9.20's formatter functions.
    fn render(template: &str) -> Result<String> {
        let metadata = json!({"tags":"a,A,b", "size":"4"});
        let field = |key: &str| Ok(metadata[key].as_str().unwrap_or_default().to_owned());
        Context {
            metadata: &metadata,
            field: &field,
            stored: None,
        }
        .render(template)
    }

    #[test]
    fn calibre_regex_replacements_validate_groups_even_without_a_match() {
        assert_eq!(
            render(r"program: re('ab', '(a)(b)', '\101-\2\1-$1')").unwrap(),
            "A-ba-$1"
        );
        assert_eq!(
            render(r"program: re('a', '(a)(b)?', 'x\g<0>:\g<2>y')").unwrap(),
            "xa:y"
        );
        assert_eq!(
            render(r"program: re('ab', '(a)', 'x\0y')").unwrap(),
            "x\0yb"
        );
        for replacement in [r"\2", r"\g<3>", r"\g<missing>", r"\400"] {
            assert!(
                render(&format!("program: re('no', '(a)', '{replacement}')")).is_err(),
                "{replacement}"
            );
        }
    }

    #[test]
    fn calibre_list_order_and_spelling() {
        for (expr, expected) in [
            ("list_union('a,A,b','C,B',',')", "C, b, a"),
            ("merge_lists('A|b|c','C|d','|')", "c|d|A|b"),
            ("list_union('Z:: É ::é','z::b::B','::')", "Z::b::É"),
            ("list_remove_duplicates('a,A,b',',')", "A, b"),
            ("list_remove_duplicates(' É | B |é|b | ','|')", "é|b"),
            ("list_difference('a,A,a,B,C,c','b',',')", "a, A, C, c"),
            ("list_intersection('a,A,a,b','A',',')", "a, A"),
        ] {
            assert_eq!(
                render(&format!("program: {expr}")).unwrap(),
                expected,
                "{expr}"
            );
        }
        assert_eq!(render("{tags:list_remove_duplicates(,)}").unwrap(), "A, b");
        assert_eq!(render(r"{tags:list_union(b,\,)}").unwrap(), "b, a");
        assert!(render("program: list_remove_duplicates('a','')").is_err());
    }

    #[test]
    fn calibre_subitems_sort_and_split_only_hierarchy_dots() {
        for (expr, expected) in [
            ("subitems('a.b, A.d, b.e',0,1)", "a, A, b"),
            ("subitems('z.c, d, a.x, a.b, c.e',0,1)", "a, c, d, z"),
            (
                "subitems('A..B.C, Hi. There, A .B.C, .First, End.',0,1)",
                ".First, A .B, A..B, End., Hi. There",
            ),
            ("subitems('A.B.C, D.E',-1,0)", "C, E"),
            ("subitems('','bad','bad')", ""),
        ] {
            assert_eq!(
                render(&format!("program: {expr}")).unwrap(),
                expected,
                "{expr}"
            );
        }
    }

    #[test]
    fn calibre_arithmetic_function_results_preserve_float_text() {
        for (expr, expected) in [
            ("add(3,5,4)", "12.0"),
            ("multiply(3,2,4)", "24.0"),
            ("subtract(10,3)", "7.0"),
            ("divide(10,2)", "5.0"),
            ("add('None','')", "0.0"),
            ("multiply('None',1)", "0.0"),
            ("add(1)", "1.0"),
            ("multiply(3)", "3.0"),
            ("add()", "0"),
            ("multiply()", "1"),
            ("add('1e-05',0)", "1e-05"),
            ("add('1e-04',0)", "0.0001"),
            ("multiply('1e16',2)", "2e+16"),
            ("add('1000000000000000.25',0)", "1000000000000000.2"),
            ("add('nan',0)", "nan"),
            ("divide('-0',2)", "-0.0"),
            ("add('0.1','0.2')", "0.30000000000000004"),
            ("add(2,4) + 1", "7"),
            ("round(1.5)", "2"),
            ("round(2.5)", "2"),
            ("round(3.5)", "4"),
            ("format_number(12.5, 'prefix } {:.1f}')", "prefix } 12.5"),
        ] {
            assert_eq!(
                render(&format!("program: {expr}")).unwrap(),
                expected,
                "{expr}"
            );
        }
        assert!(render("program: round(1.5, 2)").is_err());
        assert_eq!(render("{size:add(2)}").unwrap(), "6.0");
        assert_eq!(render("{size:multiply()}").unwrap(), "0.0");
        assert!(render("program: divide(10,0)").is_err());
        assert!(render("program: add('bad',2)").is_err());
    }

    #[test]
    fn min_and_max_require_a_definition() {
        for name in ["min", "max"] {
            let error = render(&format!("program: {name}(1,2)")).unwrap_err();
            assert!(error.to_string().contains(name));
            let expr = format!("program: def {name}(x,y): x fed; {name}('local','other')");
            assert_eq!(render(&expr).unwrap(), "local");
        }
    }

    #[test]
    fn control_flow_preserves_scope_and_reports_program_errors() {
        let m = json!({"title":"Harbor"});
        let lookup = |key: &str| Ok(m[key].as_str().unwrap_or_default().to_owned());
        let ctx = Context {
            metadata: &m,
            stored: None,
            field: &lookup,
        };
        assert_eq!(
            ctx.render("program: def f(v): v='inner'; return v fed; v='outer'; f(v) & v")
                .unwrap(),
            "innerouter"
        );
        assert_eq!(
            ctx.render("program: for i in range(5): if i ==# 3 then return i fi rof; 'wrong'")
                .unwrap(),
            "3"
        );
        assert!(
            ctx.render("program: for i in range(0, 10, 0): i rof")
                .is_err()
        );
        assert!(ctx.render("program: for i in range(1001): i rof").is_err());
        assert!(ctx.render("program: if 1 then 'missing end'").is_err());
        assert!(ctx.render("program: continue").is_err());
        assert!(ctx.render("program: 1/0").is_err());
        assert!(
            ctx.render(&format!("program: {}", "(".repeat(1000)))
                .is_err()
        );
    }

    #[test]
    fn prefix_suffix_literals_allow_parens_quotes_and_preserve_gpm() {
        let m = json!({
            "title": "Harbor",
            "series": "Voyages",
            "series_index": 2,
            "pubdate": "2024",
            "empty": ""
        });
        let lookup = |key: &str| {
            Ok(match &m[key] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
        };
        let ctx = Context {
            metadata: &m,
            stored: None,
            field: &lookup,
        };
        assert_eq!(
            ctx.render("{title}{series:| (|)}").unwrap(),
            "Harbor (Voyages)"
        );
        assert_eq!(
            ctx.render("{title}{pubdate:| (|)}").unwrap(),
            "Harbor (2024)"
        );
        assert_eq!(
            ctx.render("{title}{series_index:0>2s| (|)}").unwrap(),
            "Harbor (02)"
        );
        assert_eq!(
            ctx.render("{series:|O'Brien |}{title}").unwrap(),
            "O'Brien VoyagesHarbor"
        );
        assert_eq!(
            ctx.render("{title:|| (author's copy)}").unwrap(),
            "Harbor (author's copy)"
        );
        assert_eq!(
            ctx.render("{series:|\"quoted\"|}").unwrap(),
            "\"quoted\"Voyages"
        );
        // Unclosed paren in literal prefix must not hide the closing brace.
        assert_eq!(
            ctx.render("{series:|(|} {title}").unwrap(),
            "(Voyages Harbor"
        );
        // Empty field still suppresses conditional prefix/suffix.
        assert_eq!(ctx.render("{title}{empty:| (|)}").unwrap(), "Harbor");
        // Inline template program mode with nested braces, quotes, and bars still works.
        assert_eq!(
            ctx.render("{title:'if $title == \"}\" then \"a|b\" else \"ok\" fi'| (|)}")
                .unwrap(),
            "(ok)"
        );
        // General program mode inside braces `{:program:...}` tracks strings and braces.
        assert_eq!(
            ctx.render("{:program: if $title == '}' then 'bad' else 'good' fi}")
                .unwrap(),
            "good"
        );
        // Simple function mode with `|` inside parens followed by prefix/suffix works.
        assert_eq!(ctx.render("{series:re(Voy|age,X)| (|)}").unwrap(), "(XXs)");
        // Trailing backslash in literal suffix must not swallow the closing brace.
        assert_eq!(ctx.render("{series:||\\}").unwrap(), "Voyages\\");
        assert_eq!(
            ctx.render("{series:||\\}{title}").unwrap(),
            "Voyages\\Harbor"
        );
        // Double-quoted strings containing apostrophes inside inline TPM '{field:'...'}' work.
        assert_eq!(
            ctx.render("{title:'if $title == \"it's\" then \"ok\" else \"no\" fi'| (|)}")
                .unwrap(),
            "(no)"
        );
        assert_eq!(
            ctx.render("{title:'if $title == \"O'Brien\" then \"}\" else \"ok\" fi'}")
                .unwrap(),
            "ok"
        );
        // SFM arguments containing quotes (paired or unpaired) must not swallow |prefix|suffix.
        let quote_meta = json!({"title": "x'a\"b'y", "series": "O'Brien"});
        let quote_lookup = |k: &str| Ok(quote_meta[k].as_str().unwrap_or_default().to_owned());
        let qctx = Context {
            metadata: &quote_meta,
            field: &quote_lookup,
            stored: None,
        };
        assert_eq!(qctx.render("{title:re('a\"b',_)| [|]}").unwrap(), "[x_y]");
        assert_eq!(qctx.render("{series:re(',_)| (|)}").unwrap(), "(O_Brien)");
    }

    #[test]
    fn re_group_recursion_hits_depth_limit_and_leading_space_program_runs() {
        use serde_json::json;
        let meta = json!({
            "title": "program:re_group('a', '(a)', $$title)",
        });
        let lookup = |k: &str| Ok(meta[k].as_str().unwrap_or_default().to_owned());
        let ctx = Context {
            metadata: &meta,
            field: &lookup,
            stored: None,
        };
        let err = ctx
            .render("program:re_group('a', '(a)', $$title)")
            .unwrap_err();
        assert!(
            err.to_string().contains("too deep"),
            "expected nesting depth error, got: {err}"
        );
        assert_eq!(ctx.render("  program:'ok'").unwrap(), "ok");
    }

    #[test]
    fn raw_field_and_format_date_field_unwrap_jsoncodec_datetime() {
        let meta = json!({
            "timestamp": {
                "__class__": "datetime.datetime",
                "__value__": "2024-05-01T12:00:00+00:00"
            },
            "empty_dt": {
                "__class__": "datetime.datetime",
                "__value__": null
            },
            "missing_dt": {
                "__class__": "datetime.datetime"
            },
            "identifiers": {
                "isbn": "9780441172719"
            },
            "user_metadata": {
                "#read_at": {
                    "datatype": "datetime",
                    "#value#": {
                        "__class__": "datetime.datetime",
                        "__value__": "2025-01-15T08:30:00+00:00"
                    }
                }
            }
        });
        let lookup = |k: &str| Ok(meta[k].as_str().unwrap_or_default().to_owned());
        let ctx = Context {
            metadata: &meta,
            field: &lookup,
            stored: None,
        };
        assert_eq!(
            ctx.render("program: raw_field('timestamp')").unwrap(),
            "2024-05-01T12:00:00+00:00"
        );
        assert_eq!(
            ctx.render("program: $$timestamp").unwrap(),
            "2024-05-01T12:00:00+00:00"
        );
        assert_eq!(
            ctx.render("program: format_date_field('timestamp', 'yyyy-MM-dd')")
                .unwrap(),
            "2024-05-01"
        );
        assert_eq!(
            ctx.render("program: raw_field('#read_at')").unwrap(),
            "2025-01-15T08:30:00+00:00"
        );
        assert_eq!(
            ctx.render("program: format_date_field('#read_at', 'yyyy-MM-dd')")
                .unwrap(),
            "2025-01-15"
        );
        assert_eq!(
            ctx.render("program: raw_field('empty_dt')").unwrap(),
            "None"
        );
        assert_eq!(
            ctx.render("program: raw_field('empty_dt', 'fallback')")
                .unwrap(),
            "fallback"
        );
        assert_eq!(
            ctx.render("program: raw_field('missing_dt', 'fallback')")
                .unwrap(),
            "fallback"
        );
        assert_eq!(
            ctx.render("program: format_date_field('empty_dt', 'yyyy-MM-dd')")
                .unwrap(),
            ""
        );
        assert_eq!(
            ctx.render("program: raw_field('identifiers')").unwrap(),
            r#"{"isbn":"9780441172719"}"#
        );
    }

    #[test]
    fn sfm_field_and_format_date_field_nested_break_continue_comments_and_dos_caps() {
        let meta = json!({
            "title": "Dune",
            "authors": ["Frank Herbert"],
            "pubdate": "1965-08-01T12:00:00+00:00",
            "#score": "5",
        });
        let lookup = |k: &str| {
            Ok(match k {
                "title" => "Dune".into(),
                "authors" => "Frank Herbert".into(),
                "pubdate" => "01 Aug 1965".into(),
                "#score" => "5".into(),
                _ => String::new(),
            })
        };
        let ctx = Context {
            metadata: &meta,
            field: &lookup,
            stored: None,
        };

        // (#17) SFM field() and format_date_field() do not pass rendered field values as field names.
        assert_eq!(
            ctx.render("{title:field(authors)}").unwrap(),
            "Frank Herbert"
        );
        assert_eq!(ctx.render("{:field(authors)}").unwrap(), "Frank Herbert");
        assert_eq!(
            ctx.render("{pubdate:format_date_field(yyyy)}").unwrap(),
            "1965"
        );
        assert_eq!(
            ctx.render("{pubdate:format_date_field(MMMM dd, yyyy)}")
                .unwrap(),
            "August 01, 1965"
        );
        assert_eq!(
            ctx.render("{:format_date_field(pubdate, yyyy)}").unwrap(),
            "1965"
        );
        assert_eq!(
            ctx.render("{title:format_date_field(pubdate, yyyy)}")
                .unwrap(),
            "1965"
        );

        // (#18) Nested Flow::Break / Flow::Continue values survive enclosing blocks.
        assert_eq!(
            ctx.render("program: for i in range(5): if i ==# 2 then 'found'; break fi rof")
                .unwrap(),
            "found"
        );
        assert_eq!(
            ctx.render("program: for i in range(5): 'before'; if i ==# 2 then break fi rof")
                .unwrap(),
            "before"
        );
        assert_eq!(
            ctx.render(
                "program: for i in range(3): if i ==# 2 then 'last'; continue fi; 'other' rof"
            )
            .unwrap(),
            "last"
        );
        assert_eq!(
            ctx.render("program: for i in range(2): break rof").unwrap(),
            ""
        );

        // (#36) Comments with `'` or `}` inside `{:program:...}` don't break brace matching,
        // while `#` in custom column names and numeric ops (`==#`) remain intact.
        assert_eq!(
            ctx.render("{:program:\n# it's a } comment\n'ok'}").unwrap(),
            "ok"
        );
        assert_eq!(
            ctx.render("{#score:program: if $#score ==# 5 then 'top' else 'low' fi}")
                .unwrap(),
            "top"
        );

        // (#3) list_split variable/step caps and map_matching_items 1 MiB cap prevent OOM/DoS.
        let big_list = "a,".repeat(10_005);
        let split_err = ctx
            .render(&format!("program: list_split('{big_list}', ',', 'p')"))
            .unwrap_err();
        assert!(
            split_err
                .to_string()
                .contains("Too many template variables"),
            "{split_err}"
        );
        let medium_list = "a,".repeat(4_000);
        let step_err = ctx
            .render(&format!(
                "program: for i in range(30): list_split('{medium_list}', ',', 'p') rof"
            ))
            .unwrap_err();
        assert!(
            step_err.to_string().contains("operation limit"),
            "{step_err}"
        );
        let pad = "x".repeat(4096);
        let many_items = "a,".repeat(300);
        let map_err = ctx
            .render(&format!(
                "program: list_re('{many_items}', ',', 'a', '{pad}')"
            ))
            .unwrap_err();
        assert!(
            map_err
                .to_string()
                .contains("Template substitution is too long"),
            "{map_err}"
        );
    }

    #[test]
    fn pass2_caps_loop_preservation_validate_spec_key_normalization_and_book_values() {
        let meta = json!({
            "title": "Dune",
            "authors": ["Frank Herbert", "Brian Herbert"],
            "tags": ["SciFi", "Classic"],
            "timestamp": "2024-06-15T10:00:00+00:00",
            "pubdate": "1965-08-01T12:00:00+00:00",
        });
        let lookup = |k: &str| Ok(meta[k].as_str().unwrap_or_default().to_owned());
        let ctx = Context {
            metadata: &meta,
            field: &lookup,
            stored: None,
        };

        // (#2) list_split prefix/key-size cap, State::call cumulative arg byte cap, and strcat cap.
        let long_prefix = "p".repeat(257);
        assert!(
            ctx.render(&format!("program: list_split('a,b', ',', '{long_prefix}')"))
                .is_err()
        );
        let p200 = "p".repeat(200);
        let many_parts = "a,".repeat(5_000);
        assert!(
            ctx.render(&format!(
                "program: list_split('{many_parts}', ',', '{p200}')"
            ))
            .is_err()
        );
        let chunk = "x".repeat(600 * 1024);
        let strcat_err = ctx
            .render(&format!("program: x='{chunk}'; strcat(x, x)"))
            .unwrap_err();
        assert!(
            strcat_err
                .to_string()
                .contains("Template result is too long"),
            "{strcat_err}"
        );
        let arg_err = ctx
            .render(&format!(
                "program: x='{chunk}'; def f(a,b,c,d,e,g,h,i): 'ok' fed; f(x,x,x,x,x,x,x,x)"
            ))
            .unwrap_err();
        assert!(
            arg_err
                .to_string()
                .contains("Template arguments are too long"),
            "{arg_err}"
        );
        let builtin_arg_err = ctx
            .render(&format!("program: x='{chunk}'; and(x,x,x,x,x,x,x,x)"))
            .unwrap_err();
        assert!(
            builtin_arg_err
                .to_string()
                .contains("Template arguments are too long"),
            "{builtin_arg_err}"
        );

        // (#5) Valueless break/continue preserves the previous iteration's result.
        assert_eq!(
            ctx.render("program: for i in range(3): if i ==# 2 then break fi; i rof")
                .unwrap(),
            "1"
        );
        assert_eq!(
            ctx.render("program: for i in range(3): if i ==# 2 then continue fi; i rof")
                .unwrap(),
            "1"
        );

        // (#6) validate shares parse_field_spec and display validation with Context::formatted.
        for bad in [
            "{title:python: 1}",
            "{title:'unclosed}",
            "{title:0>5s:'unclosed}",
            "{title:badfmt}",
            "{title:0>9999s}",
            "{title:0>9999s:uppercase()}",
        ] {
            assert!(validate(bad).is_err(), "{bad}");
        }
        for good in [
            "{title:uppercase()}",
            "{title:0>5s:uppercase()}",
            "{title:0>5s:'$title'}",
            "{title:program: $title}",
            "{title:|pre|suf}",
            "{title:'>5s}",
            "{title:re(:',x)}",
        ] {
            assert!(validate(good).is_ok(), "{good}");
        }

        // (#7) Key normalization handles case, whitespace, and date -> timestamp aliasing.
        assert_eq!(
            ctx.render("program: $$date").unwrap(),
            "2024-06-15T10:00:00+00:00"
        );
        assert_eq!(
            ctx.render("program: raw_field('date')").unwrap(),
            "2024-06-15T10:00:00+00:00"
        );
        assert_eq!(ctx.render("program: $$Title").unwrap(), "Dune");
        assert_eq!(
            ctx.render("program: raw_field('PubDate')").unwrap(),
            "1965-08-01T12:00:00+00:00"
        );
        assert_eq!(
            ctx.render("program: raw_field('Authors')").unwrap(),
            "Frank Herbert & Brian Herbert"
        );
        assert_eq!(
            ctx.render("program: raw_list('Tags', ',')").unwrap(),
            "SciFi,Classic"
        );
        assert_eq!(
            ctx.render("program: format_date_field(' Date ', 'yyyy-MM-dd')")
                .unwrap(),
            "2024-06-15"
        );
        assert_eq!(ctx.render("program: field_exists('Date')").unwrap(), "1");
        assert_eq!(
            ctx.render("program: 'scifi' inlist_field 'Tags'").unwrap(),
            "1"
        );
        assert_eq!(
            ctx.render("program: 'Brian Herbert' inlist_field ' Authors '")
                .unwrap(),
            "1"
        );

        // (#13) book_values('series_index', ...) omits default series_index for non-series books.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();
        crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Standalone".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("series".into(), "Saga".into());
        fields.insert("series_index".into(), "2.5".into());
        crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Sequel".into(),
                authors: vec!["Ada".into()],
                fields,
                ..Default::default()
            },
        )
        .unwrap();
        let stored = Stored::for_library(&root).unwrap();
        let lib_ctx = Context {
            metadata: &meta,
            field: &lookup,
            stored: Some(&stored),
        };
        assert_eq!(
            lib_ctx
                .render("program: book_values('series_index', 'title:Standalone', ',', 0)")
                .unwrap(),
            ""
        );
        assert_eq!(
            lib_ctx
                .render("program: book_values('series_index', 'authors:Ada', ',', 0)")
                .unwrap(),
            "2.5"
        );

        // Single-match regex substitution amplification is bounded inside the inner loops.
        let err_re = ctx
            .render(
                r"program: a='aaaaaaaaaa'; for i in range(16): a=a&a rof; r='\1\1\1\1'; for i in range(12): r=r&r rof; re(a, '(.+)', r)",
            )
            .unwrap_err();
        assert!(err_re.to_string().contains("too long"), "{err_re}");
        let err_re_named = ctx
            .render(
                r"program: a='aaaaaaaaaa'; for i in range(16): a=a&a rof; r='\g<0>\g<0>'; for i in range(12): r=r&r rof; re(a, '.+', r)",
            )
            .unwrap_err();
        assert!(
            err_re_named.to_string().contains("too long"),
            "{err_re_named}"
        );
        let err_re_group = ctx
            .render(
                r"program: a='aaaaaaaaaa'; for i in range(16): a=a&a rof; re_group(a, '(((.+)))', '$', '$', '$')",
            )
            .unwrap_err();
        assert!(
            err_re_group.to_string().contains("too long"),
            "{err_re_group}"
        );
    }

    #[test]
    fn gpm_with_htiw_builtins_reading_progress_and_behavioral_parity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();

        crate::custom::create(&root, "mybool", "MyBool", "bool", false, json!({})).unwrap();
        crate::custom::create(&root, "mytags", "MyTags", "text", true, json!({})).unwrap();
        crate::custom::create(&root, "myint", "MyInt", "int", false, json!({})).unwrap();

        let txt_path = dir.path().join("alpha.txt");
        std::fs::write(&txt_path, "hello world ".repeat(50)).unwrap();
        let mut fields1 = BTreeMap::new();
        fields1.insert("tags".into(), "SciFi, Classic".into());
        fields1.insert("series".into(), "The Saga".into());
        fields1.insert("series_index".into(), "2".into());
        fields1.insert("publisher".into(), "Ace".into());
        fields1.insert("languages".into(), "eng, fra".into());
        fields1.insert("rating".into(), "4".into());
        fields1.insert("#mybool".into(), "true".into());
        fields1.insert("#mytags".into(), "x, y, z".into());
        fields1.insert("#myint".into(), "42".into());
        let id1 = crate::add(
            &root,
            &txt_path,
            &crate::Import {
                title: "Alpha Book".into(),
                authors: vec!["Frank Herbert".into(), "Jane Doe".into()],
                fields: fields1,
                ..Default::default()
            },
        )
        .unwrap();
        let md_path = dir.path().join("alpha.md");
        std::fs::write(&md_path, "# Alpha\n").unwrap();
        crate::attach_format(&root, id1, &md_path, false).unwrap();

        let mut fields2 = BTreeMap::new();
        fields2.insert("tags".into(), "History".into());
        fields2.insert("series".into(), "The Saga".into());
        fields2.insert("series_index".into(), "1".into());
        fields2.insert("rating".into(), "2".into());
        fields2.insert("#myint".into(), "7".into());
        let id2 = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Beta Empty Book".into(),
                authors: vec!["Bob Smith".into()],
                fields: fields2,
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();

        let mut fields3 = BTreeMap::new();
        fields3.insert("tags".into(), "SciFi.Space".into());
        fields3.insert("rating".into(), "5".into());
        fields3.insert("#mybool".into(), "false".into());
        let id3 = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "The Gamma".into(),
                authors: vec!["Alice Able".into()],
                fields: fields3,
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();

        // Links, custom author sort, notes, user_categories (with lenient tuples),
        // last_read_positions, and page counts.
        crate::links::set(
            &root,
            "authors",
            "Frank Herbert",
            "https://example.org/frank",
        )
        .unwrap();
        crate::links::set(&root, "authors", "Jane Doe", "https://example.org/jane").unwrap();
        crate::links::set(&root, "tags", "SciFi", "https://example.org/scifi").unwrap();
        crate::notes::set(&root, "authors", "Frank Herbert", "<p>Frank bio</p>", None).unwrap();
        crate::notes::set(&root, "authors", "Jane Doe", "<p>Jane bio</p>", None).unwrap();
        crate::notes::set(
            &root,
            "tags",
            "SciFi",
            "<p>SciFi <b>note</b></p>",
            Some("SciFi note"),
        )
        .unwrap();
        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                "UPDATE authors SET sort='Herbert, F. Custom' WHERE name='Frank Herbert'",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', ?)",
                [json!({
                    "CatA": [["SciFi", "tags", 0.0]],
                    "CatA.Sub": [["Classic", "tags", null]],
                    "CatB": [["SciFi.Space", "tags"]],
                    "CatRef": [["CatA", "user_categories", 0]],
                    "CatEmpty": []
                })
                .to_string()],
            )
            .unwrap();
            db.execute(
                "INSERT INTO last_read_positions(book, format, user, device, cfi, epoch, pos_frac) VALUES (?1, 'TXT', 'local', 'dev1', '/2/4', 100.0, 0.4567)",
                [id1],
            )
            .unwrap();
            db.execute(
                "INSERT INTO last_read_positions(book, format, user, device, cfi, epoch, pos_frac) VALUES (?1, 'MD', 'bob', 'dev2', '/2/8', 200.0, 0.25)",
                [id1],
            )
            .unwrap();
            db.execute(
                "INSERT INTO last_read_positions(book, format, user, device, cfi, epoch, pos_frac) VALUES (?1, 'TXT', '_', 'dev3', '/2/9', 50.0, 0.80)",
                [id1],
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO books_pages_link(book, pages, algorithm, format, format_size, needs_scan) VALUES (?1, 200, 4, 'TXT', 600, 0)",
                [id1],
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO books_pages_link(book, pages, algorithm, format, format_size, needs_scan) VALUES (?1, 0, 4, '', 0, 0)",
                [id2],
            )
            .unwrap();
        }

        let meta1 = crate::metadata_with_definitions(&root, id1, true).unwrap();
        let meta2 = crate::metadata_with_definitions(&root, id2, true).unwrap();
        let meta3 = crate::metadata_with_definitions(&root, id3, true).unwrap();
        let stored = Stored::for_library(&root).unwrap();
        let db = crate::connect_read(&root).unwrap();
        let cols = crate::custom::columns(&db).unwrap();

        let lookup1 = |k: &str| {
            crate::composite::format_metadata_field(&meta1, &cols, Some(&stored), Some(&db), k)
        };
        let ctx1 = Context {
            metadata: &meta1,
            stored: Some(&stored),
            field: &lookup1,
        };
        let lookup2 = |k: &str| {
            crate::composite::format_metadata_field(&meta2, &cols, Some(&stored), Some(&db), k)
        };
        let ctx2 = Context {
            metadata: &meta2,
            stored: Some(&stored),
            field: &lookup2,
        };
        let lookup3 = |k: &str| {
            crate::composite::format_metadata_field(&meta3, &cols, Some(&stored), Some(&db), k)
        };
        let ctx3 = Context {
            metadata: &meta3,
            stored: Some(&stored),
            field: &lookup3,
        };
        let eval1 = |p: &str| ctx1.program_with_db(p, "", Some(&db)).unwrap();
        let eval2 = |p: &str| ctx2.program_with_db(p, "", Some(&db)).unwrap();
        let eval3 = |p: &str| ctx3.program_with_db(p, "", Some(&db)).unwrap();

        // 1. `with <book_id>: ... htiw` statement
        assert!(validate("program: with 2: $title htiw").is_ok());
        assert!(validate("program: with 2 $title htiw").is_err());
        assert!(validate("program: with 2: $title").is_err());
        assert_eq!(
            eval1(&format!("with {id2}: $title htiw")),
            "Beta Empty Book"
        );
        assert_eq!(
            eval1(&format!(
                "a = $title; b = with {id2}: $title htiw; c = $title; strcat(a, '|', b, '|', c)"
            )),
            "Alpha Book|Beta Empty Book|Alpha Book"
        );
        assert_eq!(
            eval1(&format!(
                "with {id2}: a = $title; b = with {id1}: $title htiw; strcat(a, '|', b, '|', $title) htiw"
            )),
            "Beta Empty Book|Alpha Book|Beta Empty Book"
        );
        assert_eq!(
            eval1(&format!(
                "x = 'before'; with {id2}: x = strcat(x, ':', $title) htiw; x"
            )),
            "before:Beta Empty Book"
        );
        assert_eq!(
            eval1(&format!(
                "bid = ' {id2} '; with bid: field('title') & '|' & $#myint htiw"
            )),
            "Beta Empty Book|7"
        );
        assert_eq!(
            eval1(&format!(
                "def f(): with {id2}: return $title htiw fed; a = f(); strcat(a, '|', $title)"
            )),
            "Beta Empty Book|Alpha Book"
        );
        assert_eq!(
            eval1(&format!(
                "for i in '1,2': with {id2}: x = $title; break htiw rof; strcat(x, '|', $title)"
            )),
            "Beta Empty Book|Alpha Book"
        );
        assert_eq!(
            eval1(&format!(
                "x = ''; for i in '1,2': with {id2}: x = $title; continue htiw; x = 'bad' rof; strcat(x, '|', $title)"
            )),
            "Beta Empty Book|Alpha Book"
        );
        assert_eq!(
            eval1(
                "with 999999: $title & '|' & $authors & '|' & $id & '|' & booksize() & '|' & has_cover() & '|' & approximate_formats() htiw"
            ),
            "Unknown||999999|0||"
        );
        assert_eq!(
            eval1(&format!("with {id2}: template('[[title]]') htiw")),
            "Beta Empty Book"
        );
        assert!(
            ctx1.program_with_db("with 'abc': $title htiw", "", Some(&db))
                .is_err()
        );
        assert!(
            ctx1.program_with_db("with '2.0': $title htiw", "", Some(&db))
                .is_err()
        );
        let missing_colon = ctx1
            .program_with_db("with 2 $title htiw", "", Some(&db))
            .unwrap_err()
            .to_string();
        assert!(missing_colon.contains("expected ':'"), "{missing_colon}");
        let missing_htiw = ctx1
            .program_with_db("with 2: $title", "", Some(&db))
            .unwrap_err()
            .to_string();
        assert!(
            missing_htiw.contains("missing the closing 'htiw'"),
            "{missing_htiw}"
        );
        let no_db_ctx = Context {
            metadata: &meta1,
            stored: None,
            field: &lookup1,
        };
        let no_db_err = no_db_ctx
            .render("program: with 2: $title htiw")
            .unwrap_err()
            .to_string();
        assert!(no_db_err.contains("only in the GUI"), "{no_db_err}");

        // 2. Pure built-ins: assign, f_string, eval, template, list_count_field,
        //    author_sorts, check_yes_no, first_matching_cmp, formats_*
        assert_eq!(eval1("assign(x, 'hello'); x"), "hello");
        assert_eq!(eval1("assign('x', 'world'); x"), "world");
        assert_eq!(eval1("assign(strcat('f', 'oo'), 'bar'); foo"), "bar");
        assert_eq!(eval1("assign('', 'bar')"), "bar");
        assert_eq!(eval1("x = 'y'; assign(x, 'val'); x"), "val");
        assert!(
            ctx1.render("program: x = 'y'; assign(x, 'val'); y")
                .is_err()
        );
        assert!(ctx1.render("program: assign(x)").is_err());
        assert!(ctx1.render("program: assign(x, 1, 2)").is_err());

        assert_eq!(eval1("f_string('Title: {$title}')"), "Title: Alpha Book");
        assert_eq!(eval1("f_string('a={x=5; x+1} b={x}')"), "a=6 b=5");
        assert_eq!(eval1("x = '{$title}'; f_string(x)"), "Alpha Book");
        assert_eq!(
            eval1("def fn(z): z & '!' fed; f_string('{fn($title)}')"),
            "Alpha Book!"
        );
        assert_eq!(eval1("f_string('a{}b')"), "ab");
        assert_eq!(eval1("f_string('a {1} b } c')"), "a 1 b } c");
        assert_eq!(eval1("f_string('a {1} b { c')"), "a 1 b { c");
        assert_eq!(eval1("f_string('a{1\n}b')"), "a{1\n}b");
        assert!(ctx1.render("program: f_string('{{literal}}')").is_err());
        assert!(ctx1.render("program: f_string()").is_err());

        assert_eq!(eval1("x = 4; eval('program: add($x, 2)')"), "6.0");
        assert_eq!(
            eval1("x = 'hi'; eval('[[x:uppercase()]] world')"),
            "HI world"
        );
        assert_eq!(eval1("eval('add(4, 2)')"), "add(4, 2)");
        assert_eq!(
            eval1("set_globals(g='gv'); eval('program: globals(g); g')"),
            ""
        );
        assert_eq!(eval1("eval('program: $title')"), "No such variable title");
        assert_eq!(
            eval1("eval('prefix [[missing]] suffix')"),
            "prefix No such variable missing suffix"
        );
        assert_eq!(eval1("a = 'hello'; eval('[[A]]')"), "hello");
        assert_eq!(eval1("a = 'hello'; eval('program: $A')"), "hello");
        assert_eq!(eval1("eval(\"program: field('')\")"), "");
        assert!(
            ctx1.render("program: x = 'program: eval($x)'; eval($x)")
                .is_err()
        );

        assert_eq!(
            eval1("x = 'outer'; template('program: $title')"),
            "Alpha Book"
        );
        assert_eq!(eval1("template('[[title]]')"), "Alpha Book");
        assert_eq!(eval1("template('{title}')"), "Alpha Book");
        assert_eq!(
            eval1("set_globals(g='gv'); template('program: globals(g); g')"),
            ""
        );
        assert!(
            ctx1.render("program: x = 'outer'; template('program: x')")
                .is_err()
        );

        assert_eq!(eval1("list_count_field('tags')"), "2");
        assert_eq!(eval1("list_count_field('authors')"), "2");
        assert_eq!(eval1("list_count_field('#mytags')"), "3");
        assert_eq!(eval1("list_count_field('formats')"), "2");
        assert_eq!(eval1("f = 'tags'; list_count_field(f)"), "2");
        assert_eq!(eval2("list_count_field('formats')"), "0");
        assert!(ctx1.render("program: list_count_field('title')").is_err());
        assert!(ctx1.render("program: list_count_field()").is_err());

        assert_eq!(
            eval1("author_sorts(' & ')"),
            "Herbert, F. Custom & Doe, Jane"
        );
        assert_eq!(eval1("author_sorts('|')"), "Herbert, F. Custom|Doe, Jane");

        assert_eq!(eval1("check_yes_no('#mybool', 0, 0, 1)"), "Yes");
        assert_eq!(eval2("check_yes_no('#mybool', 1, 0, 0)"), "Yes");
        assert_eq!(eval2("check_yes_no('#mybool', 0, 1, 0)"), "");
        assert_eq!(eval3("check_yes_no('#mybool', 0, 1, 0)"), "Yes");
        assert_eq!(eval1("check_yes_no('#nonexistent', 1, 0, 0)"), "Yes");
        assert!(
            ctx1.render("program: check_yes_no('title', 1, 1, 1)")
                .is_err()
        );

        assert_eq!(
            eval1("first_matching_cmp(10, 5, 'small', 10, 'middle', 15, 'large', 'giant')"),
            "large"
        );
        assert_eq!(
            eval1("first_matching_cmp(16, 5, 'small', 10, 'middle', 15, 'large', 'giant')"),
            "giant"
        );
        assert_eq!(eval1("first_matching_cmp(10, 'else')"), "else");
        assert_eq!(
            eval1("first_matching_cmp('', 0, 'neg', 1, 'zero', 'big')"),
            "zero"
        );
        assert!(ctx1.render("program: first_matching_cmp(10)").is_err());

        assert_eq!(eval1("approximate_formats()"), "MD,TXT");
        assert_eq!(eval2("approximate_formats()"), "");
        assert_eq!(eval1("formats_sizes()"), "TXT:600,MD:8");
        assert_eq!(eval2("formats_sizes()"), "");
        let mtimes = eval1("formats_modtimes('yyyy')");
        assert!(
            mtimes.contains("TXT:") && mtimes.contains("MD:") && mtimes.contains(','),
            "{mtimes}"
        );
        assert_eq!(eval2("formats_modtimes('yyyy')"), "");
        let paths = eval1("formats_paths('|')");
        assert!(paths.contains("TXT:") && paths.contains("|MD:"), "{paths}");
        assert_eq!(eval2("formats_paths()"), "");
        let seg_full = eval1("formats_path_segments(1, 1, 1, 1, '/')");
        assert!(
            seg_full.ends_with(".txt") && seg_full.matches('/').count() == 2,
            "{seg_full}"
        );
        let seg_stem = eval1("formats_path_segments(0, 0, 1, 0, '/')");
        assert!(
            !seg_stem.contains('/') && !seg_stem.ends_with(".txt"),
            "{seg_stem}"
        );
        assert_eq!(
            eval2("formats_path_segments(1, 1, 1, 1, '/')"),
            "No book formats found so the path can't be generated"
        );

        // 3. DB-backed built-ins: get_link, author_links, user_categories, sort_book_ids
        assert_eq!(
            eval1("get_link('tags', 'SciFi')"),
            "https://example.org/scifi"
        );
        assert_eq!(
            eval1("get_link('authors', 'Frank Herbert')"),
            "https://example.org/frank"
        );
        assert_eq!(eval1("get_link('tags', 'Missing')"), "");
        assert_eq!(
            eval1("author_links(':', ', ')"),
            "Frank Herbert:https://example.org/frank, Jane Doe:https://example.org/jane"
        );
        assert_eq!(eval2("author_links(':', ', ')"), "");
        assert_eq!(eval1("user_categories()"), "CatA, CatA.Sub");
        assert_eq!(eval2("user_categories()"), "");
        assert_eq!(eval3("user_categories()"), "CatB");

        let all_ids = format!("{id1}, {id2}, {id3}");
        assert_eq!(
            eval1(&format!("sort_book_ids('{all_ids}', 'title', '1')")),
            format!("{id1}, {id2}, {id3}")
        );
        assert_eq!(
            eval1(&format!("sort_book_ids('{all_ids}', 'title', '0')")),
            format!("{id3}, {id2}, {id1}")
        );
        assert_eq!(
            eval1(&format!("sort_book_ids('{all_ids}', 'authors', '1')")),
            format!("{id3}, {id1}, {id2}")
        );
        assert_eq!(
            eval1(&format!(
                "sort_book_ids('{all_ids}', 'series', '1', 'series_index', '1')"
            )),
            format!("{id3}, {id2}, {id1}")
        );
        assert_eq!(
            eval1(&format!("sort_book_ids('{all_ids}', '#myint', '1')")),
            format!("{id3}, {id2}, {id1}")
        );
        assert_eq!(
            eval1(&format!("sort_book_ids('{all_ids}', '#mybool', '1')")),
            format!("{id1}, {id3}, {id2}")
        );
        assert_eq!(
            eval1(&format!(
                "sort_book_ids('{all_ids}', 'rating', '0', 'title', '1')"
            )),
            format!("{id3}, {id1}, {id2}")
        );
        assert_eq!(eval1("sort_book_ids('', 'title', '1')"), "");
        assert!(
            ctx1.render("program: sort_book_ids('1,2', 'title')")
                .is_err()
        );
        assert!(
            ctx1.render(&format!(
                "program: sort_book_ids('{all_ids}', 'nonexistent', '1')"
            ))
            .is_err()
        );

        // 4. reading_progress(book_id [, user, output_fmt, which, fmt])
        assert_eq!(eval1(&format!("reading_progress({id1})")), "50 / 200");
        assert_eq!(
            eval1(&format!("reading_progress({id1}, '', 'percent')")),
            "25%"
        );
        assert_eq!(
            eval1(&format!("reading_progress({id1}, '', 'percent_number')")),
            "25"
        );
        assert_eq!(
            eval1(&format!("reading_progress({id1}, '', 'pos_frac')")),
            "0.25"
        );
        assert_eq!(
            eval1(&format!(
                "reading_progress({id1}, '', 'pos_frac', 'furthest')"
            )),
            "0.8"
        );
        assert_eq!(
            eval1(&format!("reading_progress({id1}, 'local', 'page_count')")),
            "91 / 200"
        );
        assert_eq!(
            eval1(&format!("reading_progress({id1}, 'bob', 'percent')")),
            "25%"
        );
        assert_eq!(
            eval1(&format!("reading_progress({id1}, '_', 'percent')")),
            "80%"
        );
        assert_eq!(
            eval1(&format!(
                "reading_progress({id1}, '', 'percent', 'most_recent', 'txt')"
            )),
            "46%"
        );
        assert_eq!(
            eval1(&format!("reading_progress({id1}, 'nobody', 'percent')")),
            "0%"
        );
        assert_eq!(
            eval1(&format!("reading_progress({id1}, 'nobody', 'pos_frac')")),
            "0"
        );
        assert_eq!(
            eval1(&format!("reading_progress({id1}, 'nobody', 'page_count')")),
            "0 / 200"
        );
        assert_eq!(eval2(&format!("reading_progress({id2})")), "0%");
        assert_eq!(eval1(&format!("reading_progress({id1}, '', '')")), "0.25");
        assert_eq!(
            ctx1.render_with_db("{id:reading_progress()}", Some(&db))
                .unwrap(),
            "50 / 200"
        );
        assert_eq!(
            ctx1.render_with_db("{id:reading_progress(,percent)}", Some(&db))
                .unwrap(),
            "25%"
        );
        assert!(ctx1.render("program: reading_progress()").is_err());
        assert!(
            ctx1.render(
                "program: reading_progress(1, '', 'percent', 'most_recent', 'TXT', 'extra')"
            )
            .is_err()
        );

        // 5. All 10 behavioral fixes + strict arities + SFM 0-arg/empty-arg compatibility
        let now_str = eval1("today()");
        assert!(
            chrono::DateTime::parse_from_rfc3339(&now_str).is_ok(),
            "expected ISO-8601 datetime with offset from today(), got {now_str}"
        );
        assert_eq!(eval1("list_split('a, b, c', ',', 'p')"), "c");
        assert_eq!(eval1("list_split('', ',', 'p')"), "");
        assert_eq!(
            eval1("list_split('a, b', ',', 'p'); p_0 & '|' & p_1"),
            "a|b"
        );
        assert!(
            ctx1.render("program: list_split('a, b', ',', 'p'); p_count")
                .is_err()
        );
        assert_eq!(
            eval1("in_list('alpha, beta', ',', 'alp', 'YES', 'NO')"),
            "YES"
        );
        assert_eq!(eval1("has_note('authors', 'Frank Herbert')"), "1");
        assert_eq!(eval1("has_note('authors', 'frank herbert')"), "");
        assert_eq!(eval1("has_note('authors', '')"), "Frank Herbert & Jane Doe");
        assert_eq!(eval1("has_note('tags', '')"), "SciFi");
        assert_eq!(eval2("has_note('authors', '')"), "");
        assert!(ctx1.render("program: has_note('authors')").is_err());
        assert!(
            ctx1.render("program: has_note('notafield', 'SciFi')")
                .is_err()
        );
        assert!(ctx1.render("program: has_note('notafield', '')").is_err());
        assert_eq!(eval1("get_link('tags', 'scifi')"), "");
        assert!(
            ctx1.render("program: get_link('notafield', 'SciFi')")
                .is_err()
        );
        assert_eq!(
            eval1("get_note('authors', 'Frank Herbert', '')"),
            "<div><p>Frank bio</p></div>"
        );
        assert_eq!(
            eval1("get_note('authors', 'Frank Herbert', '0')"),
            "<div><p>Frank bio</p></div>"
        );
        assert_eq!(
            eval1("get_note('authors', 'Frank Herbert', '1')"),
            "Frank bio"
        );
        assert_eq!(eval1("get_note('authors', 'frank herbert', '1')"), "");
        assert_eq!(
            eval1("get_note('tags', 'SciFi', '')"),
            "<div><p>SciFi <b>note</b></p></div>"
        );
        assert_eq!(eval1("get_note('tags', 'SciFi', '1')"), "SciFi note");
        assert!(ctx1.render("program: get_note('tags', 'SciFi')").is_err());
        assert!(
            ctx1.render("program: get_note('notafield', 'SciFi', '1')")
                .is_err()
        );
        assert_eq!(eval1("query_string('q', '  a b  ', '0')"), "q=a+b");
        assert_eq!(eval1("query_string('q', '  a b  ', '2')"), "q=a b");
        assert_eq!(
            eval1("make_url('https://ex.com', 'q', ' a b ')"),
            "https://ex.com?q=a+b"
        );
        assert!(ctx1.render("program: make_url('https://ex.com')").is_err());
        assert_eq!(
            eval1("swap_around_articles('The Book, A Tale', ',')"),
            "Book; The,Tale; A"
        );
        assert_eq!(eval1("booksize()"), "600");
        assert_eq!(eval2("booksize()"), "0");
        assert_eq!(
            eval1("format_date('1970-01-02T00:00:00+00:00', 'to_number')"),
            "86400.0"
        );
        assert_eq!(
            eval1("format_date(format_date('2024-03-05', 'to_number'), 'from_number:yyyy-MM-dd')"),
            "2024-03-05"
        );
        assert_eq!(
            eval1("format_date('2024-03-05 14:07:09', 'yyyy-MM-dd HH:mm:ss')"),
            "2024-03-05 HH:07:09"
        );
        assert_eq!(
            eval1("format_date('2024-03-05 14:07:09', 'yyyy-MM-dd hh:mm:ss')"),
            "2024-03-05 14:07:09"
        );
        // Strict GPM arities
        for bad in [
            "round(3.14, 1)",
            "rating_to_stars('4')",
            "series_sort('The Saga')",
            "format_date('2024-03-05')",
            "format_date_field('timestamp')",
            "language_strings('eng')",
            "extra_file_modtime('a.txt')",
        ] {
            assert!(ctx1.program_with_db(bad, "", Some(&db)).is_err(), "{bad}");
        }
        // SFM zero-arg and default empty-arg compatibility
        assert_eq!(ctx1.render("{series:series_sort()}").unwrap(), "Saga, The");
        assert_eq!(ctx1.render("{:series_sort()}").unwrap(), "Saga, The");
        assert_eq!(
            ctx1.render("{languages:language_strings()}").unwrap(),
            "English, French"
        );
        assert_eq!(ctx1.render("{rating:rating_to_stars()}").unwrap(), "★★★★");
        assert_eq!(
            ctx1.render("{title:swap_around_articles()}").unwrap(),
            "Alpha Book"
        );
    }

    #[test]
    fn gpm_urls_from_identifiers_matches_calibre_and_id_link_rules() {
        if !crate::run_with_isolated_config(
            "template::tests::gpm_urls_from_identifiers_matches_calibre_and_id_link_rules",
            "BINDERY_GPM_URLS_FROM_IDS_CHILD",
        ) {
            return;
        }
        let meta = json!({"title": "Dune"});
        let lookup = |k: &str| Ok(meta[k].as_str().unwrap_or_default().to_owned());
        let ctx = Context {
            metadata: &meta,
            stored: None,
            field: &lookup,
        };
        let eval = |p: &str| ctx.render(&format!("program: {p}")).unwrap();

        let sorted = eval(
            "urls_from_identifiers('isbn:9780441172719, doi:10.1000/182, edelweiss:0123456789, amazon:B001, amazon_uk:B002, issn:0317-8471, issn:0000-0000', 1)",
        );
        assert_eq!(
            sorted,
            concat!(
                r#"<a href="https://www.worldcat.org/isbn/9780441172719" title="isbn:9780441172719">9780441172719</a>, "#,
                r#"<a href="https://www.amazon.com/dp/B001" title="amazon:B001">Amazon.com</a>, "#,
                r#"<a href="https://dx.doi.org/10.1000/182" title="doi:10.1000/182">DOI</a>, "#,
                r#"<a href="https://www.edelweiss.plus/#sku=0123456789&amp;page=1" title="edelweiss:0123456789">Edelweiss</a>"#
            )
        );
        // Amazon order respects first matching regional key (at most one Amazon URL per book).
        assert_eq!(
            eval("urls_from_identifiers('amazon_uk:B002, amazon:B001', 1)"),
            r#"<a href="https://www.amazon.co.uk/dp/B002" title="amazon_uk:B002">Amazon.uk</a>"#
        );
        // asin and amazon_com emit id_type = "amazon".
        assert_eq!(
            eval("urls_from_identifiers('asin:B00ASIN123', 1)"),
            r#"<a href="https://www.amazon.com/dp/B00ASIN123" title="amazon:B00ASIN123">Amazon.com</a>"#
        );
        assert_eq!(
            eval("urls_from_identifiers('amazon_com:B00COM123', 1)"),
            r#"<a href="https://www.amazon.com/dp/B00COM123" title="amazon:B00COM123">Amazon.com</a>"#
        );
        // DOI keeps ():;, unencoded in href while preserving raw val in title.
        assert_eq!(
            eval("urls_from_identifiers('doi:10.1002/(SICI)1097:foo|bar;baz/123', 1)"),
            r#"<a href="https://dx.doi.org/10.1002/(SICI)1097:foo,bar;baz/123" title="doi:10.1002/(SICI)1097:foo|bar;baz/123">DOI</a>"#
        );
        // Stock Calibre 9.21 omits mobi-asin (by default), amazon_mx, and goodreads.
        assert_eq!(
            eval(
                "urls_from_identifiers('mobi-asin:B001234567, amazon_mx:B00MX123, goodreads:12345', 1)"
            ),
            ""
        );

        let with_issn =
            eval("urls_from_identifiers('issn:0317-8471, uri:https://example.com/a|b?x=1&y=2', 0)");
        assert_eq!(
            with_issn,
            concat!(
                r#"<a href="https://www.worldcat.org/issn/03178471" title="issn:03178471">03178471</a>, "#,
                r#"<a href="https://example.com/a,b?x=1&amp;y=2" title="uri:https://example.com/a,b?x=1&amp;y=2">example.com</a>"#
            )
        );
        assert_eq!(eval("urls_from_identifiers('', 0)"), "");
        assert_eq!(eval("urls_from_identifiers('unknown:12345', 0)"), "");
        assert_eq!(
            eval("urls_from_identifiers('unknown:https://example.com/foo', 0)"),
            r#"<a href="https://example.com/foo" title="unknown:https://example.com/foo">example.com</a>"#
        );

        // User id_link_rules in metadata_sources/global.json & Amazon.com.json use_mobi_asin
        let cfg = crate::preferences::config_dir().unwrap();
        let ms_dir = cfg.join("metadata_sources");
        std::fs::create_dir_all(&ms_dir).unwrap();
        std::fs::write(
            ms_dir.join("Amazon.com.json"),
            json!({
                "use_mobi_asin": true,
                "domain": "uk"
            })
            .to_string(),
        )
        .unwrap();
        // Valid 10-char ASIN links using configured Amazon domain; 36-char UUID is rejected.
        assert_eq!(
            eval("urls_from_identifiers('mobi-asin:B001234567', 1)"),
            r#"<a href="https://www.amazon.co.uk/dp/B001234567" title="amazon_uk:B001234567">Amazon.uk</a>"#
        );
        assert_eq!(
            eval("urls_from_identifiers('mobi-asin:41e5f701-92f4-4c6e-8782-7320714a5f25', 1)"),
            ""
        );
        std::fs::write(
            ms_dir.join("global.json"),
            json!({
                "id_link_rules": {
                    "storygraph": [["StoryGraph", "https://app.thestorygraph.com/books/{id}"]],
                    "*": [["Fallback", "https://search.example.org/?q={id}"]]
                }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            eval("urls_from_identifiers('storygraph:abc-123', 1)"),
            concat!(
                r#"<a href="https://search.example.org/?q=abc-123" title="storygraph:abc-123">Fallback</a>, "#,
                r#"<a href="https://app.thestorygraph.com/books/abc-123" title="storygraph:abc-123">StoryGraph</a>"#
            )
        );
    }

    #[test]
    fn gpm_sort_book_ids_composite_list_count_and_renamed_note_plain_text_match_calibre() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        crate::custom::create(&root, "score", "Score", "int", false, json!({})).unwrap();
        crate::custom::create(&root, "flt", "Float", "float", false, json!({})).unwrap();
        crate::custom::create(
            &root,
            "comp",
            "Comp",
            "composite",
            true,
            json!({"composite_template": "{tags}"}),
        )
        .unwrap();

        let mut cover_buf = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut cover_buf, image::ImageFormat::Jpeg)
            .unwrap();

        let id1 = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Alpha".into(),
                authors: vec!["Zoe".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "SciFi, Classic, A.B.C".into()),
                    ("#score".into(), "10".into()),
                    ("#flt".into(), "1.5".into()),
                ]),
                cover: Some(cover_buf.into_inner()),
            },
            true,
        )
        .unwrap()
        .unwrap();
        let id2 = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Beta".into(),
                authors: vec!["Ada".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "Fantasy".into()),
                    ("#score".into(), "-5".into()),
                    ("#flt".into(), "-2.5".into()),
                ]),
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        let id3 = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Gamma".into(),
                authors: vec!["Mid".into()],
                fields: BTreeMap::from([("tags".into(), "SciFi".into())]),
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();

        let meta1 = crate::metadata_with_definitions(&root, id1, true).unwrap();
        let stored = Stored::for_library(&root).unwrap();
        {
            let db = crate::connect_read(&root).unwrap();
            let cols = crate::custom::columns(&db).unwrap();
            let lookup1 = |k: &str| {
                crate::composite::format_metadata_field(&meta1, &cols, Some(&stored), Some(&db), k)
            };
            let ctx = Context {
                metadata: &meta1,
                stored: Some(&stored),
                field: &lookup1,
            };
            let eval = |p: &str| {
                ctx.render_with_db(&format!("program: {p}"), Some(&db))
                    .unwrap()
            };
            let ids = format!("{id1}, {id2}, {id3}");

            // #4: cover/has_cover false(0) < true(1); missing #int/#float -> 0.0; tags sorted before join; unknown field errors.
            assert_eq!(
                eval(&format!("sort_book_ids('{ids}', 'cover', '1')")),
                format!("{id2}, {id3}, {id1}")
            );
            assert_eq!(
                eval(&format!("sort_book_ids('{ids}', 'has_cover', '1')")),
                format!("{id2}, {id3}, {id1}")
            );
            assert_eq!(
                eval(&format!("sort_book_ids('{ids}', '#score', '1')")),
                format!("{id2}, {id3}, {id1}")
            );
            assert_eq!(
                eval(&format!("sort_book_ids('{ids}', '#flt', '1')")),
                format!("{id2}, {id3}, {id1}")
            );
            assert_eq!(
                eval(&format!("sort_book_ids('{ids}', 'tags', '1')")),
                format!("{id1}, {id2}, {id3}")
            );
            assert!(
                ctx.render_with_db(
                    &format!("program: sort_book_ids('{ids}', 'nonexistent', '1')"),
                    Some(&db)
                )
                .is_err()
            );
            assert!(
                ctx.render_with_db(
                    &format!("program: sort_book_ids('{ids}', '#nonexistent', '1')"),
                    Some(&db)
                )
                .is_err()
            );

            // #9: list_count_field rejects multi-value composite columns.
            assert!(
                ctx.render_with_db("program: list_count_field('#comp')", Some(&db))
                    .is_err()
            );

            // #7: has_note/get_note error on invalid fields even when .calnotes/notes.db does not exist yet.
            assert!(
                ctx.render_with_db("program: has_note('notafield', 'SciFi')", Some(&db))
                    .is_err()
            );
            assert!(
                ctx.render_with_db("program: has_note('notafield', '')", Some(&db))
                    .is_err()
            );
            assert!(
                ctx.render_with_db("program: get_note('notafield', 'SciFi', '1')", Some(&db))
                    .is_err()
            );
        }

        // #2: get_note(..., '1') strips first header line unconditionally even after rename_category.
        crate::notes::set(
            &root,
            "tags",
            "SciFi",
            "<p>Great genre</p>",
            Some("Great genre"),
        )
        .unwrap();
        crate::bulk::rename_category(&root, "tags", "SciFi", Some("Speculative")).unwrap();
        let db2 = crate::connect_read(&root).unwrap();
        let cols2 = crate::custom::columns(&db2).unwrap();
        let lookup2 = |k: &str| {
            crate::composite::format_metadata_field(&meta1, &cols2, Some(&stored), Some(&db2), k)
        };
        let ctx2 = Context {
            metadata: &meta1,
            stored: Some(&stored),
            field: &lookup2,
        };
        assert_eq!(
            ctx2.render_with_db("program: get_note('tags', 'Speculative', '1')", Some(&db2))
                .unwrap(),
            "Great genre"
        );
        assert_eq!(
            ctx2.render_with_db("program: get_note('tags', 'speculative', '1')", Some(&db2))
                .unwrap(),
            ""
        );
    }

    #[test]
    fn gpm_links_and_notes_exact_field_resolution_matches_calibre() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();

        // Normalized (category) custom columns.
        crate::custom::create(&root, "shelf", "Shelf", "text", false, json!({})).unwrap();
        crate::custom::create(&root, "arc", "Arc", "series", false, json!({})).unwrap();
        // Non-category custom columns.
        crate::custom::create(&root, "myint", "MyInt", "int", false, json!({})).unwrap();
        crate::custom::create(&root, "myfloat", "MyFloat", "float", false, json!({})).unwrap();
        crate::custom::create(&root, "mybool", "MyBool", "bool", false, json!({})).unwrap();
        crate::custom::create(&root, "mydate", "MyDate", "datetime", false, json!({})).unwrap();
        crate::custom::create(&root, "mycmt", "MyCmt", "comments", false, json!({})).unwrap();
        crate::custom::create(
            &root,
            "mycomp",
            "MyComp",
            "composite",
            false,
            json!({"composite_template": "{title}"}),
        )
        .unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let book_id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "SciFi".into()),
                    ("publisher".into(), "Chilton".into()),
                    ("series".into(), "Dune Chronicles".into()),
                    ("languages".into(), "eng".into()),
                    ("rating".into(), "4".into()),
                    ("#shelf".into(), "Favorites".into()),
                    ("#arc".into(), "Arrakis".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        let non_category_fields = [
            "title",
            "comments",
            "pubdate",
            "timestamp",
            "last_modified",
            "uuid",
            "pages",
            "size",
            "formats",
            "identifiers",
            "path",
            "sort",
            "author_sort",
            "series_index",
            "cover",
            "id",
            "ondevice",
            "#myint",
            "#myfloat",
            "#mybool",
            "#mydate",
            "#mycmt",
            "#mycomp",
            "#arc_index",
        ];
        let invalid_fields = [
            "tag",
            "author",
            "publishers",
            "language",
            "ratings",
            "Tags",
            "TAGS",
            " tags ",
            "Authors",
            "#Shelf",
            "#MYINT",
            "#shelf_index",
            "#missing",
            "notafield",
            "has_cover",
            "date",
            "",
        ];

        // 1. Before `.calnotes/notes.db` exists: non-category fields return `""`, invalid aliases error.
        let meta = crate::metadata_with_definitions(&root, book_id, true).unwrap();
        let stored = Stored::for_library(&root).unwrap();
        {
            let db = crate::connect_read(&root).unwrap();
            let cols = crate::custom::columns(&db).unwrap();
            let lookup = |k: &str| {
                crate::composite::format_metadata_field(&meta, &cols, Some(&stored), Some(&db), k)
            };
            let ctx = Context {
                metadata: &meta,
                stored: Some(&stored),
                field: &lookup,
            };
            for field in non_category_fields {
                for expr in [
                    format!("program: get_link('{field}', 'SciFi')"),
                    format!("program: has_note('{field}', 'SciFi')"),
                    format!("program: has_note('{field}', '')"),
                    format!("program: get_note('{field}', 'SciFi', '1')"),
                ] {
                    assert_eq!(
                        ctx.render_with_db(&expr, Some(&db)).unwrap(),
                        "",
                        "expected empty string before notes.db for {expr}"
                    );
                }
            }
            for field in invalid_fields {
                for expr in [
                    format!("program: get_link('{field}', 'SciFi')"),
                    format!("program: has_note('{field}', 'SciFi')"),
                    format!("program: has_note('{field}', '')"),
                    format!("program: get_note('{field}', 'SciFi', '1')"),
                ] {
                    assert!(
                        ctx.render_with_db(&expr, Some(&db)).is_err(),
                        "expected Err before notes.db for {expr}"
                    );
                }
            }
        }

        // 2. Populate links and notes on canonical standard + custom category fields.
        assert!(crate::links::set(&root, "tags", "SciFi", "https://example.org/scifi").unwrap());
        assert!(
            crate::links::set(&root, "authors", "Frank Herbert", "https://example.org/fh").unwrap()
        );
        assert!(
            crate::links::set(&root, "publisher", "Chilton", "https://example.org/chilton")
                .unwrap()
        );
        assert!(
            crate::links::set(&root, "#shelf", "Favorites", "https://example.org/fav").unwrap()
        );
        assert!(
            crate::notes::set(
                &root,
                "tags",
                "SciFi",
                "<p>SciFi note</p>",
                Some("SciFi note")
            )
            .unwrap()
        );
        assert!(
            crate::notes::set(
                &root,
                "authors",
                "Frank Herbert",
                "<p>Author bio</p>",
                Some("Author bio")
            )
            .unwrap()
        );
        assert!(
            crate::notes::set(
                &root,
                "#shelf",
                "Favorites",
                "<p>Top shelf</p>",
                Some("Top shelf")
            )
            .unwrap()
        );

        let meta2 = crate::metadata_with_definitions(&root, book_id, true).unwrap();
        let db2 = crate::connect_read(&root).unwrap();
        let cols2 = crate::custom::columns(&db2).unwrap();
        let lookup2 = |k: &str| {
            crate::composite::format_metadata_field(&meta2, &cols2, Some(&stored), Some(&db2), k)
        };
        let ctx2 = Context {
            metadata: &meta2,
            stored: Some(&stored),
            field: &lookup2,
        };
        let eval = |p: &str| {
            ctx2.render_with_db(&format!("program: {p}"), Some(&db2))
                .unwrap()
        };

        // Canonical category fields succeed and return data (or "" when unlinked/unnoted).
        assert_eq!(
            eval("get_link('tags', 'SciFi')"),
            "https://example.org/scifi"
        );
        assert_eq!(
            eval("get_link('authors', 'Frank Herbert')"),
            "https://example.org/fh"
        );
        assert_eq!(
            eval("get_link('publisher', 'Chilton')"),
            "https://example.org/chilton"
        );
        assert_eq!(
            eval("get_link('#shelf', 'Favorites')"),
            "https://example.org/fav"
        );
        assert_eq!(eval("get_link('languages', 'eng')"), "");
        assert_eq!(eval("get_link('rating', '8')"), "");
        assert_eq!(eval("get_link('series', 'Dune Chronicles')"), "");
        assert_eq!(eval("has_note('tags', 'SciFi')"), "1");
        assert_eq!(eval("has_note('tags', '')"), "SciFi");
        assert_eq!(eval("get_note('tags', 'SciFi', '1')"), "SciFi note");
        assert_eq!(eval("has_note('authors', 'Frank Herbert')"), "1");
        assert_eq!(eval("has_note('authors', '')"), "Frank Herbert");
        assert_eq!(
            eval("get_note('authors', 'Frank Herbert', '1')"),
            "Author bio"
        );
        assert_eq!(eval("has_note('#shelf', 'Favorites')"), "1");
        assert_eq!(eval("has_note('#shelf', '')"), "Favorites");
        assert_eq!(eval("get_note('#shelf', 'Favorites', '1')"), "Top shelf");
        assert_eq!(eval("has_note('languages', '')"), "");
        assert_eq!(eval("has_note('rating', '')"), "");

        // Known non-category standard & custom fields return "" (never Err).
        for field in non_category_fields {
            for expr in [
                format!("program: get_link('{field}', 'SciFi')"),
                format!("program: has_note('{field}', 'SciFi')"),
                format!("program: has_note('{field}', '')"),
                format!("program: get_note('{field}', 'SciFi', '1')"),
            ] {
                assert_eq!(
                    ctx2.render_with_db(&expr, Some(&db2)).unwrap(),
                    "",
                    "expected empty string for {expr}"
                );
            }
        }

        // Singular/plural aliases, wrong-case, whitespace, and unknown fields all error.
        for field in invalid_fields {
            for expr in [
                format!("program: get_link('{field}', 'SciFi')"),
                format!("program: has_note('{field}', 'SciFi')"),
                format!("program: has_note('{field}', '')"),
                format!("program: get_note('{field}', 'SciFi', '1')"),
            ] {
                assert!(
                    ctx2.render_with_db(&expr, Some(&db2)).is_err(),
                    "expected Err for {expr}"
                );
            }
        }
    }

    #[test]
    fn pass2_set_globals_for_field_inlist_field_format_number_and_book_values_cover() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"hello").unwrap();
        let id_no_cover = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "NoCover".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "SciFi, Classic".into()),
                    (
                        "identifiers".into(),
                        "isbn:9780143127741, doi:10.1/abc".into(),
                    ),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id_with_cover = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "WithCover".into(),
                authors: vec!["Grace Hopper".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let cover_img = bindery_formats::cover::generate("WithCover", "Grace Hopper").unwrap();
        let cover = bindery_formats::cover::encode_jpeg(&cover_img.into(), 90).unwrap();
        crate::edit(&root, id_with_cover, &BTreeMap::new(), Some(Some(&cover))).unwrap();

        let mut meta_no_formats =
            crate::metadata_with_definitions(&root, id_no_cover, true).unwrap();
        meta_no_formats["formats"] = Value::Array(Vec::new());
        meta_no_formats["series"] = Value::Null;
        let db = crate::connect_read(&root).unwrap();
        let cols = crate::custom::columns(&db).unwrap();
        let stored = Stored::read(&db).unwrap();
        let lookup = |k: &str| {
            crate::composite::format_metadata_field(
                &meta_no_formats,
                &cols,
                Some(&stored),
                Some(&db),
                k,
            )
        };
        let ctx = Context {
            metadata: &meta_no_formats,
            stored: Some(&stored),
            field: &lookup,
        };
        let eval = |p: &str| {
            ctx.render_with_db(&format!("program: {p}"), Some(&db))
                .unwrap()
        };

        // 1. set_globals checks local first and evaluates default lazily only when absent.
        assert_eq!(
            eval("x = 'local'; set_globals(x = 1 / 0); def r(): globals(x); x fed; r()"),
            "local"
        );
        assert_eq!(
            eval("x = ''; set_globals(x = 'fallback'); def r(): globals(x = 'missed'); x fed; r()"),
            ""
        );
        assert_eq!(
            eval("set_globals(y = 'computed'); def r(): globals(y); y fed; r()"),
            "computed"
        );

        // 7. for x in 'field' / for x in field (arrays, null/empty, identifiers keys, literal fallback).
        assert_eq!(
            eval("out = ''; for t in 'tags': out = strcat(out, t, '|') rof; out"),
            "SciFi|Classic|"
        );
        assert_eq!(
            eval("out = ''; for t in tags: out = strcat(out, t, '|') rof; out"),
            "SciFi|Classic|"
        );
        assert_eq!(
            eval("f = 'tags'; out = ''; for t in f: out = strcat(out, t, '|') rof; out"),
            "SciFi|Classic|"
        );
        assert_eq!(
            eval("out = ''; for k in 'identifiers': out = strcat(out, k, '|') rof; out"),
            "doi|isbn|"
        );
        assert_eq!(
            eval("out = ''; for k in identifiers: out = strcat(out, k, '|') rof; out"),
            "doi|isbn|"
        );
        assert_eq!(
            eval("out = 'none'; for s in 'series': out = s rof; out"),
            "none"
        );
        assert_eq!(
            eval("out = 'none'; for s in series: out = s rof; out"),
            "none"
        );
        assert_eq!(
            eval("out = ''; for x in 'alpha, beta': out = strcat(out, x, '|') rof; out"),
            "alpha|beta|"
        );
        assert!(
            ctx.render_with_db("program: for x in no_such_var: x rof", Some(&db))
                .is_err()
        );

        // 8. inlist_field validates list/dict fields, handles empty formats, matches k:v identifiers.
        assert!(
            ctx.render_with_db("program: 'NoCover' inlist_field 'title'", Some(&db))
                .is_err()
        );
        assert_eq!(eval("'TXT' inlist_field 'formats'"), "");
        assert_eq!(
            eval("'^isbn:9780143127741$' inlist_field 'identifiers'"),
            "1"
        );
        assert_eq!(eval("'doi:10\\.1/abc' inlist_field 'identifiers'"), "1");
        assert_eq!(eval("'goodreads:1' inlist_field 'identifiers'"), "");

        // 9. format_number preserves 64-bit integer precision.
        assert_eq!(
            eval("format_number('9007199254740993', '{:d}')"),
            "9007199254740993"
        );
        assert_eq!(
            eval("format_number('1234567890123456789', '{:,d}')"),
            "1,234,567,890,123,456,789"
        );
        assert_eq!(
            eval("format_number('1234567890123456789', '{:,}')"),
            "1,234,567,890,123,456,789"
        );
        assert_eq!(
            eval("format_number('1234567890123456789', '{:x}')"),
            "112210f47de98115"
        );

        // 10. book_values('cover', ...) returns "0" (not "False") when no cover is present.
        assert_eq!(eval("book_values('cover', 'title:NoCover', ',', 0)"), "0");
        assert_eq!(eval("book_values('cover', 'title:WithCover', ',', 0)"), "1");
    }

    #[test]
    fn pass3_for_loop_exact_case_sensitive_book_field_lookup() {
        let mut meta = serde_json::json!({
            "title": "Series",
            "tags": ["SciFi", "Classic"],
            "series": Value::Null,
            "timestamp": "2024-06-15T10:00:00+00:00",
            "user_metadata": {}
        });
        let eval_on = |m: &Value, p: &str| {
            let lookup = |k: &str| {
                Ok(m.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned())
            };
            let ctx = Context {
                metadata: m,
                stored: None,
                field: &lookup,
            };
            ctx.render(&format!("program: {p}")).unwrap()
        };

        // Lowercase exact field names resolve as book fields.
        assert_eq!(
            eval_on(&meta, "out = 'empty'; for x in 'series': out = x rof; out"),
            "empty"
        );
        assert_eq!(
            eval_on(
                &meta,
                "out = ''; for x in 'tags': out = strcat(out, x, '|') rof; out"
            ),
            "SciFi|Classic|"
        );

        // Wrong-case literals ('Title', 'Date') and $title ("Series") stay literal list values.
        assert_eq!(
            eval_on(
                &meta,
                "out = ''; for x in 'Title': out = strcat(out, x, '|') rof; out"
            ),
            "Title|"
        );
        assert_eq!(
            eval_on(
                &meta,
                "out = ''; for x in 'Date': out = strcat(out, x, '|') rof; out"
            ),
            "Date|"
        );
        assert_eq!(
            eval_on(
                &meta,
                "out = ''; for x in $title: out = strcat(out, x, '|') rof; out"
            ),
            "Series|"
        );

        meta["series"] = serde_json::json!("Dune");
        assert_eq!(
            eval_on(
                &meta,
                "out = ''; for x in 'series': out = strcat(out, x, '|') rof; out"
            ),
            "Dune|"
        );

        meta["title"] = serde_json::json!("Date");
        assert_eq!(
            eval_on(
                &meta,
                "out = ''; for x in $title: out = strcat(out, x, '|') rof; out"
            ),
            "Date|"
        );
    }

    #[test]
    fn pass4_book_values_rating_uses_raw_0_to_10_scale() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        crate::custom::create(
            &root,
            "myrating",
            "My Rating",
            "rating",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();

        crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: std::collections::BTreeMap::from([
                    ("rating".into(), "4".into()),
                    ("#myrating".into(), "8".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        crate::add(
            &root,
            &src,
            &crate::Import {
                title: "HalfStar".into(),
                authors: vec!["Frank Herbert".into()],
                fields: std::collections::BTreeMap::from([("rating".into(), "3.5".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Unrated".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let stored = Stored::for_library(&root).unwrap();
        let meta = serde_json::json!({"title": "Dune", "user_metadata": {}});
        let lookup = |_: &str| Ok(String::new());
        let ctx = Context {
            metadata: &meta,
            field: &lookup,
            stored: Some(&stored),
        };

        assert_eq!(
            ctx.render("program: book_values('rating', 'title:Dune', ',', 0)")
                .unwrap(),
            "8"
        );
        assert_eq!(
            ctx.render(
                "program: rating_to_stars(book_values('rating', 'title:Dune', ',', 0) / 2, 0)"
            )
            .unwrap(),
            "★★★★"
        );
        assert_eq!(
            ctx.render("program: book_values('rating', 'title:HalfStar', ',', 0)")
                .unwrap(),
            "7"
        );
        assert_eq!(
            ctx.render(
                "program: rating_to_stars(book_values('rating', 'title:HalfStar', ',', 0) / 2, 1)"
            )
            .unwrap(),
            "★★★⯨"
        );
        assert_eq!(
            ctx.render("program: book_values('rating', 'title:Unrated', ',', 0)")
                .unwrap(),
            ""
        );
        assert_eq!(
            ctx.render("program: book_values('rating', 'authors:Herbert', ',', 0)")
                .unwrap(),
            "7,8"
        );
        assert_eq!(
            ctx.render("program: book_values('#myrating', 'title:Dune', ',', 0)")
                .unwrap(),
            "8"
        );
        assert_eq!(
            ctx.render("program: book_count('rating:4', 0)").unwrap(),
            "1"
        );
    }

    #[test]
    fn pass5_book_values_sort_and_path_fields() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();

        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "The Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: std::collections::BTreeMap::from([
                    ("publisher".into(), "Chilton".into()),
                    ("comments".into(), "Desert planet".into()),
                    ("languages".into(), "eng".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "A Foundation".into(),
                authors: vec!["Frank Herbert".into()],
                fields: std::collections::BTreeMap::from([(
                    "title_sort".into(),
                    "Custom Sort".into(),
                )]),
                ..Default::default()
            },
        )
        .unwrap();

        let m1 = crate::metadata(&root, id1).unwrap();
        let m2 = crate::metadata(&root, id2).unwrap();
        let path1 = m1["path"].as_str().unwrap().to_owned();
        let path2 = m2["path"].as_str().unwrap().to_owned();
        let uuid1 = m1["uuid"].as_str().unwrap().to_owned();
        assert!(!path1.is_empty());
        assert!(!path2.is_empty());

        let stored = Stored::for_library(&root).unwrap();
        let meta = serde_json::json!({"title": "The Dune", "user_metadata": {}});
        let lookup = |_: &str| Ok(String::new());
        let ctx = Context {
            metadata: &meta,
            field: &lookup,
            stored: Some(&stored),
        };

        assert_eq!(
            ctx.render("program: book_values('sort', 'title:\"The Dune\"', ',', 0)")
                .unwrap(),
            "Dune, The"
        );
        assert_eq!(
            ctx.render("program: book_values('title_sort', 'title:\"The Dune\"', ',', 0)")
                .unwrap(),
            "Dune, The"
        );
        assert_eq!(
            ctx.render("program: book_values('sort', 'title:\"A Foundation\"', ',', 0)")
                .unwrap(),
            "Custom Sort"
        );
        assert_eq!(
            ctx.render("program: book_values('path', 'title:\"The Dune\"', ',', 0)")
                .unwrap(),
            path1
        );
        let mut expected_paths = [path1, path2];
        expected_paths.sort();
        assert_eq!(
            ctx.render("program: book_values('path', 'authors:Herbert', '|', 0)")
                .unwrap(),
            expected_paths.join("|")
        );
        assert_eq!(
            ctx.render("program: book_values('author_sort', 'title:\"The Dune\"', ',', 0)")
                .unwrap(),
            "Herbert, Frank"
        );
        assert_eq!(
            ctx.render("program: book_values('publisher', 'title:\"The Dune\"', ',', 0)")
                .unwrap(),
            "Chilton"
        );
        assert_eq!(
            ctx.render("program: book_values('comments', 'title:\"The Dune\"', ',', 0)")
                .unwrap(),
            "Desert planet"
        );
        assert_eq!(
            ctx.render("program: book_values('languages', 'title:\"The Dune\"', ',', 0)")
                .unwrap(),
            "eng"
        );
        assert_eq!(
            ctx.render("program: book_values('uuid', 'title:\"The Dune\"', ',', 0)")
                .unwrap(),
            uuid1
        );
    }

    #[test]
    fn pass6_sort_and_path_field_resolution_and_for_loop_case_sensitivity() {
        let mut meta = serde_json::json!({
            "title": "The Dune",
            "title_sort": "Dune, The",
            "path": "Frank Herbert/The Dune (1)",
            "user_metadata": {}
        });
        let eval_on = |m: &Value, tmpl: &str| {
            let lookup = |k: &str| crate::composite::format_metadata_field(m, &[], None, None, k);
            let ctx = Context {
                metadata: m,
                stored: None,
                field: &lookup,
            };
            ctx.render(tmpl).unwrap()
        };

        // {sort}, field('sort'), raw_field('sort'), field_exists('sort'), and path equivalents.
        assert_eq!(eval_on(&meta, "{sort}"), "Dune, The");
        assert_eq!(eval_on(&meta, "{path}"), "Frank Herbert/The Dune (1)");
        assert_eq!(eval_on(&meta, "program: field('sort')"), "Dune, The");
        assert_eq!(
            eval_on(&meta, "program: field('path')"),
            "Frank Herbert/The Dune (1)"
        );
        assert_eq!(eval_on(&meta, "program: raw_field('sort')"), "Dune, The");
        assert_eq!(eval_on(&meta, "program: $$sort"), "Dune, The");
        assert_eq!(
            eval_on(&meta, "program: raw_field('path')"),
            "Frank Herbert/The Dune (1)"
        );
        assert_eq!(
            eval_on(&meta, "program: $$path"),
            "Frank Herbert/The Dune (1)"
        );
        assert_eq!(eval_on(&meta, "program: field_exists('sort')"), "1");
        assert_eq!(eval_on(&meta, "program: field_exists('path')"), "1");

        // Expr::For: lowercase 'sort' and 'path' resolve as book fields.
        assert_eq!(
            eval_on(&meta, "program: for v in 'sort' separator ';': v rof"),
            "Dune, The"
        );
        assert_eq!(
            eval_on(&meta, "program: for v in sort separator ';': v rof"),
            "Dune, The"
        );
        assert_eq!(
            eval_on(&meta, "program: for v in 'path' separator ';': v rof"),
            "Frank Herbert/The Dune (1)"
        );

        // Expr::For: capitalized 'Sort' and 'Path' stay literal strings, not book fields.
        assert_eq!(eval_on(&meta, "program: for v in 'Sort': v rof"), "Sort");
        assert_eq!(eval_on(&meta, "program: for v in 'Path': v rof"), "Path");

        meta["title"] = serde_json::json!("Sort");
        assert_eq!(eval_on(&meta, "program: for v in $title: v rof"), "Sort");
    }

    #[test]
    fn pass7_raw_field_isbn_fallback_and_series_index_without_series() {
        let eval_on = |m: &Value, tmpl: &str| {
            let lookup = |k: &str| crate::composite::format_metadata_field(m, &[], None, None, k);
            let ctx = Context {
                metadata: m,
                stored: None,
                field: &lookup,
            };
            ctx.render(tmpl).unwrap()
        };

        // ISBN only in identifiers (read_metadata_fields shape).
        let meta_ident_isbn = serde_json::json!({
            "title": "Dune",
            "identifiers": {"isbn": "9780441172719"},
            "series": "Dune",
            "series_index": 2.5,
        });
        assert_eq!(
            eval_on(&meta_ident_isbn, "program: raw_field('isbn')"),
            "9780441172719"
        );
        assert_eq!(
            eval_on(&meta_ident_isbn, "program: $$isbn"),
            "9780441172719"
        );
        assert_eq!(
            eval_on(&meta_ident_isbn, "program: raw_field('isbn', 'MISSING')"),
            "9780441172719"
        );
        assert_eq!(
            eval_on(&meta_ident_isbn, "program: raw_field('series_index')"),
            "2.5"
        );
        assert_eq!(eval_on(&meta_ident_isbn, "program: $$series_index"), "2.5");
        assert_eq!(
            eval_on(&meta_ident_isbn, "program: raw_field('series_index', '0')"),
            "2.5"
        );

        // No ISBN and no series (empty string, null, or absent) with default series_index = 1.0.
        for series in [serde_json::json!(""), serde_json::Value::Null] {
            let meta_no_series = serde_json::json!({
                "title": "Standalone",
                "identifiers": {},
                "series": series,
                "series_index": 1.0,
            });
            assert_eq!(
                eval_on(&meta_no_series, "program: raw_field('isbn')"),
                "None"
            );
            assert_eq!(eval_on(&meta_no_series, "program: $$isbn"), "None");
            assert_eq!(
                eval_on(&meta_no_series, "program: raw_field('isbn', 'MISSING')"),
                "MISSING"
            );
            assert_eq!(
                eval_on(&meta_no_series, "program: raw_field('series_index')"),
                "None"
            );
            assert_eq!(eval_on(&meta_no_series, "program: $$series_index"), "None");
            assert_eq!(
                eval_on(&meta_no_series, "program: raw_field('series_index', '0')"),
                "0"
            );
        }

        let meta_absent_series = serde_json::json!({
            "title": "Standalone",
            "series_index": 1.0,
        });
        assert_eq!(
            eval_on(&meta_absent_series, "program: raw_field('series_index')"),
            "None"
        );
        assert_eq!(
            eval_on(
                &meta_absent_series,
                "program: raw_field('series_index', '0')"
            ),
            "0"
        );
    }

    #[test]
    fn pass8_raw_field_unset_strings_for_loop_fields_and_field_exists_isbn() {
        let eval_on = |m: &Value, tmpl: &str| {
            let lookup = |k: &str| crate::composite::format_metadata_field(m, &[], None, None, k);
            let ctx = Context {
                metadata: m,
                stored: None,
                field: &lookup,
            };
            ctx.render(tmpl).unwrap()
        };

        let meta_set = serde_json::json!({
            "title": "Dune",
            "series": "Dune",
            "series_index": 2.5,
            "publisher": "Chilton",
            "comments": "<p>Spice</p>",
            "rating": 4.0,
            "identifiers": {"isbn": "9780441172719"},
        });
        for (field, expected) in [
            ("series", "Dune"),
            ("publisher", "Chilton"),
            ("comments", "<p>Spice</p>"),
        ] {
            assert_eq!(
                eval_on(&meta_set, &format!("program: raw_field('{field}')")),
                expected
            );
            assert_eq!(eval_on(&meta_set, &format!("program: $${field}")), expected);
            assert_eq!(
                eval_on(
                    &meta_set,
                    &format!("program: raw_field('{field}', 'MISSING')")
                ),
                expected
            );
        }
        assert_eq!(
            eval_on(&meta_set, "program: for x in 'isbn': x rof"),
            "9780441172719"
        );
        assert_eq!(
            eval_on(&meta_set, "program: for x in isbn: x rof"),
            "9780441172719"
        );
        assert_eq!(
            eval_on(&meta_set, "program: for x in 'Isbn': x rof"),
            "Isbn"
        );
        assert_eq!(eval_on(&meta_set, "program: field_exists('isbn')"), "");
        assert_eq!(eval_on(&meta_set, "program: field_exists('ISBN')"), "");
        assert_eq!(
            eval_on(&meta_set, "program: for x in 'series_index': x rof"),
            "2.5"
        );
        assert_eq!(eval_on(&meta_set, "program: for x in 'rating': x rof"), "8");

        // Unset shapes matching read_metadata_fields ("" / 0.0 / 1.0 / no top-level isbn),
        // book_value (null / null / 1.0 / isbn: null), and unknown_book_metadata.
        let unset_read = serde_json::json!({
            "title": "Standalone",
            "series": "",
            "series_index": 1.0,
            "publisher": "",
            "comments": "",
            "rating": 0.0,
            "identifiers": {},
        });
        let unset_book = serde_json::json!({
            "title": "Standalone",
            "series": Value::Null,
            "series_index": 1.0,
            "publisher": Value::Null,
            "comments": Value::Null,
            "rating": Value::Null,
            "isbn": Value::Null,
            "identifiers": {},
        });
        let unset_unknown = unknown_book_metadata(999);

        for meta_unset in [&unset_read, &unset_book, &unset_unknown] {
            for field in ["series", "publisher", "comments"] {
                assert_eq!(
                    eval_on(meta_unset, &format!("program: raw_field('{field}')")),
                    "None"
                );
                assert_eq!(eval_on(meta_unset, &format!("program: $${field}")), "None");
                assert_eq!(
                    eval_on(
                        meta_unset,
                        &format!("program: raw_field('{field}', 'MISSING')")
                    ),
                    "MISSING"
                );
            }
            assert_eq!(eval_on(meta_unset, "program: for x in 'isbn': x rof"), "");
            assert_eq!(eval_on(meta_unset, "program: for x in isbn: x rof"), "");
            assert_eq!(
                eval_on(meta_unset, "program: for x in 'Isbn': x rof"),
                "Isbn"
            );
            assert_eq!(eval_on(meta_unset, "program: field_exists('isbn')"), "");
            assert_eq!(
                eval_on(meta_unset, "program: for x in 'series_index': x rof"),
                ""
            );
            assert_eq!(eval_on(meta_unset, "program: for x in 'rating': x rof"), "");
        }

        // Top-level isbn (book_value shape) still resolves in for-loops while field_exists stays "".
        let book_with_isbn = serde_json::json!({
            "title": "Dune",
            "isbn": "9780441172719",
            "identifiers": {"isbn": "9780441172719"},
            "rating": 4.0,
            "series": "Dune",
            "series_index": 2.5,
        });
        assert_eq!(
            eval_on(&book_with_isbn, "program: for x in 'isbn': x rof"),
            "9780441172719"
        );
        assert_eq!(
            eval_on(&book_with_isbn, "program: field_exists('isbn')"),
            ""
        );
        assert_eq!(
            eval_on(&book_with_isbn, "program: for x in 'rating': x rof"),
            "8"
        );
        assert_eq!(
            eval_on(&book_with_isbn, "program: for x in 'series_index': x rof"),
            "2.5"
        );
    }

    #[test]
    fn pass9_book_values_custom_bool_formats_true_false() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        crate::custom::create(&root, "read", "Read", "bool", false, serde_json::json!({})).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();

        let id_true = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "ReadTrue".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: std::collections::BTreeMap::from([("#read".into(), "true".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        let id_false = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "ReadFalse".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: std::collections::BTreeMap::from([("#read".into(), "false".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        let id_unset = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "ReadUnset".into(),
                authors: vec!["Ada Lovelace".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let stored = Stored::for_library(&root).unwrap();
        let db = crate::connect_read(&root).unwrap();
        let cols = crate::custom::columns(&db).unwrap();

        let eval_book = |id: i64, tmpl: &str| {
            let meta = crate::metadata_with_definitions(&root, id, true).unwrap();
            let lookup = |k: &str| {
                crate::composite::format_metadata_field(&meta, &cols, Some(&stored), Some(&db), k)
            };
            let ctx = Context {
                metadata: &meta,
                stored: Some(&stored),
                field: &lookup,
            };
            ctx.render_with_db(tmpl, Some(&db)).unwrap()
        };

        assert_eq!(
            eval_book(id_true, "program: book_values('#read', '', ', ', 0)"),
            "False, True"
        );
        assert_eq!(
            eval_book(id_true, "program: book_values('#read', '', ',', 0)"),
            "False,True"
        );
        assert_eq!(
            eval_book(
                id_true,
                "program: book_values('#read', 'title:ReadTrue', ',', 0)"
            ),
            "True"
        );
        assert_eq!(
            eval_book(
                id_true,
                "program: book_values('#read', 'title:ReadFalse', ',', 0)"
            ),
            "False"
        );
        assert_eq!(
            eval_book(
                id_true,
                "program: book_values('#read', 'title:ReadUnset', ',', 0)"
            ),
            ""
        );

        // Consistency with raw_field('#read') and `for x in '#read'`.
        assert_eq!(eval_book(id_true, "program: raw_field('#read')"), "True");
        assert_eq!(eval_book(id_false, "program: raw_field('#read')"), "False");
        assert_eq!(eval_book(id_unset, "program: raw_field('#read')"), "None");
        assert_eq!(
            eval_book(id_true, "program: for x in '#read': x rof"),
            "True"
        );
        assert_eq!(
            eval_book(id_false, "program: for x in '#read': x rof"),
            "False"
        );
        assert_eq!(eval_book(id_unset, "program: for x in '#read': x rof"), "");
    }

    #[test]
    fn pass10_sort_book_ids_respects_composite_sort_number_date_bool() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        crate::custom::create(
            &root,
            "raw_num",
            "Raw Num",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "raw_date",
            "Raw Date",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "raw_bool",
            "Raw Bool",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "c_num",
            "Composite Num",
            "composite",
            false,
            serde_json::json!({
                "composite_template": "{#raw_num}",
                "composite_sort": "number",
            }),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "c_date",
            "Composite Date",
            "composite",
            false,
            serde_json::json!({
                "composite_template": "{#raw_date}",
                "composite_sort": "date",
            }),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "c_bool",
            "Composite Bool",
            "composite",
            false,
            serde_json::json!({
                "composite_template": "{#raw_bool}",
                "composite_sort": "bool",
            }),
        )
        .unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();

        let b_ten = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Ten".into(),
                authors: vec!["Ada".into()],
                fields: std::collections::BTreeMap::from([
                    ("#raw_num".into(), "10".into()),
                    ("#raw_date".into(), "15 Feb 2024".into()),
                    ("#raw_bool".into(), "".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let b_two = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Two".into(),
                authors: vec!["Ada".into()],
                fields: std::collections::BTreeMap::from([
                    ("#raw_num".into(), "2".into()),
                    ("#raw_date".into(), "05 Jan 2024".into()),
                    ("#raw_bool".into(), "Yes".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let b_neg = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Neg".into(),
                authors: vec!["Ada".into()],
                fields: std::collections::BTreeMap::from([
                    ("#raw_num".into(), "-1.5".into()),
                    ("#raw_date".into(), "20 Dec 2023".into()),
                    ("#raw_bool".into(), "false".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        let stored = Stored::for_library(&root).unwrap();
        let db = crate::connect_read(&root).unwrap();
        let cols = crate::custom::columns(&db).unwrap();
        let meta = crate::metadata_with_definitions(&root, b_ten, true).unwrap();
        let lookup = |k: &str| {
            crate::composite::format_metadata_field(&meta, &cols, Some(&stored), Some(&db), k)
        };
        let ctx = Context {
            metadata: &meta,
            stored: Some(&stored),
            field: &lookup,
        };
        let ids = format!("{b_ten}, {b_two}, {b_neg}");
        let missing_id = 999_999;

        // Number sort: -1.5 < 2 < 10 (and missing book defaults to 0.0: -1.5 < 0.0 < 2 < 10).
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{ids}', '#c_num', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{b_neg}, {b_two}, {b_ten}")
        );
        assert_eq!(
            ctx.render_with_db(
                &format!(
                    "program: sort_book_ids('{b_ten}, {missing_id}, {b_two}, {b_neg}', '#c_num', 1)"
                ),
                Some(&db)
            )
            .unwrap(),
            format!("{b_neg}, {missing_id}, {b_two}, {b_ten}")
        );

        // Date sort: 20 Dec 2023 < 05 Jan 2024 < 15 Feb 2024 (missing book has i64::MIN -> first).
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{ids}', '#c_date', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{b_neg}, {b_two}, {b_ten}")
        );
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{b_ten}, {missing_id}, {b_neg}', '#c_date', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{missing_id}, {b_neg}, {b_ten}")
        );

        // Bool sort: True (Yes) < False (false) < None (empty/missing).
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{ids}', '#c_bool', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{b_two}, {b_neg}, {b_ten}")
        );
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{missing_id}, {b_neg}, {b_two}', '#c_bool', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{b_two}, {b_neg}, {missing_id}")
        );
    }

    #[test]
    fn pass11_sort_book_ids_splits_and_sorts_multi_valued_composite_columns() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        crate::custom::create(
            &root,
            "raw_list",
            "RawList",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "multi_comp",
            "MultiComp",
            "composite",
            true,
            serde_json::json!({"composite_template": "{#raw_list}", "composite_sort": "text"}),
        )
        .unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let b_za = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "ZA".into(),
                authors: vec!["Ada".into()],
                fields: std::collections::BTreeMap::from([(
                    "#raw_list".into(),
                    "Zebra, Alpha".into(),
                )]),
                ..Default::default()
            },
        )
        .unwrap();
        let b_beta = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Beta".into(),
                authors: vec!["Ada".into()],
                fields: std::collections::BTreeMap::from([("#raw_list".into(), "Beta".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        let stored = Stored::for_library(&root).unwrap();
        let db = crate::connect_read(&root).unwrap();
        let cols = crate::custom::columns(&db).unwrap();
        let meta = crate::metadata_with_definitions(&root, b_za, true).unwrap();
        let lookup = |k: &str| {
            crate::composite::format_metadata_field(&meta, &cols, Some(&stored), Some(&db), k)
        };
        let ctx = Context {
            metadata: &meta,
            stored: Some(&stored),
            field: &lookup,
        };
        let missing_id = 999_999;
        // Sorted tuple ("alpha", "zebra") sorts before ("beta",); missing book () sorts first.
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{b_beta}, {b_za}', '#multi_comp', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{b_za}, {b_beta}")
        );
        assert_eq!(
            ctx.render_with_db(
                &format!(
                    "program: sort_book_ids('{b_beta}, {missing_id}, {b_za}', '#multi_comp', 1)"
                ),
                Some(&db)
            )
            .unwrap(),
            format!("{missing_id}, {b_za}, {b_beta}")
        );
    }

    #[test]
    fn pass12_sort_book_ids_many_to_many_tags_languages_and_is_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        crate::custom::create(
            &root,
            "people",
            "People",
            "text",
            true,
            serde_json::json!({"is_names": true}),
        )
        .unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        // Book 1: tags ["Sci", "Z"], language German ("deu"), people ["John Adams", "Ada Lovelace"]
        let b1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "B1".into(),
                authors: vec!["Ada".into()],
                fields: std::collections::BTreeMap::from([
                    ("tags".into(), "Sci, Z".into()),
                    ("languages".into(), "deu".into()),
                    ("#people".into(), "John Adams & Ada Lovelace".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        // Book 2: tags ["Sci-Fi"], language French ("fra"), people ["Zoe Baker"]
        let b2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "B2".into(),
                authors: vec!["Ada".into()],
                fields: std::collections::BTreeMap::from([
                    ("tags".into(), "Sci-Fi".into()),
                    ("languages".into(), "fra".into()),
                    ("#people".into(), "Zoe Baker".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        let stored = Stored::for_library(&root).unwrap();
        let db = crate::connect_read(&root).unwrap();
        let cols = crate::custom::columns(&db).unwrap();
        let meta = crate::metadata_with_definitions(&root, b1, true).unwrap();
        let lookup = |k: &str| {
            crate::composite::format_metadata_field(&meta, &cols, Some(&stored), Some(&db), k)
        };
        let ctx = Context {
            metadata: &meta,
            stored: Some(&stored),
            field: &lookup,
        };
        let missing_id = 999_999;

        // Tags tuple sort: ("Sci", "Z") < ("Sci-Fi",), and missing () first.
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{b2}, {b1}', 'tags', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{b1}, {b2}")
        );
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{b2}, {missing_id}, {b1}', 'tags', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{missing_id}, {b1}, {b2}")
        );

        // Languages sort by display name: "French" (fra) < "German" (deu).
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{b1}, {b2}', 'languages', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{b2}, {b1}")
        );

        // is_names preserves order and uses author_sort: ("Adams, John", "Lovelace, Ada") < ("Baker, Zoe",).
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{b2}, {b1}', '#people', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{b1}, {b2}")
        );
    }

    #[test]
    fn pass13_sort_book_ids_identifiers_and_custom_series_language() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        crate::custom::create(&root, "arc", "Arc", "series", false, serde_json::json!({})).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();

        // Book 1: identifiers {isbn}, French custom series "Le Cycle" -> "Cycle, Le"
        let b1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "B1".into(),
                authors: vec!["Ada".into()],
                fields: std::collections::BTreeMap::from([
                    ("identifiers".into(), "isbn:9780441172719".into()),
                    ("languages".into(), "fra".into()),
                    ("#arc".into(), "Le Cycle".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        // Book 2: identifiers {amazon, goodreads}, English custom series "Foundation" -> "Foundation"
        let b2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "B2".into(),
                authors: vec!["Ada".into()],
                fields: std::collections::BTreeMap::from([
                    ("identifiers".into(), "amazon:B001, goodreads:42".into()),
                    ("languages".into(), "eng".into()),
                    ("#arc".into(), "Foundation".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        let stored = Stored::for_library(&root).unwrap();
        let db = crate::connect_read(&root).unwrap();
        let cols = crate::custom::columns(&db).unwrap();
        let meta = crate::metadata_with_definitions(&root, b1, true).unwrap();
        let lookup = |k: &str| {
            crate::composite::format_metadata_field(&meta, &cols, Some(&stored), Some(&db), k)
        };
        let ctx = Context {
            metadata: &meta,
            stored: Some(&stored),
            field: &lookup,
        };
        let missing_id = 999_999;

        // Identifiers sort by sorted keys: () < ("amazon", "goodreads") < ("isbn",).
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{b1}, {missing_id}, {b2}', 'identifiers', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{missing_id}, {b2}, {b1}")
        );

        // French custom series "Le Cycle" sorts as "Cycle, Le" < "Foundation".
        assert_eq!(
            ctx.render_with_db(
                &format!("program: sort_book_ids('{b2}, {b1}', '#arc', 1)"),
                Some(&db)
            )
            .unwrap(),
            format!("{b1}, {b2}")
        );
    }

    #[test]
    fn pass14_sort_book_ids_and_with_enforce_composite_guard_and_avoid_recursive_explosion() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let b1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Zebra".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let b2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Alpha".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let b3 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Middle".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();

        crate::custom::create(
            &root,
            "sorted_ids",
            "SortedIds",
            "composite",
            false,
            serde_json::json!({
                "composite_template": format!("program: sort_book_ids('{b1}, {b2}, {b3}', 'title', 1)")
            }),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "other_title",
            "OtherTitle",
            "composite",
            false,
            serde_json::json!({
                "composite_template": format!("program: with {b2}: $title htiw")
            }),
        )
        .unwrap();

        // 1. Under default tweaks, both sort_book_ids() and `with` are blocked in composites.
        let m_default = crate::metadata(&root, b1).unwrap();
        assert!(
            m_default["#sorted_ids"]
                .as_str()
                .unwrap_or_default()
                .contains("cannot be used in a composite column"),
            "sort_book_ids must be blocked in composite by default: {:?}",
            m_default["#sorted_ids"]
        );
        assert!(
            m_default["#other_title"]
                .as_str()
                .unwrap_or_default()
                .contains("cannot be used in a composite column"),
            "with must be blocked in composite by default: {:?}",
            m_default["#other_title"]
        );

        // 2. When allow_template_database_functions_in_composites is true, both evaluate cleanly
        // in O(K) without exponential composite recursion.
        let db = crate::connect_read(&root).unwrap();
        let cols = crate::custom::columns(&db).unwrap();
        let mut stored = Stored::read(&db).unwrap();
        stored.allow_db_in_composite();
        let mut data = crate::read_metadata_fields_with_composites(&db, b1, true, false).unwrap();
        crate::composite::evaluate(&mut data, &cols, &stored, Some(&db));
        assert_eq!(data["#sorted_ids"], format!("{b2}, {b3}, {b1}"));
        assert_eq!(data["#other_title"], "Alpha");

        // 3. Sorting by another composite column inside a composite evaluates only that
        // composite cleanly (not unsorted), and self-recursive composite sort terminates fast.
        crate::custom::create(
            &root,
            "label",
            "Label",
            "composite",
            false,
            serde_json::json!({"composite_template": "{title}"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "sorted_by_label",
            "SortedByLabel",
            "composite",
            false,
            serde_json::json!({
                "composite_template": format!("program: sort_book_ids('{b1}, {b2}, {b3}', '#label', 1)")
            }),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "self_sort",
            "SelfSort",
            "composite",
            false,
            serde_json::json!({
                "composite_template": format!("program: sort_book_ids('{b1}, {b2}, {b3}', '#self_sort', 1)")
            }),
        )
        .unwrap();
        let db2 = crate::connect_read(&root).unwrap();
        let cols2 = crate::custom::columns(&db2).unwrap();
        let mut stored2 = Stored::read(&db2).unwrap();
        stored2.allow_db_in_composite();
        let mut data2 = crate::read_metadata_fields_with_composites(&db2, b1, true, false).unwrap();
        crate::composite::evaluate(&mut data2, &cols2, &stored2, Some(&db2));
        assert_eq!(data2["#sorted_by_label"], format!("{b2}, {b3}, {b1}"));
        assert_eq!(data2["#self_sort"], format!("{b1}, {b2}, {b3}"));
    }

    #[test]
    fn list_count_field_rejects_non_multiple_custom_column() {
        let book = serde_json::json!({
            "title": "Dune",
            "authors": ["Frank Herbert"],
            "#single": "One, Two",
            "#multi": ["Alpha", "Beta", "Gamma"],
            "user_metadata": {
                "#single": {
                    "datatype": "text",
                    "is_multiple": {},
                    "#value#": "One, Two"
                },
                "#multi": {
                    "datatype": "text",
                    "is_multiple": {"ui_to_list": ",", "list_to_ui": ", ", "cache_to_list": ","},
                    "#value#": ["Alpha", "Beta", "Gamma"]
                }
            }
        });
        let ctx = Context {
            metadata: &book,
            stored: None,
            field: &|_| Ok(String::new()),
        };
        assert_eq!(
            ctx.render("program: list_count_field('#multi')").unwrap(),
            "3"
        );
        assert!(
            ctx.render("program: list_count_field('#single')").is_err(),
            "single-value custom column with empty is_multiple must be rejected"
        );
    }

    #[test]
    fn virtual_libraries_composite_sees_uncommitted_tx_and_bulk_sr_overlay() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        crate::saved::update_virtual_library(&root, "SciFi", Some("tags:=SciFi")).unwrap();
        crate::custom::create(
            &root,
            "vls",
            "Virtual Libraries",
            "composite",
            false,
            serde_json::json!({"composite_template": "{:'virtual_libraries()'}"}),
        )
        .unwrap();

        let src = dir.path().join("dune.txt");
        std::fs::write(&src, b"sand").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([("tags".into(), "SciFi".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        // metadata.opf written inside add's transaction must reflect virtual_libraries() = "SciFi".
        let book_dir = root.join(
            crate::metadata(&root, id).unwrap()["path"]
                .as_str()
                .unwrap(),
        );
        let opf_after_add = std::fs::read_to_string(book_dir.join("metadata.opf")).unwrap();
        assert!(
            opf_after_add.contains("&quot;#value#&quot;: &quot;SciFi&quot;")
                || opf_after_add.contains("\"#value#\":\"SciFi\"")
                || opf_after_add.contains("&quot;#value#&quot;:&quot;SciFi&quot;"),
            "metadata.opf after add should persist #vls = SciFi, got:\n{opf_after_add}"
        );

        // Editing tags to remove SciFi must update #vls in metadata.opf to "" (not stale "SciFi").
        crate::edit(
            &root,
            id,
            &BTreeMap::from([("tags".into(), String::new())]),
            None,
        )
        .unwrap();
        let opf_after_edit = std::fs::read_to_string(book_dir.join("metadata.opf")).unwrap();
        assert!(
            !opf_after_edit.contains("&quot;#value#&quot;: &quot;SciFi&quot;")
                && !opf_after_edit.contains("&quot;#value#&quot;:&quot;SciFi&quot;"),
            "metadata.opf after edit must clear stale #vls = SciFi, got:\n{opf_after_edit}"
        );

        // Bulk {template} S&R after an earlier Basic tag edit in the same BulkEdit sees the pending tag.
        let edit = crate::bulk::BulkEdit {
            add_tags: vec!["SciFi".into()],
            search_replace_steps: vec![crate::bulk::SearchReplaceStep {
                field: "{template}".into(),
                template: Some("{:'virtual_libraries()'}".into()),
                destination: Some("publisher".into()),
                search: ".*".into(),
                replace: r"\0".into(),
                regex: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let preview =
            crate::bulk::preview_search_replace_for_edit(&root, &[id], &edit, 10).unwrap();
        assert_eq!(preview, vec![(id, String::new(), "SciFi".into())]);
        let report = crate::bulk::apply(&root, &[id], &edit).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(crate::metadata(&root, id).unwrap()["publisher"], "SciFi");

        // Virtual library referencing another composite column works in both #vls composite and bulk S&R.
        crate::custom::create(
            &root,
            "shelf",
            "Shelf",
            "composite",
            false,
            serde_json::json!({"composite_template": "{series:ifempty(Standalone)}"}),
        )
        .unwrap();
        crate::saved::update_virtual_library(&root, "Standalone", Some("#shelf:=Standalone"))
            .unwrap();
        let meta = crate::metadata(&root, id).unwrap();
        assert!(
            meta["#vls"].as_str().unwrap_or("").contains("Standalone"),
            "#vls composite should match VL querying #shelf, got {:?}",
            meta["#vls"]
        );
        let bulk_vl_comp = crate::bulk::BulkEdit {
            add_tags: vec!["Read".into()],
            search_replace_steps: vec![crate::bulk::SearchReplaceStep {
                field: "{template}".into(),
                template: Some("{:'virtual_libraries()'}".into()),
                destination: Some("publisher".into()),
                search: ".*".into(),
                replace: r"\0".into(),
                regex: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let preview_comp =
            crate::bulk::preview_search_replace_for_edit(&root, &[id], &bulk_vl_comp, 10).unwrap();
        assert!(
            preview_comp[0].2.contains("Standalone"),
            "bulk S&R virtual_libraries() must evaluate #shelf composite, got {:?}",
            preview_comp
        );

        // Bulk S&R pending overlay canonicalizes languages and defaults cleared authors to "Unknown".
        crate::saved::update_virtual_library(&root, "EnglishVL", Some("languages:=eng")).unwrap();
        crate::saved::update_virtual_library(&root, "NoAuthorVL", Some("authors:=Unknown"))
            .unwrap();
        let bulk_lang_author = crate::bulk::BulkEdit {
            languages: Some("English".into()),
            authors: Some(String::new()),
            search_replace_steps: vec![crate::bulk::SearchReplaceStep {
                field: "{template}".into(),
                template: Some("{authors}|{author_sort}|{:'virtual_libraries()'}".into()),
                destination: Some("publisher".into()),
                search: ".*".into(),
                replace: r"\0".into(),
                regex: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let preview_la =
            crate::bulk::preview_search_replace_for_edit(&root, &[id], &bulk_lang_author, 10)
                .unwrap();
        assert!(
            preview_la[0].2.starts_with("Unknown|Unknown|")
                && preview_la[0].2.contains("EnglishVL")
                && preview_la[0].2.contains("NoAuthorVL"),
            "pending overlay must canonicalize languages and default cleared authors: {:?}",
            preview_la
        );

        // book_values rejects unknown column names like Calibre v9.21.0.
        let stored = Stored::for_library(&root).unwrap();
        let ctx = Context {
            metadata: &meta,
            stored: Some(&stored),
            field: &|_| Ok(String::new()),
        };
        assert!(
            ctx.render("program: book_values('no_such_col', 'all', ',', 0)")
                .is_err()
        );

        // categories_hierarchy_separators is ignored when field is not in categories_using_hierarchy.
        let db = crate::connect(&root).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_hierarchy_separators', '{\"tags\":\"/\"}')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_using_hierarchy', '[]')",
            [],
        )
        .unwrap();
        drop(db);
        crate::edit(
            &root,
            id,
            &BTreeMap::from([("tags".into(), "Fiction.SciFi".into())]),
            None,
        )
        .unwrap();
        let lib = crate::library::Library::open(&root).unwrap();
        assert_eq!(lib.hierarchy_separator("tags"), ".");
        assert!(lib.is_hierarchical("user_categories"));
        let search = lib.search_checked("tags:=.Fiction").unwrap();
        assert!(
            search.matches(&lib.books[0]),
            "non-hierarchical field must fall back to '.' separator in hierarchical search"
        );

        // book_values matches Calibre FieldMetadata keys (accepting ondevice/marked/au_map,
        // rejecting non-FieldMetadata aliases like date/isbn/annotations).
        let stored2 = Stored::for_library(&root).unwrap();
        let ctx2 = Context {
            metadata: &meta,
            stored: Some(&stored2),
            field: &|_| Ok(String::new()),
        };
        assert_eq!(
            ctx2.render("program: book_values('au_map', 'all', ',', 0)")
                .unwrap(),
            ""
        );
        assert_eq!(
            ctx2.render("program: book_values('ondevice', 'all', ',', 0)")
                .unwrap(),
            ""
        );
        assert_eq!(
            ctx2.render("program: book_values('marked', 'all', ',', 0)")
                .unwrap(),
            ""
        );
        assert!(
            ctx2.render("program: book_values('date', 'all', ',', 0)")
                .is_err()
        );
        assert!(
            ctx2.render("program: book_values('isbn', 'all', ',', 0)")
                .is_err()
        );

        // virtual_libraries() sees composite columns referenced indirectly through a saved search.
        crate::saved::update(&root, "SavedComp", Some("#shelf:=Standalone")).unwrap();
        crate::saved::update_virtual_library(&root, "IndirectVL", Some("search:\"=SavedComp\""))
            .unwrap();
        let lib_ind = crate::library::Library::open(&root).unwrap();
        let book_ind = lib_ind.books.iter().find(|b| b.id == id).unwrap();
        assert!(
            book_ind
                .extra
                .get("#vls")
                .is_some_and(|v| v.iter().any(|s| s.contains("IndirectVL"))),
            "virtual_libraries() must evaluate composites referenced via saved searches: {:?}",
            book_ind.extra.get("#vls")
        );

        // composite_sort == "number" and "date" search edge cases: non-numeric text + space-separated datetime.
        crate::custom::create(
            &root,
            "est",
            "Estimate",
            "composite",
            false,
            serde_json::json!({
                "composite_template": "100 pages",
                "composite_sort": "number",
                "make_category": true
            }),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "dtcomp",
            "DateComp",
            "composite",
            false,
            serde_json::json!({
                "composite_template": "2024-05-10 14:30:00",
                "composite_sort": "date",
                "make_category": true
            }),
        )
        .unwrap();
        let lib_comp = crate::library::Library::open(&root).unwrap();
        let b_comp = lib_comp.books.iter().find(|b| b.id == id).unwrap();
        assert!(
            lib_comp
                .search_checked("#est:\"100 pages\"")
                .unwrap()
                .matches(b_comp)
        );
        assert!(
            lib_comp.search_checked("100").unwrap().matches(b_comp),
            "unqualified numeric search must text-match composite_sort=number like Calibre"
        );
        assert!(
            lib_comp
                .search_checked("#dtcomp:=\"2024-05-10 14:30:00\"")
                .unwrap()
                .matches(b_comp)
        );
        // Whitespace-padded year/month date queries keep year/month precision (not day precision).
        assert!(
            lib_comp
                .search_checked("#dtcomp:\"= 2024\"")
                .unwrap()
                .matches(b_comp)
        );
        assert!(
            !lib_comp
                .search_checked("#dtcomp:\"> 2024\"")
                .unwrap()
                .matches(b_comp)
        );
        assert!(
            lib_comp
                .search_checked("#dtcomp:\"= 2024-05\"")
                .unwrap()
                .matches(b_comp)
        );
        // Unqualified `all:` search matches composite_sort == "date" text like Calibre.
        assert!(
            lib_comp
                .search_checked("2024-05-10")
                .unwrap()
                .matches(b_comp)
        );
        // Leading `_` is not globally stripped on arbitrary years/whitespace-padded keywords.
        assert!(lib_comp.search_checked("pubdate:\"= _2024\"").is_err());
        assert!(lib_comp.search_checked("pubdate:\" _today \"").is_err());
        assert!(lib_comp.search_checked("pubdate:\"= _10daysago\"").is_err());
        // Number::parse trims whitespace after operators like Calibre (including `10 k`, not `10k `).
        assert!(lib_comp.search_checked("id:\"= 1\"").is_ok());
        assert!(
            lib_comp
                .search_checked("id:\"> 0\"")
                .unwrap()
                .matches(b_comp)
        );
        assert!(lib_comp.search_checked("size:\"> 10 k\"").is_ok());
        assert!(lib_comp.search_checked("size:\"10k \"").is_err());
        // Naive ISO `T` datetimes parse even after search lowercasing (`t`).
        assert!(
            lib_comp
                .search_checked("#dtcomp:\"=2024-05-10T14:30:00\"")
                .unwrap()
                .matches(b_comp)
        );
        assert!(
            lib_comp
                .search_checked("pubdate:\">2024-05-10T14:30:00\"")
                .is_ok()
        );
        // Trailing space after *ago unit is rejected like Calibre; lowercase 'z' normalizes to 'Z'.
        assert!(lib_comp.search_checked("pubdate:\"10daysago \"").is_err());
        assert!(lib_comp.search_checked("pubdate:\"= 10daysago\"").is_ok());
        assert_eq!(
            crate::metadata::iso_with_tz("2024-05-10t14:30:00z"),
            "2024-05-10T14:30:00Z"
        );
    }
}
