//! Read and write registered calibre custom columns using their existing schema.
use crate::Result;
use rusqlite::{Connection, OptionalExtension, params, types::Value as Sql};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub(crate) struct Column {
    pub(crate) id: i64,
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) multiple: bool,
    pub(crate) normalized: bool,
    pub(crate) editable: bool,
    stored_editable: bool,
    pub(crate) display: Value,
}
pub(crate) fn is_multiple_value(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => false,
    }
}

pub(crate) fn columns(db: &Connection) -> Result<Vec<Column>> {
    let mut q=db.prepare("SELECT id,label,name,datatype,is_multiple,normalized,editable,display FROM custom_columns WHERE mark_for_delete=0 ORDER BY id")?;
    Ok(q.query_map([], |r| {
        let kind: String = r.get(3)?;
        Ok(Column {
            id: r.get(0)?,
            key: format!("#{}", r.get::<_, String>(1)?),
            name: r.get(2)?,
            stored_editable: r.get(6)?,
            editable: r.get::<_, bool>(6)? && kind != "composite",
            kind,
            multiple: r.get(4)?,
            normalized: r.get(5)?,
            display: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_else(|_| json!({})),
        })
    })?
    .collect::<rusqlite::Result<_>>()?)
}
fn from_sql(value: Sql) -> Value {
    match value {
        Sql::Text(v) => v.into(),
        Sql::Integer(v) => v.into(),
        Sql::Real(v) => v.into(),
        _ => Value::Null,
    }
}
impl Column {
    pub(crate) fn cache_separator(&self) -> &str {
        if self.kind == "composite" && self.display["is_names"] != true {
            ","
        } else {
            "|"
        }
    }
    pub(crate) fn separator(&self) -> &str {
        if self.display["is_names"] == true {
            " & "
        } else {
            ", "
        }
    }
    pub(crate) fn text(&self, value: &Value) -> String {
        let is_names = self.display["is_names"] == true;
        match value {
            Value::Array(v) => {
                let items = v.iter().filter_map(Value::as_str);
                if is_names {
                    bindery_formats::join_authors(items)
                } else {
                    items.collect::<Vec<_>>().join(self.separator())
                }
            }
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            v => v.to_string(),
        }
    }
    pub(crate) fn index_rows_sql(&self) -> Option<String> {
        (self.kind=="series").then(||format!("SELECT book,cast(extra AS TEXT) FROM books_custom_column_{}_link WHERE extra IS NOT NULL",self.id))
    }
    pub(crate) fn search_rows_sql(&self) -> String {
        let table = format!("custom_column_{}", self.id);
        if self.normalized {
            format!(
                "SELECT l.book,cast(t.value AS TEXT) FROM {table} t JOIN books_{table}_link l ON t.id=l.value ORDER BY l.id"
            )
        } else {
            format!("SELECT book,cast(value AS TEXT) FROM {table}")
        }
    }
    pub(crate) fn read(&self, db: &Connection, book: i64) -> Result<(Value, Value)> {
        let table = format!("custom_column_{}", self.id);
        let extra = if self.kind == "series" {
            "l.extra"
        } else {
            "NULL"
        };
        let sql = if self.normalized {
            format!(
                "SELECT t.value, {extra} FROM {table} t JOIN books_{table}_link l ON t.id=l.value WHERE l.book=? ORDER BY l.id"
            )
        } else {
            format!("SELECT value, NULL FROM {table} WHERE book=?")
        };
        let mut q = db.prepare(&sql)?;
        let mut v = Vec::new();
        let mut index = Value::Null;
        for row in q.query_map([book], |r| Ok((r.get::<_, Sql>(0)?, r.get::<_, Sql>(1)?)))? {
            let (value, i) = row?;
            index = from_sql(i);
            v.push(match (&self.kind[..], value) {
                ("bool", Sql::Integer(n)) => Value::Bool(n != 0),
                (_, value) => from_sql(value),
            });
        }
        Ok((
            if self.multiple {
                Value::Array(v)
            } else {
                v.into_iter().next().unwrap_or_default()
            },
            index,
        ))
    }
    pub(crate) fn opf(&self, value: Value, index: Value) -> Value {
        let value = if self.kind == "datetime" {
            match value {
                Value::String(s) if !s.is_empty() && s != "None" => {
                    json!({"__class__": "datetime.datetime", "__value__": crate::metadata::iso_with_tz(&s)})
                }
                other => other,
            }
        } else {
            value
        };
        let seps = if self.multiple {
            json!({"ui_to_list":self.separator().trim(),"list_to_ui":self.separator(),"cache_to_list":self.cache_separator()})
        } else {
            json!({})
        };
        let (table, column, link_column, category_sort) = if self.kind == "composite" {
            (Value::Null, Value::Null, Value::Null, Value::Null)
        } else {
            (
                json!(format!("custom_column_{}", self.id)),
                json!("value"),
                json!("value"),
                json!("value"),
            )
        };
        json!({"table":table,"column":column,"datatype":self.kind,
            "is_multiple":self.multiple.then_some(self.cache_separator()),"is_multiple2":seps,"kind":"field","name":self.name,"label":self.key.trim_start_matches('#'),
            "colnum":self.id,"display":self.display,"is_custom":true,"is_category":self.normalized,"search_terms":[self.key],
            "link_column":link_column,"category_sort":category_sort,"is_csp":false,"is_editable":self.stored_editable,"#value#":value,"#extra#":index})
    }
    pub(crate) fn field_metadata(&self) -> Value {
        let mut entry = self.opf(Value::Null, Value::Null);
        if let Some(obj) = entry.as_object_mut() {
            let multiple = obj.remove("is_multiple2").unwrap_or_else(|| json!({}));
            obj.insert("is_multiple".into(), multiple);
            obj.remove("#value#");
            obj.remove("#extra#");
        }
        entry
    }
    fn parse(&self, v: &str) -> Result<Sql> {
        Ok(match self.kind.as_str() {
            "int" => Sql::Integer(v.parse()?),
            "float" => {
                let n: f64 = v.parse()?;
                if !n.is_finite() {
                    return Err("Invalid number".into());
                }
                Sql::Real(n)
            }
            "rating" => {
                let n: i64 = v.parse()?;
                if !(0..=10).contains(&n) {
                    return Err("Custom rating must be between 0 and 10".into());
                }
                Sql::Integer(n)
            }
            "bool" => Sql::Integer(match v.to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => 1,
                "false" | "no" | "0" => 0,
                _ => return Err("Enter true or false".into()),
            }),
            "datetime" => Sql::Text(crate::metadata::normalize_datetime(v)?),
            "enumeration" => {
                if !self.display["enum_values"]
                    .as_array()
                    .is_some_and(|values| values.iter().any(|s| s == v))
                {
                    return Err(format!("Invalid value for {}", self.name).into());
                }
                Sql::Text(v.into())
            }
            "text" | "comments" | "series" => Sql::Text(v.into()),
            _ => return Err(format!("Cannot edit custom column type {}", self.kind).into()),
        })
    }
    pub(crate) fn set(&self, db: &Connection, book: i64, input: &str) -> Result<Vec<i64>> {
        if !self.editable {
            return Err(format!("{} is read-only", self.name).into());
        }
        let owned;
        let values = if self.multiple {
            if self.display["is_names"] == true {
                owned = bindery_formats::split_authors(input);
                owned.iter().map(String::as_str).collect()
            } else {
                input
                    .split(self.separator().trim())
                    .map(str::trim)
                    .collect()
            }
        } else {
            vec![input.trim()]
        };
        self.write_values(db, book, values)
    }

    pub(crate) fn set_series_index(&self, db: &Connection, book: i64, input: &str) -> Result<()> {
        if !self.editable {
            return Err(format!("{} is read-only", self.name).into());
        }
        if self.kind != "series" {
            return Err(format!("{} is not a series column", self.name).into());
        }
        let n: f64 = input.trim().parse()?;
        if !n.is_finite() {
            return Err("Invalid series number".into());
        }
        db.execute(
            &format!(
                "UPDATE books_custom_column_{}_link SET extra=? WHERE book=?",
                self.id
            ),
            params![n, book],
        )?;
        Ok(())
    }

    pub(crate) fn restore(
        &self,
        db: &Connection,
        book: i64,
        value: &Value,
        extra: &Value,
    ) -> Result<Vec<i64>> {
        let is_unset = |v: &Value| {
            v.is_null()
                || v.as_str().is_some_and(|s| {
                    let t = s.trim();
                    t.is_empty() || (self.kind == "datetime" && t.eq_ignore_ascii_case("none"))
                })
        };
        if self.kind == "composite" || is_unset(value) {
            return Ok(Vec::new());
        }
        let value = value.get("__value__").unwrap_or(value);
        if is_unset(value) {
            return Ok(Vec::new());
        }
        let text;
        let values = if self.multiple
            && let Some(list) = value.as_array()
        {
            list.iter()
                .map(|v| v.as_str().ok_or("Invalid custom column text"))
                .collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            text = if matches!(self.kind.as_str(), "int" | "rating") {
                if let Some(i) = value.as_i64() {
                    i.to_string()
                } else if let Some(u) = value.as_u64()
                    && let Ok(i) = i64::try_from(u)
                {
                    i.to_string()
                } else if let Some(f) = value.as_f64()
                    && f.is_finite()
                    && f.fract() == 0.0
                    && f >= (i64::MIN as f64)
                    && f < (i64::MAX as f64)
                {
                    (f as i64).to_string()
                } else if let Some(s) = value.as_str()
                    && let Ok(f) = s.trim().parse::<f64>()
                    && f.is_finite()
                    && f.fract() == 0.0
                    && f >= (i64::MIN as f64)
                    && f < (i64::MAX as f64)
                {
                    (f as i64).to_string()
                } else {
                    self.text(value)
                }
            } else {
                self.text(value)
            };
            vec![text.as_str()]
        };
        let deleted = self.write_values(db, book, values)?;
        if self.kind == "series"
            && let Some(index) = extra.as_f64()
            && index.is_finite()
        {
            db.execute(
                &format!(
                    "UPDATE books_custom_column_{}_link SET extra=? WHERE book=?",
                    self.id
                ),
                params![index, book],
            )?;
        }
        Ok(deleted)
    }
    fn write_values(&self, db: &Connection, book: i64, values: Vec<&str>) -> Result<Vec<i64>> {
        let parsed: Vec<Sql> = values
            .into_iter()
            .filter(|s| !s.is_empty())
            .map(|s| self.parse(s))
            .collect::<Result<_>>()?;
        let table = format!("custom_column_{}", self.id);
        if self.normalized {
            let links = format!("books_{table}_link");
            let index = if self.kind == "series" {
                db.query_row(
                    &format!("SELECT extra FROM {links} WHERE book=?"),
                    [book],
                    |r| r.get::<_, Option<f64>>(0),
                )
                .optional()?
                .flatten()
                .unwrap_or(1.)
            } else {
                1.
            };
            db.execute(&format!("DELETE FROM {links} WHERE book=?"), [book])?;
            for v in parsed {
                if self.kind == "rating" && matches!(v, Sql::Integer(0)) {
                    continue;
                }
                db.execute(
                    &format!("INSERT OR IGNORE INTO {table}(value) VALUES(?)"),
                    [&v],
                )?;
                let (target, existing_val): (i64, Sql) = db.query_row(
                    &format!("SELECT id, value FROM {table} WHERE value=?"),
                    [&v],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                if let (Sql::Text(new_text), Sql::Text(old_text)) = (&v, &existing_val)
                    && new_text != old_text
                {
                    let used_elsewhere: bool = db.query_row(
                        &format!(
                            "SELECT EXISTS(SELECT 1 FROM {links} WHERE value=?1 AND book<>?2)"
                        ),
                        params![target, book],
                        |r| r.get(0),
                    )?;
                    if !used_elsewhere {
                        db.execute(
                            &format!("UPDATE {table} SET value=?1 WHERE id=?2"),
                            params![new_text, target],
                        )?;
                    }
                }
                if self.kind == "series" {
                    db.execute(
                        &format!("INSERT INTO {links}(book,value,extra) VALUES(?,?,?)"),
                        params![book, target, index],
                    )?;
                } else {
                    db.execute(
                        &format!("INSERT OR IGNORE INTO {links}(book,value) VALUES(?,?)"),
                        params![book, target],
                    )?;
                }
            }
            let deleted = crate::metadata::prune_unreferenced(db, &table, &links, "value")?;
            Ok(if self.kind == "rating" {
                Vec::new()
            } else {
                deleted
            })
        } else {
            db.execute(&format!("DELETE FROM {table} WHERE book=?"), [book])?;
            if let Some(v) = parsed.into_iter().next() {
                db.execute(
                    &format!("INSERT INTO {table}(book,value) VALUES(?,?)"),
                    params![book, v],
                )?;
            }
            Ok(Vec::new())
        }
    }
}

pub fn create(
    root: &std::path::Path,
    label: &str,
    name: &str,
    kind: &str,
    multiple: bool,
    display: Value,
) -> Result<i64> {
    if !label.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        || !label
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err("Column label must start with a lowercase letter and use lowercase letters, digits or underscores".into());
    }
    if label.ends_with("_index") {
        return Err("Column label must not end with _index".into());
    }
    if name.trim().is_empty() || !display.is_object() {
        return Err("Provide a column name and display options object".into());
    }
    let (datatype, linked) = match kind {
        "text" | "series" | "enumeration" => ("TEXT", true),
        "composite" | "comments" => ("TEXT", false),
        "int" => ("INT", false),
        "rating" => ("INT", true),
        "float" => ("REAL", false),
        "datetime" => ("timestamp", false),
        "bool" => ("BOOL", false),
        _ => return Err(format!("Unknown custom column type {kind}").into()),
    };
    let (id, _, _) = crate::annotations::with_write_tx_after(
        root,
        |tx| {
            let mut purged_field = None;
            if let Some((old_id, old_label)) = tx
                .query_row(
                    "SELECT id, label FROM custom_columns WHERE label = ?1 COLLATE NOCASE AND mark_for_delete != 0",
                    [label],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?
            {
                purge_column_objects(tx, old_id)?;
                tx.execute("DELETE FROM custom_columns WHERE id = ?1", [old_id])?;
                purged_field = Some(format!("#{}", old_label.to_ascii_lowercase()));
            }
            tx.execute("INSERT INTO custom_columns(label,name,datatype,is_multiple,editable,display,normalized) VALUES(?,?,?,?,?,?,?)",params![label,name,kind,multiple && matches!(kind,"text"|"composite"),true,display.to_string(),linked])?;
            let id = tx.last_insert_rowid();
            let table = format!("custom_column_{id}");
            let sql = if linked {
                include_str!("custom_linked.sql")
            } else {
                include_str!("custom_plain.sql")
            };
            let sql = sql
                .replace("{lt}", &format!("books_{table}_link"))
                .replace("{table}", &table)
                .replace("{dt}", datatype)
                .replace(
                    "{collate}",
                    if datatype == "TEXT" {
                        "COLLATE NOCASE"
                    } else {
                        ""
                    },
                )
                .replace(
                    "{s_index}",
                    if kind == "series" { "extra REAL," } else { "" },
                );
            tx.execute_batch(&sql)?;
            tx.execute("INSERT OR REPLACE INTO preferences(key,val) VALUES('update_all_last_mod_dates_on_start','true')",[])?;
            let snapshot = crate::recovery::settings(tx)?;
            Ok((id, purged_field, snapshot))
        },
        |(_, purged_field, snapshot), lock| {
            crate::recovery::write_settings_backup(root, snapshot)?;
            if let Some(field) = purged_field {
                crate::notes::delete_field_locked(root, field, lock)?;
            }
            Ok(())
        },
    )?;
    Ok(id)
}

fn purge_column_objects(tx: &Connection, id: i64) -> Result<()> {
    tx.execute_batch(&format!(
        "DROP VIEW IF EXISTS tag_browser_custom_column_{id};
         DROP VIEW IF EXISTS tag_browser_filtered_custom_column_{id};
         DROP TABLE IF EXISTS books_custom_column_{id}_link;
         DROP TABLE IF EXISTS custom_column_{id};"
    ))?;
    Ok(())
}

pub fn delete(root: &std::path::Path, label: &str) -> Result<()> {
    let clean = label.trim().trim_start_matches('#');
    if clean.is_empty() {
        return Err("Provide a custom column lookup name.".into());
    }
    crate::annotations::with_write_tx_after(
        root,
        |tx| {
            let row: Option<(i64, String)> = tx
                .query_row(
                    "SELECT id, label FROM custom_columns WHERE label = ?1 COLLATE NOCASE",
                    [clean],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((id, stored_label)) = row else {
                return Err(format!("Custom column #{clean} was not found.").into());
            };
            purge_column_objects(tx, id)?;
            tx.execute("DELETE FROM custom_columns WHERE id = ?1", [id])?;
            tx.execute(
                "INSERT OR REPLACE INTO preferences(key,val) VALUES('update_all_last_mod_dates_on_start','true')",
                [],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO metadata_dirtied(book) SELECT id FROM books",
                [],
            )?;
            let snapshot = crate::recovery::settings(tx)?;
            Ok((format!("#{}", stored_label.to_ascii_lowercase()), snapshot))
        },
        |(deleted_field, snapshot), lock| {
            crate::recovery::write_settings_backup(root, snapshot)?;
            crate::notes::delete_field_locked(root, deleted_field, lock)
        },
    )?;
    Ok(())
}

pub(crate) fn series_index_metadata(key: &str) -> Value {
    json!({
        "table": null,
        "column": null,
        "datatype": "float",
        "is_multiple": {},
        "kind": "field",
        "name": "",
        "search_terms": [key],
        "label": key.trim_start_matches('#'),
        "colnum": null,
        "display": {},
        "is_custom": false,
        "is_category": false,
        "link_column": null,
        "category_sort": null,
        "is_editable": false,
        "is_csp": false,
    })
}

/// Encode stored custom fields using calibre's device field-metadata and JsonCodec layouts.
/// A schema describes column separators; a book also carries its value and series position.
pub fn device_fields(
    root: &std::path::Path,
    book: Option<i64>,
) -> Result<serde_json::Map<String, Value>> {
    let mut db = crate::connect_read(root)?;
    let snapshot = db.transaction()?;
    let mut columns = columns(&snapshot)?;
    columns.sort_by(|a, b| a.key.cmp(&b.key));
    let mut fields = serde_json::Map::new();
    let computed = if let Some(id) = book.filter(|_| columns.iter().any(|c| c.kind == "composite"))
    {
        crate::read_metadata(&snapshot, id)?
    } else {
        Value::Null
    };
    let mut rec_index = 23;
    for c in columns {
        let at = rec_index;
        rec_index += if c.kind == "series" { 2 } else { 1 };
        let mut entry = if let Some(id) = book {
            let (value, extra) = if c.kind == "composite" {
                (computed[&c.key].clone(), Value::Null)
            } else {
                c.read(&snapshot, id)?
            };
            if c.kind == "datetime" {
                let mut e = c.opf(Value::Null, extra);
                e["#value#"] = value
                    .as_str()
                    .map(|s| json!(crate::metadata::iso_with_tz(s)))
                    .unwrap_or_else(|| json!("None"));
                e
            } else {
                let mut e = c.opf(value, extra);
                if c.kind == "composite"
                    && let Some(obj) = e.as_object_mut()
                {
                    obj.remove("#extra#");
                }
                e
            }
        } else {
            if c.kind == "series" {
                let key = format!("{}_index", c.key);
                let mut idx_meta = series_index_metadata(&key);
                idx_meta["rec_index"] = json!(at + 1);
                fields.insert(key, idx_meta);
            }
            c.field_metadata()
        };
        entry["rec_index"] = json!(at);
        fields.insert(c.key, entry);
    }
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_rejects_non_ascii_labels() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();

        for invalid in [
            "étagere",
            "shelf²",
            "shelf½",
            "shelf١",
            "1shelf",
            "Shelf",
            "foo_index",
            "series_index",
        ] {
            assert!(
                create(&root, invalid, "Label", "text", false, json!({})).is_err(),
                "expected invalid label {invalid:?} to be rejected"
            );
        }
        assert!(create(&root, "shelf_1", "Shelf 1", "text", false, json!({})).is_ok());
    }

    #[test]
    fn restore_collapses_array_for_single_value_column() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let col_id = create(&root, "shelf", "Shelf", "text", false, json!({})).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let book_id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let db = crate::connect(&root).unwrap();
        let col = columns(&db)
            .unwrap()
            .into_iter()
            .find(|c| c.id == col_id)
            .unwrap();
        col.restore(&db, book_id, &json!(["Alpha", "Beta"]), &Value::Null)
            .unwrap();
        assert_eq!(col.read(&db, book_id).unwrap().0, json!("Alpha, Beta"));
        let count: i64 = db
            .query_row(
                &format!("SELECT COUNT(*) FROM books_custom_column_{col_id}_link WHERE book=?"),
                [book_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn device_fields_schema_reuses_field_metadata_and_assigns_rec_indices() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        create(&root, "arc", "Arc", "series", false, json!({})).unwrap();
        create(
            &root,
            "comp",
            "Comp",
            "composite",
            false,
            json!({"composite_template": "{title}"}),
        )
        .unwrap();
        create(&root, "tags2", "Tags 2", "text", true, json!({})).unwrap();

        let schema = device_fields(&root, None).unwrap();
        assert_eq!(schema["#arc"]["rec_index"], 23);
        assert_eq!(schema["#arc_index"]["rec_index"], 24);
        assert_eq!(schema["#comp"]["rec_index"], 25);
        assert_eq!(schema["#tags2"]["rec_index"], 26);
        assert_eq!(schema["#tags2"]["is_multiple"]["cache_to_list"], "|");
        for key in ["#arc", "#comp", "#tags2"] {
            assert!(schema[key].get("is_multiple2").is_none());
            assert!(schema[key].get("#value#").is_none());
            assert!(schema[key].get("#extra#").is_none());
        }

        let book_id = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        let record = device_fields(&root, Some(book_id)).unwrap();
        assert_eq!(record["#comp"]["#value#"], "Book");
        assert!(record["#comp"].get("#extra#").is_none());
        assert_eq!(record["#tags2"]["is_multiple"], "|");
    }

    #[test]
    fn restore_accepts_integer_valued_floats_and_preserves_existing_on_invalid_enum() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let int_id = create(&root, "pages_read", "Pages", "int", false, json!({})).unwrap();
        let rate_id = create(&root, "my_rating", "My Rating", "rating", false, json!({})).unwrap();
        let enum_id = create(
            &root,
            "state",
            "State",
            "enumeration",
            false,
            json!({"enum_values": ["Draft", "Final"]}),
        )
        .unwrap();
        let book_id = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();

        let db = crate::connect(&root).unwrap();
        let cols = columns(&db).unwrap();
        let int_col = cols.iter().find(|c| c.id == int_id).unwrap();
        let rate_col = cols.iter().find(|c| c.id == rate_id).unwrap();
        let enum_col = cols.iter().find(|c| c.id == enum_id).unwrap();

        int_col
            .restore(&db, book_id, &json!(42.0), &Value::Null)
            .unwrap();
        assert_eq!(int_col.read(&db, book_id).unwrap().0, json!(42));
        assert!(
            int_col
                .restore(&db, book_id, &json!(42.5), &Value::Null)
                .is_err()
        );

        rate_col
            .restore(&db, book_id, &json!(8.0), &Value::Null)
            .unwrap();
        assert_eq!(rate_col.read(&db, book_id).unwrap().0, json!(8));
        assert!(
            rate_col
                .restore(&db, book_id, &json!(8.5), &Value::Null)
                .is_err()
        );

        enum_col
            .restore(&db, book_id, &json!("Draft"), &Value::Null)
            .unwrap();
        assert!(
            enum_col
                .restore(&db, book_id, &json!("StaleEnum"), &Value::Null)
                .is_err()
        );
        assert_eq!(enum_col.read(&db, book_id).unwrap().0, json!("Draft"));
    }
}
