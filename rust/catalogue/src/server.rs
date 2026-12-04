//! HTTP book downloads, an OPDS acquisition catalogue and optional loopback catalogue writes.
use crate::{
    Result,
    library::{Book, Library},
};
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
fn entry(book: &Book) -> String {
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
    for f in &book.formats {
        x += &format!(
            "<link rel=\"http://opds-spec.org/acquisition\" type=\"{}\" href=\"/get/{}/{}\"/>",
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
fn send_file(req: Request, mut file: File, kind: &str) -> Result<()> {
    let size = file.metadata()?.len();
    let accepts = Header::from_bytes("Accept-Ranges", "bytes").unwrap();
    if let Some(requested) = req.headers().iter().find(|h| h.field.equiv("Range")) {
        let Some((start, end)) = byte_range(requested.value.as_str(), size) else {
            let h = Header::from_bytes("Content-Range", format!("bytes */{size}")).unwrap();
            req.respond(Response::empty(416).with_header(h))?;
            return Ok(());
        };
        file.seek(SeekFrom::Start(start))?;
        let count = end - start + 1;
        let h = Header::from_bytes("Content-Range", format!("bytes {start}-{end}/{size}")).unwrap();
        req.respond(Response::new(
            206.into(),
            vec![header(kind), accepts, h],
            file.take(count),
            Some(usize::try_from(count)?),
            None,
        ))?;
    } else {
        req.respond(
            Response::from_file(file)
                .with_header(header(kind))
                .with_header(accepts),
        )?;
    }
    Ok(())
}
fn serve(mut req: Request, root: &Path, local_writes: bool, address: SocketAddr) -> Result<()> {
    let url = Url::parse("http://localhost")?.join(req.url())?;
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    if req.method() == &Method::Post {
        let authorized = local_writes
            && req.remote_addr().is_some_and(|a| a.ip().is_loopback())
            && req.headers().iter().any(|h| {
                h.field.equiv("Host")
                    && (h.value.as_str() == address.to_string()
                        || h.value.as_str() == format!("localhost:{}", address.port()))
            })
            && !req
                .headers()
                .iter()
                .any(|h| h.field.equiv("Origin") || h.field.equiv("Sec-Fetch-Site"));
        if !authorized {
            return response(
                req,
                403,
                "Local write access is disabled for this caller".into(),
                "text/plain",
            );
        }
        return match crate::remote::change(&mut req, root, &parts) {
            Ok(value) => response(req, 200, value.to_string(), "application/json"),
            Err(e) => response(req, 400, e.to_string(), "text/plain"),
        };
    }
    if !matches!(req.method(), Method::Get | Method::Head) {
        return response(req, 405, "Unsupported method".into(), "text/plain");
    }
    let lib = Library::open(root).map_err(|e| format!("Cannot open library: {e}"))?;
    if let ["get", format, id, ..] = parts.as_slice() {
        let Some(book) = id
            .parse::<i64>()
            .ok()
            .and_then(|id| lib.books.iter().find(|b| b.id == id))
        else {
            return response(req, 404, "Book not found".into(), "text/plain");
        };
        let ext = format.to_ascii_uppercase();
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
            return send_file(req, file, kind);
        }
        return response(req, 404, "Format unavailable".into(), "text/plain");
    }
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    if parts == ["ajax", "library-info"] {
        return response(
            req,
            200,
            serde_json::json!({"library_map":{"library":name},"default_library":"library"})
                .to_string(),
            "application/json",
        );
    }
    if let ["ajax", "book", id, ..] = parts.as_slice() {
        if let Some(b) = id
            .parse::<i64>()
            .ok()
            .and_then(|id| lib.books.iter().find(|b| b.id == id))
        {
            return response(
                req,
                200,
                crate::remote::book(root, b.id)?.to_string(),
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
            map.insert(b.id.to_string(), crate::remote::book(root, b.id)?);
        }
        return response(
            req,
            200,
            serde_json::Value::Object(map).to_string(),
            "application/json",
        );
    }
    if parts == ["opds", "opensearch.xml"] {
        return response(req,200,"<?xml version=\"1.0\"?><OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\"><ShortName>Library</ShortName><Description>Search books</Description><Url type=\"application/atom+xml\" template=\"/opds/search?q={searchTerms}\"/></OpenSearchDescription>".into(),"application/opensearchdescription+xml");
    }
    let query = url
        .query_pairs()
        .find(|(k, _)| k == "q" || k == "query")
        .map(|(_, v)| v.to_lowercase())
        .unwrap_or_default();
    let offset = url
        .query_pairs()
        .find(|(k, _)| k == "offset")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let search = crate::search::Search::parse(&query);
    let books: Vec<_> = lib.books.iter().filter(|b| search.matches(b)).collect();
    let page = books.iter().skip(offset).take(50);
    let mut next = url.clone();
    next.set_query(None);
    next.query_pairs_mut()
        .append_pair("q", &query)
        .append_pair("offset", &offset.saturating_add(50).to_string());
    let next = xml(&format!("{}?{}", next.path(), next.query().unwrap_or("")));
    let more = offset.saturating_add(50) < books.len();
    if parts == ["opds"] || parts == ["opds", "search"] {
        let modified = lib
            .books
            .iter()
            .map(|b| b.modified.as_str())
            .max()
            .unwrap_or("1970-01-01T00:00:00Z");
        let mut feed = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><feed xmlns=\"http://www.w3.org/2005/Atom\"><id>urn:calibre:catalog</id><title>{}</title><updated>{modified}</updated><link rel=\"start\" href=\"/opds\"/><link rel=\"self\" href=\"{}\"/><link rel=\"search\" type=\"application/opensearchdescription+xml\" href=\"/opds/opensearch.xml\"/>",
            xml(&name),
            xml(req.url())
        );
        if more {
            feed += &format!("<link rel=\"next\" href=\"{next}\"/>")
        }
        for b in page {
            feed += &entry(b)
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
            "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><title>{0}</title><main><h1>{0}</h1><form><label>Search books <input name=q value=\"{1}\"></label><button>Search</button></form><p><a href='/opds'>OPDS catalogue</a></p><ul>",
            xml(&name),
            xml(&query)
        );
        for b in page {
            html += &format!(
                "<li><b>{}</b> · {} ",
                xml(&b.title),
                xml(&b.authors.join(" & "))
            );
            for f in &b.formats {
                html += &format!(
                    "<a href='/get/{}/{}'>{}</a> ",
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
}
impl Sharing {
    pub fn start(root: &Path, address: SocketAddr) -> Result<Self> {
        Self::start_with_access(root, address, false)
    }
    pub fn start_with_access(root: &Path, address: SocketAddr, local_writes: bool) -> Result<Self> {
        if local_writes && !address.ip().is_loopback() {
            return Err("Local-write mode requires a loopback listening address".into());
        }
        let root: PathBuf = root.canonicalize()?;
        Library::open(&root)?;
        let server = Arc::new(Server::http(address)?);
        let address = server
            .server_addr()
            .to_ip()
            .ok_or("Cannot obtain listening address")?;
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let worker = thread::spawn(move || {
            thread::scope(|scope| {
                for _ in 0..4 {
                    let server = server.clone();
                    let root = &root;
                    let signal = &signal;
                    scope.spawn(move || {
                        while !signal.load(Ordering::Relaxed) {
                            match server.recv_timeout(Duration::from_millis(150)) {
                                Ok(Some(req)) => {
                                    let _ = serve(req, root, local_writes, address);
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
        })
    }
}
impl Drop for Sharing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
