use super::{Batch, Edition, Failure, language, normalize_isbn, trusted};
use crate::http::FetchError;
use crate::listings::{
    AMAZON_DETAIL_SELECTOR, amazon_authors_from_dom, amazon_detail_entry, amazon_series_from_dom,
    asin, clean_amazon_publisher, first, first_of, is_amazon_language_label,
    is_amazon_pubdate_label, is_amazon_publisher_label, parse_page, sel,
    strip_amazon_series_suffix, text,
};
use regex::Regex;
use scraper::Html;
use serde_json::Value;
use std::{collections::BTreeSet, sync::LazyLock};
use url::Url;

static BN_STREAM_ARG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"streamController\.enqueue\(("(?:\\.|[^"\\])*")\)"#).unwrap());

fn string(v: &Value) -> String {
    v.as_str().unwrap_or("").into()
}
fn router<'a>(table: &'a [Value], obj: &'a Value, name: &str) -> Option<&'a Value> {
    obj.as_object()?.iter().find_map(|(k, v)| {
        let i: usize = k.strip_prefix('_')?.parse().ok()?;
        (table.get(i)?.as_str()? == name)
            .then(|| table.get(usize::try_from(v.as_u64()?).ok()?))
            .flatten()
    })
}
fn bn_product(doc: &Html, key: &str) -> Option<Edition> {
    for script in doc.select(&sel("script")) {
        let s: String = script.text().collect();
        for cap in BN_STREAM_ARG.captures_iter(&s) {
            let Ok(payload) = serde_json::from_str::<String>(&cap[1]) else {
                continue;
            };
            let Ok(table) = serde_json::from_str::<Vec<Value>>(&payload) else {
                continue;
            };
            for obj in &table {
                let field = |n| router(&table, obj, n);
                let nested = |n| {
                    field(n)
                        .and_then(|v| router(&table, v, "value"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                };
                if field("productType").and_then(Value::as_str) != Some("eBook")
                    || field("handle").and_then(Value::as_str) != Some(key)
                    || nested("ean") != key
                {
                    continue;
                }
                let Some(publisher) = field("vendor")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Some(title) = field("title").and_then(Value::as_str) else {
                    continue;
                };
                let mut r = Edition {
                    source: "Barnes & Noble".into(),
                    title: title.into(),
                    publisher: publisher.into(),
                    pubdate: crate::parse_iso_date(nested("publicationDate")).unwrap_or_default(),
                    language: language(nested("language")),
                    series: nested("seriesTitle").into(),
                    ..Default::default()
                };
                for meta in field("metafields")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|v| table.get(v.as_u64()? as usize))
                {
                    let value = router(&table, meta, "value")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    match router(&table, meta, "key").and_then(Value::as_str) {
                        Some("seriesNumber") => {
                            r.number = value
                                .parse::<f64>()
                                .ok()
                                .filter(|n| n.is_finite() && *n >= 0.)
                        }
                        Some("keyContributor") => {
                            if let Ok(list) = serde_json::from_str::<Vec<Value>>(value) {
                                r.authors = list
                                    .iter()
                                    .filter(|v| v["jobName"] == "Author")
                                    .filter_map(|v| {
                                        v["fullName"]
                                            .as_str()
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned)
                                    })
                                    .collect()
                            }
                        }
                        _ => (),
                    }
                }
                return Some(r);
            }
        }
    }
    None
}
pub(super) fn barnes(bytes: &[u8], key: &str) -> Result<Vec<Edition>, FetchError> {
    let doc = parse_page(bytes, "Barnes & Noble")?;
    let mut found = bn_product(&doc, key);
    let mut variants = false;
    for group in crate::nook::groups(&doc) {
        for item in group["hasVariant"].as_array().into_iter().flatten() {
            variants = true;
            if item["sku"] != key || !crate::nook::is_ebook(item) {
                continue;
            }
            let mut record = found.take().unwrap_or_else(|| Edition {
                source: "Barnes & Noble".into(),
                title: string(&item["name"]),
                ..Default::default()
            });
            let base = Url::parse("https://www.barnesandnoble.com/w/").unwrap();
            if let Some(url) = crate::nook::image(&base, &item["image"]) {
                record.covers = vec![url.into()];
            }
            return Ok(vec![record]);
        }
    }
    if found.is_none() && !variants {
        return Err("Could not read the B&N edition listing".to_owned().into());
    }
    Ok(found.into_iter().collect())
}
pub(super) fn amazon_detail(doc: &Html, id: &str, expected: Option<&str>) -> Option<Edition> {
    let ids: BTreeSet<_> = doc
        .select(&sel("input#ASIN, input[name='ASIN']"))
        .filter_map(|n| n.attr("value"))
        .collect();
    if ids != BTreeSet::from([id]) {
        return None;
    }
    let mut detail_entries: Vec<_> = doc
        .select(&sel(AMAZON_DETAIL_SELECTOR))
        .filter_map(amazon_detail_entry)
        .collect();
    for n in doc.select(&sel("[data-rpi-attribute-name]")) {
        let k = first(n, "[class*='rpi-attribute-label']");
        let v = first(n, "[class*='rpi-attribute-value']");
        if !k.is_empty() && !v.is_empty() {
            detail_entries.push((k.to_lowercase(), v));
        }
    }
    let kindle=doc.select(&sel("#productSubtitle, #binding, #formats .selected, #formats .a-button-selected, #tmmSwatches .selected, #tmmSwatches .a-button-selected")).any(|n|text(n).to_lowercase().contains("kindle"));
    if !(kindle
        || detail_entries
            .iter()
            .any(|(k, _)| k.starts_with("text-to-speech") || k.starts_with("enhanced typesetting")))
    {
        return None;
    }
    let ids: BTreeSet<_> = ["isbn-13", "isbn-10", "isbn"]
        .iter()
        .filter_map(|target| {
            let val = detail_entries
                .iter()
                .rev()
                .find(|(k, _)| k == target)
                .map(|(_, v)| v.as_str())?;
            normalize_isbn(val)
        })
        .collect();
    if expected.is_some_and(|e| ids.len() != 1 || !ids.contains(e)) {
        return None;
    }
    let mut title = text(first_of(
        doc.root_element(),
        &["#productTitle", "#ebooksProductTitle"],
    )?);
    let authors = amazon_authors_from_dom(doc.root_element(), false);
    let (series_opt, number) = amazon_series_from_dom(doc.root_element());
    let series = series_opt.unwrap_or_default();
    if let Some(num) = number {
        strip_amazon_series_suffix(&mut title, &series, &num.to_string());
    }
    let mut covers = vec![crate::kindle_covers::image_url(id)];
    for (selector, key) in [
        ("#landingImage, #ebooksImgBlkFront", "data-old-hires"),
        ("#ebooksImgBlkFront", "src"),
    ] {
        for u in doc.select(&sel(selector)).filter_map(|n| n.attr(key)) {
            if Url::parse(u).is_ok_and(|url| trusted(&url)) && !covers.iter().any(|c| c == u) {
                covers.push(u.into())
            }
        }
    }
    let mut publisher = String::new();
    let mut embedded_date = None;
    let mut raw_pubdate = String::new();
    let mut raw_language = String::new();
    for (label, value) in &detail_entries {
        if is_amazon_publisher_label(label) {
            let (clean_pub, maybe_date) = clean_amazon_publisher(value);
            if !clean_pub.is_empty() {
                publisher = clean_pub;
            }
            if maybe_date.is_some() {
                embedded_date = maybe_date;
            }
        }
        if is_amazon_pubdate_label(label) {
            raw_pubdate = value.clone();
        }
        if is_amazon_language_label(label) {
            raw_language = value.clone();
        }
    }
    let pubdate = if raw_pubdate.is_empty() {
        embedded_date.unwrap_or_default()
    } else {
        crate::parse_iso_date(&raw_pubdate).unwrap_or(raw_pubdate)
    };
    Some(Edition {
        source: "Amazon Kindle".into(),
        title,
        authors,
        publisher,
        pubdate,
        language: language(&raw_language),
        series,
        number,
        covers,
        listed_isbn: if ids.len() == 1 {
            ids.into_iter().next().unwrap()
        } else {
            String::new()
        },
        ..Default::default()
    })
}
impl Batch {
    fn kindle_page(&mut self, url: &str) -> Result<Html, Failure> {
        let data = self.fetch(url, 7_000_000).inspect_err(|e| {
            if matches!(e.code, 403 | 429 | 503) {
                self.kindle_pause = Some(e.message.clone());
            }
        })?;
        parse_page(&data, "Amazon Kindle").map_err(|e| {
            let msg = e.to_string();
            self.kindle_pause = Some(msg.clone());
            Failure {
                code: 403,
                message: msg,
            }
        })
    }
    pub(super) fn kindle(&mut self, key: &str, by_isbn: bool) -> Result<Vec<Edition>, String> {
        let host = self.amazon_host.clone();
        let mut ids = Vec::new();
        if by_isbn {
            let mut url = Url::parse(&format!("https://{host}/s")).unwrap();
            url.query_pairs_mut()
                .append_pair("i", "digital-text")
                .append_pair("k", key);
            let doc = self.kindle_page(url.as_str()).map_err(|e| e.message)?;
            for n in doc.select(&sel("[data-component-type='s-search-result'][data-asin]")) {
                if let Some(id) = n
                    .attr("data-asin")
                    .and_then(asin)
                    .filter(|s| s.starts_with('B'))
                    && !ids.iter().any(|existing| existing == &id)
                {
                    ids.push(id);
                    if ids.len() == 3 {
                        break;
                    }
                }
            }
        } else if let Some(id) = asin(key).filter(|s| s.starts_with('B')) {
            ids.push(id)
        }
        let mut out = Vec::new();
        let mut error = None;
        for id in ids {
            match self.kindle_page(&format!("https://{host}/dp/{id}")) {
                Ok(doc) => {
                    if let Some(edition) = amazon_detail(&doc, &id, by_isbn.then_some(key)) {
                        out.push(edition)
                    }
                }
                Err(e) if e.code == 404 => (),
                Err(e) => {
                    if self.kindle_pause.is_some() {
                        return Err(e.message);
                    }
                    error = Some(e.message)
                }
            }
        }
        if out.is_empty()
            && let Some(error) = error
        {
            return Err(error);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barnes_ignores_empty_image_string() {
        let html = br#"<html><head><script type="application/ld+json">{
            "@graph": [{
                "hasVariant": [{
                    "sku": "9780743273565",
                    "bookFormat": "https://schema.org/EBook",
                    "name": "Night Harbor",
                    "image": "   "
                }]
            }]
        }</script></head><body></body></html>"#;
        let editions = barnes(html, "9780743273565").unwrap();
        assert_eq!(editions.len(), 1);
        assert!(editions[0].covers.is_empty());
    }

    #[test]
    fn barnes_normalizes_relative_protocol_relative_and_http_image_urls() {
        let make = |img: &str| {
            format!(
                r#"<html><head><script type="application/ld+json">{{
                    "@graph": [{{
                        "hasVariant": [{{
                            "sku": "9780743273565",
                            "bookFormat": "https://schema.org/EBook",
                            "name": "Night Harbor",
                            "image": "{img}"
                        }}]
                    }}]
                }}</script></head><body></body></html>"#
            )
        };
        let proto = barnes(
            make("//images.barnesandnoble.com/c.jpg").as_bytes(),
            "9780743273565",
        )
        .unwrap();
        assert_eq!(
            proto[0].covers,
            vec!["https://images.barnesandnoble.com/c.jpg"]
        );

        let rel = barnes(make("/images/c.jpg").as_bytes(), "9780743273565").unwrap();
        assert_eq!(
            rel[0].covers,
            vec!["https://www.barnesandnoble.com/images/c.jpg"]
        );

        let http = barnes(
            make("http://images.barnesandnoble.com/c.jpg").as_bytes(),
            "9780743273565",
        )
        .unwrap();
        assert_eq!(
            http[0].covers,
            vec!["https://images.barnesandnoble.com/c.jpg"]
        );

        let untrusted = barnes(
            make("https://evil.example/c.jpg").as_bytes(),
            "9780743273565",
        )
        .unwrap();
        assert!(untrusted[0].covers.is_empty());

        let with_port = barnes(
            make("https://images.barnesandnoble.com:8443/c.jpg").as_bytes(),
            "9780743273565",
        )
        .unwrap();
        assert!(with_port[0].covers.is_empty());
    }

    #[test]
    fn bn_product_parses_multiple_stream_enqueues_in_single_script() {
        let first_payload = serde_json::json!(["unrelated", {"_0": 0}]).to_string();
        let second_table = serde_json::json!([
            {
                "_1": 2,
                "_3": 4,
                "_5": 6,
                "_7": 8,
                "_9": 10,
                "_11": 12,
                "_13": 14,
                "_15": 16
            },
            "productType",
            "eBook",
            "handle",
            "9780743273565",
            "ean",
            { "_17": 4 },
            "vendor",
            "Scribner",
            "title",
            "Night Harbor",
            "publicationDate",
            { "_17": 18 },
            "language",
            { "_17": 19 },
            "metafields",
            [20],
            "value",
            "2024-05-14T00:00:00Z",
            "English",
            { "_21": 22, "_17": 23 },
            "key",
            "keyContributor",
            "[{\"jobName\":\"Author\",\"fullName\":\"Jane Doe\"}]"
        ])
        .to_string();
        let arg1 = serde_json::to_string(&first_payload).unwrap();
        let arg2 = serde_json::to_string(&second_table).unwrap();
        let html = format!(
            "<html><head><script>streamController.enqueue({arg1});streamController.enqueue({arg2});</script></head><body></body></html>"
        );
        let editions = barnes(html.as_bytes(), "9780743273565").unwrap();
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].title, "Night Harbor");
        assert_eq!(editions[0].publisher, "Scribner");
        assert_eq!(editions[0].pubdate, "2024-05-14");
        assert_eq!(editions[0].language, "eng");
        assert_eq!(editions[0].authors, vec!["Jane Doe"]);
    }

    #[test]
    fn bn_product_skips_matching_object_missing_title_and_finds_next() {
        let table = serde_json::json!([
            {
                "_1": 2,
                "_3": 4,
                "_5": 6,
                "_7": 8
            },
            "productType",
            "eBook",
            "handle",
            "9780743273565",
            "ean",
            { "_9": 4 },
            "vendor",
            "Scribner",
            "value",
            "title",
            "Night Harbor",
            {
                "_1": 2,
                "_3": 4,
                "_5": 6,
                "_7": 8,
                "_10": 11
            }
        ])
        .to_string();
        let arg = serde_json::to_string(&table).unwrap();
        let html = format!(
            "<html><head><script>streamController.enqueue({arg});</script></head><body></body></html>"
        );
        let editions = barnes(html.as_bytes(), "9780743273565").unwrap();
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].title, "Night Harbor");
    }

    #[test]
    fn amazon_detail_ignores_non_finite_series_number() {
        let huge = "9".repeat(400);
        let html = format!(
            r#"<html><input name="ASIN" value="B000000001"><strong id="binding">Kindle Edition</strong>
            <h1 id="productTitle">Night Harbor</h1>
            <div id="seriesBulletWidget_feature_div">Book {huge} of 999: Atlantic</div>
            <table id="productDetails"><tr><th>ISBN-13:</th><td>9780743273565</td></tr></table></html>"#
        );
        let doc = parse_page(html.as_bytes(), "Amazon").unwrap();
        let edition = amazon_detail(&doc, "B000000001", Some("9780743273565")).unwrap();
        assert_eq!(edition.number, None);
    }

    #[test]
    fn amazon_detail_parses_regional_and_dotted_publication_dates() {
        for (raw, expected) in [
            ("25 August 2020", "2020-08-25"),
            ("25 Aug. 2020", "2020-08-25"),
            ("2 Sept. 2024", "2024-09-02"),
            ("Sept. 5, 2024", "2024-09-05"),
            ("January 2, 2024", "2024-01-02"),
            // 2-digit years must not be parsed into 00xx-MM-DD dates.
            ("August 25, 24", "August 25, 24"),
        ] {
            let html = format!(
                r#"<html><input name="ASIN" value="B000000001"><strong id="binding">Kindle Edition</strong>
                <h1 id="productTitle">Night Harbor</h1>
                <table id="productDetails"><tr><th>Publication date:</th><td>{raw}</td></tr></table></html>"#
            );
            let doc = parse_page(html.as_bytes(), "Amazon").unwrap();
            let edition = amazon_detail(&doc, "B000000001", None).unwrap();
            assert_eq!(edition.pubdate, expected, "raw date {raw:?}");
        }
    }

    #[test]
    fn amazon_detail_cleans_publisher_edition_and_bn_validates_iso_date_and_by_isbn() {
        let html = br#"<html><input name="ASIN" value="B000000001"><strong id="binding">Kindle Edition</strong>
            <h1 id="productTitle">Night Harbor</h1>
            <div id="detailBullets_feature_div"><ul>
                <li>Publisher : Orbit; 1st edition (25 Aug. 2020)</li>
            </ul></div></html>"#;
        let doc = parse_page(html, "Amazon").unwrap();
        let edition = amazon_detail(&doc, "B000000001", None).unwrap();
        assert_eq!(edition.publisher, "Orbit");
        assert_eq!(edition.pubdate, "2020-08-25");

        let table = serde_json::json!([
            { "_1": 2, "_3": 4, "_5": 6, "_7": 8, "_9": 10, "_11": 12 },
            "productType", "eBook",
            "handle", "9780743273565",
            "ean", { "_13": 4 },
            "vendor", "Scribner",
            "title", "Night Harbor",
            "publicationDate", { "_13": 14 },
            "value", "not-a-date"
        ])
        .to_string();
        let arg = serde_json::to_string(&table).unwrap();
        let bn_html = format!(
            "<html><head><script>streamController.enqueue({arg});</script></head><body></body></html>"
        );
        let bn = barnes(bn_html.as_bytes(), "9780743273565").unwrap();
        assert_eq!(bn[0].pubdate, "");

        let mut batch = Batch {
            captured_http: Some(Box::new(|_, _| panic!("must not fetch when by_isbn=false"))),
            ..Default::default()
        };
        assert!(
            batch
                .lookup("Google Books", "B000000001", false)
                .unwrap()
                .is_empty()
        );
        assert!(
            batch
                .lookup("Barnes & Noble", "B000000001", false)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn amazon_detail_parses_regional_german_and_japanese_kindle_pages() {
        // German Amazon Kindle page with Verlag/Herausgeber, German date, Sprache, localized roles.
        let de_html = r#"<html><input name="ASIN" value="B0DE000001"><strong id="binding">Kindle Ausgabe</strong>
            <h1 id="productTitle">Nachthafen</h1>
            <div id="bylineInfo">
                <span class="author"><a class="a-link-normal">Max Mustermann</a><span class="contribution"><span>(Autor),</span></span></span>
                <span class="author"><a class="a-link-normal">Erika Musterfrau</a><span class="contribution"><span>(Übersetzer)</span></span></span>
            </div>
            <div id="detailBullets_feature_div"><ul>
                <li>Herausgeber &rlm; : &lrm; Suhrkamp Verlag; 1. Edition (10. Dez. 2020)</li>
                <li>Sprache : Deutsch</li>
            </ul></div></html>"#;
        let de_doc = parse_page(de_html.as_bytes(), "Amazon").unwrap();
        let de = amazon_detail(&de_doc, "B0DE000001", None).unwrap();
        assert_eq!(de.title, "Nachthafen");
        assert_eq!(de.authors, vec!["Max Mustermann"]);
        assert_eq!(de.publisher, "Suhrkamp Verlag");
        assert_eq!(de.pubdate, "2020-12-10");
        assert_eq!(de.language, "deu");

        // Japanese Amazon Kindle page with full-width colons (：), 出版社, 発売日, 言語, (著).
        let jp_html = r#"<html><input name="ASIN" value="B0JP000001"><strong id="binding">Kindle版</strong>
            <h1 id="productTitle">夜の港</h1>
            <div id="bylineInfo">
                <span class="author"><a class="a-link-normal">山田 太郎</a><span class="contribution"><span>(著)</span></span></span>
                <span class="author"><a class="a-link-normal">佐藤 花子</a><span class="contribution"><span>（著）</span></span></span>
                <span class="author"><a class="a-link-normal">鈴木 一郎</a><span class="contribution"><span>(翻訳)</span></span></span>
            </div>
            <div id="detailBullets_feature_div"><ul>
                <li>出版社：新潮社</li>
                <li>発売日：2020年3月25日</li>
                <li>言語：日本語</li>
            </ul></div></html>"#;
        let jp_doc = parse_page(jp_html.as_bytes(), "Amazon").unwrap();
        let jp = amazon_detail(&jp_doc, "B0JP000001", None).unwrap();
        assert_eq!(jp.title, "夜の港");
        assert_eq!(jp.authors, vec!["山田 太郎", "佐藤 花子"]);
        assert_eq!(jp.publisher, "新潮社");
        assert_eq!(jp.pubdate, "2020-03-25");
        assert_eq!(jp.language, "jpn");

        // Other localized author contribution roles (FR, IT, ES, SE, CN).
        for (role, label_pub, pub_val, label_lang, lang_val, expected_lang, expected_date) in [
            (
                "(Auteur)",
                "Éditeur",
                "Gallimard (15 févr. 2020)",
                "Langue",
                "Français",
                "fra",
                "2020-02-15",
            ),
            (
                "(Autore)",
                "Editore",
                "Mondadori (25 gennaio 2020)",
                "Lingua",
                "Italiano",
                "ita",
                "2020-01-25",
            ),
            (
                "(Autor/a)",
                "Editor",
                "Planeta (25 de marzo de 2020)",
                "Idioma",
                "Español",
                "spa",
                "2020-03-25",
            ),
            (
                "(Författare)",
                "Utgivare",
                "Bonniers (25 januari 2020)",
                "Språk",
                "Svenska",
                "swe",
                "2020-01-25",
            ),
            (
                "(作者)",
                "出版社",
                "人民文学出版社 (2020年3月25日)",
                "语种",
                "简体中文",
                "zho",
                "2020-03-25",
            ),
        ] {
            let html = format!(
                r#"<html><input name="ASIN" value="B0LOC00001"><strong id="binding">Kindle</strong>
                <h1 id="productTitle">Book</h1>
                <div id="bylineInfo">
                    <span class="author"><a>Regional Author</a><span class="contribution">{role}</span></span>
                    <span class="author"><a>Ignored Artist</a><span class="contribution">(Illustrator)</span></span>
                </div>
                <div id="detailBullets_feature_div"><ul>
                    <li>{label_pub} : {pub_val}</li>
                    <li>{label_lang} : {lang_val}</li>
                </ul></div></html>"#
            );
            let doc = parse_page(html.as_bytes(), "Amazon").unwrap();
            let ed = amazon_detail(&doc, "B0LOC00001", None).unwrap();
            assert_eq!(ed.authors, vec!["Regional Author"], "role={role}");
            assert_eq!(ed.pubdate, expected_date, "role={role}");
            assert_eq!(ed.language, expected_lang, "role={role}");
        }
    }

    #[test]
    fn amazon_detail_rejects_editor_only_roles_and_preserves_colons_in_table_values() {
        let html = r#"<html><input name="ASIN" value="B0ED000001"><strong id="binding">Kindle Edition</strong>
            <h1 id="productTitle">Edited Anthology</h1>
            <div id="bylineInfo">
                <span class="author"><a class="a-link-normal">Jane Editor</a><span class="contribution">(Editor)</span></span>
                <span class="author"><a class="a-link-normal">Hans Herausgeber</a><span class="contribution">(Herausgeber)</span></span>
            </div>
            <table id="productDetails_detailBullets_sections1">
                <tr><th>Publisher</th><td>Imprint: Division (25 August 2020)</td></tr>
                <tr><th>ISBN-13</th><td>978-0316334754</td></tr>
            </table></html>"#;
        let doc = parse_page(html.as_bytes(), "Amazon").unwrap();
        let ed = amazon_detail(&doc, "B0ED000001", Some("9780316334754")).unwrap();
        assert!(ed.authors.is_empty());
        assert_eq!(ed.publisher, "Imprint: Division");
        assert_eq!(ed.pubdate, "2020-08-25");
        assert_eq!(ed.listed_isbn, "9780316334754");
    }

    #[test]
    fn amazon_detail_parses_colonless_list_item_span_pairs() {
        let html = r#"<html><input name="ASIN" value="B0BUL00001"><strong id="binding">Kindle Edition</strong>
            <h1 id="productTitle">Bullet Span Book</h1>
            <div id="detailBullets_feature_div"><ul class="detail-bullet-list">
                <li><span class="a-list-item"><span class="a-text-bold">Publisher</span><span>Imprint: Division (25 August 2020)</span></span></li>
                <li><span class="a-list-item"><span class="a-text-bold">Language</span><span>English</span></span></li>
                <li><span class="a-list-item"><span class="a-text-bold">ISBN-13</span><span>978-0316334754</span></span></li>
            </ul></div></html>"#;
        let doc = parse_page(html.as_bytes(), "Amazon").unwrap();
        let ed = amazon_detail(&doc, "B0BUL00001", Some("9780316334754")).unwrap();
        assert_eq!(ed.publisher, "Imprint: Division");
        assert_eq!(ed.pubdate, "2020-08-25");
        assert_eq!(ed.language, "eng");
        assert_eq!(ed.listed_isbn, "9780316334754");
    }

    #[test]
    fn amazon_detail_parses_feature_bullets_and_detail_bullets_container() {
        let html = r#"<html><input name="ASIN" value="B0FEAT0001"><strong id="binding">Kindle Edition</strong>
            <h1 id="productTitle">Feature Bullets Book</h1>
            <div id="featureBulletsAndDetailBullets_feature_div" data-feature-name="featureBulletsAndDetailBullets"><ul>
                <li><span class="a-list-item"><span class="a-text-bold">Publisher</span><span>Harbor Press (14 May 2024)</span></span></li>
                <li><span class="a-list-item"><span class="a-text-bold">Language</span><span>English</span></span></li>
                <li><span class="a-list-item"><span class="a-text-bold">ISBN-13</span><span>978-0-7432-7356-5</span></span></li>
            </ul></div></html>"#;
        let doc = parse_page(html.as_bytes(), "Amazon").unwrap();
        let ed = amazon_detail(&doc, "B0FEAT0001", Some("9780743273565")).unwrap();
        assert_eq!(ed.publisher, "Harbor Press");
        assert_eq!(ed.pubdate, "2024-05-14");
        assert_eq!(ed.language, "eng");
        assert_eq!(ed.listed_isbn, "9780743273565");
    }
}
