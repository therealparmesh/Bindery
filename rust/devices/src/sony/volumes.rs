//! Keep PRS-505 card record IDs and playlist references unique across mounted volumes.
use super::{
    Document, Storage, finish, firmware_named, is_firmware_node, records, set_attr, source,
    write_at,
};
use crate::folder::{Profile, device_lock};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

fn increment(id: u64) -> io::Result<u64> {
    id.checked_add(1)
        .ok_or_else(|| io::Error::other("Sony ID counter is full"))
}

// Preserve stable main IDs and reserve one source ID before each card's records.
// Only direct children own IDs. Nested playlist items refer to those owners.
fn card_edits(raw: &str, next: &mut u64) -> io::Result<super::Edits> {
    let doc = Document::parse(raw).map_err(io::Error::other)?;
    let mut owners: Vec<_> = doc
        .root_element()
        .children()
        .filter(|n| is_firmware_node(*n) && n.has_attribute("id"))
        .collect();
    if owners.is_empty() {
        return Ok(Vec::new());
    }
    owners.sort_by_key(|n| n.attribute("id").and_then(|v| v.parse::<u64>().ok()));
    let source_id = next.to_string();
    *next = increment(*next)?;
    let mut ids = BTreeMap::new();
    let mut edits = Vec::new();
    for node in owners {
        let old = node.attribute("id").unwrap();
        let new = next.to_string();
        *next = increment(*next)?;
        if old != new {
            set_attr(raw, &mut edits, node, "id", &new);
        }
        if ids.insert(old, new).is_some() {
            return Err(io::Error::other(
                "Duplicate Sony card IDs make playlist references ambiguous",
            ));
        }
    }
    for node in doc
        .root_element()
        .children()
        .filter(|n| is_firmware_node(*n))
    {
        if (node.has_attribute("sourceid")
            || firmware_named(&node, "text")
            || firmware_named(&node, "playlist"))
            && node.attribute("sourceid") != Some(&source_id)
        {
            set_attr(raw, &mut edits, node, "sourceid", &source_id);
        }
        if firmware_named(&node, "playlist") {
            let mut seen = BTreeSet::new();
            for item in node.children().filter(|n| firmware_named(n, "item")) {
                // A dangling reference could otherwise bind to a different book
                // when its old ID is reused by the new numbering.
                let Some((old, new)) = item
                    .attribute("id")
                    .filter(|id| seen.insert(*id))
                    .and_then(|id| ids.get_key_value(id))
                else {
                    edits.push((item.range(), String::new()));
                    continue;
                };
                if *old != new {
                    set_attr(raw, &mut edits, item, "id", new);
                }
            }
        }
    }
    Ok(edits)
}

pub(crate) fn coordinate_ids(root: &Path, profile: &Profile, storage: Storage) -> io::Result<()> {
    if profile.config != "PRS505" {
        return Ok(());
    }
    let mut cards = profile.card_storage.clone();
    let main = match storage {
        Storage::Main => root.canonicalize()?,
        Storage::CardA | Storage::CardB => {
            let Some(main) = &profile.main_storage else {
                return Ok(());
            };
            cards[usize::from(storage == Storage::CardB)] = Some(root.to_owned());
            main.canonicalize()?
        }
    };
    if cards.iter().all(Option::is_none) {
        return Ok(());
    }
    let cards = cards
        .iter()
        .flatten()
        .map(|p| p.canonicalize())
        .collect::<io::Result<Vec<_>>>()?;
    if cards.contains(&main) || cards.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(io::Error::other("Choose distinct Sony reader volumes"));
    }
    // Card transfers also acquire the main lock last. Validate all trees before writing.
    let _locks = cards
        .iter()
        .chain([&main])
        .map(|p| device_lock(p))
        .collect::<io::Result<Vec<_>>>()?;
    let (master, raw) = source(&main, Storage::Main)?;
    let doc = Document::parse(&raw).map_err(io::Error::other)?;
    let parent = records(&doc, Storage::Main)?;
    let high = parent
        .children()
        .filter_map(|n| n.attribute("id")?.parse::<u64>().ok())
        .max()
        .unwrap_or(1);
    let mut next = increment(high.max(1))?;
    let mut changed = Vec::new();
    for card in cards {
        let (path, xml) = source(&card, Storage::CardA)?;
        let edits = card_edits(&xml, &mut next)?;
        if !edits.is_empty() {
            changed.push((path, finish(xml, edits)?));
        }
    }
    let master_next = doc
        .root_element()
        .attribute("nextID")
        .and_then(|v| v.parse::<u64>().ok());
    if master_next.is_none_or(|n| n < next) {
        let mut edits = Vec::new();
        set_attr(
            &raw,
            &mut edits,
            doc.root_element(),
            "nextID",
            &next.to_string(),
        );
        write_at(&master, finish(raw, edits)?.as_bytes())?;
    }
    for (path, xml) in changed {
        write_at(&path, xml.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn conflicting_cards_rebase_references_and_validate_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let cards = [dir.path().join("a"), dir.path().join("b")];
        let mut profile = crate::DRIVERS
            .iter()
            .filter_map(|d| d.profile.as_ref())
            .find(|p| p.config == "PRS505")
            .unwrap()
            .clone();
        profile.main_storage = Some(main.clone());
        profile.card_storage = cards.clone().map(Some);
        fs::create_dir_all(main.join("database/cache")).unwrap();
        let master = main.join(super::super::MEDIA);
        let original = r#"<cache nextID="2"><records><library id="0"/><watchSpecial id="1"/><text id="2" sourceid="1"/></records></cache>"#;
        fs::write(&master, original).unwrap();
        let xml = r#"<cache xmlns:x="urn:custom"><text id="2" sourceid="1" path="book.epub" page="17"/><playlist id="7" sourceid="1"><item id="2"/><item id="2"/><item id="4"/><item/></playlist><x:extra id="2"/></cache>"#;
        let paths = cards.map(|c| c.join(super::super::CARD));
        for path in &paths {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, xml).unwrap();
        }
        fs::write(&paths[1], xml.replace("id=\"7\"", "id=\"2\"")).unwrap();
        assert!(coordinate_ids(&main, &profile, Storage::Main).is_err());
        assert_eq!(fs::read_to_string(&master).unwrap(), original);
        assert_eq!(fs::read_to_string(&paths[0]).unwrap(), xml);
        fs::write(&paths[1], xml).unwrap();
        for _ in 0..2 {
            coordinate_ids(&main, &profile, Storage::Main).unwrap();
            assert!(
                fs::read_to_string(&master)
                    .unwrap()
                    .contains(r#"nextID="9""#)
            );
            for (path, source, book, list) in
                [(&paths[0], "3", "4", "5"), (&paths[1], "6", "7", "8")]
            {
                let raw = fs::read_to_string(path).unwrap();
                assert_eq!(raw.matches("<item").count(), 1);
                let doc = Document::parse(&raw).unwrap();
                let nodes: Vec<_> = doc
                    .descendants()
                    .filter(|n| n.has_attribute("id"))
                    .collect();
                assert_eq!(
                    nodes
                        .iter()
                        .map(|n| n.attribute("id").unwrap())
                        .collect::<Vec<_>>(),
                    [book, list, book, "2"]
                );
                assert_eq!(nodes[0].attribute("page"), Some("17"));
                assert_eq!(nodes[0].attribute("sourceid"), Some(source));
                assert_eq!(nodes[1].attribute("sourceid"), Some(source));
            }
        }
    }
}
