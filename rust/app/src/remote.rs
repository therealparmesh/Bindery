//! Talk to the Content server's documented JSON library endpoints.
use super::{Result, display, flag, pop_value, source};
use base64::{Engine, engine::general_purpose::STANDARD};
use digest_auth::{AuthContext, HttpMethod, WwwAuthenticateHeader};
use serde_json::{Value, json};
use std::{cell::RefCell, io::Read};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use url::Url;
enum Credentials {
    Basic(String),
    Digest {
        username: String,
        password: String,
        prompt: Box<RefCell<WwwAuthenticateHeader>>,
    },
}

pub(crate) struct Remote {
    base: Url,
    credentials: Option<Credentials>,
    library: Option<String>,
    agent: ureq::Agent,
}
impl Remote {
    fn authorize<B>(
        &self,
        url: &Url,
        method: &str,
        request: ureq::RequestBuilder<B>,
    ) -> Result<ureq::RequestBuilder<B>> {
        let Some(creds) = &self.credentials else {
            return Ok(request);
        };
        let h = match creds {
            Credentials::Basic(v) => format!("Basic {v}"),
            Credentials::Digest {
                username,
                password,
                prompt,
            } => {
                let uri = &url[url::Position::BeforePath..url::Position::AfterQuery];
                let ctx = AuthContext::new_with_method(
                    username.as_str(),
                    password.as_str(),
                    uri,
                    None::<&[u8]>,
                    HttpMethod(method.into()),
                );
                prompt.borrow_mut().respond(&ctx)?.to_string()
            }
        };
        Ok(request.header("Authorization", h))
    }
    fn get(&self, url: Url) -> Result<ureq::RequestBuilder<ureq::typestate::WithoutBody>> {
        self.authorize(&url, "GET", self.agent.get(url.as_str()))
    }
    fn post(&self, url: Url) -> Result<ureq::RequestBuilder<ureq::typestate::WithBody>> {
        self.authorize(&url, "POST", self.agent.post(url.as_str()))
    }
    fn login(&mut self, user: String, pw: String) -> Result<()> {
        let root = self.base.join(&format!(
            "{}/ajax/library-info",
            self.base.path().trim_end_matches('/')
        ))?;
        let r = self
            .agent
            .get(root.as_str())
            .config()
            .http_status_as_error(false)
            .build()
            .call()?;
        match r.status().as_u16() {
            200 => return Ok(()),
            401 => (),
            n => return Err(format!("Server returned {n} while checking credentials").into()),
        }
        let mut auth = None;
        for h in r.headers().get_all("WWW-Authenticate") {
            let v = h.to_str()?;
            if v.to_ascii_lowercase().starts_with("digest ") {
                auth = Some(Credentials::Digest {
                    username: user.clone(),
                    password: pw.clone(),
                    prompt: Box::new(RefCell::new(digest_auth::parse(v)?)),
                });
                break;
            }
            if v.to_ascii_lowercase().starts_with("basic ") {
                auth = Some(Credentials::Basic(STANDARD.encode(format!("{user}:{pw}"))));
            }
        }
        self.credentials = Some(auth.ok_or("No supported authentication challenge")?);
        Ok(())
    }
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
    fn command_url(&self, command: &str) -> Result<Url> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| "Invalid server address")?
            .pop_if_empty()
            .extend(["cdb", "cmd", command, "0"]);
        if let Some(lib) = &self.library {
            url.query_pairs_mut().append_pair("library_id", lib);
        }
        Ok(url)
    }
    pub(crate) fn binary_command(
        &self,
        command: &str,
        args: Vec<rmpv::Value>,
    ) -> Result<rmpv::Value> {
        const MIME: &str = "application/x-msgpack";
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &rmpv::Value::Array(args))?;
        let mut response = self
            .post(self.command_url(command)?)?
            .header("Content-Type", MIME)
            .header("Accept", MIME)
            .send(&bytes[..])?;
        let bytes = response
            .body_mut()
            .with_config()
            .limit(128 * 1024 * 1024)
            .read_to_vec()?;
        let envelope = rmpv::decode::read_value_with_max_depth(&mut bytes.as_slice(), 64)?;
        if let Some(err) = envelope["err"].as_str() {
            return Err(err.to_owned().into());
        }
        Ok(envelope["result"].clone())
    }
    fn export_data_files(&self, dir: &Path, id: i64, selected: &str) -> Result<()> {
        use rmpv::Value as V;
        let setup =
            self.binary_command("export", vec!["setup".into(), id.into(), selected.into()])?;
        let extra = &setup[1]["extra_files_for_export"];
        if extra.is_nil() {
            return Ok(());
        }
        for item in extra.as_array().ok_or("Invalid export attachment list")? {
            let name = item.as_str().ok_or("Invalid export data filename")?;
            let reply = self.binary_command(
                "export",
                vec!["extra_file".into(), id.into(), name.into(), V::Nil],
            )?;
            let contents = reply.as_slice().ok_or("Invalid attachment download")?;
            calibre_catalogue::data_files::export_file(dir, name, contents)?;
        }
        Ok(())
    }
    fn rpc(&self, command: &str, args: &Value) -> Result<Value> {
        let url = self.command_url(command)?;
        let data: Value = self
            .post(url)?
            .header("Accept", "application/json")
            .send_json(args)?
            .body_mut()
            .read_json()?;
        if let Some(error) = data["err"].as_str() {
            return Err(error.to_string().into());
        }
        data.get("result")
            .cloned()
            .ok_or_else(|| "Invalid server command response".into())
    }
    fn book(&self, id: i64) -> Result<Value> {
        Ok(self
            .get(self.endpoint(&["ajax", "book", &id.to_string()])?)?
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
            let data: Value = self.get(url)?.call()?.body_mut().read_json()?;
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
            .post(self.endpoint(parts)?)?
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
            .get(self.endpoint(&["get", fmt, &id.to_string()])?)?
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
    if !base.username().is_empty() || base.password().is_some() {
        return Err("Use --username and --password for server credentials".into());
    }
    let username = pop_value(&mut args, &["--username"])?;
    let mut password = pop_value(&mut args, &["--password"])?;
    if let Some(pw) = password.as_mut() {
        if pw == "<stdin>" {
            pw.clear();
            std::io::stdin().read_to_string(pw)?;
            pw.truncate(pw.trim_end().len());
        } else if let Some(path) = pw.strip_prefix("<f:").and_then(|p| p.strip_suffix('>')) {
            *pw = fs::read_to_string(path)?.trim_end().to_owned();
        }
    }
    let timeout = pop_value(&mut args, &["--timeout"])?
        .map(|n| n.parse::<u64>())
        .transpose()?
        .unwrap_or(60);
    let mut remote = Remote {
        credentials: None,
        base,
        library,
        agent: ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .max_redirects(0)
                .timeout_global(Some(std::time::Duration::from_secs(timeout)))
                .build(),
        ),
    };
    match (username, password) {
        (Some(user), Some(pw)) => remote.login(user, pw)?,
        (None, None) => (),
        _ => return Err("Supply both a username and password".into()),
    }
    if remote.library.as_deref() == Some("-") {
        remote.library = None;
        let info: Value = remote
            .get(remote.endpoint(&["ajax", "library-info"])?)?
            .call()?
            .body_mut()
            .read_json()?;
        let map = info["library_map"]
            .as_object()
            .ok_or("Invalid library map")?;
        if let Some(first) = info["default_library"].as_str() {
            println!("{first}");
            for n in map.keys().filter(|k| *k != first) {
                println!("{n}")
            }
        }
        return Ok(());
    }
    match sub {
        "saved_searches" => {
            if args.is_empty() {
                args.push("list".into());
            }
            let value = remote.rpc("saved_searches", &json!(args))?;
            match args
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice()
            {
                ["list"] => {
                    for (name, query) in value.as_object().ok_or("Invalid saved search list")? {
                        println!(
                            "Name: {name}\nSearch string: {}\n",
                            query.as_str().unwrap_or_default()
                        );
                    }
                }
                ["add", name, _] => println!("{name} added"),
                ["remove", name] => println!("{name} removed"),
                _ => return Err("Invalid saved_searches arguments".into()),
            }
        }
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
                    .post(remote.endpoint(&["cdb", "set-fields", &id])?)?
                    .send_json(json!({"changes":changes,"loaded_book_ids":[]}))?;
            }
        }
        "export" => {
            let export_data = !flag(&mut args, &["--dont-save-extra-files"]);
            let selected = pop_value(&mut args, &["--formats"])?.unwrap_or_else(|| "all".into());
            let all = flag(&mut args, &["--all"]);
            let out = PathBuf::from(
                pop_value(&mut args, &["--to-dir"])?.ok_or("Specify --to-dir FOLDER")?,
            );
            let ids = if all || args.is_empty() {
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
                    if selected.eq_ignore_ascii_case("all") || selected.split(',').any(|s| s.trim().eq_ignore_ascii_case(f)) {
                        remote.save_format(&dir, id, f)?;
                    }
                }
                if export_data {
                    remote.export_data_files(&dir, id, &selected)?;
                }
            }
        }
        "trash" => crate::trash::run(args, |action, ids, formats| {
            let fields = if matches!(action, "list" | "empty") { json!([action]) } else { json!([action, ids, formats]) };
            remote.rpc("trash", &fields)
        })?,
        "add_format" => crate::data_files::add_format(crate::data_files::Backend::Server(&remote),args)?,
        "data_files" => crate::data_files::run(crate::data_files::Backend::Server(&remote),args)?,
        "remove_format" => {
            let [id, format] = args.as_slice() else {return Err("Usage: calibredb remove_format BOOK_ID FORMAT".into())};
            remote.rpc("remove_format", &json!([id.parse::<i64>()?, format.to_uppercase()]))?;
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
                .post(remote.endpoint(&["cdb", "delete-books", &list])?)?
                .header("Content-Type", "application/json")
                .send_empty()?;
        }
        _ => return Err(format!("{sub} requires a local library folder").into()),
    }
    Ok(())
}
