//! Calibredb's bounded MessagePack/JSON RPC protocol, including calibre extension objects.
use super::{header, response};
use crate::{Result, library::Library};
use rmpv::Value as V;
use serde_json::{Value as J, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
};
use tiny_http::{Request, Response};
const MIME: &str = "application/x-msgpack";
const CANARY: &str = "jPoAv3zOyHvQ5JFNYg4hJ9";
fn bin(v: &V) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    rmpv::encode::write_value(&mut b, v)?;
    Ok(b)
}
fn unpack(b: &[u8]) -> Result<V> {
    let mut r = Cursor::new(b);
    let value = rmpv::decode::read_value_with_max_depth(&mut r, 64)?;
    if r.position() != b.len() as u64 {
        return Err("Unexpected trailing data".into());
    }
    Ok(value)
}
fn from_json(v: &J) -> Result<V> {
    if let Some(code) = v.get(CANARY).and_then(J::as_i64) {
        return Ok(V::Ext(code.try_into()?, bin(&from_json(&v["v"])?)?));
    }
    Ok(match v {
        J::Object(m) => V::Map(
            m.iter()
                .map(|(k, x)| Ok((k.as_str().into(), from_json(x)?)))
                .collect::<Result<_>>()?,
        ),
        J::Array(a) => V::Array(a.iter().map(from_json).collect::<Result<_>>()?),
        _ => rmpv::ext::to_value(v)?,
    })
}
fn to_json(v: &V) -> Result<J> {
    Ok(match v {
        V::Ext(c, b) => json!({CANARY:c,"v":to_json(&unpack(b)?)?}),
        V::Map(m) => J::Object(
            m.iter()
                .map(|(k, v)| {
                    Ok((
                        k.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| k.to_string()),
                        to_json(v)?,
                    ))
                })
                .collect::<Result<_>>()?,
        ),
        V::Array(a) => J::Array(a.iter().map(to_json).collect::<Result<_>>()?),
        V::Binary(b) => J::String(String::from_utf8(b.clone())?),
        _ => rmpv::ext::from_value(v.clone())?,
    })
}
fn text(v: &V) -> Result<&str> {
    v.as_str().ok_or_else(|| "Expected text argument".into())
}
fn seq(v: &V) -> Result<&Vec<V>> {
    v.as_array().ok_or_else(|| "Expected argument array".into())
}
fn id(v: &V) -> Result<i64> {
    v.as_i64().ok_or_else(|| "Expected book ID".into())
}
fn wrapper(c: i8, v: V) -> Result<V> {
    Ok(V::Ext(c, bin(&v)?))
}
fn expanded(v: &V) -> Result<V> {
    match v {
        V::Ext(_, b) => unpack(b),
        _ => Ok(v.clone()),
    }
}
fn linksafe(fmt: &str) -> Result<String> {
    if fmt.is_empty()
        || fmt.len() > 16
        || !fmt.bytes().all(|b| b.is_ascii_alphanumeric())
        || fmt.eq_ignore_ascii_case("recipe")
    {
        return Err("Invalid ebook format".into());
    }
    Ok(fmt.to_lowercase())
}
fn upload(v: &V, dir: &Path, fmt: &str) -> Result<PathBuf> {
    let fmt = linksafe(fmt)?;
    let data = seq(v)?;
    let filename = data
        .first()
        .and_then(V::as_str)
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .and_then(|n| Path::new(n).file_stem())
        .and_then(|n| n.to_str())
        .unwrap_or("book");
    let name = filename
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_.".contains(*c))
        .take(110)
        .collect::<String>();
    let dest = dir.join(format!("{name}.{fmt}"));
    let Some(V::Binary(b)) = data.get(1) else {
        return Err("Expected uploaded ebook bytes".into());
    };
    fs::write(&dest, b)?;
    Ok(dest)
}
fn field(k: &str, v: &V) -> Result<String> {
    let val = expanded(v)?;
    Ok(match &val {
        V::Nil => String::new(),
        V::String(_) => text(&val)?.to_owned(),
        V::Array(a) => a
            .iter()
            .map(|x| text(x).map(str::to_owned))
            .collect::<Result<Vec<_>>>()?
            .join(if k == "authors" { " & " } else { ", " }),
        V::Map(m) if k == "identifiers" => m
            .iter()
            .map(|(k, v)| Ok(format!("{}:{}", text(k)?, text(v)?)))
            .collect::<Result<Vec<_>>>()?
            .join(", "),
        _ if k == "rating" => (val
            .as_f64()
            .or_else(|| val.as_i64().map(|n| n as f64))
            .ok_or("Invalid rating")?
            / 2.)
            .to_string(),
        _ => val.to_string(),
    })
}
fn meta(root: &Path, id: i64) -> Result<V> {
    let m = crate::metadata_with_definitions(root, id, true)?;
    let mut map = Vec::new();
    for (k, v) in m.as_object().ok_or("Missing metadata")? {
        if k.starts_with('#')
            || matches!(
                k.as_str(),
                "path" | "has_cover" | "cover" | "id" | "formats"
            )
        {
            continue;
        }
        if matches!(k.as_str(), "series" | "series_index")
            && m["series"].as_str().unwrap_or_default().is_empty()
        {
            continue;
        }
        let mut value = from_json(v)?;
        if matches!(k.as_str(), "timestamp" | "pubdate" | "last_modified") && v.is_string() {
            value = wrapper(0, value)?;
        }
        if k == "rating"
            && let Some(n) = v.as_f64()
        {
            value = (2. * n).into()
        }
        map.push((k.as_str().into(), value));
    }
    wrapper(2, V::Map(map))
}
fn data_files(root: &Path, dir: &Path) -> Result<Vec<V>> {
    let book = crate::journal::path_inside(root, dir)?;
    let data = book.join("data");
    if !data.try_exists()? {
        return Ok(vec![]);
    }
    let data = crate::journal::path_inside(&book, Path::new("data"))?;
    let mut files = Vec::new();
    let mut pending = vec![data];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let info = entry.file_type()?;
            if info.is_dir() {
                pending.push(entry.path());
            } else if info.is_file() {
                let path = entry.path();
                let relative = path.strip_prefix(&book)?;
                if let Some(name) = relative.to_str() {
                    files.push(V::from(name.replace('\\', "/")));
                }
            }
        }
    }
    files.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    Ok(files)
}
fn list(root: &Path, lib: &Library, a: &[V]) -> Result<V> {
    let [fields, sort, ascending, search, limit, ..] = a else {
        return Err("Invalid list arguments".into());
    };
    let mut fields = seq(fields)?
        .iter()
        .map(|v| text(v).map(str::to_owned))
        .collect::<Result<Vec<_>>>()?;
    if fields.iter().any(|s| s == "all") {
        fields="id title authors author_sort publisher rating timestamp size tags comments series series_index formats isbn uuid pubdate cover last_modified identifiers languages".split_whitespace().map(str::to_owned).collect();
    }
    if fields.iter().any(|s| s == "template") {
        return Err("Templates are unavailable over RPC".into());
    }
    let filter = lib.search_checked(search.as_str().unwrap_or(""))?;
    let mut ids = lib
        .books
        .iter()
        .filter(|b| filter.matches(b))
        .map(|b| b.id)
        .collect::<Vec<_>>();
    let mut meta = crate::metadata_for_books(root, ids.iter().copied())?;
    let sorting = sort.as_str().unwrap_or("id").split(',').collect::<Vec<_>>();
    meta.sort_by(|a, b| {
        for key in &sorting {
            let av = &a[*key];
            let bv = &b[*key];
            let ord = if let (Some(x), Some(y)) = (av.as_f64(), bv.as_f64()) {
                x.total_cmp(&y)
            } else {
                av.to_string()
                    .to_lowercase()
                    .cmp(&bv.to_string().to_lowercase())
            };
            if ord.is_ne() {
                return if ascending.as_bool().unwrap_or(true) {
                    ord
                } else {
                    ord.reverse()
                };
            }
        }
        std::cmp::Ordering::Equal
    });
    if let Some(n) = limit.as_i64().filter(|n| *n >= 0) {
        meta.truncate(n as usize)
    }
    ids = meta.iter().filter_map(|m| m["id"].as_i64()).collect();
    let mut data = Vec::new();
    let mut metadata = Vec::new();
    for key in &fields {
        if key == "id" {
            continue;
        }
        let k = key.replace('*', "#");
        let dt = if matches!(k.as_str(), "timestamp" | "pubdate" | "last_modified") {
            "datetime"
        } else {
            "text"
        };
        let multi = matches!(
            k.as_str(),
            "tags" | "formats" | "authors" | "identifiers" | "languages"
        );
        let spec = json!({"datatype":dt,"is_multiple":if multi{json!({"list_to_ui":", "})}else{json!(false)}});
        metadata.push((k.as_str().into(), from_json(&spec)?));
        let vals = meta
            .iter()
            .zip(&ids)
            .map(|(m, i)| {
                let mut value = m.get(&k).cloned().unwrap_or(J::Null);
                if k == "isbn" {
                    value = m["identifiers"]["isbn"].clone();
                }
                if k == "rating"
                    && let Some(n) = value.as_f64()
                {
                    value = json!(n * 2.)
                }
                let mut v = from_json(&value)?;
                if dt == "datetime" && value.is_string() {
                    v = wrapper(0, v)?
                }
                Ok(((*i).into(), v))
            })
            .collect::<Result<_>>()?;
        data.push((k.as_str().into(), V::Map(vals)));
    }
    Ok(V::Map(vec![
        (
            "book_ids".into(),
            V::Array(ids.into_iter().map(V::from).collect()),
        ),
        (
            "fields".into(),
            V::Array(fields.into_iter().map(V::from).collect()),
        ),
        ("metadata".into(), V::Map(metadata)),
        ("data".into(), V::Map(data)),
    ]))
}
fn run(root: &Path, lib: &Library, op: &str, a: &[V]) -> Result<V> {
    match (op, a) {
        ("search", [query]) => {
            let q = lib.search_checked(text(query)?)?;
            Ok(V::Array(
                lib.books
                    .iter()
                    .filter(|b| q.matches(b))
                    .map(|b| b.id.into())
                    .collect(),
            ))
        }
        ("list", _) => list(root, lib, a),
        ("show_metadata", [i]) => meta(root, id(i)?),
        ("add", [action, data]) if action.as_str() == Some("empty") => {
            let data = expanded(data)?;
            let mut info = crate::metadata::Import::default();
            for (k, v) in data.as_map().ok_or("Expected book metadata")? {
                let key = text(k)?;
                if v.is_nil() {
                    continue;
                }
                match key {
                    "title" => info.title = text(v)?.into(),
                    "authors" => {
                        info.authors = seq(v)?
                            .iter()
                            .map(|a| text(a).map(str::to_owned))
                            .collect::<Result<_>>()?
                    }
                    "tags" | "publisher" | "series" | "series_index" | "identifiers"
                    | "languages" | "comments" => {
                        info.fields.insert(key.into(), field(key, v)?);
                    }
                    "cover_data" => {
                        if let Some(V::Binary(data)) = v.as_array().and_then(|a| a.get(1)) {
                            info.cover = Some(data.to_vec());
                        }
                    }
                    _ => (),
                }
            }
            let n = crate::metadata::add_checked(root, None, &info, false)?;
            Ok(V::Array(vec![
                V::Array(n.into_iter().map(V::from).collect()),
                n.is_none().into(),
            ]))
        }
        ("saved_searches", [action]) if action.as_str() == Some("list") => {
            from_json(&json!(&lib.saved_searches))
        }
        ("saved_searches", [action, name]) if action.as_str() == Some("remove") => {
            crate::saved::update(root, text(name)?, None)?;
            Ok(V::Nil)
        }
        ("saved_searches", [action, name, expression]) if action.as_str() == Some("add") => {
            let q = text(expression)?;
            if !super::supported_access_filter(&lib.search(q)) {
                return Err("Unsupported remote search expression".into());
            }
            crate::saved::update(root, text(name)?, Some(q))?;
            Ok(V::Nil)
        }
        ("trash", [action]) if matches!(action.as_str(), Some("list" | "empty")) => {
            from_json(&crate::trash::execute(root, text(action)?, &Default::default(), false)?)
        }
        ("trash", [action, values, formats]) if matches!(action.as_str(), Some("restore" | "delete")) => {
            let ids = seq(values)?.iter().map(id).collect::<Result<_>>()?;
            from_json(&crate::trash::execute(root,text(action)?,&ids,formats.as_bool().ok_or("Invalid trash category")?)?)
        }
        ("data_files", args) => Ok(super::attachments::execute(root,args)),
        ("remove_format", [i, fmt]) => {
            crate::remove_format(root, id(i)?, text(fmt)?)?;
            Ok(V::Nil)
        }
        ("add_format", [i, source, fmt, replace]) => {
            let n = id(i)?;
            let format = text(fmt)?;
            let replace = replace.as_bool().ok_or("Invalid replace flag")?;
            if let Some(name) = format.strip_prefix(".EXTRA_DATA_FILE:data/") {
                let store = crate::data_files::BookData::open(root, n)?;
                return Ok(store.attach(name, super::attachments::upload(source)?, replace)?.into());
            }
            let ext = linksafe(format)?;
            let has = lib
                .books
                .iter()
                .find(|b| b.id == n)
                .ok_or("Unknown book")?
                .formats
                .iter()
                .any(|f| f.name.eq_ignore_ascii_case(&ext));
            if has && !replace {
                return Ok(false.into());
            }
            let tmp = tempfile::tempdir()?;
            let src = upload(source, tmp.path(), &ext)?;
            crate::attach_format(root, n, &src, true)?;
            Ok(true.into())
        }
        (
            "add",
            [
                action,
                data,
                _,
                fmt,
                dups,
                title,
                authors,
                isbn,
                tags,
                series,
                index,
                cover,
                identifiers,
                languages,
                merge,
                ..,
            ],
        ) if action.as_str() == Some("book") => {
            if !matches!(merge.as_str(), Some("disabled") | None) {
                return Err("This automatic merge policy is unsupported".into());
            }
            let tmp = tempfile::tempdir()?;
            let src = upload(data, tmp.path(), text(fmt)?)?;
            let (mut m, _) = crate::metadata::read_import(&src);
            if let Some(t) = title.as_str() {
                m.title = t.into()
            }
            if let Some(a) = authors.as_array().filter(|a| !a.is_empty()) {
                m.authors = a
                    .iter()
                    .map(|v| text(v).map(str::to_owned))
                    .collect::<Result<_>>()?
            }
            for (k, v) in [
                ("tags", tags),
                ("series", series),
                ("identifiers", identifiers),
                ("languages", languages),
            ] {
                let x = field(k, v)?;
                if !x.is_empty() {
                    m.fields.insert(k.into(), x);
                }
            }
            if !series.is_nil() {
                m.fields
                    .insert("series_index".into(), field("series_index", index)?);
            }
            if let Some(n) = isbn.as_str() {
                let ids = m.fields.entry("identifiers".into()).or_default();
                if !ids.is_empty() {
                    ids.push_str(", ")
                }
                ids.push_str(&format!("isbn:{n}"))
            }
            if let Some(V::Binary(b)) = cover.as_array().and_then(|a| a.get(1)) {
                m.cover = Some(b.clone())
            }
            let n = crate::metadata::add_checked(
                root,
                Some(&src),
                &m,
                dups.as_bool().unwrap_or(false),
            )?;
            Ok(V::Array(vec![
                V::Array(n.into_iter().map(V::from).collect()),
                V::Array(vec![]),
                n.is_none().into(),
                m.title.into(),
            ]))
        }
        ("remove", [ids, permanent]) => {
            if permanent.as_bool() == Some(true) {
                return Err("Permanent remote deletion is unsupported".into());
            }
            for n in seq(&expanded(ids)?)? {
                crate::remove(root, id(n)?)?;
            }
            Ok(V::Nil)
        }
        ("set_metadata", [action]) if action.as_str() == Some("field_metadata") => {
            let fields = crate::custom::device_fields(root, None)?;
            let mut terms = serde_json::Map::new();
            let mut labels = serde_json::Map::new();
            for (key, descriptor) in &fields {
                if let Some(label) = descriptor["label"].as_str() {
                    labels.insert(label.to_owned(), key.as_str().into());
                }
                for term in descriptor["search_terms"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(J::as_str)
                {
                    terms.insert(term.to_string(), key.as_str().into());
                }
            }
            wrapper(
                3,
                from_json(
                    &json!({"custom_fields":fields,"search_term_map":terms,"custom_label_to_key_map":labels,"user_categories":{},"search_categories":{}}),
                )?,
            )
        }
        ("set_metadata", [action, i, changes])
            if matches!(action.as_str(), Some("fields" | "opf")) =>
        {
            let n = id(i)?;
            let mut fields = BTreeMap::new();
            let changes = expanded(changes)?;
            let pairs: Vec<_> = if let Some(m) = changes.as_map() {
                m.iter().map(|(k, v)| (k, v)).collect()
            } else {
                seq(&changes)?
                    .iter()
                    .map(|r| {
                        let [k, v] = seq(r)?.as_slice() else {
                            return Err("Invalid metadata pair".into());
                        };
                        Ok((k, v))
                    })
                    .collect::<Result<_>>()?
            };
            let mut cover = None;
            for (k, v) in pairs {
                let k = text(k)?;
                if matches!(k, "cover" | "cover_data") {
                    if let Some(V::Binary(bytes)) = v.as_array().and_then(|a| a.get(1)) {
                        cover = Some(Some(bytes.as_slice()))
                    } else if v.is_nil() {
                        cover = Some(None)
                    }
                    continue;
                }
                if matches!(
                    k,
                    "uuid"
                        | "id"
                        | "application_id"
                        | "user_metadata"
                        | "author_link_map"
                        | "author_sort_map"
                ) {
                    continue;
                }
                fields.insert(k.to_owned(), field(k, v)?);
            }
            crate::edit(root, n, &fields, cover)?;
            meta(root, n)
        }
        ("export", [action]) if action.as_str() == Some("all_ids") => {
            Ok(V::Array(lib.books.iter().map(|b| b.id.into()).collect()))
        }
        ("export", [action, i, rest @ ..]) => {
            let n = id(i)?;
            let b = lib.books.iter().find(|b| b.id == n).ok_or("Unknown book")?;
            match text(action)? {
                "setup" => {
                    let formats = rest
                        .first()
                        .and_then(V::as_str)
                        .unwrap_or("all")
                        .to_lowercase();
                    let chosen = b
                        .formats
                        .iter()
                        .map(|f| f.name.to_lowercase())
                        .filter(|f| formats == "all" || formats.split(',').any(|s| s.trim() == f))
                        .map(V::from)
                        .collect();
                    let mut rules = crate::plugboard::for_library(root)?;
                    rules["extra_files_for_export"] = json!(data_files(root, &b.directory)?.iter().filter_map(V::as_str).collect::<Vec<_>>());
                    Ok(V::Array(vec![
                        meta(root, n)?,
                        from_json(&rules)?,
                        V::Array(chosen),
                        "library".into(),
                        V::Array(vec![]),
                    ]))
                }
                "cover" => Ok(b
                    .cover(root)
                    .and_then(|p| p.canonicalize().ok())
                    .filter(|p| p.starts_with(root))
                    .and_then(|p| fs::read(p).ok())
                    .map(V::Binary)
                    .unwrap_or(V::Nil)),
                "extra_file" => {
                    let relative = Path::new(text(rest.first().ok_or("Missing data filename")?)?);
                    if !relative.starts_with("data")
                        || !relative
                            .components()
                            .all(|c| matches!(c, std::path::Component::Normal(_)))
                    {
                        return Err("Invalid book data filename".into());
                    }
                    let book = crate::journal::path_inside(root, &b.directory)?;
                    let path = crate::journal::path_inside(&book, relative)?;
                    Ok(V::Binary(fs::read(path)?))
                }
                "fmt" => {
                    let ext = text(rest.first().ok_or("Missing format")?)?;
                    let f = b
                        .formats
                        .iter()
                        .find(|f| f.name.eq_ignore_ascii_case(ext))
                        .ok_or("Missing format")?;
                    let p = b.file(root, f)?.canonicalize()?;
                    if !p.starts_with(root) {
                        return Err("Invalid format path".into());
                    }
                    Ok(V::Binary(fs::read(p)?))
                }
                _ => Err("Unsupported export action".into()),
            }
        }
        _ => Err("Unsupported remote command or arguments".into()),
    }
}
pub(super) fn respond(
    mut req: Request,
    root: &Path,
    lib: &Library,
    name: &str,
    version: &str,
) -> Result<()> {
    if version != "0" {
        return response(req, 404, "Unavailable command version".into(), "text/plain");
    }
    let msg = req
        .headers()
        .iter()
        .any(|h| h.field.equiv("Content-Type") && h.value.as_str().split(';').next() == Some(MIME));
    let output = req
        .headers()
        .iter()
        .any(|h| h.field.equiv("Accept") && h.value.as_str().contains(MIME));
    if !msg
        && !req.headers().iter().any(|h| {
            h.field.equiv("Content-Type") && h.value.as_str().starts_with("application/json")
        })
    {
        return response(
            req,
            400,
            "Expected MessagePack or JSON".into(),
            "text/plain",
        );
    }
    const MAX: u64 = 128 * 1024 * 1024;
    let mut raw = Vec::new();
    req.as_reader().take(MAX + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX {
        return response(req, 413, "Request is too large".into(), "text/plain");
    }
    let data = if msg {
        unpack(&raw)
    } else {
        serde_json::from_slice(&raw)
            .map_err(Into::into)
            .and_then(|v| from_json(&v))
    };
    let Ok(data) = data else {
        return response(req, 400, "Invalid encoded arguments".into(), "text/plain");
    };
    let result = match seq(&data).and_then(|a| run(root, lib, name, a)) {
        Ok(v) => V::Map(vec![("result".into(), v)]),
        Err(e) => V::Map(vec![
            ("err".into(), e.to_string().into()),
            ("tb".into(), "".into()),
        ]),
    };
    if output {
        req.respond(Response::from_data(bin(&result)?).with_header(header(MIME)))?;
        Ok(())
    } else {
        response(req, 200, to_json(&result)?.to_string(), "application/json")
    }
}
