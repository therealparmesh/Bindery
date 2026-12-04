//! JSON endpoints shared with calibre's Content server.
use crate::{Result, library::Library};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, io::Read, path::Path};
use tiny_http::Request;

pub(crate) fn book(root: &Path, id: i64, library: &str, prefix: &str) -> Result<Value> {
    let library =
        percent_encoding::utf8_percent_encode(library, percent_encoding::NON_ALPHANUMERIC);
    let mut m = crate::metadata(root, id)?;
    let formats = m["formats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|v| v.to_ascii_lowercase())
        .collect::<Vec<_>>();
    m["book_id"] = id.into();
    m["format_metadata"] = Value::Object(
        formats
            .iter()
            .map(|f| {
                (
                    f.to_uppercase(),
                    json!({"path":format!("{prefix}/get/{f}/{id}/{library}")}),
                )
            })
            .collect(),
    );
    if m["has_cover"] == true {
        m["cover"] = format!("{prefix}/get/cover/{id}/{library}").into();
        m["thumbnail"] = format!("{prefix}/get/thumb/{id}/{library}").into();
    }
    Ok(m)
}
fn bytes(req: &mut Request, limit: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    req.as_reader().take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err("Request is too large".into());
    }
    Ok(data)
}
pub(crate) fn change(
    req: &mut Request,
    root: &Path,
    parts: &[&str],
    library: &str,
    prefix: &str,
) -> Result<Value> {
    const IMAGE_LIMIT: u64 = 64 * 1024 * 1024;
    match parts {
        ["cdb", "set-fields", id, ..] => {
            let id = id.parse()?;
            let data: Value = serde_json::from_slice(&bytes(req, IMAGE_LIMIT)?)?;
            let mut fields = BTreeMap::new();
            for (key, val) in data["changes"]
                .as_object()
                .ok_or("Expected changes object")?
            {
                let value = match (key.as_str(), val) {
                    ("rating", v) => {
                        (v.as_f64().ok_or("Expected numeric rating")? / 2.).to_string()
                    }
                    ("identifiers", Value::Object(map)) => map
                        .iter()
                        .map(|(k, v)| {
                            Ok(format!("{k}:{}", v.as_str().ok_or("Invalid identifier")?))
                        })
                        .collect::<Result<Vec<_>>>()?
                        .join(", "),
                    ("authors", Value::Array(values)) => values
                        .iter()
                        .map(|v| Ok(v.as_str().ok_or("Expected author name")?.replace('&', "&&")))
                        .collect::<Result<Vec<_>>>()?
                        .join(" & "),
                    (_, Value::Array(values)) => values
                        .iter()
                        .map(|v| v.as_str().ok_or("Expected text"))
                        .collect::<std::result::Result<Vec<_>, _>>()?
                        .join(", "),
                    (_, Value::String(v)) => v.clone(),
                    (_, Value::Null) => String::new(),
                    (_, Value::Number(v)) => v.to_string(),
                    (_, Value::Bool(v)) => v.to_string(),
                    _ => return Err(format!("Invalid value for {key}").into()),
                };
                fields.insert(key.to_owned(), value);
            }
            crate::edit(root, id, &fields, None)?;
            Ok(json!({id.to_string():book(root,id,library,prefix)?}))
        }
        ["cdb", "set-cover", id, ..] => {
            let id = id.parse()?;
            crate::edit(
                root,
                id,
                &BTreeMap::new(),
                Some(Some(&bytes(req, IMAGE_LIMIT)?)),
            )?;
            Ok(json!([id]))
        }
        ["cdb", "delete-books", ids, ..] => {
            let ids = ids
                .split(',')
                .map(str::parse::<i64>)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for id in ids {
                crate::remove(root, id)?;
            }
            Ok(json!({}))
        }
        ["cdb", "add-book", job, duplicates, name, ..] => {
            let name = percent_encoding::percent_decode_str(name).decode_utf8()?;
            let name = name.as_ref();
            if name.is_empty()
                || name.contains(['/', '\\', ':', '\0'])
                || Path::new(name).file_name() != Some(name.as_ref())
            {
                return Err("Invalid book filename".into());
            }
            let temp = tempfile::tempdir()?;
            let source = temp.path().join(name);
            let mut file = fs::File::create_new(&source)?;
            const LIMIT: u64 = 500 * 1024 * 1024;
            if std::io::copy(&mut req.as_reader().take(LIMIT + 1), &mut file)? > LIMIT {
                return Err("Book upload exceeds 500 MiB".into());
            }
            drop(file);
            let (info, _) = crate::metadata::read_import(&source);
            let allow_matches = matches!(*duplicates, "y" | "1");
            let result = crate::metadata::add_checked(root, Some(&source), &info, allow_matches)?;
            let mut answer = json!({"filename":name,"id":job,"title":info.title,"authors":info.authors,"languages":info.fields.get("languages").map(|s|s.split(',').map(str::trim).collect::<Vec<_>>()).unwrap_or_default()});
            match result {
                Some(id) => {
                    answer["book_id"] = id.into();
                }
                None => {
                    answer["duplicates"] = json!([{"title":info.title,"authors":info.authors}]);
                }
            }
            Ok(answer)
        }
        _ => Err("Unknown library operation".into()),
    }
}
pub(crate) fn search(lib: &Library, url: &url::Url, library_id: &str, prefix: &str) -> Value {
    let params: BTreeMap<_, _> = url.query_pairs().collect();
    let value = |key: &str| params.get(key).map(|v| v.as_ref()).unwrap_or_default();
    let query = value("query");
    let offset = value("offset").parse().unwrap_or(0);
    let num = value("num").parse::<usize>().unwrap_or(100);
    let filter = lib.search(query);
    let vl = value("vl");
    let effective = lib.virtual_library(vl);
    let mut items: Vec<_> = lib.books.iter().filter(|b| effective.matches(b)).collect();
    let num_books_without_search = items.len();
    items.retain(|b| filter.matches(b));
    let sort = if value("sort").is_empty() {
        "title"
    } else {
        value("sort")
    };
    match sort {
        "id" => items.sort_by_key(|b| b.id),
        "authors" | "author_sort" => {
            items.sort_by_cached_key(|b| b.authors.join(" & ").to_lowercase())
        }
        "series" => items.sort_by_cached_key(|b| b.series.as_deref().unwrap_or("").to_lowercase()),
        _ => (),
    }
    if value("sort_order") == "desc" {
        items.reverse();
    }
    let ids = items
        .iter()
        .skip(offset)
        .take(num)
        .map(|b| b.id)
        .collect::<Vec<_>>();
    json!({"total_num":items.len(),"sort_order":if value("sort_order")=="desc"{"desc"}else{"asc"},"offset":offset,"num":ids.len(),"sort":sort,"query":query,"base_url":format!("{prefix}/ajax/search/{library_id}"),"book_ids":ids,"library_id":library_id,"vl":vl,"num_books_without_search":num_books_without_search})
}
