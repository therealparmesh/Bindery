//! Parse calibre's General Program Mode expressions, keeping branch evaluation lazy.
use super::Result;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone)]
pub(super) struct Function {
    pub parameters: Vec<(String, Expr)>,
    pub body: Expr,
}
#[derive(Debug, Clone)]
pub(super) enum Expr {
    Literal(String),
    Define(String, std::sync::Arc<Function>),
    Return(Box<Expr>),
    Break,
    Continue,
    Variable(String),
    Field(String, bool),
    Assign(String, Box<Expr>),
    Call(String, Vec<Expr>),
    Block(Vec<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    For(String, Box<Expr>, Option<Box<Expr>>, Box<Expr>),
    With { book_id: Box<Expr>, body: Box<Expr> },
    Binary(String, Box<Expr>, Box<Expr>),
    Unary(String, Box<Expr>),
}
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Word,
    Literal,
    Op,
}

struct Token {
    kind: Kind,
    text: String,
}
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\$\$?#?\w+|\$|\w+)").unwrap());
const OPS: &[&str] = &[
    "==#", "!=#", "<=#", ">=#", "<#", ">#", "==", "!=", ">=", "<=", "&&", "||", "<", ">", "!", "=",
    "(", ")", ",", ";", ":", "+", "-", "*", "/", "&",
];

fn tokens(mut s: &str) -> Result<Vec<Token>> {
    let mut result = Vec::new();
    while let Some(c) = s.chars().next() {
        if c.is_whitespace() {
            s = &s[c.len_utf8()..];
            continue;
        }
        if c == '#' {
            s = s.split_once('\n').map_or("", |(_, rest)| rest);
            continue;
        }
        let (kind, text, used) = if matches!(c, '\'' | '"') {
            let mut decoded = String::new();
            let mut chars = s[1..].char_indices();
            let mut end = None;
            while let Some((i, ch)) = chars.next() {
                if ch == '\\' {
                    if let Some((_, esc)) = chars.next() {
                        match esc {
                            'n' => decoded.push('\n'),
                            't' => decoded.push('\t'),
                            'r' => decoded.push('\r'),
                            '\\' => decoded.push('\\'),
                            '\'' => decoded.push('\''),
                            '"' => decoded.push('"'),
                            other => {
                                decoded.push('\\');
                                decoded.push(other);
                            }
                        }
                    } else {
                        return Err("Unterminated string in template".into());
                    }
                } else if ch == c {
                    end = Some(1 + i + ch.len_utf8());
                    break;
                } else {
                    decoded.push(ch);
                }
            }
            let used = end.ok_or("Unterminated string in template")?;
            (Kind::Literal, decoded, used)
        } else if c.is_ascii_digit() || c == '.' {
            let end = s
                .find(|x: char| !x.is_ascii_digit() && x != '.')
                .unwrap_or(s.len());
            (Kind::Literal, s[..end].to_owned(), end)
        } else if let Some(op) = OPS.iter().find(|op| s.starts_with(**op)) {
            (Kind::Op, (*op).to_owned(), op.len())
        } else if let Some(m) = WORD.find(s) {
            (Kind::Word, m.as_str().to_owned(), m.end())
        } else {
            return Err(format!("Unexpected template character {c:?}").into());
        };
        result.push(Token { kind, text });
        if result.len() > 4096 {
            return Err("Template program is too long".into());
        }
        s = &s[used..];
    }
    Ok(result)
}
struct Parser {
    input: Vec<Token>,
    at: usize,
    depth: usize,
}
pub(super) fn parse(s: &str) -> Result<Expr> {
    let mut p = Parser {
        input: tokens(s)?,
        at: 0,
        depth: 0,
    };
    let program = p.block()?;
    if p.at != p.input.len() {
        return Err(format!("Unexpected token in template: {}", p.peek()).into());
    }
    Ok(program)
}
impl Parser {
    fn peek(&self) -> &str {
        self.input
            .get(self.at)
            .filter(|t| t.kind != Kind::Literal)
            .map_or("", |t| t.text.as_str())
    }
    fn eat(&mut self, token: &str) -> bool {
        if self.peek() == token {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, token: &str) -> Result<()> {
        if self.eat(token) {
            Ok(())
        } else {
            Err(format!("Expected {token} in template").into())
        }
    }
    fn block(&mut self) -> Result<Expr> {
        let mut items = Vec::new();
        while self.at < self.input.len()
            && !matches!(
                self.peek(),
                ")" | "," | "else" | "elif" | "fi" | "rof" | "then" | "fed" | "htiw"
            )
        {
            items.push(self.expr(0)?);
            if !self.eat(";") {
                break;
            }
        }
        Ok(Expr::Block(items))
    }
    fn conditional(&mut self) -> Result<Expr> {
        let condition = self.expr(0)?;
        self.expect("then")?;
        let yes = self.block()?;
        let no = if self.eat("elif") {
            self.depth += 1;
            if self.depth > 64 {
                return Err("Template is nested too deeply".into());
            }
            let branch = self.conditional()?;
            self.depth -= 1;
            branch
        } else {
            let branch = if self.eat("else") {
                self.block()?
            } else {
                Expr::Literal(String::new())
            };
            self.expect("fi")?;
            branch
        };
        Ok(Expr::If(Box::new(condition), Box::new(yes), Box::new(no)))
    }
    fn expr(&mut self, min: u8) -> Result<Expr> {
        self.depth += 1;
        if self.depth > 64 {
            return Err("Template is nested too deeply".into());
        }
        let mut left = self.primary()?;
        let mut links = 0;
        loop {
            let op = self.peek();
            let precedence = match op {
                "||" => 1,
                "&&" => 2,
                "==" | "!=" | "<" | ">" | "<=" | ">=" | "==#" | "!=#" | "<#" | ">#" | "<=#"
                | ">=#" | "in" | "inlist" | "inlist_field" => 5,
                "&" => 6,
                "+" | "-" => 7,
                "*" | "/" => 8,
                _ => break,
            };
            if precedence < min {
                break;
            }
            links += 1;
            if links > 128 {
                return Err("Too many operators in template expression".into());
            }
            let op = op.to_string();
            self.at += 1;
            let right = self.expr(precedence + 1)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        self.depth -= 1;
        Ok(left)
    }
    fn identifier(&mut self) -> Result<String> {
        let token = self
            .input
            .get(self.at)
            .filter(|t| t.kind == Kind::Word)
            .ok_or("Expected template identifier")?;
        self.at += 1;
        Ok(token.text.to_owned())
    }
    fn function(&mut self) -> Result<Expr> {
        let name = self.identifier()?;
        self.expect("(")?;
        let mut parameters = Vec::new();
        if !self.eat(")") {
            loop {
                let key = self.identifier()?;
                let default = if self.eat("=") {
                    self.expr(0)?
                } else {
                    Expr::Literal(String::new())
                };
                parameters.push((key, default));
                if !self.eat(",") {
                    break;
                }
            }
            self.expect(")")?;
        }
        self.expect(":")?;
        let body = self.block()?;
        self.expect("fed")?;
        Ok(Expr::Define(
            name,
            std::sync::Arc::new(Function { parameters, body }),
        ))
    }
    fn primary(&mut self) -> Result<Expr> {
        let token = self
            .input
            .get(self.at)
            .ok_or("Missing template expression")?;
        let name = token.text.clone();
        let kind = token.kind;
        self.at += 1;
        if kind == Kind::Literal {
            return Ok(Expr::Literal(name));
        }
        match name.as_str() {
            "(" => {
                let e = self.block()?;
                self.expect(")")?;
                Ok(e)
            }
            "!" | "+" | "-" => Ok(Expr::Unary(
                name.clone(),
                Box::new(self.expr(if name == "!" { 3 } else { 9 })?),
            )),
            "if" => self.conditional(),
            "def" => self.function(),
            "return" => Ok(Expr::Return(Box::new(self.expr(0)?))),
            "break" => Ok(Expr::Break),
            "continue" => Ok(Expr::Continue),
            "with" => {
                let book_id = self.expr(0)?;
                if !self.eat(":") {
                    let found = self
                        .input
                        .get(self.at)
                        .map_or("end of program", |t| t.text.as_str());
                    return Err(format!("with statement: expected ':', found '{found}'").into());
                }
                let body = self.block()?;
                if !self.eat("htiw") {
                    return Err("'with' statement: missing the closing 'htiw'".into());
                }
                Ok(Expr::With {
                    book_id: Box::new(book_id),
                    body: Box::new(body),
                })
            }
            "for" => {
                let var = self
                    .input
                    .get(self.at)
                    .filter(|t| t.kind == Kind::Word)
                    .ok_or("Expected loop variable")?
                    .text
                    .clone();
                self.at += 1;
                self.expect("in")?;
                let list = self.expr(0)?;
                let sep = if self.eat("separator") {
                    Some(Box::new(self.expr(0)?))
                } else {
                    None
                };
                self.expect(":")?;
                let body = self.block()?;
                self.expect("rof")?;
                Ok(Expr::For(var, Box::new(list), sep, Box::new(body)))
            }
            _ if kind != Kind::Word => Err(format!("Unexpected template operator {name}").into()),
            _ if name.starts_with('$') && name.len() > 1 => Ok(Expr::Field(
                name.trim_start_matches('$').into(),
                name.starts_with("$$"),
            )),
            _ if self.eat("=") => Ok(Expr::Assign(name, Box::new(self.expr(0)?))),
            _ if self.eat("(") => {
                let mut args = Vec::new();
                if !self.eat(")") {
                    loop {
                        args.push(self.block()?);
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.expect(")")?;
                }
                Ok(Expr::Call(name, args))
            }
            _ => Ok(Expr::Variable(name)),
        }
    }
}
