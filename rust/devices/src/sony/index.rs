//! Apply a complete ordered collection to existing firmware records without replacing books.
use super::{Edits, append, collections::Plan, reserve, set_attr, xml_escape};
use bindery_formats::xml::Node;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

// Sony uses AUTOINCREMENT. An ID left in sqlite_sequence can still be
// referenced by annotations even when the corresponding book was deleted.
pub(super) fn next_sql_id(db: &Connection, table: &str, min: i64) -> rusqlite::Result<i64> {
    let mut next: i64 = db.query_row(
        &format!("SELECT max(coalesce(max(_id),0)+1,?) FROM {table}"),
        [min],
        |r| r.get(0),
    )?;
    if db.table_exists(None, "sqlite_sequence")? {
        next = db.query_row(
            "SELECT max(?,coalesce(max(seq),0)+1) FROM sqlite_sequence WHERE name=?",
            params![next, table],
            |r| r.get(0),
        )?;
    }
    Ok(next)
}

// Calibre uses a disjoint 32-bit range for each PRS-T1 storage database.
// Repair references before inserting a book so a stale row cannot attach to it.
pub(super) fn repair(db: &rusqlite::Transaction<'_>, store: i64) -> rusqlite::Result<()> {
    use crate::device_db::has;
    let mut refs = Vec::new();
    for &table in super::BOOK_REFS {
        if has(db, table, "content_id")? {
            db.execute(
                &format!("DELETE FROM {table} WHERE content_id NOT IN (SELECT _id FROM books)"),
                [],
            )?;
            refs.push(table);
        }
    }
    let groups = has(db, "collection", "_id")?;
    let memberships = groups && has(db, "collections", "collection_id")?;
    if memberships {
        db.execute(
            "DELETE FROM collections WHERE collection_id NOT IN (SELECT _id FROM collection)",
            [],
        )?;
    }
    for table in ["deleted_markups", "dic_histories"] {
        if has(db, table, "content_id")? {
            refs.push(table);
        }
    }
    let floor = store << 32;
    for table in ["books", "collection", "collections"] {
        if !has(db, table, "_id")? {
            continue;
        }
        let mut stmt = db.prepare(&format!(
            "SELECT _id FROM {table} WHERE _id < ? ORDER BY _id"
        ))?;
        let ids = stmt
            .query_map([floor], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.is_empty() {
            continue;
        }
        let mut next = next_sql_id(db, table, floor + 1)?;
        for old in ids {
            db.execute(
                &format!("UPDATE {table} SET _id=? WHERE _id=?"),
                [next, old],
            )?;
            if table == "books" {
                for t in &refs {
                    db.execute(
                        &format!("UPDATE {t} SET content_id=? WHERE content_id=?"),
                        [next, old],
                    )?;
                }
            } else if table == "collection" && memberships {
                db.execute(
                    "UPDATE collections SET collection_id=? WHERE collection_id=?",
                    [next, old],
                )?;
            }
            next = next.checked_add(1).ok_or(rusqlite::Error::InvalidQuery)?;
        }
        // SQLite updates AUTOINCREMENT on insert but not on primary key edits.
        if db.table_exists(None, "sqlite_sequence")? {
            db.execute(
                "UPDATE sqlite_sequence SET seq=? WHERE name=? AND seq<?",
                params![next - 1, table, next - 1],
            )?;
        }
    }
    Ok(())
}

pub(super) fn sql(db: &Connection, plan: &Plan, store: i64) -> rusqlite::Result<()> {
    let mut q = db.prepare("SELECT file_path,_id FROM books WHERE typeof(file_path)='text'")?;
    let ids = q
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    for (path, b) in &plan.titles {
        db.execute("UPDATE books SET title=?1,author=?2,file_size=?3,modified_date=?4 WHERE file_path=?5 AND (title IS NOT ?1 OR author IS NOT ?2 OR file_size IS NOT ?3 OR modified_date IS NOT ?4)",params![b.title,b.author,b.size,b.modified,path])?;
    }
    // Older Sony schemas lack the periodical columns. Keep their ordinary
    // book records intact. Setting a schema URI breaks navigation on some readers.
    if !plan.periodicals.is_empty() && db.query_row(
        "SELECT count(*)=4 FROM pragma_table_info('books') WHERE name IN ('conforms_to','periodical_name','description','publication_date')",
        [], |row| row.get::<_, bool>(0),
    )? {
        let mut update = db.prepare(
            "UPDATE books SET conforms_to=NULL,periodical_name=?1,description=NULL,publication_date=?2 WHERE file_path=?3"
        )?;
        for (path, (name, published)) in &plan.periodicals {
            // PRS-T1 uses time.mktime on the issue's local wall-clock fields.
            let published = published.naive_local().and_local_timezone(chrono::Local)
                .earliest().map(|t| t.timestamp() * 1000);
            update.execute(params![name, published, path])?;
        }
    }
    let names: BTreeSet<_> = plan.order.keys().chain(plan.remove.keys()).collect();
    for name in names {
        let mut group = db
            .query_row(
                "SELECT _id FROM collection WHERE title=? ORDER BY (source_id=?) DESC, _id ASC LIMIT 1",
                [rusqlite::types::Value::Text(name.clone()), store.into()],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        let wanted = plan
            .order
            .get(name)
            .into_iter()
            .flatten()
            .filter_map(|p| ids.get(p))
            .collect::<Vec<_>>();
        if group.is_none() && !wanted.is_empty() {
            let min = if store == 0 { 1i64 } else { 4_294_967_297 };
            let id = next_sql_id(db, "collection", min)?;
            db.execute(
                "INSERT INTO collection(_id,title,source_id) VALUES(?,?,?)",
                params![id, name, store],
            )?;
            group = Some(id);
        }
        let Some(group) = group else { continue };
        if let Some(remove) = plan.remove.get(name) {
            for id in remove.iter().filter_map(|p| ids.get(p)) {
                db.execute(
                    "DELETE FROM collections WHERE content_id=? AND collection_id=?",
                    params![id, group],
                )?;
            }
        }
        for (index, id) in wanted.iter().enumerate() {
            let mut q = db.prepare_cached(
                "SELECT added_order FROM collections WHERE collection_id=? AND content_id=?",
            )?;
            match q
                .query_row(params![group, id], |r| r.get::<_, Option<i64>>(0))
                .optional()?
            {
                Some(Some(n)) if n == index as i64 => (),
                Some(_) => {
                    db.execute("UPDATE collections SET added_order=? WHERE collection_id=? AND content_id=?",params![index as i64,group,id])?;
                }
                None => {
                    if store != 0 && crate::device_db::has(db, "collections", "_id")? {
                        let row = next_sql_id(db, "collections", 4_294_967_297)?;
                        db.execute("INSERT INTO collections(_id,collection_id,content_id,added_order) VALUES(?,?,?,?)",params![row,group,id,index as i64])?;
                    } else {
                        db.execute("INSERT INTO collections(collection_id,content_id,added_order) VALUES(?,?,?)",params![group,id,index as i64])?;
                    }
                }
            }
        }
        if plan.remove.contains_key(name) && wanted.is_empty() {
            db.execute("DELETE FROM collection WHERE _id=? AND NOT EXISTS(SELECT 1 FROM collections WHERE collection_id=?)",params![group,group])?;
        }
    }
    Ok(())
}

pub(super) fn text_record(
    ns: &str,
    id: &str,
    source: u64,
    path: &str,
    attrs: &[(&str, &str)],
) -> String {
    let mut text = format!(
        r#"<text xmlns="{ns}" id="{id}" sourceid="{source}" path="{}" page="0" part="0" pageOffset="0" scale="0""#,
        xml_escape(path)
    );
    for (key, value) in attrs {
        text.push_str(&format!(r#" {key}="{}""#, xml_escape(value)));
    }
    text.push_str("/>");
    text
}

pub(super) struct Xml<'a> {
    pub raw: &'a str,
    pub parent: Node<'a, 'a>,
    pub ns: &'a str,
    pub source: u64,
    pub next: &'a mut u64,
}
impl Xml<'_> {
    pub(super) fn reconcile(
        &mut self,
        plan: &Plan,
        new_book: Option<(&str, &str)>,
        edits: &mut Edits,
    ) -> io::Result<(String, String)> {
        let mut ids = BTreeMap::new();
        let mut lists = BTreeMap::new();
        for node in self
            .parent
            .children()
            .filter(|n| super::is_firmware_node(*n))
        {
            if node.tag_name().name() == "text"
                && let Some(path) = node.attribute("path")
            {
                let Some(id) = node.attribute("id") else {
                    if plan.titles.contains_key(path) {
                        return Err(io::Error::other("Sony book lacks a record ID"));
                    }
                    continue;
                };
                ids.insert(path, id.to_owned());
                if new_book.is_none_or(|(current, _)| current != path)
                    && let Some(b) = plan.titles.get(path)
                {
                    let size = b.size.to_string();
                    for (k, v) in [
                        ("title", &b.title),
                        ("author", &b.author),
                        ("titleSorter", &b.sort),
                        ("size", &size),
                    ] {
                        if node.attribute(k) != Some(v) {
                            set_attr(self.raw, edits, node, k, v);
                        }
                    }
                }
            } else if node.tag_name().name() == "playlist"
                && let Some(title) = node.attribute("title")
            {
                lists.insert(title, node);
            }
        }
        if let Some((path, id)) = new_book {
            ids.insert(path, id.to_owned());
        }
        let names: BTreeSet<_> = plan.order.keys().chain(plan.remove.keys()).collect();
        let mut extra_texts = String::new();
        let mut extra_playlists = String::new();
        for (path, book) in &plan.titles {
            if ids.contains_key(path.as_str()) {
                continue;
            }
            let id = reserve(self.next)?.to_string();
            let guessed = mime_guess::from_path(path).first_or_octet_stream();
            let mime = match std::path::Path::new(path)
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("lrf" | "lrx") => "application/x-sony-bbeb",
                _ => guessed.essence_str(),
            };
            let date = chrono::DateTime::from_timestamp_millis(book.modified)
                .ok_or_else(|| io::Error::other("Sony book date is out of range"))?;
            let date = plan.clock.date(date);
            let size = book.size.to_string();
            let mut attrs = vec![
                ("title", book.title.as_str()),
                ("titleSorter", book.sort.as_str()),
                ("author", book.author.as_str()),
                ("mime", mime),
                ("size", size.as_str()),
                ("date", date.as_str()),
            ];
            if plan.clock.tz_field {
                attrs.push(("tz", "0"));
            }
            extra_texts.push_str(&text_record(self.ns, &id, self.source.max(1), path, &attrs));
            ids.insert(path, id);
        }
        for name in names {
            let mut desired: Vec<&str> = plan
                .order
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|p| ids.get(p.as_str()).map(String::as_str))
                .collect();
            let item =
                |id: &str| format!("<item xmlns=\"{}\" id=\"{}\"/>", self.ns, xml_escape(id));
            if let Some(node) = lists.get(name.as_str()).copied() {
                let items: Vec<_> = node
                    .children()
                    .filter(|c| super::firmware_named(c, "item") && c.attribute("id").is_some())
                    .collect();
                let remove: BTreeSet<_> = plan
                    .remove
                    .get(name)
                    .into_iter()
                    .flatten()
                    .filter_map(|p| ids.get(p.as_str()).map(String::as_str))
                    .collect();
                let mut listed: BTreeSet<_> = desired.iter().copied().collect();
                // Firmware can keep references to protected content outside calibre's inventory.
                for c in &items {
                    let id = c.attribute("id").unwrap();
                    if !remove.contains(id) && listed.insert(id) {
                        desired.push(id);
                    }
                }
                if desired.is_empty()
                    && plan.remove.contains_key(name)
                    && node.children().filter(|c| c.is_element()).count() == items.len()
                {
                    edits.push((node.range(), String::new()));
                    continue;
                }
                let markup: BTreeMap<_, _> = items
                    .iter()
                    .map(|n| (n.attribute("id").unwrap(), &self.raw[n.range()]))
                    .collect();
                let encode = |id: &&str| {
                    markup
                        .get(id)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| item(id))
                };
                for (i, c) in items.iter().enumerate() {
                    let replacement = desired.get(i).map(encode).unwrap_or_default();
                    if self.raw[c.range()] != replacement {
                        edits.push((c.range(), replacement));
                    }
                }
                let tail = desired.iter().skip(items.len()).map(encode).collect();
                append(self.raw, edits, node, tail)?;
            } else if !desired.is_empty() {
                let pid = reserve(self.next)?;
                // Sony omits the first separator from its uppercase UUIDs.
                let uuid = uuid::Uuid::new_v4()
                    .to_string()
                    .replacen('-', "", 1)
                    .to_ascii_uppercase();
                extra_playlists.push_str(&format!(
                    "<playlist xmlns=\"{}\" uuid=\"{uuid}\" id=\"{pid}\" sourceid=\"{}\" title=\"{}\">",
                    self.ns,
                    self.source,
                    xml_escape(name)
                ));
                for id in desired {
                    extra_playlists.push_str(&item(id));
                }
                extra_playlists.push_str("</playlist>");
            }
        }
        Ok((extra_texts, extra_playlists))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sony_periodicals_use_issue_title_then_tag_and_respect_old_schemas() {
        use super::super::collections::periodical;
        let mut metadata = serde_json::json!({"tags":["News","Local"],"title":"Daily Post [Friday]", "pubdate":"2010-10-17T00:00:00+00:00"});
        let (name, date) = periodical(&metadata).unwrap();
        assert_eq!(name, "Daily Post");
        metadata["title"] = serde_json::json!("ABC [Friday]");
        assert_eq!(periodical(&metadata).unwrap().0, "Local");
        metadata["pubdate"] = serde_json::json!("2010-10-16T00:00:00+00:00");
        assert!(periodical(&metadata).is_none());
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE books(_id INTEGER, file_path TEXT);
            INSERT INTO books VALUES(1,'issue.epub')",
        )
        .unwrap();
        let mut plan = Plan::default();
        plan.periodicals.insert("issue.epub".into(), (name, date));
        sql(&db, &plan, 0).unwrap();
        db.execute_batch(
            "ALTER TABLE books ADD conforms_to TEXT;
            ALTER TABLE books ADD description TEXT;
            ALTER TABLE books ADD publication_date INTEGER;
            ALTER TABLE books ADD periodical_name TEXT;",
        )
        .unwrap();
        sql(&db, &plan, 0).unwrap();
        let date = date
            .naive_local()
            .and_local_timezone(chrono::Local)
            .earliest()
            .unwrap()
            .timestamp_millis();
        assert!(db.query_row("SELECT periodical_name='Daily Post' AND publication_date=? AND conforms_to IS NULL AND description IS NULL FROM books", [date], |row| row.get::<_,bool>(0)).unwrap());
    }

    #[test]
    fn repair_moves_card_references_together_and_rolls_back_on_failure() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE books(_id INTEGER PRIMARY KEY AUTOINCREMENT);
            CREATE TABLE collection(_id INTEGER PRIMARY KEY AUTOINCREMENT);
            CREATE TABLE collections(_id INTEGER PRIMARY KEY AUTOINCREMENT, content_id INTEGER, collection_id INTEGER);
            CREATE TABLE annotation(content_id INTEGER);
            CREATE TABLE dic_histories(content_id INTEGER);
            INSERT INTO books VALUES(4),(4294967297);
            INSERT INTO collection VALUES(2);
            INSERT INTO collections VALUES(1,4,2),(2,4,3),(3,5,2);
            INSERT INTO annotation VALUES(4),(5);
            INSERT INTO dic_histories VALUES(4),(5);").unwrap();
        for commit in [false, true] {
            let tx = db.transaction().unwrap();
            repair(&tx, 1).unwrap();
            repair(&tx, 1).unwrap();
            let count = |sql| tx.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
            assert_eq!(count("SELECT count(*) FROM collections"), 1);
            assert_eq!(count("SELECT count(*) FROM annotation"), 1);
            assert_eq!(count("SELECT count(*) FROM dic_histories"), 2);
            assert_eq!(count("SELECT count(*) FROM collections c JOIN annotation a USING(content_id)
                JOIN dic_histories d USING(content_id) JOIN books b ON b._id=c.content_id
                JOIN collection g ON g._id=c.collection_id WHERE b._id=4294967298 AND g._id=c._id AND c._id=4294967297"),1);
            if commit {
                tx.commit().unwrap()
            } else {
                tx.rollback().unwrap()
            }
            assert_eq!(
                db.query_row("SELECT count(*) FROM books WHERE _id=4", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                i64::from(!commit)
            );
        }
    }

    #[test]
    fn card_collection_and_membership_use_the_card_id_range() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE books (_id INTEGER, file_path TEXT);
             INSERT INTO books VALUES (4294967297, 'Book.epub');
             CREATE TABLE collection (_id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT, source_id INTEGER);
             CREATE TABLE collections (_id INTEGER PRIMARY KEY AUTOINCREMENT, collection_id INTEGER, content_id INTEGER, added_order INTEGER);",
        ).unwrap();
        let mut plan = Plan::default();
        plan.order.insert("Series".into(), vec!["Book.epub".into()]);
        sql(&db, &plan, 1).unwrap();
        sql(&db, &plan, 1).unwrap();
        let rows: i64 = db
            .query_row(
                "SELECT count(*) FROM collections c JOIN collection g ON g._id=c.collection_id
             WHERE c._id=4294967297 AND g._id=4294967297 AND c.content_id=4294967297",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn sony_ids_remain_above_the_last_deleted_row_and_card_floor() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE books (_id INTEGER PRIMARY KEY AUTOINCREMENT);
                          INSERT INTO books VALUES(10); DELETE FROM books;",
        )
        .unwrap();
        assert_eq!(next_sql_id(&db, "books", 1).unwrap(), 11);
        assert_eq!(
            next_sql_id(&db, "books", 4_294_967_297).unwrap(),
            4_294_967_297
        );
    }
}
