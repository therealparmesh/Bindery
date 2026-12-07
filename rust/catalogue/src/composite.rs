//! Resolve calculated columns from one library snapshot, including references to other columns.
use crate::{Result, custom::Column, template::Context};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap};

struct Evaluator<'a> {
    data: &'a Value,
    columns: &'a [Column],
    stored: &'a crate::template::Stored,
    rendered: RefCell<BTreeMap<String, String>>,
}

impl Evaluator<'_> {
    fn field(&self, key: &str, depth: usize) -> Result<String> {
        let key = key.to_lowercase();
        let key = match key.as_str() {
            "author" => "authors",
            "tag" => "tags",
            "date" => "timestamp",
            "format" => "formats",
            "language" => "languages",
            k => k,
        };
        let column = self.columns.iter().find(|c| c.key == key);
        if let Some(c) = column.filter(|c| c.kind == "composite") {
            if let Some(s) = self.rendered.borrow().get(key) {
                return Ok(s.clone());
            }
            if depth >= 64 {
                return Err("Calculated column nesting is too deep".into());
            }
            self.rendered.borrow_mut().insert(
                key.into(),
                format!("RECURSIVE_COMPOSITE FIELD (Metadata) {key}"),
            );
            let lookup = |field: &str| self.field(field, depth + 1);
            let value = Context {
                metadata: self.data,
                stored: Some(self.stored),
                field: &lookup,
            }
            .render(c.display["composite_template"].as_str().unwrap_or_default())
            .unwrap_or_else(|e| format!("TEMPLATE ERROR {e}"))
            .trim()
            .to_owned();
            self.rendered.borrow_mut().insert(key.into(), value.clone());
            return Ok(value);
        }
        if key == "series_index"
            && self.data["series"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
        {
            return Ok(String::new());
        }
        let v = &self.data[key];
        if v.is_null() {
            if let Some(v) = self.data["identifiers"][key].as_str() {
                return Ok(v.to_owned());
            }
            if column.is_some()
                || self.data.get(key).is_some()
                || matches!(key, "" | "isbn" | "doi" | "lccn" | "issn" | "pages")
            {
                return Ok(String::new());
            }
            return Err(format!("Value: unknown field {key}").into());
        }
        Ok(match v {
            Value::String(s)
                if key == "pubdate"
                    || key == "timestamp"
                    || key == "last_modified"
                    || column.is_some_and(|c| c.kind == "datetime") =>
            {
                let date = s
                    .get(..10)
                    .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
                date.filter(|d| chrono::Datelike::year(d) > 101)
                    .map(|d| {
                        let pattern = column
                            .and_then(|c| c.display["date_format"].as_str())
                            .unwrap_or("dd MMM yyyy");
                        format_date(d, pattern)
                    })
                    .unwrap_or_default()
            }
            Value::String(s) => s.clone(),
            Value::Bool(b) => if *b { "Yes" } else { "No" }.into(),
            Value::Array(list) => {
                let mut strings: Vec<_> = list
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                if key == "authors" {
                    strings.iter_mut().for_each(|s| *s = s.replace('&', "&&"));
                    strings.join(" & ")
                } else {
                    if column.is_none() {
                        strings.sort_by_cached_key(|s| deunicode::deunicode(s).to_lowercase());
                    } else if column.is_some_and(|c| c.display["is_names"] == true) {
                        strings.iter_mut().for_each(|s| *s = s.replace('&', "&&"));
                    }
                    strings.join(column.map_or(", ", Column::separator))
                }
            }
            Value::Number(n) if key == "rating" => {
                let r = n.as_f64().unwrap_or(0.);
                if r > 0. { r.to_string() } else { String::new() }
            }
            Value::Number(n) if column.is_some_and(|c| c.kind == "rating") => {
                let r = n.as_f64().unwrap_or(0.);
                if r > 0. {
                    (r / 2.).to_string()
                } else {
                    String::new()
                }
            }
            Value::Number(n) => {
                let number = n.as_f64().unwrap_or_default().to_string();
                if let Some(fmt) = column
                    .and_then(|c| c.display["number_format"].as_str())
                    .and_then(|f| f.strip_prefix("{:"))
                    .and_then(|f| f.strip_suffix('}'))
                {
                    crate::export::display(fmt, &number).unwrap_or(number)
                } else {
                    number
                }
            }
            Value::Object(items) => items
                .iter()
                .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
                .collect::<Vec<_>>()
                .join(", "),
            Value::Null => String::new(),
        })
    }
}

/// Rendering is deferred until every stored field is available. Each composite is evaluated once.
pub(crate) fn evaluate(data: &mut Value, columns: &[Column], stored: &crate::template::Stored) {
    if !columns.iter().any(|c| c.kind == "composite") {
        return;
    }
    let stored = stored.for_composite();
    let evaluator = Evaluator {
        stored: &stored,
        data,
        columns,
        rendered: Default::default(),
    };
    for c in columns.iter().filter(|c| c.kind == "composite") {
        let _ = evaluator.field(&c.key, 0);
    }
    for (key, value) in evaluator.rendered.into_inner() {
        data[&key] = json!(value);
        if data["user_metadata"].get(&key).is_some() {
            data["user_metadata"][&key]["#value#"] = json!(value);
        }
    }
}

/// Build the renderer input from the bulk-loaded snapshot, without querying SQLite once per book.
pub(crate) fn book_fields(
    book: &mut crate::library::Book,
    columns: &[Column],
    stored: &crate::template::Stored,
) {
    if !columns.iter().any(|c| c.kind == "composite") {
        return;
    }
    let mut data = json!({
        "id": book.id,
        "title": book.title,
        "authors": book.authors,
        "tags": book.tags,
        "series": book.series,
        "series_sort": "",
        "last_modified": book.modified,
        "formats": book.formats.iter().map(|f| &f.name).collect::<Vec<_>>(),
        "languages": [],
        "has_cover": false,
        "identifiers": {}
    });
    for key in [
        "publisher",
        "comments",
        "isbn",
        "uuid",
        "author_sort",
        "title_sort",
        "rating",
        "series_index",
        "timestamp",
        "pubdate",
        "pages",
        "size",
    ] {
        data[key] = Value::Null;
    }
    for (key, values) in &book.extra {
        let first = values.first().map(String::as_str).unwrap_or("");
        match key.as_str() {
            "identifiers" => {
                for v in values {
                    if let Some((k, val)) = v.split_once(':') {
                        data["identifiers"][k] = val.into()
                    }
                }
            }
            "date" => data["timestamp"] = first.into(),
            "languages" => data[key] = json!(values),
            "size" | "rating" | "series_index" | "pages" => {
                data[key] = json!(first.parse::<f64>().ok())
            }
            "cover" => data["has_cover"] = json!(true),
            k if !k.starts_with('#') => data[key] = first.into(),
            _ => {}
        }
    }
    for c in columns {
        let items = book.extra.get(&c.key);
        let first = items.and_then(|v| v.first());
        data[&c.key] = match (c.kind.as_str(), first) {
            ("int" | "rating", Some(v)) => json!(v.parse::<i64>().ok()),
            ("float", Some(v)) => json!(v.parse::<f64>().ok()),
            ("bool", Some(v)) => json!(v != "0"),
            ("composite", _) => Value::Null,
            (_, _) if c.multiple => json!(items.cloned().unwrap_or_default()),
            _ => json!(first),
        };
        if c.kind == "series" {
            let key = format!("{}_index", c.key);
            data[&key] = json!(
                book.extra
                    .get(&key)
                    .and_then(|v| v.first())
                    .and_then(|v| v.parse::<f64>().ok())
            );
        }
    }
    evaluate(&mut data, columns, stored);
    for c in columns.iter().filter(|c| c.kind == "composite") {
        let text = data[&c.key].as_str().unwrap_or_default();
        let values = if c.multiple {
            if c.display["is_names"] == true {
                crate::split_authors(text)
            } else {
                text.split(c.cache_separator())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
                    .collect()
            }
        } else if text.is_empty() {
            vec![]
        } else {
            vec![text.to_string()]
        };
        book.extra.insert(c.key.clone(), values);
    }
}

fn format_date(d: chrono::NaiveDate, pattern: &str) -> String {
    let pattern = pattern
        .replace('%', "%%")
        .replace("yyyy", "%Y")
        .replace("MMMM", "%B")
        .replace("MMM", "%b")
        .replace("MM", "%m")
        .replace("dd", "%d");
    let mut out = String::new();
    if std::fmt::Write::write_fmt(&mut out, format_args!("{}", d.format(&pattern))).is_ok() {
        out
    } else {
        d.format("%d %b %Y").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_date_handles_qt_tokens_and_literal_percent_without_panicking() {
        let d = chrono::NaiveDate::from_ymd_opt(2024, 3, 5).unwrap();
        assert_eq!(format_date(d, "dd MMM yyyy"), "05 Mar 2024");
        assert_eq!(format_date(d, "yyyy-MM-dd"), "2024-03-05");
        assert_eq!(format_date(d, "MMMM dd, yyyy"), "March 05, 2024");
        assert_eq!(format_date(d, "yyyy %H:%M:%S %Q %"), "2024 %H:%M:%S %Q %");
        assert_eq!(format_date(d, "100% dd/MM/yyyy"), "100% 05/03/2024");
    }

    #[test]
    fn composite_evaluator_does_not_panic_on_percent_date_format() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Date Test".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let mut db = crate::connect(&root).unwrap();
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO custom_columns(label,name,datatype,is_multiple,editable,display,normalized) VALUES('readdate','Read Date','datetime',0,1,?,0)",
            [json!({"date_format": "yyyy-MM-dd %H:%M:%S %"}).to_string()],
        )
        .unwrap();
        let date_col_id = tx.last_insert_rowid();
        tx.execute(
            &format!("CREATE TABLE custom_column_{date_col_id}(id INTEGER PRIMARY KEY, book INTEGER NOT NULL, value TIMESTAMP NOT NULL, UNIQUE(book))"),
            [],
        )
        .unwrap();
        tx.execute(
            &format!("INSERT INTO custom_column_{date_col_id}(book, value) VALUES(?, ?)"),
            rusqlite::params![id, "2024-07-19 00:00:00+00:00"],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO custom_columns(label,name,datatype,is_multiple,editable,display,normalized) VALUES('datecomp','Date Comp','composite',0,1,?,0)",
            [json!({"composite_template": "{#readdate}"}).to_string()],
        )
        .unwrap();
        tx.commit().unwrap();
        drop(db);

        let meta = crate::metadata(&root, id).unwrap();
        assert_eq!(meta["#datecomp"], "2024-07-19 %H:%M:%S %");
    }
}
