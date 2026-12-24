//! Author sort rules shared by metadata edits and historical calibre database triggers.
use crate::preferences::read_tweaks;
use serde_json::Value;
use std::collections::HashSet;

pub(crate) struct AuthorOrder {
    method: String,
    copy_words: HashSet<String>,
    prefixes: HashSet<String>,
    suffixes: HashSet<String>,
    surname_prefixes: HashSet<String>,
}

impl AuthorOrder {
    pub(crate) fn load() -> Self {
        let tweaks = read_tweaks();
        let choices = |key: &str, defaults: &[&str]| -> HashSet<String> {
            match tweaks.get(key).and_then(Value::as_array) {
                Some(values) => values
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(str::to_lowercase)
                    .collect(),
                None => defaults.iter().map(|s| s.to_string()).collect(),
            }
        };
        Self {
            method: tweaks
                .get("author_sort_copy_method")
                .and_then(Value::as_str)
                .unwrap_or("comma")
                .to_owned(),
            copy_words: choices(
                "author_name_copywords",
                &[
                    "agency",
                    "corporation",
                    "company",
                    "co.",
                    "council",
                    "committee",
                    "inc.",
                    "institute",
                    "national",
                    "society",
                    "club",
                    "team",
                    "software",
                    "games",
                    "entertainment",
                    "media",
                    "studios",
                ],
            ),
            prefixes: choices("author_name_prefixes", &["mr", "mrs", "ms", "dr", "prof"]),
            suffixes: choices(
                "author_name_suffixes",
                &[
                    "jr", "sr", "inc", "ph.d", "phd", "md", "m.d", "i", "ii", "iii", "iv",
                    "junior", "senior",
                ],
            ),
            surname_prefixes: if tweaks.get("author_use_surname_prefixes")
                == Some(&Value::Bool(true))
            {
                choices(
                    "author_surname_prefixes",
                    &["da", "de", "di", "la", "le", "van", "von"],
                )
            } else {
                HashSet::new()
            },
        }
    }

    pub(crate) fn sort(&self, name: &str) -> String {
        if self.method == "copy" {
            return name.to_owned();
        }
        let mut brackets = [0usize; 3];
        let mut stripped = String::with_capacity(name.len());
        for ch in name.chars() {
            match ch {
                '(' => brackets[0] += 1,
                '[' => brackets[1] += 1,
                '{' => brackets[2] += 1,
                ')' => brackets[0] = brackets[0].saturating_sub(1),
                ']' => brackets[1] = brackets[1].saturating_sub(1),
                '}' => brackets[2] = brackets[2].saturating_sub(1),
                _ if brackets == [0; 3] => stripped.push(ch),
                _ => {}
            }
        }
        let listed = |word: &str, choices: &HashSet<String>| {
            choices.contains(word)
                || word
                    .strip_suffix('.')
                    .is_some_and(|base| choices.contains(base))
        };
        let normalized = if self.method == "comma" && stripped.contains(',') {
            let suffix_comma = stripped.split_once(',').and_then(|(left, right)| {
                if left.contains(',') || left.split_whitespace().count() < 2 {
                    return None;
                }
                let tail: Vec<_> = right.split_whitespace().collect();
                (!tail.is_empty()
                    && tail
                        .iter()
                        .all(|w| listed(&w.to_lowercase(), &self.suffixes)))
                .then(|| format!("{} {}", left.trim(), tail.join(" ")))
            });
            match suffix_comma {
                Some(clean) => clean,
                None => return name.to_owned(),
            }
        } else {
            stripped
        };
        let words: Vec<_> = normalized.split_whitespace().collect();
        if words.len() < 2 {
            return name.to_owned();
        }

        let lower: Vec<_> = words.iter().map(|s| s.to_lowercase()).collect();
        if lower.iter().any(|s| self.copy_words.contains(s))
            || (words.len() == 2 && self.surname_prefixes.contains(&lower[0]))
        {
            return name.to_owned();
        }
        let Some(first) = lower.iter().position(|s| !listed(s, &self.prefixes)) else {
            return name.to_owned();
        };
        let Some(last) = (first..words.len()).rfind(|&i| !listed(&lower[i], &self.suffixes)) else {
            return name.to_owned();
        };
        let surname_start = if last > first && self.surname_prefixes.contains(&lower[last - 1]) {
            last - 1
        } else {
            last
        };
        let mut pieces = vec![words[surname_start..=last].join(" ")];
        if surname_start > first {
            if self.method != "nocomma" {
                pieces[0].push(',');
            }
            pieces.extend(words[first..surname_start].iter().map(|s| (*s).to_owned()));
        }
        pieces.extend(words[last + 1..].iter().map(|s| (*s).to_owned()));
        pieces.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comma_before_suffix_still_sorts_by_surname() {
        let rules = AuthorOrder {
            method: "comma".into(),
            copy_words: HashSet::new(),
            prefixes: HashSet::from(["dr".into()]),
            suffixes: HashSet::from(["jr".into(), "sr".into(), "iii".into()]),
            surname_prefixes: HashSet::new(),
        };
        assert_eq!(
            rules.sort("Robert L. Woodson, Sr."),
            "Woodson, Robert L. Sr."
        );
        assert_eq!(
            rules.sort("Martin Luther King, Jr."),
            "King, Martin Luther Jr."
        );
        assert_eq!(rules.sort("Zeta, Ada"), "Zeta, Ada");
        assert_eq!(
            rules.sort("Woodson, Robert L., Sr."),
            "Woodson, Robert L., Sr."
        );
        assert_eq!(rules.sort("Smith, Jr."), "Smith, Jr.");
    }
}
