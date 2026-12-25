use super::{Batch, Edition, language, normalize_isbn};
use roxmltree::Node;
use serde_json::Value;
use std::collections::BTreeSet;
use url::Url;
fn cover(gid: &str, zoom: u8) -> String {
    format!("https://books.google.com/books/content?id={gid}&printsec=frontcover&img=1&zoom={zoom}")
}
fn valid(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
fn only(ids: impl Iterator<Item = String>, key: &str) -> bool {
    ids.collect::<BTreeSet<_>>() == BTreeSet::from([key.to_owned()])
}
fn strings(n: &Value) -> impl Iterator<Item = &str> {
    n.as_array().into_iter().flatten().filter_map(Value::as_str)
}
fn clean_publisher(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(prefix) = trimmed.len().checked_sub(6)
        && trimmed.as_bytes()[prefix..].eq_ignore_ascii_case(b" + orm")
    {
        return trimmed[..prefix].trim_end().to_owned();
    }
    trimmed.to_owned()
}
fn keyed(bytes: &[u8], key: &str) -> Result<Vec<Edition>, String> {
    let j: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for v in j["items"].as_array().into_iter().flatten() {
        let info = &v["volumeInfo"];
        let ids = info["industryIdentifiers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| matches!(i["type"].as_str(), Some("ISBN_10" | "ISBN_13")))
            .filter_map(|i| normalize_isbn(i["identifier"].as_str()?));
        if !only(ids, key) || v["saleInfo"]["isEbook"] != true {
            continue;
        }
        let field = |n: &str| info[n].as_str().unwrap_or("").to_string();
        let mut covers = Vec::new();
        if let Some(link) = ["extraLarge", "large", "medium", "small", "thumbnail"]
            .iter()
            .find_map(|k| info["imageLinks"][k].as_str().filter(|s| !s.is_empty()))
        {
            if let Some(gid) = v["id"].as_str().filter(|s| valid(s)) {
                covers.push(cover(gid, 0))
            }
            let link = link
                .strip_prefix("http://")
                .map(|rest| format!("https://{rest}"))
                .unwrap_or_else(|| link.to_owned());
            if !covers.contains(&link) {
                covers.push(link)
            }
        }
        out.push(Edition {
            source: "Google Books".into(),
            title: field("title"),
            authors: strings(&info["authors"]).map(str::to_owned).collect(),
            publisher: clean_publisher(&field("publisher")),
            pubdate: field("publishedDate"),
            language: language(&field("language")),
            covers,
            ..Default::default()
        })
    }
    Ok(out)
}
fn children<'a>(n: Node<'a, 'a>, name: &'a str) -> impl Iterator<Item = Node<'a, 'a>> {
    n.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}
fn feed_detail(bytes: &[u8], gid: &str, key: &str) -> Result<Option<Edition>, String> {
    let doc = roxmltree::Document::parse(std::str::from_utf8(bytes).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let root = doc.root_element();
    let ids = children(root, "identifier")
        .filter_map(|n| normalize_isbn(n.text()?.strip_prefix("ISBN:")?));
    let links: std::collections::HashMap<_, _> = children(root, "link")
        .filter_map(|n| {
            Some((
                n.attribute("rel")?.rsplit('/').next()?,
                n.attribute("href").unwrap_or(""),
            ))
        })
        .collect();
    if !only(ids, key)
        || !links.get("buylink").is_none_or(|v| {
            Url::parse(v).ok().is_some_and(|u| {
                u.domain() == Some("play.google.com") && u.path().starts_with("/store/books/")
            })
        })
    {
        return Ok(None);
    }
    let field = |k| {
        children(root, k)
            .find_map(|n| n.text())
            .unwrap_or("")
            .to_owned()
    };
    Ok(Some(Edition {
        source: "Google Books".into(),
        title: field("title"),
        authors: children(root, "creator")
            .filter_map(|n| n.text().map(str::to_string))
            .collect(),
        publisher: clean_publisher(&field("publisher")),
        pubdate: field("date"),
        language: language(&field("language")),
        covers: if links.contains_key("thumbnail") {
            vec![cover(gid, 0), cover(gid, 3)]
        } else {
            vec![]
        },
        needs_ebook_evidence: true,
        ..Default::default()
    }))
}
impl Batch {
    pub(super) fn google(&mut self, key: &str) -> Result<Vec<Edition>, String> {
        let query = format!("isbn:{key}");
        if !self.google_key.is_empty() {
            let mut url = Url::parse("https://www.googleapis.com/books/v1/volumes").unwrap();
            url.query_pairs_mut()
                .append_pair("q", &query)
                .append_pair("filter", "ebooks")
                .append_pair("maxResults", "10");
            match self.fetch(url.as_str(), 7_000_000) {
                Ok(data) => return keyed(&data, key),
                Err(e) if matches!(e.code, 401 | 403 | 429 | 500 | 502 | 503 | 504) => (),
                Err(e) => return Err(e.message),
            }
        }
        let mut url = Url::parse("https://books.google.com/books/feeds/volumes").unwrap();
        url.query_pairs_mut()
            .append_pair("q", &query)
            .append_pair("max-results", "5");
        let bytes = self.fetch(url.as_str(), 7_000_000).map_err(|e| e.message)?;
        let doc =
            roxmltree::Document::parse(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let mut result = Vec::new();
        for e in children(doc.root_element(), "entry") {
            if let Some(gid) = children(e, "id")
                .find_map(|n| n.text())
                .and_then(|s| s.rsplit('/').next())
                .filter(|s| valid(s))
            {
                let detail = match self.fetch(
                    &format!("https://www.google.com/books/feeds/volumes/{gid}"),
                    7_000_000,
                ) {
                    Ok(data) => data,
                    Err(e) if e.code == 404 => continue,
                    Err(e) => return Err(e.message),
                };
                if let Some(edition) = feed_detail(&detail, gid, key)? {
                    result.push(edition)
                }
            }
        }
        Ok(result)
    }
}
