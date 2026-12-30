use chrono::{DateTime, Datelike, Local, Months, NaiveDate, TimeDelta};
use regex::{Regex, RegexBuilder};
use std::cmp::Ordering;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Comparison {
    Equal,
    Different,
    Greater,
    AtLeast,
    Less,
    AtMost,
}
impl Comparison {
    fn split(s: &str) -> (Self, &str) {
        for (prefix, op) in [
            ("!=", Self::Different),
            (">=", Self::AtLeast),
            ("<=", Self::AtMost),
            ("=", Self::Equal),
            (">", Self::Greater),
            ("<", Self::Less),
        ] {
            if let Some(value) = s.strip_prefix(prefix) {
                return (op, value);
            }
        }
        (Self::Equal, s)
    }
    fn test(self, cmp: Option<Ordering>) -> bool {
        use Ordering::*;
        match self {
            Self::Equal => cmp == Some(Equal),
            Self::Different => matches!(cmp, Some(Less | Greater)),
            Self::Greater => cmp == Some(Greater),
            Self::AtLeast => matches!(cmp, Some(Greater | Equal)),
            Self::Less => cmp == Some(Less),
            Self::AtMost => matches!(cmp, Some(Less | Equal)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum NumberKind {
    Integer,
    Pages,
    Float,
    Rating,
    HalfRating,
    CustomRating,
}
#[derive(Debug)]
pub(super) struct Number {
    op: Comparison,
    wanted: f64,
    kind: NumberKind,
}
impl Number {
    pub(super) fn parse(s: &str, kind: NumberKind) -> Result<Self, String> {
        let (op, s) = Comparison::split(s);
        let (s, mult) = if matches!(kind, NumberKind::Integer | NumberKind::Float) && s.len() > 1 {
            match s.as_bytes().last().map(u8::to_ascii_lowercase) {
                Some(k @ (b'k' | b'm' | b'g')) => (
                    &s[..s.len() - 1],
                    1024_f64.powi(match k {
                        b'k' => 1,
                        b'm' => 2,
                        _ => 3,
                    }),
                ),
                _ => (s, 1.),
            }
        } else {
            (s, 1.)
        };
        let s = s.trim();
        let wanted = if mult > 1.
            || !matches!(
                kind,
                NumberKind::Integer
                    | NumberKind::Pages
                    | NumberKind::Rating
                    | NumberKind::CustomRating
            ) {
            s.parse::<f64>().ok().filter(|n| n.is_finite())
        } else {
            s.parse::<i64>().ok().map(|n| n as f64)
        }
        .map(|n| n * mult)
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("Non-numeric value in query: {s}"))?;
        let wanted = if kind == NumberKind::HalfRating {
            let scaled = if matches!(op, Comparison::Equal | Comparison::Different) {
                (wanted * 2.).round_ties_even()
            } else {
                wanted * 2.
            };
            if !scaled.is_finite() {
                return Err(format!("Non-numeric value in query: {s}"));
            }
            scaled
        } else {
            wanted
        };
        Ok(Self { op, wanted, kind })
    }
    pub(super) fn test(&self, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        if self.kind == NumberKind::Pages && self.wanted > 0.0 && value <= 0.0 {
            return false;
        }
        let value = match self.kind {
            NumberKind::Rating => value.floor(),
            NumberKind::CustomRating => (value / 2.).floor(),
            _ => value,
        };
        self.op.test(value.partial_cmp(&self.wanted))
    }
}

#[derive(Debug)]
pub(super) struct Date {
    op: Comparison,
    year: i32,
    month: Option<u32>,
    day: Option<u32>,
}
fn stored_date(s: &str) -> Option<NaiveDate> {
    let (utc, utc_midnight) = crate::metadata::parse_utc_preserving_midnight(s)?;
    if utc_midnight {
        Some(utc.date_naive())
    } else {
        Some(utc.with_timezone(&Local).date_naive())
    }
}
pub(super) fn defined_date(s: &str) -> bool {
    stored_date(s).is_some_and(|d| d.year() > 101)
}
pub(super) fn defined_template_date(s: &str) -> bool {
    template_date(s).is_some()
}
fn shifted_month(date: NaiveDate, delta: i64) -> Option<NaiveDate> {
    let m = Months::new(delta.unsigned_abs().try_into().ok()?);
    if delta < 0 {
        date.checked_add_months(m)
    } else {
        date.checked_sub_months(m)
    }
}
fn parse_date_query(input: &str) -> Option<(NaiveDate, u8)> {
    let now = Local::now().date_naive();
    match input {
        "today" | "_today" => return Some((now, 3)),
        "yesterday" | "_yesterday" => return Some((now.pred_opt()?, 3)),
        "thismonth" | "_thismonth" => return Some((now, 2)),
        "lastmonth" | "_lastmonth" => return Some((shifted_month(now, 1)?, 2)),
        "thisyear" | "_thisyear" => return Some((now, 1)),
        "lastyear" | "_lastyear" => return Some((shifted_month(now, 12)?, 1)),
        _ => (),
    }
    for (unit, precision) in [("daysago", 3), ("monthsago", 2), ("yearsago", 1)] {
        if let Some(n) = input.strip_suffix(unit) {
            let n = n.strip_suffix('_').unwrap_or(n).trim();
            let n = n.parse::<i64>().ok()?;
            return Some((
                match precision {
                    3 => now.checked_sub_signed(TimeDelta::try_days(n)?)?,
                    2 => shifted_month(now, n)?,
                    _ => shifted_month(now, n.checked_mul(12)?)?,
                },
                precision,
            ));
        }
    }
    let q = input.trim();
    if q.len() == 4
        && let Ok(year) = q.parse()
    {
        return Some((NaiveDate::from_ymd_opt(year, 1, 1)?, 1));
    }
    let standard = q.replace(['.', '/'], "-");
    if let Some((a, b)) = standard.split_once('-') {
        let (y, m) = if a.len() == 4 { (a, b) } else { (b, a) };
        if y.len() == 4
            && let (Ok(y), Ok(m)) = (y.parse(), m.parse())
        {
            return Some((NaiveDate::from_ymd_opt(y, m, 1)?, 2));
        }
    }
    for fmt in [
        "%Y-%m-%d",
        "%m-%d-%Y",
        "%d %B %Y",
        "%d %b %Y",
        "%B %d, %Y",
        "%b %d, %Y",
    ] {
        if let Ok(d) = NaiveDate::parse_from_str(&standard, fmt) {
            return Some((d, 3));
        }
    }
    for fmt in ["%d %B %Y", "%d %b %Y"] {
        if let Ok(date) = NaiveDate::parse_from_str(&format!("1 {q}"), fmt) {
            return Some((date, 2));
        }
    }
    DateTime::parse_from_rfc3339(q)
        .ok()
        .and_then(|_| stored_date(q))
        .or_else(|| template_date(q))
        .map(|d| (d, 3))
}
fn template_date(s: &str) -> Option<NaiveDate> {
    use chrono::TimeZone;
    let (naive, offset) = crate::composite::parse_calibre_datetime(s)?;
    let Some(offset) = offset else {
        return Some(naive.date());
    };
    let utc = offset
        .from_local_datetime(&naive)
        .single()?
        .with_timezone(&chrono::Utc);
    let utc_midnight = offset.local_minus_utc() == 0 && naive.time() == chrono::NaiveTime::MIN;
    if utc_midnight {
        Some(utc.date_naive())
    } else {
        Some(utc.with_timezone(&Local).date_naive())
    }
}
impl Date {
    pub(super) fn parse(s: &str) -> Result<Self, String> {
        let (op, input) = Comparison::split(s);
        let (date, n) =
            parse_date_query(input).ok_or_else(|| format!("Date conversion error: {input}"))?;
        Ok(Self {
            op,
            year: date.year(),
            month: (n > 1).then_some(date.month()),
            day: (n > 2).then_some(date.day()),
        })
    }
    fn matches_date(&self, date: NaiveDate) -> bool {
        let actual = (
            date.year(),
            self.month.map(|_| date.month()),
            self.day.map(|_| date.day()),
        );
        self.op
            .test(Some(actual.cmp(&(self.year, self.month, self.day))))
    }
    pub(super) fn test(&self, s: &str) -> bool {
        stored_date(s)
            .filter(|d| d.year() > 101)
            .is_some_and(|date| self.matches_date(date))
    }
    pub(super) fn test_template(&self, s: &str) -> bool {
        template_date(s).is_some_and(|date| self.matches_date(date))
    }
}

#[derive(Debug, Clone)]
enum Mode {
    Contains,
    Exact,
    Hierarchy(String),
    Component(String),
    Regex(Regex),
    Accent,
}
#[derive(Debug, Clone)]
pub(super) struct Text {
    mode: Mode,
    query: String,
    sensitive: bool,
    primary: bool,
    strip_punct: bool,
}
fn ignored_punctuation(c: char) -> bool {
    static IGNORED: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"[\p{P}\p{Z}\s]").expect("Unicode punctuation"));
    if c.is_ascii() {
        return c.is_ascii_whitespace()
            || (c.is_ascii_punctuation()
                && !matches!(c, '$' | '+' | '<' | '=' | '>' | '^' | '`' | '|' | '~'));
    }
    IGNORED.is_match(c.encode_utf8(&mut [0; 4]))
}
fn folded(value: &str, sensitive: bool, primary: bool, strip_punct: bool) -> String {
    let value = if sensitive {
        value.to_string()
    } else {
        value.to_lowercase()
    };
    if !primary {
        return value;
    }
    value
        .nfkd()
        .filter(|c| !is_combining_mark(*c) && (!strip_punct || !ignored_punctuation(*c)))
        .collect()
}
impl Text {
    pub(super) fn exact(value: &str, sensitive: bool) -> Self {
        let query = folded(value, sensitive, false, false);
        Self {
            query,
            mode: Mode::Exact,
            sensitive,
            primary: false,
            strip_punct: false,
        }
    }
    pub(super) fn new(raw: &str, sensitive: bool, primary: bool) -> Result<Self, String> {
        Self::with_hierarchy(raw, sensitive, primary, ".")
    }
    pub(super) fn with_hierarchy(
        raw: &str,
        sensitive: bool,
        primary: bool,
        hierarchy_sep: &str,
    ) -> Result<Self, String> {
        let sep = if hierarchy_sep.is_empty() {
            "."
        } else {
            hierarchy_sep
        };
        let (mode, value) = if raw.len() > 1 {
            if let Some(s) = raw.strip_prefix('\\') {
                (Mode::Contains, s)
            } else if let Some(s) = raw.strip_prefix("=..") {
                (Mode::Component(sep.to_owned()), s)
            } else if let Some(s) = raw.strip_prefix("=.") {
                (Mode::Hierarchy(sep.to_owned()), s)
            } else if let Some(s) = raw.strip_prefix('=') {
                (Mode::Exact, s)
            } else if let Some(s) = raw.strip_prefix('~') {
                let regex = RegexBuilder::new(s)
                    .case_insensitive(!sensitive)
                    .size_limit(2 << 20)
                    .build()
                    .map_err(|e| format!("Invalid regular expression: {e}"))?;
                (Mode::Regex(regex), s)
            } else if let Some(s) = raw.strip_prefix('^') {
                (Mode::Accent, s)
            } else {
                (Mode::Contains, raw)
            }
        } else {
            (Mode::Contains, raw)
        };
        let mut primary = (primary && !sensitive && matches!(mode, Mode::Contains))
            || matches!(mode, Mode::Accent);
        let sensitive = sensitive && !matches!(mode, Mode::Accent);
        let mut strip_punct = matches!(mode, Mode::Contains);
        let mut query = folded(value, sensitive, primary, strip_punct);
        if query.is_empty() && !value.is_empty() {
            if strip_punct {
                strip_punct = false;
                query = folded(value, sensitive, primary, false);
            }
            if query.is_empty() && primary {
                primary = false;
                query = folded(value, sensitive, false, false);
            }
        }
        Ok(Self {
            query,
            mode,
            sensitive,
            primary,
            strip_punct,
        })
    }
    pub(super) fn test(&self, value: &str) -> bool {
        let fold = || folded(value, self.sensitive, self.primary, self.strip_punct);
        let q = &self.query;
        match &self.mode {
            Mode::Regex(r) => r.is_match(value),
            _ if value.is_empty() => false,
            Mode::Contains | Mode::Accent => fold().contains(q),
            Mode::Exact => fold() == *q,
            Mode::Component(sep) => {
                let value = fold();
                let sep = sep.as_str();
                value == *q
                    || value.strip_prefix(q).is_some_and(|s| s.starts_with(sep))
                    || value.split(sep).any(|p| p.trim() == q)
                    || value.match_indices(sep).any(|(idx, _)| {
                        let rest = &value[idx + sep.len()..];
                        rest == *q || rest.strip_prefix(q).is_some_and(|s| s.starts_with(sep))
                    })
            }
            Mode::Hierarchy(sep) => {
                let value = fold();
                let sep = sep.as_str();
                value == *q || value.strip_prefix(q).is_some_and(|s| s.starts_with(sep))
            }
        }
    }
}
