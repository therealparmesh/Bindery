// Default article and quotation rules from calibre 9.20.
use regex::Regex;
fn unquote(s: &str) -> &str {
    let Some(c) = s.chars().next() else { return s };
    let endings = match c {
        '"' => "\"",
        '\'' => "'",
        '“' => "”“",
        '”' => "””",
        '„' => "”“",
        '‚' => "’‘",
        '’' => "’‘",
        '‘' => "’‘",
        '‹' => "›",
        '›' => "‹",
        '《' => "》",
        '〈' => "〉",
        '»' => "«»",
        '«' => "«»",
        '「' => "」",
        '『' => "』",
        _ => return s,
    };
    let rest = &s[c.len_utf8()..];
    if let Some(last) = rest.chars().last()
        && endings.contains(last)
    {
        &rest[..rest.len() - last.len_utf8()]
    } else {
        rest
    }
}
pub(super) fn title(s: &str, language: &str) -> String {
    let s = unquote(s.trim());
    let patterns = match language {
        "epo" => r#"La\s+|L'|L´"#,
        "spa" => r#"El\s+|La\s+|Lo\s+|Los\s+|Las\s+|Un\s+|Una\s+|Unos\s+|Unas\s+"#,
        "fra" => r#"Le\s+|La\s+|L'|L´|L’|Les\s+|Un\s+|Une\s+|Des\s+|De\s+(La\s+)?|D'|D´|D’"#,
        "pol" => r#""#,
        "ita" => {
            r#"Lo\s+|Il\s+|L'|L´|La\s+|Gli\s+|I\s+|Le\s+|Uno\s+|Un\s+|Una\s+|Un'|Un´|Dei\s+|Degli\s+|Delle\s+|Del\s+|Della\s+|Dello\s+|Dell'|Dell´"#
        }
        "por" => r#"A\s+|O\s+|Os\s+|As\s+|Um\s+|Uns\s+|Uma\s+|Umas\s+"#,
        "ron" => r#"Un\s+|O\s+|Nişte\s+"#,
        "deu" => {
            r#"Der\s+|Die\s+|Das\s+|Den\s+|Ein\s+|Eine\s+|Einen\s+|Dem\s+|Des\s+|Einem\s+|Eines\s+"#
        }
        "nld" => {
            r#"De\s+|Het\s+|Een\s+|'n\s+|'s\s+|Ene\s+|Ener\s+|Enes\s+|Den\s+|Der\s+|Des\s+|'t\s+"#
        }
        "swe" => r#"En\s+|Ett\s+|Det\s+|Den\s+|De\s+"#,
        "tur" => r#"Bir\s+"#,
        "afr" => r#"'n\s+|Die\s+"#,
        "ell" => r#"O\s+|I\s+|To\s+|Ta\s+|Tus\s+|Tis\s+|'Enas\s+|'Mia\s+|'Ena\s+|'Enan\s+"#,
        "hun" => r#"A\s+|Az\s+|Egy\s+"#,
        _ => r#"A\s+|The\s+|An\s+"#,
    };
    if patterns.is_empty() {
        return s.trim().into();
    }
    let pattern = Regex::new(&format!("(?i)^(?:{patterns})")).expect("stock title articles");
    if let Some(m) = pattern.find(s) {
        unquote(&format!("{}, {}", &s[m.end()..], m.as_str()))
            .trim()
            .to_owned()
    } else {
        s.trim().into()
    }
}
