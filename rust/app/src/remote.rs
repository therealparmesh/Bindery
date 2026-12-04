//! Talk to the Content server's documented JSON library endpoints.
use super::{Result, display, flag, pop_value, source};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use url::Url;
struct Remote {
    base: Url,
    library: Option<String>,
    agent: ureq::Agent,
}
impl Remote {
    fn endpoint(&self, parts: &[&str]) -> Result<Url> {
        let mut url = self.base.clone();
        let mut path = url
            .path_segments_mut()
            .map_err(|_| "Invalid server address")?;
        path.pop_if_empty().extend(parts.iter());
        if let Some(library) = &self.library {
            path.push(library);
        }
        drop(path);
        Ok(url)
    }
    fn book(&self, id: i64) -> Result<Value> {
        Ok(self
            .agent
            .get(self.endpoint(&["ajax", "book", &id.to_string()])?.as_str())
            .call()?
            .body_mut()
            .read_json()?)
    }
    fn ids(&self, query: &str, limit: usize) -> Result<Vec<i64>> {
        let mut ids = Vec::new();
        while ids.len() < limit {
            let mut url = self.endpoint(&["ajax", "search"])?;
            let page = 100usize.min(limit - ids.len());
            url.query_pairs_mut()
                .append_pair("query", query)
                .append_pair("num", &page.to_string())
                .append_pair("offset", &ids.len().to_string())
                .append_pair("sort", "id");
            let data: Value = self
                .agent
                .get(url.as_str())
                .call()?
                .body_mut()
                .read_json()?;
            let batch = data["book_ids"]
                .as_array()
                .ok_or("Server did not return book IDs")?;
            ids.extend(
                batch
                    .iter()
                    .map(|v| v.as_i64().ok_or("Invalid book ID"))
                    .collect::<std::result::Result<Vec<_>, _>>()?,
            );
            if batch.len() < page
                || data["total_num"]
                    .as_u64()
                    .is_some_and(|n| ids.len() as u64 >= n)
            {
                break;
            }
        }
        Ok(ids)
    }
    fn post_file(&self, parts: &[&str], path: &Path) -> Result<Value> {
        Ok(self
            .agent
            .post(self.endpoint(parts)?.as_str())
            .header("Content-Type", "application/octet-stream")
            .send(&fs::File::open(path)?)?
            .body_mut()
            .read_json()?)
    }
    fn save_format(&self, dir: &Path, id: i64, fmt: &str) -> Result<()> {
        if !fmt.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || fmt.is_empty() {
            return Err("Invalid format returned by server".into());
        }
        let mut res = self
            .agent
            .get(self.endpoint(&["get", fmt, &id.to_string()])?.as_str())
            .call()?;
        let mut out = tempfile::NamedTempFile::new_in(dir)?;
        io::copy(&mut res.body_mut().as_reader(), out.as_file_mut())?;
        out.persist(dir.join(format!("{id}.{}", fmt.to_lowercase())))?;
        Ok(())
    }
}
pub fn run(server: &str, sub: &str, mut args: Vec<String>) -> Result<()> {
    let mut base = Url::parse(server)?;
    if base.host_str().is_none() || !matches!(base.scheme(), "http" | "https") {
        return Err("Invalid server address".into());
    }
    let library = base.fragment().map(str::to_owned);
    base.set_fragment(None);
    let remote = Remote {
        base,
        library,
        agent: ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .max_redirects(0)
                .timeout_global(Some(std::time::Duration::from_secs(60)))
                .build(),
        ),
    };
    match sub {
        "search" => println!(
            "{}",
            remote
                .ids(&args.join(" "), usize::MAX)?
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        "list" => {
            let machine = flag(&mut args, &["--for-machine"]);
            let fields = pop_value(&mut args, &["--fields", "-f"])?
                .unwrap_or_else(|| "id,title,authors".into());
            let search = pop_value(&mut args, &["--search", "-s"])?.unwrap_or_default();
            let limit = pop_value(&mut args, &["--limit"])?
                .map(|s| s.parse())
                .transpose()?
                .unwrap_or(usize::MAX);
            if !args.is_empty() {
                return Err("Unknown remote list option".into());
            }
            let mut rows = Vec::new();
            for id in remote.ids(&search, limit)? {
                let mut m = remote.book(id)?;
                m["id"] = id.into();
                if fields != "all" {
                    m.as_object_mut()
                        .ok_or("Invalid server metadata")?
                        .retain(|k, _| k == "id" || fields.split(',').any(|f| f.trim() == k));
                }
                rows.push(m);
            }
            if machine {
                println!("{}", serde_json::to_string(&rows)?);
            } else {
                println!("{}", fields.replace(',', "\t"));
                for m in rows {
                    println!(
                        "{}",
                        if fields == "all" {
                            m.to_string()
                        } else {
                            fields
                                .split(',')
                                .map(|f| display(&m[f.trim()]))
                                .collect::<Vec<_>>()
                                .join("\t")
                        }
                    );
                }
            }
        }
        "add" => {
            for arg in args {
                let p = Path::new(&arg);
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("Expected book filename")?;
                let val = remote.post_file(&["cdb", "add-book", "1", "1", name], p)?;
                println!("Added book id: {}", val["book_id"]);
            }
        }
        "show_metadata" => {
            let id = source(&args)?.parse()?;
            println!("{}", serde_json::to_string_pretty(&remote.book(id)?)?);
        }
        "set_metadata" => {
            let mut changes = serde_json::Map::new();
            let mut cover = None;
            while let Some(pair) = pop_value(&mut args, &["-f", "--field"])? {
                let (k, v) = pair.split_once(':').ok_or("Expected field:value")?;
                let value = match k {
                    "cover" => {
                        cover = Some(PathBuf::from(v));
                        continue;
                    }
                    "authors" => json!(calibre_catalogue::split_authors(v)),
                    "tags" | "languages" => json!(
                        v.split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                    ),
                    "identifiers" => Value::Object(
                        v.split(',')
                            .filter(|s| !s.is_empty())
                            .map(|pair| {
                                let (k, v) = pair.split_once(':').ok_or("Invalid identifier")?;
                                Ok((k.trim().to_owned(), v.trim().into()))
                            })
                            .collect::<Result<_>>()?,
                    ),
                    "rating" => json!(v.parse::<f64>()? * 2.),
                    "series_index" => json!(v.parse::<f64>()?),
                    _ => v.into(),
                };
                changes.insert(k.into(), value);
            }
            if args.len() != 1 {
                return Err("Specify one book ID".into());
            }
            let id = args[0].parse::<i64>()?.to_string();
            if cover.is_some() && !changes.is_empty() {
                return Err("Send the remote cover and field updates separately".into());
            }
            if let Some(p) = cover {
                remote.post_file(&["cdb", "set-cover", &id], &p)?;
            } else {
                remote
                    .agent
                    .post(remote.endpoint(&["cdb", "set-fields", &id])?.as_str())
                    .send_json(json!({"changes":changes,"loaded_book_ids":[]}))?;
            }
        }
        "export" => {
            let out = PathBuf::from(
                pop_value(&mut args, &["--to-dir"])?.ok_or("Specify --to-dir FOLDER")?,
            );
            let ids = if args.is_empty() {
                remote.ids("", usize::MAX)?
            } else {
                args.iter()
                    .flat_map(|v| v.split(','))
                    .map(str::parse)
                    .collect::<std::result::Result<Vec<i64>, _>>()?
            };
            fs::create_dir_all(&out)?;
            for id in ids {
                let m = remote.book(id)?;
                let dir = out.join(id.to_string());
                fs::create_dir_all(&dir)?;
                if !dir.canonicalize()?.starts_with(out.canonicalize()?) {
                    return Err("Invalid export directory".into());
                }
                for f in m["formats"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    remote.save_format(&dir, id, f)?;
                }
            }
        }
        "remove" => {
            let ids = args
                .iter()
                .flat_map(|a| a.split(','))
                .map(str::parse::<i64>)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let list = ids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",");
            remote
                .agent
                .post(remote.endpoint(&["cdb", "delete-books", &list])?.as_str())
                .header("Content-Type", "application/json")
                .send_empty()?;
        }
        _ => return Err(format!("{sub} requires a local library folder").into()),
    }
    Ok(())
}
