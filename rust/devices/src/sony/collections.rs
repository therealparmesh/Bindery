//! Collection membership and ordering in the three calibre metadata management modes.
use super::author;
use crate::{
    DeviceBook,
    folder::{self, Profile, Storage},
};
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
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
    pub(super) periodicals: BTreeMap<String, (String, i64)>,
}

// PRS-T1 uses the publication's name separately from the dated issue title.
pub(super) fn periodical(metadata: &Value) -> Option<(String, i64)> {
    let tags = metadata["tags"].as_array()?;
    if !tags.iter().any(|tag| tag == "News") {
        return None;
    }
    let date = chrono::DateTime::parse_from_rfc3339(metadata["pubdate"].as_str()?).ok()?;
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
    // calibre uses time.mktime on the issue's local wall-clock fields.
    let published = date
        .naive_local()
        .and_local_timezone(chrono::Local)
        .earliest()?;
    Some((name.into(), published.timestamp() * 1000))
}

struct Rules {
    fields: Vec<String>,
    tweaks: Value,
    auto: bool,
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
fn names(v: &Value) -> Vec<String> {
    if let Some(a) = v.as_array() {
        a.iter().map(text).filter(|s| !s.is_empty()).collect()
    } else {
        let s = text(v);
        if s.is_empty() { vec![] } else { vec![s] }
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

type Rank = (Value, String);
impl Rules {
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
    fn groups(&self, m: &Value, existing: &[String], derive: bool) -> BTreeMap<String, Rank> {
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
            for val in names(value(m, &key)) {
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
                let series = key == "series"
                    || custom["datatype"] == "series"
                    || self.fields.iter().any(|s| s == "series") && m["series"] == val.as_str();
                if self.auto
                    && let Some(sort) = self.sort_field(&key)
                {
                    out.insert(name, (value(m, sort).clone(), title.into()));
                } else if series {
                    out.insert(
                        name,
                        (value(m, &format!("{key}_index")).clone(), title.into()),
                    );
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

fn compare(collator: &icu_collator::CollatorBorrowed<'_>, a: &Rank, b: &Rank) -> Ordering {
    let order = value_rank(&a.0)
        .cmp(&value_rank(&b.0))
        .then_with(|| match (&a.0, &b.0) {
            (Value::Null, Value::Null) => Ordering::Equal,
            (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
            (Value::Number(x), Value::Number(y)) => x
                .as_f64()
                .unwrap_or(f64::NAN)
                .total_cmp(&y.as_f64().unwrap_or(f64::NAN)),
            (Value::String(x), Value::String(y)) => collator.compare(x, y),
            _ => Ordering::Equal,
        });
    order.then_with(|| a.1.cmp(&b.1))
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
    incoming: Option<&Value>,
) -> io::Result<Plan> {
    let mode = folder::config_file("global.py.json")?;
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
        prefs.numeric_ordering = Some(icu_collator::preferences::CollationNumericOrdering::True);
    }
    let mut opts = icu_collator::options::CollatorOptions::default();
    opts.strength = Some(icu_collator::options::Strength::Secondary);
    let collator = icu_collator::Collator::try_new(prefs, opts).map_err(io::Error::other)?;
    let mode = mode["manage_device_metadata"].as_str().unwrap_or("manual");
    let rules = Rules {
        fields: settings["extra_customization"][0]
            .as_str()
            .unwrap_or("series, tags")
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        auto: mode == "on_connect",
        tweaks,
    };
    let (mut actual, time_offset, clock) = if profile.config == "PRS505" {
        let (books, clock) = super::xml_inventory(root, storage)?;
        (books, 0, clock)
    } else {
        let (books, offset) = crate::device_db::sony_books(root)?;
        (books, offset, super::XmlClock::default())
    };
    let new_path = incoming.and_then(|v| v["lpath"].as_str());
    if let (Some(path), Some(meta)) = (new_path, incoming)
        && !actual.iter().any(|b| b.path == path)
    {
        actual.push(DeviceBook::from_metadata(meta)?);
    }
    let refresh_covers = incoming.is_none() && settings["extra_customization"][2] == true;
    let db = if rules.auto {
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
        .filter_map(|(i, v)| Some((v["lpath"].as_str()?.into(), i)))
        .collect();
    if let Some(path) = new_path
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
        if let Some(meta) = incoming
            && new_path == Some(&b.path)
        {
            m = meta.clone();
            refresh = true;
        } else if let (Some(db), Some(lib), Some(uuid)) =
            (&db, library, old["uuid"].as_str().filter(|s| !s.is_empty()))
        {
            use rusqlite::OptionalExtension;
            let id = db
                .query_row("SELECT id,path FROM books WHERE uuid=?", [uuid], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })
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
                for k in [
                    "title",
                    "title_sort",
                    "authors",
                    "author_sort",
                    "tags",
                    "languages",
                    "identifiers",
                ] {
                    m[k] = fields[k].clone();
                }
                for k in ["series", "publisher", "comments"] {
                    m[k] = match fields[k].as_str() {
                        Some(s) if !s.trim().is_empty() => Value::String(s.to_owned()),
                        _ => Value::Null,
                    };
                }
                m["series_index"] = if m["series"].is_null() {
                    Value::Null
                } else {
                    fields["series_index"].clone()
                };
                for k in ["pubdate", "last_modified"] {
                    m[k] = Value::String(folder::format_sqlite_timestamp(
                        fields[k].as_str().map(str::to_owned),
                    ));
                }
                m["rating"] = fields["rating"]
                    .as_f64()
                    .filter(|&r| r > 0.0)
                    .map_or(Value::Null, |r| serde_json::json!((r * 2.0).round() as i64));
                m["user_metadata"] = Value::Object(
                    bindery_catalogue::custom::device_fields(lib, Some(id))
                        .map_err(io::Error::other)?,
                );
                refresh = true;
            }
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
            if profile.config == "PRST1"
                && b.path.to_ascii_lowercase().ends_with(".epub")
                && let Some(issue) = periodical(&m)
            {
                plan.periodicals.insert(b.path.clone(), issue);
            }
            let generated = rules.groups(&m, &[], true);
            m["_rune_sony_collections"] = json!(generated.keys().collect::<Vec<_>>());
            if rules.auto && new_path != Some(b.path.as_str()) {
                let file = root.join(&b.path).metadata()?;
                let m = bindery_catalogue::plugboard::apply_with_stored(
                    &m,
                    &boards,
                    "device_db",
                    &profile.config,
                    stored.as_ref(),
                )
                .map_err(io::Error::other)?;
                let title = m["title"].as_str().unwrap_or("Unknown");
                plan.titles.insert(
                    b.path.clone(),
                    FirmwareBook {
                        title: title.into(),
                        author: author(&m, settings, profile.config == "PRST1"),
                        sort: m["title_sort"]
                            .as_str()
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
        items.sort_by(|a, b| compare(&collator, &a.1, &b.1));
        plan.order
            .insert(name, items.into_iter().map(|r| r.0).collect());
    }
    Ok(plan)
}
