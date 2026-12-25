//! General Program Mode and field functions shared by filename and reader templates.
use crate::Result;
use serde_json::Value;
use std::{cmp::Ordering, collections::HashMap};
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

pub(crate) fn validate_template(template: &str) -> Result<()> {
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
    if key == "date" {
        "timestamp".to_owned()
    } else {
        key
    }
}

pub struct Context<'a> {
    pub metadata: &'a Value,
    pub stored: Option<&'a Stored>,
    pub field: &'a dyn Fn(&str) -> Result<String>,
}
impl Context<'_> {
    fn value_normalized(&self, key: &str) -> &Value {
        self.metadata
            .get(key)
            .unwrap_or(&self.metadata["user_metadata"][key]["#value#"])
    }
    fn value(&self, key: &str) -> &Value {
        let key = normalize_field_key(key);
        self.value_normalized(&key)
    }
    fn raw(&self, key: &str, default: Option<&str>) -> String {
        let key = normalize_field_key(key);
        let key = key.as_str();
        match self.value_normalized(key) {
            Value::Null if key.starts_with('#') && self.metadata.get(key).is_some() => {
                (self.field)(key)
                    .ok()
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| default.unwrap_or("None").into())
            }
            Value::Null => default.unwrap_or("None").into(),
            Value::Array(items) => items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(if key == "authors" { " & " } else { ", " }),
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
    pub fn program(&self, source: &str, current: &str) -> Result<String> {
        let _guard = TemplateDepthGuard::enter()?;
        let tree = syntax::parse(source)?;
        let mut state = State {
            ctx: self,
            vars: HashMap::from([("$".to_owned(), current.to_owned())]),
            steps: 0,
            functions: HashMap::new(),
            call_depth: 0,
            globals: HashMap::new(),
        };
        returned(state.eval(&tree))
    }
    /// Simple template mode supplies the current field as the first function parameter.
    fn simple_call(&self, name: &str, key: &str, current: &str, args: &str) -> Result<String> {
        let values = if name == "field" {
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
            let mut state = State {
                ctx: self,
                vars: HashMap::new(),
                globals: HashMap::new(),
                steps: 0,
                functions: HashMap::new(),
                call_depth: 0,
            };
            return returned(state.eval(&call));
        }
        functions::apply(self, name, &values)
    }
}

fn number(s: &str) -> Result<f64> {
    Ok(if matches!(s, "" | "None") {
        0.0
    } else {
        s.trim().parse()?
    })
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
                    let args = args
                        .iter()
                        .map(|e| {
                            let s = self.eval(e)?;
                            Ok(number(&s)? as i64)
                        })
                        .collect::<Result<Vec<_>>>()?;
                    let (mut i, end, step, limit) = match args.as_slice() {
                        [end] => (0, *end, 1, 1000),
                        [start, end] => (*start, *end, 1, 1000),
                        [start, end, step] => (*start, *end, *step, 1000),
                        [start, end, step, limit] => (*start, *end, *step, *limit),
                        _ => return Err("range expects 1 to 4 numbers".into()),
                    };
                    if step == 0 {
                        return Err("Zero range step".into());
                    }
                    let distance = if step > 0 {
                        i128::from(end) - i128::from(i)
                    } else {
                        i128::from(i) - i128::from(end)
                    };
                    let size = if distance <= 0 {
                        0
                    } else {
                        (distance - 1) / i128::from(step.unsigned_abs()) + 1
                    };
                    if size > i128::from(limit) {
                        return Err("Template range exceeds its limit".into());
                    }
                    return self.iterate(
                        var,
                        (0..size).map(|_| {
                            let v = i;
                            i = i.saturating_add(step);
                            v.to_string()
                        }),
                        body,
                    );
                }
                let sep = match separator {
                    Some(s) => self.eval(s)?,
                    None => ",".to_owned(),
                };
                if sep.is_empty() {
                    return Err("Empty template list separator".into());
                }
                let items: Vec<String> = if let Expr::Variable(name) = source.as_ref()
                    && !self.vars.contains_key(name)
                    && !self.ctx.value(name).is_null()
                {
                    match self.ctx.value(name) {
                        Value::Array(v) => v
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect(),
                        v => v
                            .as_str()
                            .unwrap_or_default()
                            .split(&sep)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    }
                } else {
                    let value = self.eval(source)?;
                    value
                        .split(&sep)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                };
                self.iterate(var, items.into_iter(), body)?
            }
            Expr::Unary(op, expr) => {
                let v = self.eval(expr)?;
                match op.as_str() {
                    "!" => truth(v.is_empty()),
                    "-" => (-number(&v)?).to_string(),
                    _ => number(&v)?.to_string(),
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
                                    let field_key = normalize_field_key(&b);
                                    match self.ctx.value_normalized(&field_key) {
                                        Value::Array(arr) => arr
                                            .iter()
                                            .filter_map(Value::as_str)
                                            .map(|s| s.trim().to_owned())
                                            .filter(|s| !s.is_empty())
                                            .collect(),
                                        _ => {
                                            let raw = self.ctx.raw(&field_key, Some(""));
                                            if field_key == "authors" {
                                                raw.split('&')
                                                    .map(|s| s.trim().to_owned())
                                                    .filter(|s| !s.is_empty())
                                                    .collect()
                                            } else {
                                                raw.split(',')
                                                    .map(|s| s.trim().to_owned())
                                                    .filter(|s| !s.is_empty())
                                                    .collect()
                                            }
                                        }
                                    }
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
                    let (key, explicit) = match arg {
                        Expr::Variable(k) => (k, None),
                        Expr::Assign(k, expr) => (k, Some(self.eval(expr)?)),
                        _ => return Err(format!("Expected a variable in {name}").into()),
                    };
                    last = match name {
                        "arguments" => self
                            .vars
                            .get(&format!("*arg_{i}"))
                            .cloned()
                            .unwrap_or_else(|| explicit.unwrap_or_default()),
                        "globals" => self
                            .globals
                            .get(key)
                            .cloned()
                            .unwrap_or_else(|| explicit.unwrap_or_default()),
                        _ => match explicit {
                            Some(val) => val,
                            None => self.vars.get(key).cloned().unwrap_or_default(),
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
            ("list_split", [list_expr, sep_expr, prefix_expr]) => {
                let list_val = self.eval(list_expr)?;
                let sep = self.eval(sep_expr)?;
                if sep.is_empty() {
                    return Err("Empty template list separator".into());
                }
                let prefix = self.eval(prefix_expr)?;
                if prefix.len() > 256 {
                    return Err("Template variable prefix is too long".into());
                }
                let parts: Vec<&str> = if list_val.trim().is_empty() {
                    Vec::new()
                } else {
                    list_val.split(&sep).map(str::trim).collect()
                };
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
                for (idx, item) in parts.iter().enumerate() {
                    self.vars
                        .insert(format!("{prefix}_{idx}"), (*item).to_owned());
                }
                let count = parts.len().to_string();
                self.vars.insert(format!("{prefix}_count"), count.clone());
                Ok(count)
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
                functions::apply(self.ctx, name, &evaluated)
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
    fn formatted(&self, key: &str, spec: &str, current: &str) -> Result<String> {
        let parsed = parse_field_spec(spec)?;
        let value = match parsed.action {
            FieldAction::Program(program) => self.program(program, current)?,
            FieldAction::SimpleCall { name, args } => self
                .simple_call(name, key, current, args)?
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
        let _guard = TemplateDepthGuard::enter()?;
        if template.trim_start().starts_with("python:") {
            return Err("Python templates are not supported".into());
        }
        if let Some(program) = template.trim_start().strip_prefix("program:") {
            return self
                .program(program, "")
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
            output.push_str(&self.formatted(key, fmt, &current)?);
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
    fn calibre_list_order_and_spelling() {
        for (expr, expected) in [
            ("list_union('a,A,b','C,B',',')", "C, b, A"),
            ("merge_lists('A|b|c','C|d','|')", "c|d|A|b"),
            ("list_union('Z:: É ::é','z::b::B','::')", "Z::B::é"),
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
        assert_eq!(render(r"{tags:list_union(b,\,)}").unwrap(), "b, A");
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
            ("round(1.5, 400)", "1.5"),
            ("round(1.5, -400)", "0"),
            ("format_number(12.5, 'prefix } {:.1f}')", "prefix } 12.5"),
        ] {
            assert_eq!(
                render(&format!("program: {expr}")).unwrap(),
                expected,
                "{expr}"
            );
        }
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
            ctx.program("def f(v): v='inner'; return v fed; v='outer'; f(v) & v", "")
                .unwrap(),
            "innerouter"
        );
        assert_eq!(
            ctx.program(
                "for i in range(5): if i ==# 3 then return i fi rof; 'wrong'",
                ""
            )
            .unwrap(),
            "3"
        );
        assert!(ctx.program("for i in range(0, 10, 0): i rof", "").is_err());
        assert!(ctx.program("for i in range(1001): i rof", "").is_err());
        assert!(ctx.program("if 1 then 'missing end'", "").is_err());
        assert!(ctx.program("continue", "").is_err());
        assert!(ctx.program("1/0", "").is_err());
        assert!(ctx.program(&"(".repeat(1000), "").is_err());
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
            ctx.program(
                "for i in range(5): if i ==# 2 then 'found'; break fi rof",
                ""
            )
            .unwrap(),
            "found"
        );
        assert_eq!(
            ctx.program(
                "for i in range(5): 'before'; if i ==# 2 then break fi rof",
                ""
            )
            .unwrap(),
            "before"
        );
        assert_eq!(
            ctx.program(
                "for i in range(3): if i ==# 2 then 'last'; continue fi; 'other' rof",
                ""
            )
            .unwrap(),
            "last"
        );
        assert_eq!(ctx.program("for i in range(2): break rof", "").unwrap(), "");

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
            .program(&format!("list_split('{big_list}', ',', 'p')"), "")
            .unwrap_err();
        assert!(
            split_err
                .to_string()
                .contains("Too many template variables"),
            "{split_err}"
        );
        let medium_list = "a,".repeat(4_000);
        let step_err = ctx
            .program(
                &format!("for i in range(30): list_split('{medium_list}', ',', 'p') rof"),
                "",
            )
            .unwrap_err();
        assert!(
            step_err.to_string().contains("operation limit"),
            "{step_err}"
        );
        let pad = "x".repeat(4096);
        let many_items = "a,".repeat(300);
        let map_err = ctx
            .program(&format!("list_re('{many_items}', ',', 'a', '{pad}')"), "")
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
            ctx.program(&format!("list_split('a,b', ',', '{long_prefix}')"), "")
                .is_err()
        );
        let p200 = "p".repeat(200);
        let many_parts = "a,".repeat(5_000);
        assert!(
            ctx.program(&format!("list_split('{many_parts}', ',', '{p200}')"), "")
                .is_err()
        );
        let chunk = "x".repeat(600 * 1024);
        let strcat_err = ctx
            .program(&format!("x='{chunk}'; strcat(x, x)"), "")
            .unwrap_err();
        assert!(
            strcat_err
                .to_string()
                .contains("Template result is too long"),
            "{strcat_err}"
        );
        let arg_err = ctx
            .program(
                &format!("x='{chunk}'; def f(a,b,c,d,e,g,h,i): 'ok' fed; f(x,x,x,x,x,x,x,x)"),
                "",
            )
            .unwrap_err();
        assert!(
            arg_err
                .to_string()
                .contains("Template arguments are too long"),
            "{arg_err}"
        );
        let builtin_arg_err = ctx
            .program(&format!("x='{chunk}'; and(x,x,x,x,x,x,x,x)"), "")
            .unwrap_err();
        assert!(
            builtin_arg_err
                .to_string()
                .contains("Template arguments are too long"),
            "{builtin_arg_err}"
        );

        // (#5) Valueless break/continue preserves the previous iteration's result.
        assert_eq!(
            ctx.program("for i in range(3): if i ==# 2 then break fi; i rof", "")
                .unwrap(),
            "1"
        );
        assert_eq!(
            ctx.program("for i in range(3): if i ==# 2 then continue fi; i rof", "")
                .unwrap(),
            "1"
        );

        // (#6) validate_template shares parse_field_spec and display validation with Context::formatted.
        for bad in [
            "{title:python: 1}",
            "{title:'unclosed}",
            "{title:0>5s:'unclosed}",
            "{title:badfmt}",
            "{title:0>9999s}",
            "{title:0>9999s:uppercase()}",
        ] {
            assert!(validate_template(bad).is_err(), "{bad}");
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
            assert!(validate_template(good).is_ok(), "{good}");
        }

        // (#7) Key normalization handles case, whitespace, and date -> timestamp aliasing.
        assert_eq!(
            ctx.program("$$date", "").unwrap(),
            "2024-06-15T10:00:00+00:00"
        );
        assert_eq!(
            ctx.program("raw_field('date')", "").unwrap(),
            "2024-06-15T10:00:00+00:00"
        );
        assert_eq!(ctx.program("$$Title", "").unwrap(), "Dune");
        assert_eq!(
            ctx.program("raw_field('PubDate')", "").unwrap(),
            "1965-08-01T12:00:00+00:00"
        );
        assert_eq!(
            ctx.program("raw_field('Authors')", "").unwrap(),
            "Frank Herbert & Brian Herbert"
        );
        assert_eq!(
            ctx.program("raw_list('Tags', ',')", "").unwrap(),
            "SciFi,Classic"
        );
        assert_eq!(
            ctx.program("format_date_field(' Date ', 'yyyy-MM-dd')", "")
                .unwrap(),
            "2024-06-15"
        );
        assert_eq!(ctx.program("field_exists('Date')", "").unwrap(), "1");
        assert_eq!(ctx.program("'scifi' inlist_field 'Tags'", "").unwrap(), "1");
        assert_eq!(
            ctx.program("'Brian Herbert' inlist_field ' Authors '", "")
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
                .program(
                    "book_values('series_index', 'title:Standalone', ',', 0)",
                    ""
                )
                .unwrap(),
            ""
        );
        assert_eq!(
            lib_ctx
                .program("book_values('series_index', 'authors:Ada', ',', 0)", "")
                .unwrap(),
            "2.5"
        );

        // Single-match regex substitution amplification is bounded inside the inner loops.
        let err_re = ctx
            .program(
                r"a='aaaaaaaaaa'; for i in range(16): a=a&a rof; r='\0\0\0\0'; for i in range(12): r=r&r rof; re(a, '.+', r)",
                "",
            )
            .unwrap_err();
        assert!(err_re.to_string().contains("too long"), "{err_re}");
        let err_re_named = ctx
            .program(
                r"a='aaaaaaaaaa'; for i in range(16): a=a&a rof; r='\g<0>\g<0>'; for i in range(12): r=r&r rof; re(a, '.+', r)",
                "",
            )
            .unwrap_err();
        assert!(
            err_re_named.to_string().contains("too long"),
            "{err_re_named}"
        );
        let err_re_group = ctx
            .program(
                r"a='aaaaaaaaaa'; for i in range(16): a=a&a rof; re_group(a, '(((.+)))', '', '', '')",
                "",
            )
            .unwrap_err();
        assert!(
            err_re_group.to_string().contains("too long"),
            "{err_re_group}"
        );
    }
}
