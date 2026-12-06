//! Read and write calibre's saved KEPUB conversion defaults.
use crate::{Result, preferences::config_dir};
use bindery_formats::KepubOptions;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

fn null_as_false<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(d)?.unwrap_or(false))
}
fn null_as_kepub_flow<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<usize, D::Error> {
    Ok(Option::<usize>::deserialize(d)?.unwrap_or(bindery_formats::FlowOptions::KEPUB.size_kb))
}
fn null_as_6<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<i32, D::Error> {
    Ok(Option::<i32>::deserialize(d)?.unwrap_or(6))
}
fn null_as_3<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<i32, D::Error> {
    Ok(Option::<i32>::deserialize(d)?.unwrap_or(3))
}
fn null_as_2<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<i32, D::Error> {
    Ok(Option::<i32>::deserialize(d)?.unwrap_or(2))
}
fn null_as_none_str<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "none".into()))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Defaults {
    #[serde(deserialize_with = "null_as_kepub_flow")]
    pub flow_size: usize,
    #[serde(deserialize_with = "null_as_false")]
    pub dont_split_on_page_breaks: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub kepub_prefer_justification: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub kepub_affect_hyphenation: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub kepub_disable_hyphenation: bool,
    #[serde(deserialize_with = "null_as_6")]
    pub kepub_hyphenation_min_chars: i32,
    #[serde(deserialize_with = "null_as_3")]
    pub kepub_hyphenation_min_chars_before: i32,
    #[serde(deserialize_with = "null_as_3")]
    pub kepub_hyphenation_min_chars_after: i32,
    #[serde(deserialize_with = "null_as_2")]
    pub kepub_hyphenation_limit_lines: i32,
    #[serde(deserialize_with = "null_as_none_str")]
    pub kepub_max_image_size: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_css: Option<String>,
}
impl Default for Defaults {
    fn default() -> Self {
        let k = KepubOptions::default();
        Self {
            flow_size: bindery_formats::FlowOptions::KEPUB.size_kb,
            dont_split_on_page_breaks: false,
            kepub_prefer_justification: k.prefer_justification,
            kepub_affect_hyphenation: k.affect_hyphenation,
            kepub_disable_hyphenation: k.disable_hyphenation,
            kepub_hyphenation_min_chars: k.min_chars,
            kepub_hyphenation_min_chars_before: k.min_chars_before,
            kepub_hyphenation_min_chars_after: k.min_chars_after,
            kepub_hyphenation_limit_lines: k.limit_lines,
            kepub_max_image_size: "none".into(),
            extra_css: None,
        }
    }
}
impl Defaults {
    pub fn options(&self) -> Result<KepubOptions> {
        Ok(KepubOptions {
            prefer_justification: self.kepub_prefer_justification,
            affect_hyphenation: self.kepub_affect_hyphenation,
            disable_hyphenation: self.kepub_disable_hyphenation,
            min_chars: self.kepub_hyphenation_min_chars,
            min_chars_before: self.kepub_hyphenation_min_chars_before,
            min_chars_after: self.kepub_hyphenation_min_chars_after,
            limit_lines: self.kepub_hyphenation_limit_lines,
            extra_css: self.extra_css.clone().unwrap_or_default(),
            max_image_size: self.kepub_max_image_size.parse()?,
        })
    }
    pub fn load() -> Result<Self> {
        load_output("kepub_output")
    }
    pub fn save(&self) -> Result<()> {
        self.options()?;
        let remove: &[&str] = if self.extra_css.is_none() {
            &["extra_css"]
        } else {
            &[]
        };
        save_output_removing("kepub_output", self, remove)
    }
}

pub(crate) fn load_output<T>(name: &str) -> Result<T>
where
    T: serde::de::DeserializeOwned + Default,
{
    let Some(dir) = config_dir() else {
        return Ok(T::default());
    };
    let data = contents(&dir.join("conversion").join(format!("{name}.py")))?;
    let fields = decode_recommendations(&data)?;
    Ok(serde_json::from_value(Value::Object(fields))?)
}

pub(crate) fn save_output<T: Serialize>(name: &str, prefs: &T) -> Result<()> {
    save_output_removing(name, prefs, &[])
}

pub(crate) fn save_output_removing<T: Serialize>(
    name: &str,
    prefs: &T,
    remove_keys: &[&str],
) -> Result<()> {
    let dir = config_dir()
        .ok_or("No Bindery settings directory")?
        .join("conversion");
    fs::create_dir_all(&dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(format!(
            ".bindery-{}.lock",
            name.trim_end_matches("_output")
        )))?;
    lock.lock()?;
    let dest = dir.join(format!("{name}.py"));
    let mut existing = decode_recommendations(&contents(&dest)?)?;
    for key in remove_keys {
        existing.remove(*key);
    }
    if let Value::Object(v) = serde_json::to_value(prefs)? {
        existing.extend(v);
    }
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(b"json:")?;
    serde_json::to_writer_pretty(file.as_file_mut(), &existing)?;
    file.as_file_mut().sync_all()?;
    file.persist(dest)?;
    Ok(())
}
fn contents(path: &Path) -> Result<Vec<u8>> {
    match fs::read(path) {
        Ok(data) => Ok(data),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

/// Decode calibre's current JSON and historical literal conversion settings.
pub fn decode_recommendations(data: &[u8]) -> Result<Map<String, Value>> {
    if data.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    if let Some(json) = data.strip_prefix(b"json:") {
        return Ok(serde_json::from_slice(json)?);
    }
    let raw = std::str::from_utf8(data)?;
    let literal = match raw.trim().parse::<py_literal::Value>() {
        Ok(v) => v,
        // Historical GuiRecommendations wrote one repr-escaped key/value per line.
        Err(_) if !raw.contains("'''") && !raw.contains("\"\"\"") => {
            raw.lines().collect::<Vec<_>>().join(" ").trim().parse()?
        }
        Err(e) => return Err(e.into()),
    };
    match json_value(literal)? {
        Value::Object(map) => Ok(map),
        _ => Err("Expected a dictionary of conversion settings".into()),
    }
}

pub(crate) fn json_value(literal: py_literal::Value) -> Result<Value> {
    use py_literal::Value as Py;
    Ok(match literal {
        Py::String(v) => Value::String(v),
        Py::Boolean(v) => Value::Bool(v),
        Py::None => Value::Null,
        Py::Integer(v) => {
            let n: serde_json::Number = v.to_string().parse()?;
            if n.is_f64() {
                return Err(
                    "Integer in saved conversion settings exceeds JSON integer precision".into(),
                );
            }
            Value::Number(n)
        }
        Py::Float(v) => Value::Number(
            serde_json::Number::from_f64(v).ok_or("Invalid number in conversion settings")?,
        ),
        Py::List(v) | Py::Tuple(v) | Py::Set(v) => {
            Value::Array(v.into_iter().map(json_value).collect::<Result<_>>()?)
        }
        Py::Dict(v) => {
            let mut map = Map::new();
            for (key, value) in v {
                let Py::String(key) = key else {
                    return Err("Expected a conversion setting name".into());
                };
                map.insert(key, json_value(value)?);
            }
            Value::Object(map)
        }
        _ => {
            return Err(
                "Cannot preserve an unsupported value in the saved conversion settings".into(),
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn save_omits_null_extra_css_and_clears_stale_extra_css() {
        let child = "BINDERY_KEPUB_PREFS_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "kepub_preferences::tests::save_omits_null_extra_css_and_clears_stale_extra_css",
                    "--nocapture",
                ])
                .env(child, "1")
                .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let dir = config_dir().unwrap().join("conversion");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("kepub_output.py"), b"json:{\"unknown_key\": 7}").unwrap();

        let mut prefs = Defaults::default();
        prefs.save().unwrap();
        let raw = fs::read(dir.join("kepub_output.py")).unwrap();
        let map = decode_recommendations(&raw).unwrap();
        assert!(!map.contains_key("extra_css"));
        assert_eq!(map["unknown_key"], 7);

        prefs.extra_css = Some("p { margin: 0; }".into());
        prefs.save().unwrap();
        let map = decode_recommendations(&fs::read(dir.join("kepub_output.py")).unwrap()).unwrap();
        assert_eq!(map["extra_css"], "p { margin: 0; }");

        prefs.extra_css = None;
        prefs.save().unwrap();
        let map = decode_recommendations(&fs::read(dir.join("kepub_output.py")).unwrap()).unwrap();
        assert!(!map.contains_key("extra_css"));
        assert_eq!(map["unknown_key"], 7);
    }
}
