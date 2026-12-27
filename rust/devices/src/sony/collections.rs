//! Collection membership and ordering in the three calibre metadata management modes.
use super::author;
use crate::collections::{Rank, Rules};
use crate::{
    DeviceBook,
    folder::{self, Profile, Storage},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

pub(super) struct FirmwareBook {
    pub title: String,
    pub author: String,
    pub sort: String,
    pub size: i64,
    pub modified: i64,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub(super) time_offset: i64,
    pub(super) clock: super::XmlClock,
    pub(super) covers: BTreeMap<String, super::Artwork>,
    pub order: BTreeMap<String, Vec<String>>,
    pub remove: BTreeMap<String, Vec<String>>,
    pub(super) titles: BTreeMap<String, FirmwareBook>,
    pub(super) periodicals: BTreeMap<String, (String, chrono::DateTime<chrono::FixedOffset>)>,
}

// Sony uses the publication's name separately from the dated issue title.
pub(super) fn periodical(
    metadata: &Value,
) -> Option<(String, chrono::DateTime<chrono::FixedOffset>)> {
    let tags = metadata["tags"].as_array()?;
    if !tags.iter().any(|tag| tag == "News") {
        return None;
    }
    let raw_date = folder::device_timestamp_str(&metadata["pubdate"])?.trim();
    let date = chrono::DateTime::parse_from_rfc3339(raw_date)
        .ok()
        .or_else(|| folder::parse_device_timestamp(raw_date).map(|dt| dt.fixed_offset()))
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(raw_date, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|dt| dt.and_utc().fixed_offset())
        })?;
    if date.date_naive() < chrono::NaiveDate::from_ymd_opt(2010, 10, 17)? {
        return None;
    }
    let title = metadata["title"].as_str()?;
    let name = title
        .split_once('[')
        .map(|(name, _)| name.trim())
        .filter(|name| name.chars().count() >= 4)
        .or_else(|| {
            tags.iter()
                .filter_map(Value::as_str)
                .find(|tag| *tag != "News" && !tag.is_empty())
        })
        .unwrap_or(title);
    Some((name.into(), date))
}

fn plugboard_sorts(base: &Value, pb: &Value) -> (Option<String>, Option<String>) {
    let title_sort = pb["title_sort"]
        .as_str()
        .filter(|s| !s.is_empty() && Some(*s) != base["title_sort"].as_str())
        .or_else(|| {
            pb["title"]
                .as_str()
                .filter(|s| !s.is_empty() && Some(*s) != base["title"].as_str())
        })
        .map(str::to_owned);
    let author_sort = pb["author_sort"]
        .as_str()
        .filter(|s| !s.is_empty() && Some(*s) != base["author_sort"].as_str())
        .map(str::to_owned);
    (title_sort, author_sort)
}

pub(crate) struct Incoming<'a> {
    pub cached: &'a Value,
    pub library: &'a Value,
    pub device_db: &'a Value,
}

pub(crate) enum SyncTarget<'a> {
    Reconnect,
    Incoming(Incoming<'a>),
    Updated {
        paths: &'a BTreeSet<String>,
        records: &'a [Value],
    },
}

/// Keep firmware-only books and shelves; only this reader's previously derived
/// assignments are candidates for removal. Track those in the ordinary device cache.
pub(crate) fn plan(
    root: &Path,
    profile: &Profile,
    storage: Storage,
    settings: &Value,
    library: Option<&Path>,
    cache: &mut Vec<Value>,
    incoming: Option<Incoming<'_>>,
) -> io::Result<Plan> {
    let target = match incoming {
        Some(inc) => SyncTarget::Incoming(inc),
        None => SyncTarget::Reconnect,
    };
    plan_for(root, profile, storage, settings, library, cache, target)
}

pub(crate) fn plan_for(
    root: &Path,
    profile: &Profile,
    storage: Storage,
    settings: &Value,
    library: Option<&Path>,
    cache: &mut Vec<Value>,
    target: SyncTarget<'_>,
) -> io::Result<Plan> {
    let (incoming, force_paths, updated_by_path) = match target {
        SyncTarget::Reconnect => (None, None, BTreeMap::new()),
        SyncTarget::Incoming(inc) => (Some(inc), None, BTreeMap::new()),
        SyncTarget::Updated { paths, records } => {
            let map: BTreeMap<String, &Value> = records
                .iter()
                .filter_map(|rec| {
                    let path = crate::normalize_lpath(rec["lpath"].as_str()?);
                    paths.contains(&path).then_some((path, rec))
                })
                .collect();
            (None, Some(paths), map)
        }
    };
    let mode = folder::config_file("global.py.json")?;
    let rules = Rules::new(
        settings["extra_customization"][0]
            .as_str()
            .unwrap_or("series, tags"),
        &mode,
    )?;
    let mode = mode["manage_device_metadata"].as_str().unwrap_or("manual");
    let (mut actual, time_offset, clock) = if profile.config == "PRS505" {
        let (books, clock) = super::xml_inventory(root, storage)?;
        (books, 0, clock)
    } else {
        let (books, offset) = crate::device_db::sony_books(root)?;
        (books, offset, super::XmlClock::default())
    };
    let new_path = incoming
        .as_ref()
        .and_then(|inc| inc.cached["lpath"].as_str())
        .map(crate::normalize_lpath);
    if let (Some(path), Some(inc)) = (new_path.as_deref(), incoming.as_ref())
        && !actual.iter().any(|b| b.path == path)
    {
        actual.push(DeviceBook::from_metadata(inc.cached)?);
    }
    let refresh_covers = incoming.is_none() && settings["extra_customization"][2] == true;
    let db = if rules.auto || force_paths.is_some() {
        library
            .map(|p| {
                crate::folder::open_sqlite(
                    &p.join("metadata.db"),
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                )
                .map_err(io::Error::other)
            })
            .transpose()?
    } else {
        None
    };
    let boards = db
        .as_ref()
        .map(bindery_catalogue::plugboard::read)
        .transpose()
        .map_err(io::Error::other)?
        .unwrap_or_default();
    let stored = db
        .as_ref()
        .map(bindery_catalogue::template::Stored::read)
        .transpose()
        .map_err(io::Error::other)?;
    let mut touched = BTreeSet::new();
    let mut ranked: BTreeMap<String, Vec<(String, Rank)>> = BTreeMap::new();
    let mut plan = Plan {
        clock,
        time_offset,
        ..Plan::default()
    };
    let mut by_path: BTreeMap<String, usize> = cache
        .iter()
        .enumerate()
        .filter_map(|(i, v)| Some((crate::normalize_lpath(v["lpath"].as_str()?), i)))
        .collect();
    if let Some(path) = new_path.as_deref()
        && !by_path.contains_key(path)
    {
        by_path.insert(path.into(), cache.len());
        cache.push(json!({"lpath":path}));
    }
    // A rebuilt PRS-505 index can omit files still present in metadata.calibre.
    if profile.config == "PRS505" && rules.auto && incoming.is_none() {
        let indexed: BTreeSet<_> = actual.iter().map(|b| b.path.clone()).collect();
        for (path, &i) in &by_path {
            if !indexed.contains(path)
                && cache[i]["uuid"].as_str().is_some_and(|id| !id.is_empty())
                && Path::new(path)
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
                && let Ok(file) = folder::verify_no_symlinks_within(root, &root.join(path))
                && let Ok(meta) = file.metadata()
                && meta.is_file()
                && cache[i]["size"].as_u64() == Some(meta.len())
            {
                actual.push(DeviceBook::from_metadata(&cache[i])?);
            }
        }
    }
    for b in actual {
        let index = by_path.get(&b.path).copied();
        let old = index
            .map(|i| cache[i].clone())
            .unwrap_or_else(|| json!({"lpath":b.path,"title":b.title,"authors":b.authors}));
        let known = old["uuid"].as_str().is_some();
        let mut m = old.clone();
        let mut refresh = false;
        let mut incoming_pb: Option<(&Value, &Value)> = None;
        let forced = force_paths.is_some_and(|paths| paths.contains(&b.path));
        if let Some(inc) = incoming.as_ref()
            && new_path.as_deref() == Some(b.path.as_str())
        {
            m = inc.cached.clone();
            incoming_pb = Some((inc.library, inc.device_db));
            refresh = true;
        } else if (rules.auto || forced)
            && let (Some(db), Some(lib), Some(uuid)) =
                (&db, library, old["uuid"].as_str().filter(|s| !s.is_empty()))
        {
            use rusqlite::OptionalExtension;
            let id = db
                .query_row(
                    "SELECT id,path FROM books WHERE uuid=? COLLATE NOCASE",
                    [uuid],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(io::Error::other)?;
            if let Some((id, dir)) = id {
                let fields = bindery_catalogue::metadata(lib, id).map_err(io::Error::other)?;
                if refresh_covers
                    && let Ok(dir) = folder::verify_no_symlinks_within(lib, &lib.join(dir))
                {
                    plan.covers
                        .insert(b.path.clone(), super::Artwork::new(&dir, &fields));
                }
                folder::apply_library_metadata(&mut m, &fields, lib, id)?;
                refresh = true;
            }
        } else if forced {
            if let Some(updated) = updated_by_path.get(&b.path)
                && let (Some(dst), Some(src)) = (m.as_object_mut(), updated.as_object())
            {
                for (k, v) in src {
                    if !matches!(k.as_str(), "device_collections" | "_rune_sony_collections") {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            refresh = true;
        }
        let (pb_sorts, pb_meta) = if let Some((base, pb)) = incoming_pb {
            // Use the pre-computed device_db plugboard evaluated against untransformed
            // library metadata so format + device_db plugboards never double-apply.
            (plugboard_sorts(base, pb), None)
        } else if refresh {
            let pb = folder::apply_device_plugboard(
                &m,
                &boards,
                "device_db",
                &profile.config,
                stored.as_ref(),
            )?;
            (plugboard_sorts(&m, &pb), Some(pb))
        } else {
            ((None, None), None)
        };
        if let Some(ts) = pb_sorts.0 {
            m["_pb_title_sort"] = json!(ts);
        }
        if let Some(asort) = pb_sorts.1 {
            m["_pb_author_sort"] = json!(asort);
        }
        let previous: BTreeSet<String> = old["_rune_sony_collections"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_else(|| {
                if known {
                    rules.groups(&old, &[], true).into_keys().collect()
                } else {
                    BTreeSet::new()
                }
            });
        let erase = refresh && mode != "manual";
        let kept: Vec<_> = b
            .collections
            .iter()
            .filter(|n| !erase || !previous.contains(*n))
            .cloned()
            .collect();
        let groups = rules.groups(&m, &kept, refresh);
        if erase {
            for name in b
                .collections
                .iter()
                .filter(|n| previous.contains(*n) && !groups.contains_key(*n))
            {
                plan.remove
                    .entry(name.clone())
                    .or_default()
                    .push(b.path.clone());
            }
        }
        if refresh {
            if b.path.to_ascii_lowercase().ends_with(".epub")
                && let Some(issue) = periodical(&m)
            {
                plan.periodicals.insert(b.path.clone(), issue);
            }
            let generated = rules.groups(&m, &[], true);
            m["_rune_sony_collections"] = json!(generated.keys().collect::<Vec<_>>());
            if (rules.auto || forced) && new_path.as_deref() != Some(b.path.as_str()) {
                let file = root.join(&b.path).metadata()?;
                let pb = pb_meta.as_ref().unwrap_or(&m);
                let title = pb["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Unknown");
                plan.titles.insert(
                    b.path.clone(),
                    FirmwareBook {
                        title: title.into(),
                        author: author(pb, settings, profile.config == "PRST1"),
                        sort: pb["title_sort"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| bindery_catalogue::title_sort(title)),
                        size: i64::try_from(file.len()).map_err(io::Error::other)?,
                        modified: chrono::DateTime::<chrono::Utc>::from(file.modified()?)
                            .timestamp_millis()
                            .checked_add(time_offset)
                            .ok_or_else(|| {
                                io::Error::other("Sony modification date is out of range")
                            })?,
                    },
                );
            }
        }
        if let Some(obj) = m.as_object_mut() {
            obj.remove("_pb_title_sort");
            obj.remove("_pb_author_sort");
        }
        if let Some(i) = index
            && (known || refresh)
        {
            m["device_collections"] = json!(groups.keys().collect::<Vec<_>>());
            cache[i] = m;
        }
        for (name, rank) in groups {
            if known
                || refresh
                || rules
                    .fields
                    .iter()
                    .any(|f| f.split_once(':').is_some_and(|(_, v)| v.trim() == name))
            {
                touched.insert(name.clone());
            }
            ranked.entry(name).or_default().push((b.path.clone(), rank));
        }
    }
    for (name, mut items) in ranked {
        if !touched.contains(&name) {
            continue;
        }
        items.sort_by(|a, b| rules.compare(&a.1, &b.1));
        plan.order
            .insert(name, items.into_iter().map(|r| r.0).collect());
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodical_parses_calibre_jsoncodec_datetime_and_naive_dates() {
        let codec = json!({
            "title": "The Economist [Jan 2024]",
            "tags": ["News"],
            "pubdate": {
                "__class__": "datetime.datetime",
                "__value__": "2024-01-15T00:00:00+00:00"
            }
        });
        let (name, dt) = periodical(&codec).expect("JSONCodec datetime must parse");
        assert_eq!(name, "The Economist");
        assert_eq!(dt.format("%Y-%m-%d").to_string(), "2024-01-15");

        let naive_dt = json!({
            "title": "Nature [Feb 2024]",
            "tags": ["News"],
            "pubdate": "2024-02-20 08:30:00"
        });
        let (name2, dt2) =
            periodical(&naive_dt).expect("space-separated naive datetime must parse");
        assert_eq!(name2, "Nature");
        assert_eq!(dt2.format("%Y-%m-%d").to_string(), "2024-02-20");

        let naive_date = json!({
            "title": "New Yorker [Mar 2024]",
            "tags": ["News"],
            "pubdate": "2024-03-05"
        });
        let (name3, dt3) = periodical(&naive_date).expect("YYYY-MM-DD naive date must parse");
        assert_eq!(name3, "New Yorker");
        assert_eq!(dt3.format("%Y-%m-%d").to_string(), "2024-03-05");
    }
}
