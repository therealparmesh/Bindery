//! Referenced fonts, images and imported sheets, including nested media rules.
use cssparser::{Parser, Token};

pub(super) fn references(css: &str) -> Vec<String> {
    fn scan(parser: &mut Parser<'_>, found: &mut Vec<String>, depth: usize) {
        let mut import = false;
        while let Ok(token) = parser.next().cloned() {
            match token {
                Token::AtKeyword(name) => {
                    import = name.eq_ignore_ascii_case("import");
                    continue;
                }
                Token::QuotedString(value) if import => found.push(value.to_string()),
                Token::UnquotedUrl(value) => found.push(value.to_string()),
                Token::Function(name) if name.eq_ignore_ascii_case("url") => {
                    if let Ok(value) = parser.parse_nested_block(|p| {
                        let val = p.expect_string_cloned()?;
                        Ok::<_, cssparser::ParseError<()>>(val)
                    }) {
                        found.push(value.to_string());
                    }
                }
                Token::Function(_)
                | Token::SquareBracketBlock
                | Token::ParenthesisBlock
                | Token::CurlyBracketBlock
                    if depth < 64 =>
                {
                    let _ = parser.parse_nested_block(|p| {
                        scan(p, found, depth + 1);
                        Ok::<_, cssparser::ParseError<()>>(())
                    });
                }
                _ => {}
            }
            import = false;
        }
    }
    let mut urls = Vec::new();
    scan(&mut Parser::new(css), &mut urls, 0);
    urls
}
