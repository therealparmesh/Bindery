//! Parse calibre's common boolean and fielded library queries once per search.
use crate::library::Book;

#[derive(Debug)]
pub enum Search {
    All,
    None,
    Term(String, String),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
}
impl Search {
    pub fn parse(query: &str) -> Self {
        if query.trim().is_empty() {
            return Self::All;
        }
        let mut tokens = Vec::new();
        let mut word = String::new();
        let mut quoted = false;
        let mut escaped = false;
        for c in query.chars() {
            if escaped {
                word.push(c);
                escaped = false;
                continue;
            }
            match c {
                '\\' => escaped = true,
                '"' => quoted = !quoted,
                '(' | ')' if !quoted => {
                    if !word.is_empty() {
                        tokens.push(std::mem::take(&mut word));
                    }
                    tokens.push(c.to_string());
                }
                c if c.is_whitespace() && !quoted => {
                    if !word.is_empty() {
                        tokens.push(std::mem::take(&mut word));
                    }
                }
                c => word.extend(c.to_lowercase()),
            }
        }
        if escaped || quoted {
            return Self::None;
        }
        if !word.is_empty() {
            tokens.push(word);
        }
        if tokens.len() > 256 {
            return Self::None;
        }
        let mut parser = Parser {
            tokens: &tokens,
            pos: 0,
        };
        match parser.or() {
            Some(result) if parser.peek().is_none() => result,
            _ => Self::None,
        }
    }
    pub(crate) fn parse_saved(query: &str, saved: &crate::saved::Searches) -> Self {
        fn expand(
            node: &mut Search,
            saved: &crate::saved::Searches,
            stack: &mut Vec<String>,
            budget: &mut usize,
        ) -> Option<()> {
            match node {
                Search::Term(field, name) if field == "search" => {
                    let name = name.strip_prefix('=').unwrap_or(name);
                    if stack.len() >= 32 || *budget == 0 || stack.iter().any(|n| n == name) {
                        return None;
                    }
                    let value = saved
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(name) || k.to_lowercase() == name)?
                        .1;
                    *budget -= 1;
                    stack.push(name.to_owned());
                    *node = Search::parse(value);
                    expand(node, saved, stack, budget)?;
                    stack.pop();
                }
                Search::And(l, r) | Search::Or(l, r) => {
                    expand(l, saved, stack, budget)?;
                    expand(r, saved, stack, budget)?;
                }
                Search::Not(v) => {
                    expand(v, saved, stack, budget)?;
                }
                _ => (),
            }
            Some(())
        }
        let mut query = Self::parse(query);
        if expand(&mut query, saved, &mut Vec::new(), &mut 256).is_none() {
            return Self::None;
        }
        query
    }
    pub fn matches(&self, b: &Book) -> bool {
        match self {
            Self::All => true,
            Self::None => false,
            Self::Not(v) => !v.matches(b),
            Self::And(a, c) => a.matches(b) && c.matches(b),
            Self::Or(a, c) => a.matches(b) || c.matches(b),
            Self::Term(field, needle) => {
                let check = |value: &str| {
                    let value = value.to_lowercase();
                    if let Some(exact) = needle.strip_prefix('=') {
                        value == exact
                    } else {
                        value.contains(needle)
                    }
                };
                let any = |list: &[String]| match needle.as_str() {
                    "true" => !list.is_empty(),
                    "false" => list.is_empty(),
                    _ => list.iter().any(|v| check(v)),
                };
                match field.as_str() {
                    "title" => check(&b.title),
                    "author" | "authors" => any(&b.authors),
                    "tag" | "tags" => any(&b.tags),
                    "series" => match needle.as_str() {
                        "false" => b.series.is_none(),
                        "true" => b.series.is_some(),
                        _ => b.series.as_deref().is_some_and(check),
                    },
                    "formats" | "format" => match needle.as_str() {
                        "false" => b.formats.is_empty(),
                        "true" => !b.formats.is_empty(),
                        _ => b.formats.iter().any(|f| check(&f.name)),
                    },
                    "id" => needle.trim_start_matches('=').parse::<i64>().ok() == Some(b.id),
                    "all" | "" => check(&b.search),
                    "rating" => {
                        let rating = b
                            .extra
                            .get("rating")
                            .and_then(|v| v.first())
                            .and_then(|s| s.parse::<f64>().ok())
                            .unwrap_or(0.);
                        match needle.as_str() {
                            "true" => rating > 0.,
                            "false" => rating == 0.,
                            v => numeric(rating, v),
                        }
                    }
                    name => {
                        let name = match name {
                            "language" => "languages",
                            "identifier" => "identifiers",
                            "comment" => "comments",
                            "timestamp" => "date",
                            n => n,
                        };
                        if let Some(values) = b.extra.get(name) {
                            any(values)
                        } else {
                            needle == "false"
                                && matches!(
                                    name,
                                    "publisher"
                                        | "comments"
                                        | "languages"
                                        | "identifiers"
                                        | "isbn"
                                        | "cover"
                                )
                        }
                    }
                }
            }
        }
    }
}
fn numeric(value: f64, query: &str) -> bool {
    for op in [">=", "<=", ">", "<", "=", ""] {
        if let Some(raw) = query.strip_prefix(op) {
            let Ok(goal) = raw.parse::<f64>() else {
                return false;
            };
            return match op {
                ">=" => value >= goal,
                "<=" => value <= goal,
                ">" => value > goal,
                "<" => value < goal,
                _ => value == goal,
            };
        }
    }
    false
}
struct Parser<'a> {
    tokens: &'a [String],
    pos: usize,
}
impl Parser<'_> {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(String::as_str)
    }
    fn or(&mut self) -> Option<Search> {
        let mut left = self.and()?;
        while self.peek() == Some("or") {
            self.pos += 1;
            let right = self.and()?;
            left = Search::Or(Box::new(left), Box::new(right));
        }
        Some(left)
    }
    fn and(&mut self) -> Option<Search> {
        let mut left = self.term()?;
        while !matches!(self.peek(), None | Some("or" | ")")) {
            if self.peek() == Some("and") {
                self.pos += 1;
            }
            let right = self.term()?;
            left = Search::And(Box::new(left), Box::new(right));
        }
        Some(left)
    }
    fn term(&mut self) -> Option<Search> {
        let token = self.tokens.get(self.pos)?;
        if matches!(&token[..], ")" | "or" | "and") {
            return None;
        }
        self.pos += 1;
        match token.as_str() {
            "not" => Some(Search::Not(Box::new(self.term()?))),
            "(" => {
                let inner = self.or()?;
                if self.peek() != Some(")") {
                    return None;
                }
                self.pos += 1;
                Some(inner)
            }
            term => {
                let (field, needle) = term.split_once(':').unwrap_or(("", term));
                if needle.is_empty() {
                    return None;
                }
                Some(Search::Term(field.into(), needle.into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Search;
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
}
