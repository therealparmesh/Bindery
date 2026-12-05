//! Test fixture driving Calibre 9.20 OEB pipeline cases for `rust-anything app replay`.

use calibre_formats::{
    convert_with_pipeline,
    oeb::{
        PipelineOptions, dom,
        flatcss::{KeyMapper, ScaleMapper, html_attribute_color, normalize_filter_css},
        transforms::{
            apply_search_replace, extract_data_urls, linearize_tables, remove_adobe_margins,
            remove_fake_margins, remove_first_image, unsmarten_text,
        },
    },
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
};

const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        eprintln!("usage: oeb_fixture <unit-case | convert src dst opts.json>");
        std::process::exit(2);
    };

    if cmd == "convert" {
        let src = Path::new(&args[1]);
        let dst = Path::new(&args[2]);
        let opts_raw = fs::read_to_string(&args[3]).expect("read opts json");
        let opts_val: Value = serde_json::from_str(&opts_raw).expect("parse opts json");
        let opts = PipelineOptions::from_json(&opts_val);
        if let Err(e) = convert_with_pipeline(src, dst, &opts) {
            eprintln!("convert failed: {e}");
            std::process::exit(1);
        }
        return;
    }

    let out: Value = match cmd {
        "unit-key-mapper-default" => {
            let km = KeyMapper::new(
                12.0,
                12.0,
                &[5.0, 7.0, 9.0, 12.0, 13.5, 17.0, 20.0, 22.0, 24.0],
            );
            let sizes: &[(&str, f64)] = &[
                ("0", 0.0),
                ("6", 6.0),
                ("8", 8.0),
                ("9", 9.0),
                ("10", 10.0),
                ("11.95", 11.95),
                ("12", 12.0),
                ("12.05", 12.05),
                ("14", 14.0),
                ("16", 16.0),
                ("18", 18.0),
                ("24", 24.0),
                ("36", 36.0),
            ];
            let mut map = Map::new();
            for &(k, s) in sizes {
                map.insert(k.into(), json!(km.map(s)));
            }
            Value::Object(map)
        }
        "unit-key-mapper-custom" => {
            let km = KeyMapper::new(10.0, 14.0, &[8.0, 10.0, 12.0, 14.0, 16.0, 20.0, 24.0]);
            let sizes: &[(&str, f64)] = &[
                ("6", 6.0),
                ("8", 8.0),
                ("10", 10.0),
                ("11", 11.0),
                ("12", 12.0),
                ("14", 14.0),
                ("16", 16.0),
                ("18", 18.0),
                ("22", 22.0),
                ("30", 30.0),
            ];
            let mut map = Map::new();
            for &(k, s) in sizes {
                map.insert(k.into(), json!(km.map(s)));
            }
            Value::Object(map)
        }
        "unit-scale-mapper" => {
            let sm = ScaleMapper::new(10.0, 15.0);
            let sizes: &[(&str, f64)] = &[
                ("8", 8.0),
                ("10", 10.0),
                ("12", 12.0),
                ("14.5", 14.5),
                ("20", 20.0),
            ];
            let mut map = Map::new();
            for &(k, s) in sizes {
                let v = (sm.map(s) * 1_000_000.0).round() / 1_000_000.0;
                map.insert(k.into(), json!(v));
            }
            Value::Object(map)
        }
        "unit-html-attr-color" => {
            let inputs = [
                "ff00aa",
                "abc",
                "#123456",
                "red",
                "  00ff00 ",
                "notacolor",
                "12345",
                "rgb(1, 2, 3)",
                "",
                "FFFFFF",
            ];
            let mut map = Map::new();
            for s in inputs {
                map.insert(s.into(), json!(html_attribute_color(s)));
            }
            Value::Object(map)
        }
        "unit-unsmarten-text" => {
            let samples = [
                "“Hello,” she said—wait… isn’t it ‘dawn’?",
                "dash–en and —em and &#8211; &#8212; &ndash; &mdash; &hellip; &#8230;",
                "&ldquo;Q&rdquo; &bdquo;G&ldquo; &#8220;A&#8221; &#8222;B&#8243;",
                "&lsquo;a&rsquo; &prime; &#8216;b&#8217; &#8242; ′ ″ „",
                "Plain ASCII text 123!",
            ];
            json!(
                samples
                    .iter()
                    .map(|s| unsmarten_text(s))
                    .collect::<Vec<_>>()
            )
        }
        "unit-filter-css-expand" => {
            let groups: &[&[&str]] = &[
                &["font"],
                &["margin"],
                &["padding"],
                &["border"],
                &["border-top"],
                &["border-width"],
                &["list-style"],
                &["color", "margin"],
            ];
            let mut map = Map::new();
            for g in groups {
                let expanded: Vec<String> = normalize_filter_css(g.iter().copied())
                    .into_iter()
                    .collect();
                map.insert(g.join(","), json!(expanded));
            }
            Value::Object(map)
        }
        "unit-linearize-tables" => {
            let html = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><table id="t1" class="keep" border="1" cellpadding="2" cellspacing="3" align="center" width="100%" summary="s" frames="box" rules="all"><caption align="top">Cap</caption><thead><tr valign="top"><th colspan="2" style="color:red">H1</th></tr></thead><tbody><tr><td rowspan="2" height="20" font="x">CellA</td><td>CellB</td></tr></tbody></table></body></html>"#;
            let mut root = dom::parse_xml(html).unwrap();
            linearize_tables(&mut root);
            let mut tags = Vec::new();
            let mut attrs = Vec::new();
            fn walk(el: &dom::Element, tags: &mut Vec<String>, attrs: &mut Vec<Vec<[String; 2]>>) {
                let local = el.local_name();
                if !matches!(local, "html" | "body") {
                    tags.push(local.to_owned());
                    let mut a: Vec<[String; 2]> = el
                        .attrs
                        .iter()
                        .map(|(k, v)| [k.clone(), v.clone()])
                        .collect();
                    a.sort();
                    attrs.push(a);
                }
                for ch in &el.children {
                    if let dom::Node::Element(c) = ch {
                        walk(c, tags, attrs);
                    }
                }
            }
            walk(&root, &mut tags, &mut attrs);
            let text = root
                .text_content()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            json!({ "tags": tags, "attrs": attrs, "text": text })
        }
        "unit-remove-adobe-margins" => {
            let xml = r#"<ade:template xmlns:ade="http://ns.adobe.com/2006/ade"><ade:page-master margin-left="1em" margin-right="1em" margin-top="2em" margin-bottom="2em" id="p1"/></ade:template>"#;
            let mut root = dom::parse_xml(xml).unwrap();
            remove_adobe_margins(&mut root);
            let dom::Node::Element(pm) = &root.children[0] else {
                panic!("missing page-master")
            };
            let mut a: Vec<[String; 2]> = pm
                .attrs
                .iter()
                .map(|(k, v)| [k.clone(), v.clone()])
                .collect();
            a.sort();
            json!({ "attrs": a })
        }
        "unit-remove-fake-margins" => {
            let mut out = Map::new();
            for (label, count, neg_indent) in [
                ("removed_30", 30usize, false),
                ("kept_neg_indent", 30, true),
                ("kept_below_25", 10, false),
            ] {
                let mut rules: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::from([
                    (
                        "p1".into(),
                        BTreeMap::from([
                            ("margin-left".into(), "2em".into()),
                            ("margin-right".into(), "2em".into()),
                        ]),
                    ),
                    (
                        "p2".into(),
                        BTreeMap::from([
                            ("margin-left".into(), "2em".into()),
                            ("text-indent".into(), "-1em".into()),
                        ]),
                    ),
                ]);
                let mut ps = String::new();
                for i in 0..count {
                    let cls = if neg_indent && i == 0 { "p2" } else { "p1" };
                    ps.push_str(&format!("<p class=\"{cls}\">Line {i}</p>"));
                }
                let doc = dom::parse_xml(&format!(
                    "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>{ps}</body></html>"
                ))
                .unwrap();
                remove_fake_margins(&[doc], &mut rules);
                let mut res = Map::new();
                for (k, v) in rules {
                    res.insert(format!(".{k}"), json!(v));
                }
                out.insert(label.into(), Value::Object(res));
            }
            Value::Object(out)
        }
        "unit-data-url-extract" => {
            let html = format!(
                "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><img src=\"data:image/png;base64,{PNG_B64}\"/><img src=\"data:image/png;base64,!!!invalid!!!\"/></body></html>"
            );
            let mut docs = vec![("c1.xhtml".into(), dom::parse_xml(&html).unwrap())];
            let existing = BTreeSet::from(["c1.xhtml".into()]);
            let added = extract_data_urls(&mut docs, &existing);
            let body = docs[0].1.find_child("body").unwrap();
            let srcs: Vec<String> = body
                .children
                .iter()
                .filter_map(|n| match n {
                    dom::Node::Element(e) if e.local_name() == "img" => {
                        e.attr("src").map(str::to_owned)
                    }
                    _ => None,
                })
                .collect();
            let added_json: Vec<Value> = added
                .into_iter()
                .map(|(h, m, b)| json!([h, m, b.len()]))
                .collect();
            json!({ "srcs": srcs, "added": added_json })
        }
        "unit-remove-first-image" => {
            let mut out = Map::new();
            for (label, with_text) in [("empty_removed", false), ("with_text_kept", true)] {
                let extra = if with_text { "<p>Keep me</p>" } else { "" };
                let d1 = dom::parse_xml(&format!(
                    "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><img src=\"cover.png\"/>{extra}</body></html>"
                ))
                .unwrap();
                let d2 = dom::parse_xml(
                    "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p>Chapter 2</p></body></html>",
                )
                .unwrap();
                let mut spine = vec![("c1.xhtml".into(), d1), ("c2.xhtml".into(), d2)];
                let mut hrefs =
                    BTreeSet::from(["cover.png".into(), "c1.xhtml".into(), "c2.xhtml".into()]);
                let (removed_img, _) = remove_first_image(&mut spine, &hrefs);
                if let Some(img) = removed_img {
                    hrefs.remove(&img);
                }
                let spine_names: Vec<String> = spine.into_iter().map(|(h, _)| h).collect();
                out.insert(
                    label.into(),
                    json!({ "spine": spine_names, "has_image": hrefs.contains("cover.png") }),
                );
            }
            Value::Object(out)
        }
        "unit-search-replace" => {
            let sample = "Intro\nPage 42\nBody café\nPAGE 7\nEnd";
            let stripped =
                apply_search_replace(sample, &[(r"^Page\s+\d+$".into(), String::new())]).unwrap();
            let tagged =
                apply_search_replace(sample, &[("café".into(), "harbour".into())]).unwrap();
            json!({ "stripped": stripped, "tagged": tagged })
        }
        other => {
            eprintln!("unknown case {other}");
            std::process::exit(2);
        }
    };
    println!("{out}");
}
