//! Prepare a selected book's firmware changes before staging files on the reader.
//! An uncommitted SQLite connection rolls back if any filesystem operation fails.
use crate::device_db::{has as column, table_exists as exists};
use crate::folder::{Profile, Storage};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::{
    io,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[derive(Default)]
pub(crate) struct Plan {
    pub files: Vec<PathBuf>,
    pub rewrites: Vec<(PathBuf, String)>,
    db: Option<Connection>,
    is_kobo: bool,
}
impl Plan {
    pub(crate) fn commit(&self) -> io::Result<()> {
        if let Some(db) = &self.db {
            if self.is_kobo {
                db.execute_batch("COMMIT")
                    .map_err(crate::kobo_db::map_error)?;
            } else {
                db.execute_batch("COMMIT").map_err(io::Error::other)?;
            }
        }
        Ok(())
    }
}
fn tx(root: &Path, path: &str) -> Result<Connection> {
    let path = root.join(path);
    crate::folder::verify_no_symlinks_within(root, &path)
        .map_err(|_| "Unexpected reader database location")?;
    let db = crate::folder::open_sqlite(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    Ok(db)
}
pub(crate) fn prepare(root: &Path, profile: &Profile, slot: Storage, path: &str) -> Result<Plan> {
    match profile.config.as_str() {
        "PRS505" => crate::sony::xml_removal(root, slot, path).map_err(Into::into),
        "PRST1" => sony_t1(root, path),
        "KOBO" | "KOBOTOUCH" => kobo(root, profile, slot, path),
        _ => Ok(Plan::default()),
    }
}
fn sony_t1(root: &Path, path: &str) -> Result<Plan> {
    let db = tx(root, "Sony_Reader/database/books.db")?;
    let id = db
        .query_row("SELECT _id FROM books WHERE file_path=?", [path], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?;
    let mut files = Vec::new();
    if let Some(id) = id {
        if column(&db, "books", "prevent_delete")?
            && db.query_row(
                "SELECT coalesce(prevent_delete,0) != 0 FROM books WHERE _id=?",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err("This Sony book is protected against deletion".into());
        }
        if column(&db, "books", "thumbnail")? {
            let name = db.query_row("SELECT thumbnail FROM books WHERE _id=?", [id], |r| {
                r.get::<_, Option<String>>(0)
            })?;
            if let Some(name) = name
                && name
                    == format!("Sony_Reader/database/cache/books/{id}/thumbnail/main_thumbnail.jpg")
            {
                files.push(root.join(name));
            }
        }
        for &table in crate::sony::BOOK_REFS {
            if exists(&db, table)? {
                db.execute(&format!("DELETE FROM {table} WHERE content_id=?"), [id])?;
            }
        }
        db.execute(
            "DELETE FROM books WHERE _id=? AND file_path=?",
            params![id, path],
        )?;
        if exists(&db, "collection")? && exists(&db, "collections")? {
            db.execute(
                "DELETE FROM collection WHERE NOT EXISTS (SELECT 1 FROM collections WHERE collection_id = collection._id)",
                [],
            )?;
        }
    }
    Ok(Plan {
        db: Some(db),
        files,
        ..Default::default()
    })
}

fn kobo(root: &Path, profile: &Profile, slot: Storage, path: &str) -> Result<Plan> {
    if path
        .split('/')
        .any(|s| s.starts_with('.') || s == "koboExtStorage")
        || path.contains('\\')
    {
        return Err("Store books and Kobo system files are protected".into());
    }
    let main = if slot == Storage::Main {
        root.to_owned()
    } else {
        profile
            .main_storage
            .as_ref()
            .ok_or("Select Kobo main storage to remove a book from the card")?
            .canonicalize()?
    };
    let (db, ctx) = crate::kobo_db::open_write_immediate(&main)?;
    let ver = ctx.db_version;
    let legacy = profile.config == "KOBO";
    let prefs = crate::folder::config_file(&format!("device_drivers_{}.py.json", profile.config))
        .unwrap_or(serde_json::Value::Null);
    let pre_shelf = crate::kobo_catalogue::pre_shelf(legacy, ver);
    ctx.check(&prefs, legacy)?;

    let raw = format!(
        "/mnt/{}/{}",
        if slot == Storage::Main {
            "onboard"
        } else {
            "sd"
        },
        path
    );
    let url = format!("file://{raw}");
    let has_image = column(&db, "content", "ImageID").map_err(crate::kobo_db::map_error)?;
    let image = if has_image { "ImageID" } else { "NULL" };
    let has_accessibility =
        column(&db, "content", "Accessibility").map_err(crate::kobo_db::map_error)?;
    let has_downloaded =
        column(&db, "content", "IsDownloaded").map_err(crate::kobo_db::map_error)?;
    let mut query = format!(
        "SELECT ContentID,{image} FROM content WHERE BookID IS NULL AND ContentID IN (?,?)"
    );
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM content WHERE BookID IS NULL AND ContentID IN (?,?)",
            params![url, raw],
            |r| r.get(0),
        )
        .map_err(crate::kobo_db::map_error)?;
    if pre_shelf {
        // Old firmware lacks modern download flags. Require a recognized
        // sideloaded type before editing a matching catalogue entry.
        query += " AND ContentType IN (16,901,999,'16','901','999')";
    }
    if has_accessibility && has_downloaded {
        // Allow both active sideloaded rows and firmware deletion tombstones at this path.
        query += " AND ((Accessibility=-1 AND lower(CAST(IsDownloaded AS TEXT)) IN ('1','true')) \
                   OR (Accessibility=1 AND lower(CAST(IsDownloaded AS TEXT)) IN ('0','false')))";
    } else {
        if has_accessibility {
            query += " AND Accessibility=-1";
        }
        if has_downloaded {
            query += " AND lower(CAST(IsDownloaded AS TEXT)) IN ('1','true')";
        }
    }
    let ids = db
        .prepare(&query)
        .map_err(crate::kobo_db::map_error)?
        .query_map(params![url, raw], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .map_err(crate::kobo_db::map_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(crate::kobo_db::map_error)?;
    if count != ids.len() as i64 {
        return Err("Kobo catalogue entry is protected or ambiguous".into());
    }
    let mut files = Vec::new();
    let tolino = crate::kobo_covers::is_tolino(profile.usb_product, Some(&main));
    let mut cover_images: Vec<String> = Vec::new();
    for (id, image) in &ids {
        for (table, col) in [
            ("volume_shortcovers", "volumeid"),
            ("content_keys", "volumeid"),
        ] {
            if exists(&db, table).map_err(crate::kobo_db::map_error)? {
                db.execute(&format!("DELETE FROM {table} WHERE {col}=?"), [id])
                    .map_err(crate::kobo_db::map_error)?;
            }
        }
        db.execute("DELETE FROM content WHERE BookID=?", [id])
            .map_err(crate::kobo_db::map_error)?;
        // Legacy KOBO sideloaded EPUB/PDF files are content type 16. KoboTouch
        // removes the selected parent and its firmware records after the base driver.
        db.execute(
            "DELETE FROM content WHERE BookID IS NULL AND ContentID=?",
            [id],
        )
        .map_err(crate::kobo_db::map_error)?;
        if profile.config == "KOBOTOUCH" && ver >= 53 {
            for (table, col) in [
                ("Bookmark", "VolumeID"),
                ("ShelfContent", "ContentID"),
                ("content_settings", "ContentID"),
                ("ratings", "ContentID"),
                ("Activity", "Id"),
            ] {
                if (table != "Activity" || ver >= 77)
                    && exists(&db, table).map_err(crate::kobo_db::map_error)?
                {
                    db.execute(&format!("DELETE FROM {table} WHERE {col}=?"), [id])
                        .map_err(crate::kobo_db::map_error)?;
                }
            }
        }
        if !legacy && image.as_deref().is_none_or(str::is_empty) {
            cover_images.push(crate::kobo_covers::image_id(id, tolino, ver));
        } else if let Some(img) = image {
            cover_images.push(img.clone());
        }
    }
    // Pre-uploaded covers exist before Kobo firmware imports a newly sent book.
    if ids.is_empty() && !legacy {
        cover_images.push(crate::kobo_covers::image_id(&url, tolino, ver));
    }
    cover_images.sort();
    cover_images.dedup();
    for image in cover_images {
        if crate::kobo_covers::valid_image_id(&image) {
            let shared: bool = has_image
                && db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM content WHERE ImageID=?)",
                        [&image],
                        |r| r.get(0),
                    )
                    .map_err(crate::kobo_db::map_error)?;
            if !shared {
                files.extend(crate::kobo_covers::cached_cover_paths(
                    &main,
                    (slot != Storage::Main).then_some(root),
                    &image,
                    tolino,
                )?);
            }
        }
    }
    Ok(Plan {
        files,
        db: Some(db),
        is_kobo: true,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_shelf_removal_only_removes_the_selected_sideload() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join(".kobo")).unwrap();
        let db = Connection::open(root.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion(version INTEGER); INSERT INTO dbversion VALUES(14);
            CREATE TABLE content(ContentID TEXT, BookID TEXT, ContentType TEXT);
            INSERT INTO content VALUES ('file:///mnt/onboard/A.epub',NULL,'16'),
            ('chapter','file:///mnt/onboard/A.epub','9'), ('file:///mnt/onboard/B.epub',NULL,'6'),
            ('file:///mnt/sd/A.epub',NULL,'16');",
        )
        .unwrap();
        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBO"))
            .unwrap();
        assert!(kobo(&root, profile, Storage::Main, "B.epub").is_err());
        kobo(&root, profile, Storage::Main, "A.epub")
            .unwrap()
            .commit()
            .unwrap();
        let count:i64=db.query_row("SELECT count(*) FROM content WHERE ContentID IN ('file:///mnt/onboard/B.epub','file:///mnt/sd/A.epub')",[],|r|r.get(0)).unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            db.query_row("SELECT count(*) FROM content", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        db.execute("UPDATE dbversion SET version=0", []).unwrap();
        assert!(kobo(&root, profile, Storage::Main, "A.epub").is_err());
    }

    #[test]
    fn kobo_removal_skips_parent_dir_image_id() {
        let dir = tempfile::tempdir().unwrap();
        let dev = dir.path().join("Tolino");
        std::fs::create_dir_all(dev.join(".kobo")).unwrap();
        std::fs::create_dir_all(dev.join(".kobo-images")).unwrap();
        let db_path = dev.join(".kobo/KoboReader.sqlite");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (191);
             CREATE TABLE content (ContentID TEXT, BookID TEXT, ImageID TEXT, Accessibility INTEGER, IsDownloaded TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/Dune.epub', NULL, '..', -1, 'true');",
        )
        .unwrap();
        drop(conn);

        let mut profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap()
            .clone();
        profile.usb_product = 0x5238;
        let root = dev.canonicalize().unwrap();
        let plan = kobo(&root, &profile, Storage::Main, "Dune.epub").unwrap();
        assert!(
            plan.files.is_empty(),
            "invalid ImageID '..' must be skipped rather than enqueued: {:?}",
            plan.files
        );
    }

    #[test]
    fn kobo_removal_handles_empty_dbversion_and_collects_tolino_cover_variants() {
        let dir = tempfile::tempdir().unwrap();
        let dev = dir.path().join("Tolino");
        std::fs::create_dir_all(dev.join(".kobo")).unwrap();
        let images = dev.join(".kobo-images");
        std::fs::create_dir_all(&images).unwrap();
        let db_path = dev.join(".kobo/KoboReader.sqlite");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             CREATE TABLE content (ContentID TEXT, BookID TEXT, ImageID TEXT, Accessibility INTEGER, IsDownloaded TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/a.b.epub', NULL, NULL, -1, 'true');",
        )
        .unwrap();

        let mut profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap()
            .clone();
        profile.usb_product = 0x5237;
        let root = dev.canonicalize().unwrap();

        // 0-row dbversion produces a clean unsupported-version error instead of QueryReturnedNoRows.
        let err = kobo(&root, &profile, Storage::Main, "a.b.epub")
            .err()
            .expect("empty dbversion must fail version guard");
        assert!(
            err.to_string()
                .contains("Unsupported Kobo database version 0"),
            "{err}"
        );

        conn.execute("INSERT INTO dbversion VALUES (208)", [])
            .unwrap();
        drop(conn);

        let v208 = images.join("file____mnt_onboard_a.b.epub");
        let v191 = images.join("file____mnt_onboard_a_b.epub.parsed");
        let v_old = images.join("file____mnt_onboard_a_b_epub - N3_FULL.parsed");
        for p in [&v208, &v191, &v_old] {
            std::fs::write(p, b"img").unwrap();
        }

        let plan = kobo(&root, &profile, Storage::Main, "a.b.epub").unwrap();
        let expected: std::collections::BTreeSet<_> = [&v208, &v191, &v_old]
            .into_iter()
            .map(|p| p.canonicalize().unwrap())
            .collect();
        let actual: std::collections::BTreeSet<_> = plan
            .files
            .iter()
            .map(|p| p.canonicalize().unwrap())
            .collect();
        assert_eq!(actual, expected);
        // Transactional prepare must not delete files before folder.rs commits the plan.
        assert!(v208.exists() && v191.exists() && v_old.exists());
    }

    #[test]
    fn kobo_main_removal_does_not_probe_kobo_ext_storage() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("KoboMain");
        std::fs::create_dir_all(main.join(".kobo")).unwrap();
        std::fs::create_dir_all(main.join(".kobo-images")).unwrap();
        // A regular file named koboExtStorage on Main storage must NOT abort removal.
        std::fs::write(main.join("koboExtStorage"), b"not a dir").unwrap();

        let db_path = main.join(".kobo/KoboReader.sqlite");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (175);
             CREATE TABLE content (ContentID TEXT, BookID TEXT, ImageID TEXT, Accessibility INTEGER, IsDownloaded TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/Dune.epub', NULL, 'img_dune', -1, 'true');
             INSERT INTO content VALUES ('file:///mnt/sd/Card.epub', NULL, 'img_card', -1, 'true');",
        )
        .unwrap();
        drop(conn);

        let main_cover = main.join(".kobo-images/img_dune - N3_FULL.parsed");
        std::fs::write(&main_cover, b"cover").unwrap();

        let mut profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap()
            .clone();
        let main_canon = main.canonicalize().unwrap();
        let plan = kobo(&main_canon, &profile, Storage::Main, "Dune.epub").unwrap();
        assert_eq!(plan.files, vec![main_cover.canonicalize().unwrap()]);
        drop(plan);

        // CardA still probes card_root/koboExtStorage/images-cache.
        let card = dir.path().join("KoboCard");
        std::fs::create_dir_all(card.join("koboExtStorage/images-cache")).unwrap();
        let card_cover = card.join("koboExtStorage/images-cache/img_card - N3_FULL.parsed");
        std::fs::write(&card_cover, b"card-cover").unwrap();
        profile.main_storage = Some(main_canon);
        let card_canon = card.canonicalize().unwrap();
        let card_plan = kobo(&card_canon, &profile, Storage::CardA, "Card.epub").unwrap();
        assert_eq!(card_plan.files, vec![card_cover.canonicalize().unwrap()]);
    }
}
