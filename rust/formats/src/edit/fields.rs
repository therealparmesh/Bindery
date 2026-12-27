use super::{
    Edits, MetadataAdded, OPF, attribute, clear_file_as, insert_before_close, meta_node, meta_prop,
    metadata_items, opf_attr, opf_element_prefix, remove, replace_element_text, select_main_title,
    split_identifier_pairs, unique_id, unique_id_avoiding, update_package_prefix, write_dc,
    write_epub2_authors, write_epub3_authors, xml_escape,
};
use crate::metadata::{
    canonical_identifier_scheme, is_dc_ns, is_epub3_version, is_series_collection,
    is_undefined_pubdate, node_text, normalize_isbn, normalize_isbn_value, parse_bare_identifier,
    refined, split_comma_tags, strip_isbn_prefix,
};
use roxmltree::Node;
use std::collections::{BTreeMap, BTreeSet};

// Collect edits against the original document so all ranges stay valid until
// the package is rewritten. Newly added elements are not part of that tree.
struct FieldEditor<'a> {
    metadata: Node<'a, 'a>,
    prefix: Option<&'a str>,
    epub3: bool,
    merge_identifiers: bool,
    edits: Edits,
    added: MetadataAdded,
    need_calibre_prefix: bool,
    main_title: Option<Node<'a, 'a>>,
    new_title_id: Option<String>,
}

pub(super) fn modify_fields(
    metadata: Node<'_, '_>,
    fields: &BTreeMap<String, String>,
    merge_identifiers: bool,
) -> Result<Edits, String> {
    let doc = metadata.document();
    let epub3 = is_epub3_version(doc);
    let prefix = opf_element_prefix(doc);
    let mut editor = FieldEditor {
        metadata,
        prefix,
        epub3,
        merge_identifiers,
        edits: Vec::new(),
        added: MetadataAdded::default(),
        need_calibre_prefix: false,
        main_title: if fields.contains_key("title") || fields.contains_key("title_sort") {
            select_main_title(metadata, epub3)
        } else {
            None
        },
        new_title_id: None,
    };
    let authors = fields.contains_key("authors") || fields.contains_key("author_sort");
    if authors {
        if epub3 {
            write_epub3_authors(
                metadata,
                prefix,
                fields,
                &mut editor.edits,
                &mut editor.added,
            );
        } else {
            write_epub2_authors(
                doc.input_text(),
                metadata,
                fields,
                &mut editor.edits,
                &mut editor.added,
            );
        }
    }
    if epub3 && (fields.contains_key("series") || fields.contains_key("series_index")) {
        editor.write_series(
            fields.get("series").map(|s| s.trim()),
            fields.get("series_index").map(|s| s.trim()),
        );
    }
    // BTreeMap order keeps title before title_sort. Process paired identifiers once.
    for (key, value) in fields {
        let value = value.trim();
        match key.as_str() {
            "authors" | "author_sort" => {}
            "series" | "series_index" if epub3 => {}
            "title" => editor.write_dc_field(
                "title",
                value,
                epub3
                    && fields
                        .get("title_sort")
                        .is_some_and(|s| !s.trim().is_empty()),
                !fields.contains_key("title_sort"),
            ),
            "publisher" => editor.write_dc_field("publisher", value, false, false),
            "comments" => editor.write_dc_field("description", value, false, false),
            "pubdate" => editor.write_dc_field("date", value, false, false),
            "tags" => editor.write_dc_field("subject", value, false, false),
            "languages" => editor.write_dc_field("language", value, false, false),
            "title_sort" if epub3 => editor.write_title_sort(value),
            "title_sort" => {
                if let Some(title) = editor.main_title {
                    clear_file_as(&mut editor.edits, doc.input_text(), editor.metadata, title);
                }
                editor.write_named("calibre:title_sort", value);
            }
            "rating" if epub3 => editor.write_rating(value),
            "series" | "series_index" | "rating" => {
                editor.write_named(&format!("calibre:{key}"), value)
            }
            "user_metadata" => editor.write_user_metadata(value)?,
            "isbn" if fields.contains_key("identifiers") => {}
            "identifiers" | "isbn" => editor.write_identifiers(fields)?,
            _ => return Err(format!("Unsupported embedded metadata field: {key}")),
        }
    }
    editor.finish(epub3 && authors)
}

fn named(n: Node<'_, '_>, name: &str) -> bool {
    n.tag_name().name() == "meta" && n.attribute("name") == Some(name)
}

impl<'a> FieldEditor<'a> {
    fn remove_matching(&mut self, matches: impl Fn(Node<'a, 'a>) -> bool) {
        for n in metadata_items(self.metadata) {
            if matches(n) {
                remove(&mut self.edits, n, self.metadata);
            }
        }
    }

    fn write_named(&mut self, name: &str, value: &str) {
        self.remove_matching(|n| named(n, name));
        if !value.is_empty() {
            self.added.push_meta(&meta_node(self.prefix, name, value));
        }
    }

    fn write_rating(&mut self, value: &str) {
        self.remove_matching(|n| {
            named(n, "calibre:rating")
                || (n.tag_name().name() == "meta"
                    && n.attribute("property") == Some("calibre:rating"))
        });
        if !value.is_empty() {
            self.need_calibre_prefix = true;
            self.added.push_meta(&meta_prop(
                self.prefix,
                " property=\"calibre:rating\"",
                value,
            ));
        }
    }

    fn refine(&mut self, id: &str, property: &str, value: &str) {
        self.added.push_meta(&meta_prop(
            self.prefix,
            &format!(" refines=\"#{}\" property=\"{property}\"", xml_escape(id)),
            value,
        ));
    }

    fn clear_refinements(&mut self, id: &str, property: &str) {
        for n in metadata_items(self.metadata)
            .into_iter()
            .filter(|n| refines(*n, id, property))
        {
            self.edits.push((n.range(), String::new()));
        }
    }

    fn new_series(&mut self, name: &str, index: Option<&str>) {
        let id = unique_id(self.metadata.document(), "id-series");
        self.added.push_meta(&meta_prop(
            self.prefix,
            &format!(
                " property=\"belongs-to-collection\" id=\"{}\"",
                xml_escape(&id)
            ),
            name,
        ));
        self.refine(&id, "collection-type", "series");
        if let Some(value) = index.filter(|s| !s.is_empty()) {
            self.refine(&id, "group-position", value);
        }
    }

    fn write_series(&mut self, name: Option<&str>, index: Option<&str>) {
        let metadata = self.metadata;
        let doc = metadata.document();
        let items = metadata_items(metadata);
        let legacy_name = items
            .iter()
            .filter(|n| named(**n, "calibre:series"))
            .find_map(|n| n.attribute("content"))
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let legacy_index = items
            .iter()
            .find(|n| named(**n, "calibre:series_index"))
            .and_then(|n| n.attribute("content"))
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let series: Vec<_> = items
            .iter()
            .copied()
            .filter(|n| is_series_collection(metadata, *n))
            .collect();
        let replace_legacy = name.is_some() || !series.is_empty() || legacy_name.is_some();
        self.remove_matching(|n| {
            named(n, "calibre:series_index") || (replace_legacy && named(n, "calibre:series"))
        });

        if series.is_empty() {
            // An explicit empty string clears the field. Only an omitted value inherits.
            if let Some(title) = name.or(legacy_name).filter(|s| !s.is_empty()) {
                self.new_series(title, index.or(legacy_index));
            }
            return;
        }

        let mut allocated = BTreeSet::new();
        for (i, node) in series.into_iter().enumerate() {
            // A rename keeps one series. An index-only change applies to every series.
            if let Some(title) = name {
                if title.is_empty() || i > 0 {
                    remove(&mut self.edits, node, metadata);
                    continue;
                }
                replace_element_text(&mut self.edits, doc.input_text(), node, title);
            }
            let id = if let Some(id) = node.attribute("id") {
                id.to_owned()
            } else if name.is_some() || index.is_some_and(|v| !v.is_empty()) {
                let id = unique_id_avoiding(doc, "id-series", &mut allocated);
                attribute(&mut self.edits, doc.input_text(), node, "id", &id);
                id
            } else {
                continue;
            };
            if let Some(value) = index {
                self.clear_refinements(&id, "group-position");
                if !value.is_empty() {
                    self.refine(&id, "group-position", value);
                }
            } else if let Some(value) = legacy_index
                && !items.iter().any(|n| refines(*n, &id, "group-position"))
            {
                self.refine(&id, "group-position", value);
            }
        }
    }

    fn write_dc_field(
        &mut self,
        dc: &str,
        value: &str,
        assign_title_id: bool,
        clear_stale_title_file_as: bool,
    ) {
        let metadata = self.metadata;
        let mut nodes: Vec<_> = if dc == "title" {
            if self.epub3 {
                for n in metadata_items(metadata).into_iter().filter(|n| {
                    is_dc_ns(n.tag_name().namespace())
                        && n.tag_name().name().eq_ignore_ascii_case("title")
                        && Some(*n) != self.main_title
                        && refined(metadata, *n, "title-type").is_some_and(|t| {
                            t.eq_ignore_ascii_case("subtitle")
                                || t.eq_ignore_ascii_case("sub-title")
                        })
                }) {
                    remove(&mut self.edits, n, metadata);
                }
            }
            self.main_title.into_iter().collect()
        } else {
            metadata_items(metadata)
                .into_iter()
                .filter(|n| {
                    is_dc_ns(n.tag_name().namespace())
                        && n.tag_name().name().eq_ignore_ascii_case(dc)
                })
                .collect()
        };
        if dc == "date" && !self.epub3 {
            nodes.retain(|n| {
                opf_attr(*n, "event").is_none_or(|v| v.eq_ignore_ascii_case("publication"))
            });
        }
        let language_codes;
        let values: Vec<_> = match dc {
            "subject" => split_comma_tags(value).collect(),
            "language" => {
                if value.split(',').all(|s| s.trim().is_empty()) {
                    vec!["und"]
                } else {
                    let orig_langs: Vec<String> = nodes.iter().map(|n| node_text(*n)).collect();
                    language_codes =
                        crate::languages::for_opf(orig_langs.iter().map(String::as_str), value);
                    if language_codes.is_empty() {
                        if !nodes.is_empty() {
                            return;
                        }
                        vec!["und"]
                    } else {
                        language_codes
                            .iter()
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                            .collect()
                    }
                }
            }
            "date" if is_undefined_pubdate(value) => Vec::new(),
            _ if value.is_empty() => Vec::new(),
            _ => vec![value],
        };
        for i in 0..nodes.len().max(values.len()) {
            let value = values.get(i);
            if let Some(&node) = nodes.get(i) {
                let stale_event = self.epub3
                    && dc == "date"
                    && (node.attribute((OPF, "event")).is_some()
                        || node.attribute("event").is_some());
                // Preserve refinements on retained nodes. Normalize mixed-case OPF 1.2 names.
                if let Some(v) = value
                    && node.tag_name().name() == dc
                    && !stale_event
                {
                    let src = metadata.document().input_text();
                    if clear_stale_title_file_as && node_text(node) != *v {
                        clear_file_as(&mut self.edits, src, metadata, node);
                    }
                    replace_element_text(&mut self.edits, src, node, v);
                    continue;
                }
                remove(&mut self.edits, node, metadata);
                if dc == "title" {
                    self.main_title = None;
                }
            }
            if let Some(v) = value {
                let attrs = if assign_title_id {
                    let id = unique_id(metadata.document(), "id-title");
                    let attr = format!(" id=\"{}\"", xml_escape(&id));
                    self.new_title_id = Some(id);
                    attr
                } else {
                    String::new()
                };
                self.added.push_dc(&write_dc(dc, v, &attrs));
            }
        }
    }

    fn write_title_sort(&mut self, value: &str) {
        self.remove_matching(|n| named(n, "calibre:title_sort"));
        if let Some(id) = self.new_title_id.take() {
            self.refine(&id, "file-as", value);
            return;
        }
        let Some(title) = self.main_title else {
            return;
        };
        if let Some(a) = title.attributes().find(|a| a.name() == "file-as") {
            self.edits.push((a.range(), String::new()));
        }
        let id = if let Some(id) = title.attribute("id") {
            self.clear_refinements(id, "file-as");
            id.to_owned()
        } else if !value.is_empty() {
            let doc = self.metadata.document();
            let id = unique_id(doc, "id-title");
            attribute(&mut self.edits, doc.input_text(), title, "id", &id);
            id
        } else {
            return;
        };
        if !value.is_empty() && !id.is_empty() {
            self.refine(&id, "file-as", value);
        }
    }

    fn write_user_metadata(&mut self, value: &str) -> Result<(), String> {
        self.remove_matching(|n| {
            n.tag_name().name() == "meta"
                && (n
                    .attribute("name")
                    .is_some_and(|v| v.starts_with("calibre:user_metadata:"))
                    || n.attribute("property") == Some("calibre:user_metadata"))
        });
        if value.is_empty() {
            return Ok(());
        }
        let mut parsed: serde_json::Map<String, serde_json::Value> = serde_json::from_str(value)
            .map_err(|e| format!("Invalid user_metadata JSON object: {e}"))?;
        if parsed.is_empty() {
            return Ok(());
        }
        // Both OPF 2 and OPF 3 store the legacy separator alongside the full is_multiple2 object.
        for column in parsed.values_mut() {
            super::normalize_user_metadata_is_multiple(column);
        }
        if self.epub3 {
            self.need_calibre_prefix = true;
            let serialized = serde_json::to_string(&parsed).map_err(|e| e.to_string())?;
            self.added.push_meta(&meta_prop(
                self.prefix,
                " property=\"calibre:user_metadata\"",
                &serialized,
            ));
        } else {
            for (key, column) in parsed {
                let name = format!(
                    "calibre:user_metadata:#{}",
                    key.strip_prefix('#').unwrap_or(&key)
                );
                self.added
                    .push_meta(&meta_node(self.prefix, &name, &column.to_string()));
            }
        }
        Ok(())
    }

    fn write_identifiers(&mut self, fields: &BTreeMap<String, String>) -> Result<(), String> {
        let normalize_id_value = |kind: &str, raw: &str| -> String {
            let trimmed = raw.trim();
            if kind == "isbn" {
                normalize_isbn_value(trimmed)
                    .unwrap_or_else(|| strip_isbn_prefix(trimmed).to_owned())
            } else {
                trimmed.to_owned()
            }
        };
        let parse_node_id = |node: Node<'_, '_>| -> (String, String, bool, bool) {
            let text = node_text(node);
            let text = text.as_str();
            let scheme = opf_attr(node, "scheme")
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let urn = text
                .as_bytes()
                .get(..4)
                .filter(|s| s.eq_ignore_ascii_case(b"urn:"))
                .and_then(|_| text[4..].split_once(':'));
            let bare = if scheme.is_none() && urn.is_none() {
                parse_bare_identifier(text)
            } else {
                None
            };
            let bare_isbn = scheme.is_none()
                && urn.is_none()
                && bare.is_none()
                && normalize_isbn(text).is_some();
            let raw_kind = scheme
                .or_else(|| urn.map(|(s, _)| s))
                .or_else(|| bare.map(|(s, _)| s))
                .or(bare_isbn.then_some("isbn"))
                .unwrap_or("uri");
            let kind = canonical_identifier_scheme(raw_kind);
            let raw_val = if let Some(sc) = scheme {
                let raw_sc = sc.to_ascii_lowercase();
                let urn_p = format!("urn:{raw_sc}:");
                let sc_p = format!("{raw_sc}:");
                text.as_bytes()
                    .get(..urn_p.len())
                    .filter(|p| p.eq_ignore_ascii_case(urn_p.as_bytes()))
                    .map(|_| text[urn_p.len()..].trim())
                    .or_else(|| {
                        text.as_bytes()
                            .get(..sc_p.len())
                            .filter(|p| p.eq_ignore_ascii_case(sc_p.as_bytes()))
                            .map(|_| text[sc_p.len()..].trim())
                    })
                    .unwrap_or(text)
            } else if let Some((_, v)) = urn.or(bare) {
                v.trim()
            } else {
                text
            };
            let norm_val = normalize_id_value(&kind, raw_val);
            (kind, norm_val, urn.is_some(), bare.is_some())
        };
        let mut values = BTreeMap::new();
        if let Some(raw) = fields.get("identifiers") {
            for (kind, val) in split_identifier_pairs(raw.trim())? {
                if !val.trim().is_empty() {
                    let kind = canonical_identifier_scheme(&kind);
                    let norm = normalize_id_value(&kind, &val);
                    values.insert(kind, norm);
                }
            }
        }
        if let Some(isbn) = fields.get("isbn").map(|s| s.trim()) {
            if isbn.is_empty() {
                values.remove("isbn");
            } else {
                values.insert("isbn".into(), normalize_id_value("isbn", isbn));
            }
        }
        let incoming_keys: BTreeSet<String> = values.keys().cloned().collect();
        let doc = self.metadata.document();
        let unique = doc.root_element().attribute("unique-identifier");
        let prefix = self.metadata.lookup_prefix(OPF);
        let id_nodes: Vec<Node<'_, '_>> = metadata_items(self.metadata)
            .into_iter()
            .filter(|n| {
                is_dc_ns(n.tag_name().namespace())
                    && n.tag_name().name().eq_ignore_ascii_case("identifier")
            })
            .collect();
        let is_pkg_node = |n: Node<'_, '_>| unique.is_some() && n.attribute("id") == unique;
        let pkg_node = id_nodes.iter().copied().find(|&n| is_pkg_node(n));
        let pkg_id: Option<(String, String)> = pkg_node.map(|n| {
            let (kind, val, _, _) = parse_node_id(n);
            (kind, val)
        });
        // Never mutate or delete the package unique-identifier; if it already holds
        // the exact requested value for its scheme, skip emitting a duplicate.
        if let Some((pk, pv)) = &pkg_id
            && values.get(pk).is_some_and(|v| v == pv)
        {
            values.remove(pk);
        }
        let epub3_text = |kind: &str, val: &str| match kind {
            "isbn" | "uuid" => as_urn(kind, val),
            _ => format!("{kind}:{val}"),
        };
        let mut emitted = String::new();
        for node in id_nodes {
            if is_pkg_node(node) {
                continue;
            }
            let (kind, val, is_urn, is_bare) = parse_node_id(node);
            if !fields.contains_key("identifiers") && kind != "isbn" {
                continue;
            }
            let duplicates_pkg_uuid_or_calibre = matches!(kind.as_str(), "uuid" | "calibre")
                && pkg_id.as_ref().is_some_and(|(pk, pv)| {
                    (pk == &kind || pk == "uri") && pv.eq_ignore_ascii_case(&val)
                });
            let Some(new) = values.remove(&kind) else {
                let preserve = !duplicates_pkg_uuid_or_calibre
                    && (matches!(kind.as_str(), "calibre" | "uuid")
                        || (self.merge_identifiers
                            && !val.is_empty()
                            && !incoming_keys.contains(&kind)));
                if !preserve {
                    remove(&mut self.edits, node, self.metadata);
                }
                continue;
            };
            let replacement = if is_urn {
                as_urn(&kind, &new)
            } else if is_bare {
                format!("{kind}:{new}")
            } else {
                new.clone()
            };
            let needs_before_pkg = pkg_node.is_some_and(|p| node.range().start > p.range().start)
                && pkg_id.as_ref().is_some_and(|(pk, _)| pk == &kind);
            if node.tag_name().name() == "identifier" && !needs_before_pkg {
                replace_element_text(&mut self.edits, doc.input_text(), node, &replacement);
            } else {
                let attrs = node
                    .attribute("id")
                    .map(|id| format!(" id=\"{}\"", xml_escape(id)))
                    .unwrap_or_default();
                remove(&mut self.edits, node, self.metadata);
                let xml = if self.epub3 {
                    let text = if is_urn || is_bare {
                        replacement
                    } else {
                        epub3_text(&kind, &new)
                    };
                    write_dc("identifier", &text, &attrs)
                } else {
                    epub2_id(prefix, &kind, &new, &attrs)
                };
                emitted.push_str(&xml);
            }
        }
        for (kind, val) in values {
            let xml = if self.epub3 {
                write_dc("identifier", &epub3_text(&kind, &val), "")
            } else {
                epub2_id(prefix, &kind, &val, "")
            };
            emitted.push_str(&xml);
        }
        if !emitted.is_empty() {
            if let Some(pkg) = pkg_node {
                let pos = pkg.range().start;
                self.edits.push((pos..pos, emitted));
            } else {
                self.added.push_dc(&emitted);
            }
        }
        Ok(())
    }

    fn finish(mut self, strip_marc_prefix: bool) -> Result<Edits, String> {
        let metadata = self.metadata;
        let doc = metadata.document();
        let src = doc.input_text();
        let edits = &mut self.edits;
        let mut added = self.added;
        if self.epub3 {
            let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
            if let Some(modified) = metadata_items(metadata).into_iter().find(|n| {
                n.tag_name().name() == "meta"
                    && n.attribute("property") == Some("dcterms:modified")
                    && n.attribute("refines").is_none()
            }) {
                replace_element_text(edits, src, modified, &now);
            } else {
                added.push_meta(&meta_prop(
                    self.prefix,
                    " property=\"dcterms:modified\"",
                    &now,
                ));
            }
        }
        update_package_prefix(doc, src, edits, strip_marc_prefix, self.need_calibre_prefix);
        let container = |name: &str| {
            metadata
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == name)
        };
        let dc = container("dc-metadata");
        let meta = container("x-metadata").or_else(|| {
            (metadata.tag_name().name() == "dc-metadata")
                .then(|| {
                    metadata.parent().and_then(|p| {
                        p.children()
                            .find(|n| n.is_element() && n.tag_name().name() == "x-metadata")
                    })
                })
                .flatten()
        });
        if dc.is_some() || meta.is_some() {
            if !added.dc.is_empty() {
                insert_before_close(edits, src, dc.unwrap_or(metadata), added.dc)?;
            }
            if !added.meta.is_empty() {
                insert_before_close(edits, src, meta.unwrap_or(metadata), added.meta)?;
            }
        } else if !added.combined.is_empty() {
            insert_before_close(edits, src, metadata, added.combined)?;
        }
        Ok(self.edits)
    }
}

fn refines(node: Node<'_, '_>, id: &str, property: &str) -> bool {
    node.attribute("property") == Some(property)
        && node.attribute("refines").and_then(|s| s.strip_prefix('#')) == Some(id)
}

fn as_urn(kind: &str, value: &str) -> String {
    let prefix = format!("urn:{kind}:");
    if value
        .get(..prefix.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(&prefix))
    {
        value.to_owned()
    } else {
        format!("{prefix}{value}")
    }
}

fn epub2_id(prefix: Option<&str>, kind: &str, value: &str, id_attr: &str) -> String {
    let scheme = xml_escape(&kind.to_ascii_uppercase());
    let attr = match prefix {
        Some(p) if !p.is_empty() => format!(" {p}:scheme=\"{scheme}\""),
        _ => format!(" xmlns:opf=\"{OPF}\" opf:scheme=\"{scheme}\""),
    };
    let formatted = if kind == "uuid" {
        as_urn(kind, value)
    } else {
        value.to_owned()
    };
    write_dc("identifier", &formatted, &format!("{id_attr}{attr}"))
}
