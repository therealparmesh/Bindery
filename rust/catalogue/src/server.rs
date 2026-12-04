//! HTTP book downloads, an OPDS acquisition catalogue and optional loopback catalogue writes.
pub mod accounts;
mod attachments;
mod auth;
mod bonjour;
mod rpc;
use crate::{
    Result,
    library::{Book, Library},
};
use accounts::{Restriction, Users};
use auth::Auth;
pub use auth::Scheme;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use tiny_http::{Header, Method, Request, Response, Server};
use url::Url;

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
fn mime(s: &str) -> &'static str {
    match s {
        "EPUB" => "application/epub+zip",
        "PDF" => "application/pdf",
        "TXT" => "text/plain",
        "HTML" | "HTM" => "text/html",
        "MOBI" => "application/x-mobipocket-ebook",
        "AZW3" | "AZW" => "application/vnd.amazon.ebook",
        "FB2" => "application/x-fictionbook+xml",
        "CBZ" => "application/vnd.comicbook+zip",
        "CBR" => "application/vnd.comicbook-rar",
        _ => "application/octet-stream",
    }
}
fn header(kind: &str) -> Header {
    Header::from_bytes("Content-Type", kind).expect("fixed MIME header")
}
fn response(req: Request, status: u16, body: String, kind: &str) -> Result<()> {
    req.respond(
        Response::from_string(body)
            .with_status_code(status)
            .with_header(header(kind)),
    )?;
    Ok(())
}
fn entry(book: &Book, library: &str, prefix: &str) -> String {
    let mut x = format!(
        "<entry><id>urn:calibre:book:{}</id><title>{}</title><updated>{}</updated>",
        book.id,
        xml(&book.title),
        xml(&book.modified)
    );
    for a in &book.authors {
        x += &format!("<author><name>{}</name></author>", xml(a))
    }
    for t in &book.tags {
        x += &format!("<category term=\"{}\"/>", xml(t))
    }
    // Stock OPDS has no registered acquisition MIME type for KEPUB.
    for f in book.formats.iter().filter(|f| f.name != "KEPUB") {
        x += &format!(
            "<link rel=\"http://opds-spec.org/acquisition\" type=\"{}\" href=\"{prefix}/get/{}/{}?library_id={library}\"/>",
            mime(&f.name),
            xml(&f.name),
            book.id
        )
    }
    x += "</entry>";
    x
}
/// A single byte range is sufficient for reader download resumption.
fn byte_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let last = size.checked_sub(1)?;
    if start.is_empty() {
        let length = end.parse::<u64>().ok()?;
        return (length > 0).then_some((size.saturating_sub(length), last));
    }
    let start = start.parse::<u64>().ok()?;
    let end = if end.is_empty() {
        last
    } else {
        end.parse::<u64>().ok()?.min(last)
    };
    (start <= end).then_some((start, end))
}
/// The stock content server gives Kobo Touch browsers a compound download
/// name for a KEPUB attachment. Its library format and media type stay the same.
fn book_disposition(book: &Book, ext: &str, req: &Request, url: &Url) -> Header {
    let short = |v: &str| {
        let value = if v.is_empty() { "Unknown" } else { v };
        value.chars().take(30).collect::<String>()
    };
    let name = format!(
        "{} - {}_{}.{}",
        short(&book.title),
        short(&book.authors.join(" & ")),
        book.id,
        ext.to_ascii_lowercase()
    );
    let clean = |v: &str| {
        let mut s = v
            .chars()
            .map(|c| {
                if c < ' ' || r#"\|?*<":>+/"#.contains(c) {
                    '_'
                } else if c.is_whitespace() {
                    ' '
                } else {
                    c
                }
            })
            .collect::<String>()
            .trim()
            .replace("..", "_");
        if s.starts_with('.') {
            s.replace_range(..1, "_");
        }
        s
    };
    let mut ascii = clean(&deunicode::deunicode(&name));
    let mut encoded = String::new();
    for byte in clean(&name).bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(&mut encoded, "%{byte:02X}").expect("writing to String");
        }
    }
    let kobo = ext == "KEPUB"
        && req
            .headers()
            .iter()
            .any(|h| h.field.equiv("User-Agent") && h.value.as_str().contains("Kobo Touch"));
    if kobo {
        ascii = ascii.replace('!', "_") + ".epub";
        encoded.push_str(".epub");
    }
    let disposition = url
        .query_pairs()
        .find(|(k, _)| k == "content_disposition")
        .map(|(_, v)| {
            v.chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || "./-".contains(c) {
                        c
                    } else {
                        '-'
                    }
                })
                .collect()
        })
        .unwrap_or_else(|| "attachment".to_owned());
    Header::from_bytes(
        "Content-Disposition",
        format!("{disposition}; filename=\"{ascii}\"; filename*=utf-8''{encoded}"),
    )
    .expect("ASCII filename")
}

fn send_file(req: Request, mut file: File, kind: &str, disposition: Option<Header>) -> Result<()> {
    let size = file.metadata()?.len();
    let mut headers = vec![
        header(kind),
        Header::from_bytes("Accept-Ranges", "bytes").unwrap(),
    ];
    headers.extend(disposition);
    let (status, length) =
        if let Some(requested) = req.headers().iter().find(|h| h.field.equiv("Range")) {
            let Some((start, end)) = byte_range(requested.value.as_str(), size) else {
                let h = Header::from_bytes("Content-Range", format!("bytes */{size}")).unwrap();
                req.respond(Response::empty(416).with_header(h))?;
                return Ok(());
            };
            file.seek(SeekFrom::Start(start))?;
            headers.push(
                Header::from_bytes("Content-Range", format!("bytes {start}-{end}/{size}")).unwrap(),
            );
            (206, end - start + 1)
        } else {
            (200, size)
        };
    req.respond(Response::new(
        status.into(),
        headers,
        file.take(length),
        Some(usize::try_from(length)?),
        None,
    ))?;
    Ok(())
}
pub fn tls_config(cert: &Path, key: &Path) -> Result<tiny_http::SslConfig> {
    Ok(tiny_http::SslConfig {
        certificate: std::fs::read(cert)?,
        private_key: std::fs::read(key)?,
    })
}
fn supported_access_filter(q: &crate::search::Search) -> bool {
    use crate::search::Search;
    match q {
        Search::All | Search::None => false,
        Search::Not(a) => supported_access_filter(a),
        Search::And(a, b) | Search::Or(a, b) => {
            supported_access_filter(a) && supported_access_filter(b)
        }
        Search::Term(field, value) => {
            matches!(
                field.as_str(),
                "" | "all"
                    | "tags"
                    | "tag"
                    | "authors"
                    | "author"
                    | "title"
                    | "id"
                    | "formats"
                    | "format"
                    | "series"
                    | "publisher"
                    | "languages"
                    | "language"
                    | "comments"
                    | "comment"
                    | "isbn"
                    | "identifier"
                    | "identifiers"
            ) && !value.trim_start_matches('=').is_empty()
                && !value.starts_with(['~', '<', '>'])
                && (field != "id" || value.trim_start_matches('=').parse::<i64>().is_ok())
        }
    }
}
fn browser_write_allowed(req: &Request, ctx: &Context, authenticated: bool) -> bool {
    let header_value = |name: &'static str| {
        req.headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str())
    };
    let origin = header_value("Origin");
    let site = header_value("Sec-Fetch-Site");
    (origin.is_none() && site.is_none())
        || (authenticated
            && site.is_none_or(|s| s == "same-origin")
            && origin.is_none_or(|o| {
                let scheme = if ctx.secure { "https" } else { "http" };
                header_value("Host")
                    .and_then(|h| Url::parse(&format!("{scheme}://{h}")).ok())
                    .is_some_and(|u| u.origin().ascii_serialization().eq_ignore_ascii_case(o))
            }))
}
struct Catalogue {
    id: String,
    name: String,
    root: PathBuf,
}
#[derive(Clone)]
pub struct FeedOptions {
    pub url_prefix: String,
    pub max_opds_items: usize,
    pub num_per_page: usize,
}
impl Default for FeedOptions {
    fn default() -> Self {
        Self {
            url_prefix: String::new(),
            max_opds_items: 30,
            num_per_page: 50,
        }
    }
}
struct Context {
    feed: FeedOptions,
    libraries: Vec<Catalogue>,
    auth: Option<Auth>,
    local_writes: bool,
    address: SocketAddr,
    secure: bool,
}
fn library_arg<'a>(parts: &[&'a str]) -> Option<&'a str> {
    let i = match parts {
        ["get", ..]
        | ["ajax", "book", ..]
        | ["cdb", "set-fields" | "set-cover" | "delete-books", ..] => 3,
        ["ajax", "books" | "search", ..] => 2,
        ["cdb", "add-book", ..] => 5,
        _ => return None,
    };
    parts.get(i).copied()
}
fn serve(mut req: Request, ctx: &Context) -> Result<()> {
    let url = Url::parse("http://localhost")?.join(req.url())?;
    let prefix = &ctx.feed.url_prefix;
    let path = url
        .path()
        .strip_prefix(prefix.as_str())
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        .unwrap_or(url.path());
    let parts: Vec<_> = path.trim_matches('/').split('/').collect();
    let account = if let Some(auth) = &ctx.auth {
        match auth.check(&req) {
            Ok(Some(a)) => Some(a),
            Ok(None) => {
                let h = Header::from_bytes("WWW-Authenticate", auth.challenge()).unwrap();
                req.respond(
                    Response::from_string("Authentication required")
                        .with_status_code(401)
                        .with_header(h),
                )?;
                return Ok(());
            }
            Err(_) => {
                return response(
                    req,
                    503,
                    "Cannot read account settings".into(),
                    "text/plain",
                );
            }
        }
    } else {
        None
    };
    if parts == ["users", "change-pw"] && req.method() == &Method::Post {
        let Some((auth, user)) = ctx.auth.as_ref().zip(account.as_ref()) else {
            return response(req, 403, "Authentication required".into(), "text/plain");
        };
        if !browser_write_allowed(&req, ctx, true)
            || !auth.users.change_set_password(&user.name, "show")?
        {
            return response(req, 403, "Password changes are denied".into(), "text/plain");
        }
        let mut data = Vec::new();
        req.as_reader().take(65537).read_to_end(&mut data)?;
        let result = (|| -> Result<()> {
            if data.len() > 65536 {
                return Err("Request too large".into());
            }
            let v: serde_json::Value = serde_json::from_slice(&data)?;
            auth.users.change_own_password(
                &user.name,
                v["oldpw"].as_str().ok_or("Expected old password")?,
                v["newpw"].as_str().ok_or("Expected new password")?,
            )
        })();
        return match result {
            Ok(()) => response(
                req,
                200,
                format!("password for {} changed", user.name),
                "text/plain",
            ),
            Err(e) => response(req, 400, e.to_string(), "text/plain"),
        };
    }
    let unrestricted = Restriction::default();
    let restrictions = account
        .as_ref()
        .map(|a| &a.restrictions)
        .unwrap_or(&unrestricted);
    let libraries = ctx
        .libraries
        .iter()
        .filter(|l| restrictions.allows(&l.name))
        .collect::<Vec<_>>();
    if parts == ["ajax", "library-info"] && matches!(req.method(), Method::Get | Method::Head) {
        let map = libraries
            .iter()
            .map(|l| (l.id.clone(), l.name.clone().into()))
            .collect::<serde_json::Map<_, _>>();
        return response(req,200,serde_json::json!({"library_map":map,"default_library":libraries.first().map(|l|&l.id)}).to_string(),"application/json");
    }
    let requested = url
        .query_pairs()
        .find(|(k, _)| k == "library_id")
        .map(|(_, v)| v.into_owned())
        .or_else(|| {
            library_arg(&parts).map(|s| {
                percent_encoding::percent_decode_str(s)
                    .decode_utf8_lossy()
                    .into_owned()
            })
        });
    let selected = match requested.as_deref() {
        Some(id) => libraries.iter().find(|l| l.id == id).copied(),
        None => libraries.first().copied(),
    };
    let Some(selected) = selected else {
        return response(req, 404, "Library not found".into(), "text/plain");
    };
    let root = selected.root.as_path();
    let filter = restrictions.filter(&selected.name);
    let mut lib = Library::open(root)?;
    if let Some(query) = filter {
        let restriction = lib.search(query);
        if !supported_access_filter(&restriction) {
            return response(
                req,
                403,
                "This account has an unsupported book-access filter".into(),
                "text/plain",
            );
        }
        lib.books.retain(|b| restriction.matches(b));
    }
    if req.method() == &Method::Post {
        let rpc = matches!(parts.as_slice(), ["cdb", "cmd", _, _]);
        let readonly_rpc =
            rpc && matches!(parts[2], "search" | "list" | "show_metadata" | "export");
        if filter.is_some() {
            return response(
                req,
                403,
                "The command interface is disabled for per-library search restrictions".into(),
                "text/plain",
            );
        }
        let local = ctx.local_writes
            && req.remote_addr().is_some_and(|a| a.ip().is_loopback())
            && req.headers().iter().any(|h| {
                h.field.equiv("Host")
                    && (h.value.as_str() == ctx.address.to_string()
                        || h.value.as_str() == format!("localhost:{}", ctx.address.port()))
            });
        let browser_ok = browser_write_allowed(&req, ctx, account.is_some());
        if !readonly_rpc && (!browser_ok || !account.as_ref().map(|u| !u.readonly).unwrap_or(local))
        {
            return response(req, 403, "Write access denied".into(), "text/plain");
        }
        if rpc {
            return rpc::respond(req, root, &lib, parts[2], parts[3]);
        }
        return match crate::remote::change(&mut req, root, &parts, &selected.id, prefix) {
            Ok(value) => response(req, 200, value.to_string(), "application/json"),
            Err(e) => response(req, 400, e.to_string(), "text/plain"),
        };
    }
    if !matches!(req.method(), Method::Get | Method::Head) {
        return response(req, 405, "Unsupported method".into(), "text/plain");
    }
    if let ["get", format, id, ..] = parts.as_slice() {
        let Some(book) = id
            .parse::<i64>()
            .ok()
            .and_then(|id| lib.books.iter().find(|b| b.id == id))
        else {
            return response(req, 404, "Book not found".into(), "text/plain");
        };
        let ext = format.to_ascii_uppercase();
        if ext == "OPF" {
            return response(
                req,
                200,
                String::from_utf8(crate::backup_opf(root, book.id)?)?,
                "application/oebps-package+xml; charset=UTF-8",
            );
        }
        let path = if ext == "COVER" || ext == "THUMB" {
            book.cover(root)
        } else {
            book.formats
                .iter()
                .find(|f| f.name == ext)
                .and_then(|f| book.file(root, f).ok())
        };
        if let Some(p) = path
            && let Ok(p) = p.canonicalize()
            && p.starts_with(root)
            && let Ok(file) = File::open(&p)
        {
            let kind = if matches!(ext.as_str(), "COVER" | "THUMB") {
                "image/jpeg"
            } else {
                mime(&ext)
            };
            let disposition = (!matches!(ext.as_str(), "COVER" | "THUMB"))
                .then(|| book_disposition(book, &ext, &req, &url));
            return send_file(req, file, kind, disposition);
        }
        return response(req, 404, "Format unavailable".into(), "text/plain");
    }
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    if let ["ajax", "book", id, ..] = parts.as_slice() {
        if let Some(b) = id
            .parse::<i64>()
            .ok()
            .and_then(|id| lib.books.iter().find(|b| b.id == id))
        {
            return response(
                req,
                200,
                crate::remote::book(root, b.id, &selected.id, prefix)?.to_string(),
                "application/json",
            );
        }
        return response(req, 404, "Book not found".into(), "text/plain");
    }
    if parts.starts_with(&["ajax", "search"]) {
        return response(
            req,
            200,
            crate::remote::search(&lib, &url).to_string(),
            "application/json",
        );
    }
    if parts.starts_with(&["ajax", "books"]) {
        let ids = url.query_pairs().find(|(k, _)| k == "ids").map(|(_, v)| {
            v.split(',')
                .filter_map(|s| s.parse::<i64>().ok())
                .collect::<std::collections::HashSet<_>>()
        });
        let mut map = serde_json::Map::new();
        for b in lib
            .books
            .iter()
            .filter(|b| ids.as_ref().is_none_or(|v| v.contains(&b.id)))
        {
            map.insert(
                b.id.to_string(),
                crate::remote::book(root, b.id, &selected.id, prefix)?,
            );
        }
        return response(
            req,
            200,
            serde_json::Value::Object(map).to_string(),
            "application/json",
        );
    }
    let prefix = xml(prefix);
    let library = url::form_urlencoded::byte_serialize(selected.id.as_bytes()).collect::<String>();
    if parts == ["opds", "opensearch.xml"] {
        return response(
            req,
            200,
            format!(
                "<?xml version=\"1.0\"?><OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\"><ShortName>Library</ShortName><Description>Search books</Description><Url type=\"application/atom+xml\" template=\"{prefix}/opds/search?library_id={library}&amp;q={{searchTerms}}\"/></OpenSearchDescription>"
            ),
            "application/opensearchdescription+xml",
        );
    }
    let opds_search = matches!(parts.as_slice(), ["opds", "search"] | ["opds", "search", _]);
    let query = if let ["opds", "search", terms] = parts.as_slice() {
        percent_encoding::percent_decode_str(&terms.replace('+', " "))
            .decode_utf8_lossy()
            .to_lowercase()
    } else {
        url.query_pairs()
            .find(|(k, _)| k == "q" || k == "query")
            .map(|(_, v)| v.to_lowercase())
            .unwrap_or_default()
    };
    let opds = opds_search || parts == ["opds"];
    let page_size = if opds {
        ctx.feed.max_opds_items
    } else {
        ctx.feed.num_per_page
    };
    let offset = match url.query_pairs().find(|(k, _)| k == "offset") {
        None => 0,
        Some((_, v)) => match v.parse::<i64>() {
            Ok(n) => n.max(0) as usize,
            Err(_) if opds => return response(req, 404, "Not found".into(), "text/plain"),
            Err(_) => 0,
        },
    };
    let search = lib.search(&query);
    let books: Vec<_> = lib.books.iter().filter(|b| search.matches(b)).collect();
    if opds_search && (books.is_empty() || offset >= books.len()) {
        return response(req, 404, "No books at this offset".into(), "text/plain");
    }
    let page = books.iter().skip(offset).take(page_size);
    let page_url = |n: usize| {
        let mut next = url.clone();
        let params = url
            .query_pairs()
            .filter(|(k, _)| k != "offset")
            .collect::<Vec<_>>();
        next.set_query(None);
        next.query_pairs_mut()
            .extend_pairs(params)
            .append_pair("offset", &n.to_string());
        xml(&format!(
            "{}{}?{}",
            ctx.feed.url_prefix,
            path,
            next.query().unwrap_or("")
        ))
    };
    let next = page_url(offset.saturating_add(page_size));
    let more = offset.saturating_add(page_size) < books.len();

    if parts == ["opds"] || opds_search {
        let modified = lib
            .books
            .iter()
            .map(|b| b.modified.as_str())
            .max()
            .unwrap_or("1970-01-01T00:00:00Z");
        let mut feed = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><feed xmlns=\"http://www.w3.org/2005/Atom\"><id>urn:calibre:catalog</id><title>{}</title><updated>{modified}</updated><link rel=\"start\" href=\"{prefix}/opds?library_id={library}\"/><link rel=\"self\" href=\"{}\"/><link rel=\"search\" type=\"application/opensearchdescription+xml\" href=\"{prefix}/opds/opensearch.xml?library_id={library}\"/>",
            xml(&name),
            xml(&format!(
                "{}{}{}",
                ctx.feed.url_prefix,
                path,
                url.query().map(|q| format!("?{q}")).unwrap_or_default()
            ))
        );
        if opds_search {
            let last = (books.len() - 1) / page_size * page_size;
            feed += &format!(
                "<link rel=\"up\" href=\"{prefix}/opds?library_id={library}\"/><link rel=\"first\" href=\"{}\"/><link rel=\"last\" href=\"{}\"/>",
                page_url(0),
                page_url(last)
            );
            if offset > 0 {
                feed += &format!(
                    "<link rel=\"previous\" href=\"{}\"/>",
                    page_url(offset.saturating_sub(page_size))
                );
            }
        }
        if more {
            feed += &format!("<link rel=\"next\" href=\"{next}\"/>")
        }
        for b in page {
            feed += &entry(b, &library, &prefix)
        }
        feed += "</feed>";
        return response(
            req,
            200,
            feed,
            "application/atom+xml;profile=opds-catalog;kind=acquisition",
        );
    }
    if parts == [""] {
        let mut html = format!(
            "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><title>{0}</title><main><h1>{0}</h1><form><input type=hidden name=library_id value=\"{2}\"><label>Search books <input name=q value=\"{1}\"></label><button>Search</button></form><p><a href='{prefix}/opds?library_id={library}'>OPDS catalogue</a></p><ul>",
            xml(&name),
            xml(&query),
            xml(&selected.id)
        );
        if libraries.len() > 1 {
            html += "<nav>";
            for l in libraries {
                let id = url::form_urlencoded::byte_serialize(l.id.as_bytes()).collect::<String>();
                html += &format!("<a href='{prefix}/?library_id={id}'>{}</a> ", xml(&l.name));
            }
            html += "</nav>";
        }
        for b in page {
            html += &format!(
                "<li><b>{}</b> · {} ",
                xml(&b.title),
                xml(&b.authors.join(" & "))
            );
            for f in &b.formats {
                html += &format!(
                    "<a href='{prefix}/get/{}/{}?library_id={library}'>{}</a> ",
                    xml(&f.name),
                    b.id,
                    xml(&f.name)
                )
            }
            html += "</li>";
        }
        html += "</ul>";
        if more {
            html += &format!("<a href=\"{next}\">Next page</a>")
        }
        html += "</main>";
        return response(req, 200, html, "text/html; charset=utf-8");
    }
    response(req, 404, "Not found".into(), "text/plain")
}
pub struct Sharing {
    pub address: SocketAddr,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    announcement: Option<bonjour::Announcement>,
    feed_path: String,
}
impl Sharing {
    pub fn start(root: &Path, address: SocketAddr) -> Result<Self> {
        let mut sharing = Self::start_with_access(root, address, false)?;
        sharing.advertise();
        Ok(sharing)
    }
    pub fn feed_path(&self) -> &str {
        &self.feed_path
    }
    /// Discovery is optional when multicast is unavailable. Direct HTTP stays usable.
    pub fn advertise(&mut self) {
        if self.announcement.is_none() {
            match bonjour::Announcement::start(self.address, &self.feed_path) {
                Ok(service) => self.announcement = Some(service),
                Err(e) => eprintln!("Cannot announce the OPDS catalogue: {e}"),
            }
        }
    }
    pub fn start_with_access(root: &Path, address: SocketAddr, local_writes: bool) -> Result<Self> {
        Self::configured(&[root.to_owned()], address, local_writes, None, None)
    }
    pub fn configured(
        roots: &[PathBuf],
        address: SocketAddr,
        local_writes: bool,
        auth: Option<(Users, Scheme)>,
        tls: Option<tiny_http::SslConfig>,
    ) -> Result<Self> {
        Self::with_feed(
            roots,
            address,
            local_writes,
            auth,
            tls,
            FeedOptions::default(),
        )
    }
    pub fn with_feed(
        roots: &[PathBuf],
        address: SocketAddr,
        local_writes: bool,
        auth: Option<(Users, Scheme)>,
        tls: Option<tiny_http::SslConfig>,
        mut feed: FeedOptions,
    ) -> Result<Self> {
        if feed.max_opds_items == 0 || feed.num_per_page == 0 {
            return Err("Page sizes must be positive".into());
        }
        let path = feed.url_prefix.trim_matches('/');
        if path.contains(['?', '#', '\\'])
            || path.split('/').any(|c| matches!(c, "." | ".."))
            || path.chars().any(char::is_control)
        {
            return Err("Expected a URL path prefix".into());
        }
        feed.url_prefix = if path.is_empty() {
            String::new()
        } else {
            let mut base = Url::parse("http://localhost/")?;
            base.set_path(&format!("/{path}"));
            base.path().to_owned()
        };
        let feed_path = format!("{}/opds", feed.url_prefix);
        if local_writes && !address.ip().is_loopback() {
            return Err("Local-write mode requires a loopback listening address".into());
        }
        if roots.is_empty() {
            return Err("Supply at least one library directory".into());
        }
        let mut libraries: Vec<Catalogue> = Vec::new();
        for path in roots {
            let root = path.canonicalize()?;
            Library::open(&root)?;
            if libraries.iter().any(|l| l.root == root) {
                continue;
            }
            // Advertise the folder the user opened, including a named symlink.
            let requested = std::path::absolute(path)?;
            let name = match (requested.parent(), requested.file_name()) {
                (Some(parent), Some(name)) => {
                    let typed = name.to_string_lossy();
                    let lower = typed.to_lowercase();
                    let matches = std::fs::read_dir(parent).into_iter().flatten().flatten()
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .filter(|name| name.to_lowercase() == lower).collect::<Vec<_>>();
                    if matches.iter().any(|name| name == typed.as_ref()) {
                        typed.into_owned()
                    } else {
                        matches.into_iter().next().unwrap_or_else(|| typed.into_owned())
                    }
                }
                _ => requested.to_string_lossy().chars().next().filter(|c| cfg!(windows) && c.is_ascii_alphabetic())
                    .map(|c| c.to_string()).unwrap_or_else(|| "Library".into()),
            };
            let base = name.replace(' ', "_");
            let mut id = base.clone();
            let mut i = 0;
            while libraries.iter().any(|l| l.id == id) {
                i += 1;
                id = format!("{base}{i}");
            }
            libraries.push(Catalogue { id, name, root });
        }
        let secure = tls.is_some();
        let server = Arc::new(match tls {
            Some(config) => Server::https(address, config)?,
            None => Server::http(address)?,
        });
        let address = server
            .server_addr()
            .to_ip()
            .ok_or("Cannot obtain listening address")?;
        let ctx = Context {
            feed,
            libraries,
            local_writes,
            address,
            secure,
            auth: auth.map(|(u, s)| Auth::new(u, s)),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let worker = thread::spawn(move || {
            thread::scope(|scope| {
                for _ in 0..4 {
                    let server = server.clone();
                    let ctx = &ctx;
                    let signal = &signal;
                    scope.spawn(move || {
                        while !signal.load(Ordering::Relaxed) {
                            match server.recv_timeout(Duration::from_millis(150)) {
                                Ok(Some(req)) => {
                                    let _ = serve(req, ctx);
                                }
                                Ok(None) => (),
                                Err(_) => break,
                            }
                        }
                    });
                }
            });
        });
        Ok(Self {
            address,
            stop,
            worker: Some(worker),
            announcement: None,
            feed_path,
        })
    }
}
impl Drop for Sharing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.announcement.take();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
