use chrono::{
    DateTime, Datelike, Local, Months, NaiveDate, NaiveDateTime, TimeDelta, Timelike, Utc,
};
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
        let (s, mult) = if matches!(kind, NumberKind::Integer | NumberKind::Float) {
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
        let wanted = if mult > 1.
            || !matches!(
                kind,
                NumberKind::Integer | NumberKind::Rating | NumberKind::CustomRating
            ) {
            s.parse::<f64>().ok().filter(|n| n.is_finite())
        } else {
            s.parse::<i64>().ok().map(|n| n as f64)
        }
        .map(|n| n * mult)
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("Non-numeric value in query: {s}"))?;
        let wanted = if kind == NumberKind::HalfRating {
            let scaled = (wanted * 2.).round_ties_even();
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
    let iso = crate::metadata::normalize_iso_string(s);
    if let Ok(dt) = DateTime::parse_from_rfc3339(&iso) {
        let utc = dt.with_timezone(&Utc);
        if dt.offset().local_minus_utc() == 0
            && utc.hour() == 0
            && utc.minute() == 0
            && utc.second() == 0
        {
            return Some(utc.date_naive());
        }
        return Some(dt.with_timezone(&Local).date_naive());
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M:%S%.f") {
        if dt.hour() == 0 && dt.minute() == 0 && dt.second() == 0 {
            return Some(dt.date());
        }
        return Some(dt.and_utc().with_timezone(&Local).date_naive());
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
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
    let q = input.trim_start_matches('_');
    match q {
        "today" => return Some((now, 3)),
        "yesterday" => return Some((now.pred_opt()?, 3)),
        "thismonth" => return Some((now, 2)),
        "lastmonth" => return Some((shifted_month(now, 1)?, 2)),
        "thisyear" => return Some((now, 1)),
        "lastyear" => return Some((shifted_month(now, 12)?, 1)),
        _ => (),
    }
    for (unit, precision) in [("daysago", 3), ("monthsago", 2), ("yearsago", 1)] {
        if let Some(n) = q.strip_suffix(unit) {
            let n = n.trim_end_matches('_').parse::<i64>().ok()?;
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
    DateTime::parse_from_rfc3339(input)
        .ok()
        .and_then(|_| stored_date(input))
        .map(|d| (d, 3))
}
fn template_date(s: &str) -> Option<NaiveDate> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(d) = stored_date(trimmed) {
        return (d.year() > 101).then_some(d);
    }
    for fmt in [
        "%d %b %Y",
        "%d %B %Y",
        "%b %d, %Y",
        "%B %d, %Y",
        "%Y/%m/%d",
        "%m/%d/%Y",
    ] {
        if let Ok(d) = NaiveDate::parse_from_str(trimmed, fmt) {
            return (d.year() > 101).then_some(d);
        }
    }
    for fmt in ["%d %b %Y %H:%M:%S", "%d %b %Y %H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            let d = dt.date();
            return (d.year() > 101).then_some(d);
        }
    }
    let with_day = format!("1 {trimmed}");
    for fmt in ["%d %b %Y", "%d %B %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(&with_day, fmt) {
            return (d.year() > 101).then_some(d);
        }
    }
    if let Some((y, m)) = trimmed.split_once('-')
        && y.len() == 4
        && let (Ok(y), Ok(m)) = (y.parse::<i32>(), m.parse::<u32>())
        && y > 101
        && let Some(d) = NaiveDate::from_ymd_opt(y, m, 1)
    {
        return Some(d);
    }
    if trimmed.len() == 4
        && let Ok(y) = trimmed.parse::<i32>()
        && y > 101
        && let Some(d) = NaiveDate::from_ymd_opt(y, 1, 1)
    {
        return Some(d);
    }
    None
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
    Hierarchy,
    Component,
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
        let (mode, value) = if raw.len() > 1 {
            if let Some(s) = raw.strip_prefix('\\') {
                (Mode::Contains, s)
            } else if let Some(s) = raw.strip_prefix("=..") {
                (Mode::Component, s)
            } else if let Some(s) = raw.strip_prefix("=.") {
                (Mode::Hierarchy, s)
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
        if let Mode::Regex(r) = &self.mode {
            return r.is_match(value);
        }
        if value.is_empty() {
            return false;
        }
        let value = folded(value, self.sensitive, self.primary, self.strip_punct);
        let q = &self.query;
        match self.mode {
            Mode::Contains | Mode::Accent => value.contains(q),
            Mode::Exact => value == *q,
            Mode::Component => value == format!(".{q}") || value.split('.').any(|p| p.trim() == q),
            Mode::Hierarchy => {
                value == *q || value.strip_prefix(q).is_some_and(|s| s.starts_with('.'))
            }
            Mode::Regex(_) => false,
        }
    }
}
