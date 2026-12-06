//! Calibre field templates and programs used to select EPUBs.
use super::{TransferBook, Value, io};

fn formatted(value: &Value, sep: &str) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|v| formatted(v, sep))
            .collect::<Vec<_>>()
            .join(sep),
        Value::Bool(b) => if *b { "Yes" } else { "No" }.into(),
        other => other.to_string(),
    }
}
fn field(metadata: &Value, key: &str) -> String {
    let key = key.to_lowercase();
    match key.as_str() {
        "authors" | "author" => formatted(&metadata["authors"], " & "),
        "id" => metadata["id"]
            .as_i64()
            .or_else(|| metadata["application_id"].as_i64())
            .map(|n| n.to_string())
            .unwrap_or_default(),
        "isbn" => metadata["identifiers"]["isbn"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        "series_index"
            if metadata["series"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty()) =>
        {
            String::new()
        }
        k if k.starts_with('#') => {
            let meta = &metadata["user_metadata"][k];
            let sep = if meta["display"]["is_names"] == true {
                " & "
            } else {
                ", "
            };
            formatted(&meta["#value#"], sep)
        }
        k => formatted(&metadata[k], ", "),
    }
}
pub(super) fn matches(template: &str, book: &TransferBook) -> io::Result<bool> {
    let data = book.template_metadata();
    let lookup = |name: &str| Ok(field(&data, name));
    let result = bindery_catalogue::template::Context {
        metadata: &data,
        field: &lookup,
        stored: Some(&book.stored),
    }
    .render(template.trim())
    .map_err(io::Error::other)?;
    Ok(!matches!(
        result.trim().to_lowercase().as_str(),
        "" | "false" | "0" | "no"
    ))
}
