//! Shared collection membership and sorting from calibre.devices.usbms.books.
use serde_json::{Value, json};
use std::{cmp::Ordering, collections::BTreeMap, io};

pub(crate) struct Rules {
    collator: icu_collator::CollatorBorrowed<'static>,
    pub fields: Vec<String>,
    tweaks: Value,
    pub auto: bool,
}

fn value<'a>(m: &'a Value, key: &str) -> &'a Value {
    if let Some(v) = m.get(key) {
        return v;
    }
    if let Some(base) = key.strip_suffix("_index") {
        return &m["user_metadata"][base]["#extra#"];
    }
    &m["user_metadata"][key]["#value#"]
}
fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(", "),
        _ => v.to_string(),
    }
}
pub(crate) fn composite_delimiter(custom: &Value) -> Option<&str> {
    if custom["datatype"] != "composite" {
        return None;
    }
    custom["is_multiple2"]["ui_to_list"]
        .as_str()
        .or_else(|| custom["is_multiple"]["ui_to_list"].as_str())
        .or_else(|| custom["is_multiple"].as_str())
        .filter(|s| !s.is_empty())
}
fn names(v: &Value, custom: &Value) -> Vec<String> {
    if let Some(a) = v.as_array() {
        a.iter().map(text).filter(|s| !s.is_empty()).collect()
    } else {
        let s = text(v);
        if s.is_empty() {
            vec![]
        } else if let Some(delim) = composite_delimiter(custom) {
            s.split(delim)
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect()
        } else {
            vec![s]
        }
    }
}
fn render(template: &str, category: &str, value: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some((prefix, after)) = rest.split_once('{') {
        out.push_str(prefix);
        let Some((field, tail)) = after.split_once('}') else {
            out.push('{');
            rest = after;
            break;
        };
        let (field, affixes) = field.split_once(':').unwrap_or((field, ""));
        let val = match field {
            "category" => category,
            "value" => value,
            _ => "",
        };
        if !val.is_empty() {
            let mut args = affixes.split('|').skip(1);
            out.push_str(args.next().unwrap_or_default());
            out.push_str(val);
            out.push_str(args.next().unwrap_or_default());
        }
        rest = tail;
    }
    out.push_str(rest);
    out.trim().to_owned()
}

pub(crate) type Rank = (Value, String);
impl Rules {
    pub(crate) fn new(fields: &str, mode: &Value) -> io::Result<Self> {
        let tweaks = Value::Object(bindery_catalogue::preferences::read_tweaks());
        let locale: icu_locale_core::Locale = tweaks["locale_for_sorting"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| mode["language"].as_str())
            .unwrap_or("en")
            .replace('_', "-")
            .parse()
            .unwrap_or(icu_locale_core::Locale::UNKNOWN);
        let mut prefs: icu_collator::CollatorPreferences = locale.into();
        if mode["numeric_collation"] == true {
            prefs.numeric_ordering =
                Some(icu_collator::preferences::CollationNumericOrdering::True);
        }
        let mut opts = icu_collator::options::CollatorOptions::default();
        opts.strength = Some(icu_collator::options::Strength::Secondary);
        let collator = icu_collator::Collator::try_new(prefs, opts).map_err(io::Error::other)?;
        Ok(Self {
            fields: fields
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            auto: mode["manage_device_metadata"] == "on_connect",
            tweaks,
            collator,
        })
    }

    fn sort_field(&self, field: &str) -> Option<&str> {
        for rule in self.tweaks["sony_collection_sorting_rules"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if rule[0]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == field || v == "*"))
                || rule[0].as_str().is_some_and(|s| s == "*" || s == field)
            {
                return rule[1].as_str();
            }
        }
        None
    }
    pub(crate) fn groups(
        &self,
        m: &Value,
        existing: &[String],
        derive: bool,
    ) -> BTreeMap<String, Rank> {
        let title = m["_pb_title_sort"]
            .as_str()
            .or_else(|| m["title_sort"].as_str())
            .or_else(|| m["title"].as_str())
            .unwrap_or("zzzz");
        let authors = m["_pb_author_sort"]
            .as_str()
            .or_else(|| m["author_sort"].as_str())
            .unwrap_or("");
        let mut out = BTreeMap::new();
        for name in existing {
            let key = if m["series"] == name.as_str() {
                m["series_index"].clone()
            } else {
                json!(title)
            };
            out.insert(name.clone(), (key, title.into()));
        }
        for raw in &self.fields {
            if let Some((prefix, name)) = raw.split_once(':') {
                let name = name.trim();
                if !name.is_empty() {
                    let rank = match prefix {
                        "aba" => Some((json!(authors), title.into())),
                        "abt" => Some((json!(title), authors.into())),
                        "abs" => Some((
                            value(m, self.sort_field(name).unwrap_or(name)).clone(),
                            title.into(),
                        )),
                        _ => None,
                    };
                    if let Some(rank) = rank {
                        out.insert(name.into(), rank);
                        continue;
                    }
                }
            }
            if !derive {
                continue;
            }
            let key = raw.to_lowercase();
            let custom = &m["user_metadata"][&key];
            for val in names(value(m, &key), custom) {
                if (key == "tags" || custom["datatype"] == "text")
                    && val.starts_with('[')
                    && val.ends_with(']')
                    && val.len() > 1
                {
                    continue;
                }
                let label = self.tweaks["sony_collection_renaming_rules"][&key]
                    .as_str()
                    .or_else(|| custom["name"].as_str())
                    .unwrap_or_default();
                let name = if self.auto {
                    render(
                        self.tweaks["sony_collection_name_template"]
                            .as_str()
                            .unwrap_or("{value}{category:| (|)}"),
                        label,
                        &val,
                    )
                } else {
                    val.clone()
                };
                let series_index_key = if key == "series" || custom["datatype"] == "series" {
                    Some(format!("{key}_index"))
                } else if self.fields.iter().any(|s| s.eq_ignore_ascii_case("series"))
                    && m["series"] == val.as_str()
                {
                    Some("series_index".to_owned())
                } else {
                    None
                };
                if self.auto
                    && let Some(sort) = self.sort_field(&key)
                {
                    out.insert(name, (value(m, sort).clone(), title.into()));
                } else if let Some(index_key) = series_index_key {
                    out.insert(name, (value(m, &index_key).clone(), title.into()));
                } else {
                    out.entry(name)
                        .or_insert_with(|| (json!(title), title.into()));
                }
            }
        }
        out
    }
}

fn value_rank(v: &Value) -> u8 {
    match v {
        Value::Bool(_) => 0,
        Value::Number(_) => 1,
        Value::String(_) => 2,
        Value::Array(_) => 3,
        Value::Object(_) => 4,
        Value::Null => 5,
    }
}

impl Rules {
    pub(crate) fn compare(&self, a: &Rank, b: &Rank) -> Ordering {
        let order = value_rank(&a.0)
            .cmp(&value_rank(&b.0))
            .then_with(|| match (&a.0, &b.0) {
                (Value::Null, Value::Null) => Ordering::Equal,
                (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
                (Value::Number(x), Value::Number(y)) => x
                    .as_f64()
                    .unwrap_or(f64::NAN)
                    .total_cmp(&y.as_f64().unwrap_or(f64::NAN)),
                (Value::String(x), Value::String(y)) => self.collator.compare(x, y),
                _ => Ordering::Equal,
            });
        order.then_with(|| a.1.cmp(&b.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_tag_preserves_series_index_instead_of_clobbering_with_null() {
        let rules = Rules::new("Series, tags", &json!({})).unwrap();
        let book1 = json!({
            "title": "Dune Messiah",
            "series": "Dune",
            "series_index": 2.0,
            "tags": ["Dune", "Sci-Fi"]
        });
        let book2 = json!({
            "title": "Dune",
            "series": "Dune",
            "series_index": 1.0,
            "tags": ["Dune", "Sci-Fi"]
        });
        let g1 = rules.groups(&book1, &[], true);
        let g2 = rules.groups(&book2, &[], true);
        assert_eq!(g1["Dune"].0, json!(2.0));
        assert_eq!(g2["Dune"].0, json!(1.0));
        assert_eq!(rules.compare(&g2["Dune"], &g1["Dune"]), Ordering::Less);
        assert_eq!(g1["Sci-Fi"].0, json!("Dune Messiah"));
    }
}
