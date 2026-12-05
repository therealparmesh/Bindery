//! Calibre field templates and programs used to select EPUBs.
use super::{TransferBook, Value, io};

fn formatted(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(formatted).collect::<Vec<_>>().join(", "),
        Value::Bool(b) => if *b { "Yes" } else { "No" }.into(),
        other => other.to_string(),
    }
}
fn field(metadata: &Value, key: &str) -> String {
    if key.starts_with('#') {
        formatted(&metadata["user_metadata"][key]["#value#"])
    } else {
        formatted(&metadata[key])
    }
}
pub(super) fn matches(template: &str, book: &TransferBook) -> io::Result<bool> {
    let data = book.template_metadata();
    let lookup = |name: &str| Ok(field(&data, name));
    let result = calibre_catalogue::template::Context {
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
