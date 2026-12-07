// Default article and quotation rules from calibre 9.20.
use regex::Regex;
use std::sync::LazyLock;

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

fn compile_article(pattern: &str) -> Regex {
    Regex::new(&format!("(?i)^(?:{pattern})")).expect("stock title articles")
}

fn article_regex(language: &str) -> Option<&'static Regex> {
    static EPO: LazyLock<Regex> = LazyLock::new(|| compile_article(r#"La\s+|L'|L´"#));
    static SPA: LazyLock<Regex> = LazyLock::new(|| {
        compile_article(r#"El\s+|La\s+|Lo\s+|Los\s+|Las\s+|Un\s+|Una\s+|Unos\s+|Unas\s+"#)
    });
    static FRA: LazyLock<Regex> = LazyLock::new(|| {
        compile_article(r#"Le\s+|La\s+|L'|L´|L’|Les\s+|Un\s+|Une\s+|Des\s+|De\s+(La\s+)?|D'|D´|D’"#)
    });
    static ITA: LazyLock<Regex> = LazyLock::new(|| {
        compile_article(
            r#"Lo\s+|Il\s+|L'|L´|La\s+|Gli\s+|I\s+|Le\s+|Uno\s+|Un\s+|Una\s+|Un'|Un´|Dei\s+|Degli\s+|Delle\s+|Del\s+|Della\s+|Dello\s+|Dell'|Dell´"#,
        )
    });
    static POR: LazyLock<Regex> =
        LazyLock::new(|| compile_article(r#"A\s+|O\s+|Os\s+|As\s+|Um\s+|Uns\s+|Uma\s+|Umas\s+"#));
    static RON: LazyLock<Regex> = LazyLock::new(|| compile_article(r#"Un\s+|O\s+|Nişte\s+"#));
    static DEU: LazyLock<Regex> = LazyLock::new(|| {
        compile_article(
            r#"Der\s+|Die\s+|Das\s+|Den\s+|Ein\s+|Eine\s+|Einen\s+|Dem\s+|Des\s+|Einem\s+|Eines\s+"#,
        )
    });
    static NLD: LazyLock<Regex> = LazyLock::new(|| {
        compile_article(
            r#"De\s+|Het\s+|Een\s+|'n\s+|'s\s+|Ene\s+|Ener\s+|Enes\s+|Den\s+|Der\s+|Des\s+|'t\s+"#,
        )
    });
    static SWE: LazyLock<Regex> =
        LazyLock::new(|| compile_article(r#"En\s+|Ett\s+|Det\s+|Den\s+|De\s+"#));
    static TUR: LazyLock<Regex> = LazyLock::new(|| compile_article(r#"Bir\s+"#));
    static AFR: LazyLock<Regex> = LazyLock::new(|| compile_article(r#"'n\s+|Die\s+"#));
    static ELL: LazyLock<Regex> = LazyLock::new(|| {
        compile_article(r#"O\s+|I\s+|To\s+|Ta\s+|Tus\s+|Tis\s+|'Enas\s+|'Mia\s+|'Ena\s+|'Enan\s+"#)
    });
    static HUN: LazyLock<Regex> = LazyLock::new(|| compile_article(r#"A\s+|Az\s+|Egy\s+"#));
    static DEFAULT: LazyLock<Regex> = LazyLock::new(|| compile_article(r#"A\s+|The\s+|An\s+"#));

    Some(match language {
        "epo" => &EPO,
        "spa" => &SPA,
        "fra" => &FRA,
        "pol" => return None,
        "ita" => &ITA,
        "por" => &POR,
        "ron" => &RON,
        "deu" => &DEU,
        "nld" => &NLD,
        "swe" => &SWE,
        "tur" => &TUR,
        "afr" => &AFR,
        "ell" => &ELL,
        "hun" => &HUN,
        _ => &DEFAULT,
    })
}

pub(super) fn title(s: &str, language: &str) -> String {
    let s = unquote(s.trim());
    let Some(pattern) = article_regex(language) else {
        return s.trim().into();
    };
    if let Some(m) = pattern.find(s) {
        unquote(&format!("{}, {}", &s[m.end()..], m.as_str()))
            .trim()
            .to_owned()
    } else {
        s.trim().into()
    }
}
