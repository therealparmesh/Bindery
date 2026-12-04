//! Edit the existing calibre email preferences without discarding unrelated keys.
use super::*;
use serde_json::{Map, Value, json};

pub struct AccountDraft {
    pub existing: Vec<String>,
    pub previous: Option<String>,
    pub sender: String,
    pub recipient: String,
    pub label: String,
    pub formats: String,
    pub relay: String,
    pub port: String,
    pub security: String,
    pub username: String,
    pub password: String,
}

fn file_path() -> Result<PathBuf> {
    Ok(config_dir()
        .ok_or("No configuration directory")?
        .join("smtp.py.json"))
}

fn read(path: &Path) -> Result<Value> {
    match fs::read(path) {
        Ok(bytes) => {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|e| format!("Invalid email preferences: {e}"))?;
            if !value.is_object() {
                return Err("Expected an email settings object.".into());
            }
            Ok(value)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e.to_string()),
    }
}

fn map<'a>(settings: &'a mut Value, key: &str) -> Result<&'a mut Map<String, Value>> {
    if settings[key].is_null() {
        settings[key] = json!({});
    }
    settings[key]
        .as_object_mut()
        .ok_or_else(|| format!("Invalid saved {key} settings."))
}

impl AccountDraft {
    pub fn open(recipient: Option<&str>) -> Result<Self> {
        Self::at(&file_path()?, recipient)
    }

    pub(super) fn at(path: &Path, recipient: Option<&str>) -> Result<Self> {
        let v = read(path)?;
        let address = recipient.unwrap_or_default();
        let account = &v["accounts"][address];
        if recipient.is_some() && !account.is_array() {
            return Err("The selected email account no longer exists.".into());
        }
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        Ok(Self {
            existing: v["accounts"]
                .as_object()
                .into_iter()
                .flat_map(|a| a.keys().cloned())
                .collect(),
            previous: recipient.map(str::to_owned),
            sender: text("from_"),
            recipient: address.into(),
            label: v["aliases"][address].as_str().unwrap_or_default().into(),
            formats: account[0].as_str().unwrap_or("EPUB,PDF").into(),
            relay: text("relay_host"),
            port: v["relay_port"].as_u64().unwrap_or(25).to_string(),
            security: v["encryption"].as_str().unwrap_or("TLS").into(),
            username: text("relay_username"),
            password: String::new(),
        })
    }

    pub fn save(&self) -> Result<Settings> {
        self.save_at(&file_path()?)
    }

    pub(super) fn save_at(&self, path: &Path) -> Result<Settings> {
        let recipient = self.recipient.trim();
        recipient
            .parse::<Mailbox>()
            .map_err(|_| "Enter a valid reader email address.")?;
        self.sender
            .trim()
            .parse::<Mailbox>()
            .map_err(|_| "Enter a valid sender email address.")?;
        let security = self.security.trim().to_ascii_uppercase();
        Encryption::parse(&security)?;
        let relay = self.relay.trim();
        if relay.chars().any(char::is_whitespace) || relay.contains(['/', '@']) {
            return Err("Enter the relay's hostname without a scheme or address.".into());
        }
        let port: u16 = self
            .port
            .trim()
            .parse()
            .ok()
            .filter(|&n| n > 0)
            .ok_or("Enter a relay port between 1 and 65535.")?;
        let formats: Vec<_> = self
            .formats
            .split([',', ' '])
            .filter(|f| !f.is_empty())
            .map(str::to_ascii_uppercase)
            .collect();
        if !formats
            .iter()
            .all(|f| f.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err("Separate format names with commas.".into());
        }
        let dir = path
            .parent()
            .ok_or("Invalid email preferences directory.")?;
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("smtp.rune.lock"))
            .map_err(|e| e.to_string())?;
        lock.lock().map_err(|e| e.to_string())?;
        let mut v = read(path)?;
        let accounts = map(&mut v, "accounts")?;
        if accounts.contains_key(recipient) && self.previous.as_deref() != Some(recipient) {
            return Err(
                "This reader address already exists. Select it to edit its settings.".into(),
            );
        }
        let mut account = match &self.previous {
            Some(old) => accounts
                .remove(old)
                .ok_or("The original email account no longer exists.")?,
            None => json!(["", false, accounts.is_empty()]),
        };
        let values = account
            .as_array_mut()
            .ok_or("Invalid saved account settings.")?;
        if values.is_empty() {
            values.push(Value::Null);
        }
        values[0] = Value::String(formats.join(","));
        accounts.insert(recipient.into(), account);
        if let Some(old) = self.previous.as_deref().filter(|old| *old != recipient) {
            for key in ["aliases", "tags", "subjects"] {
                let values = map(&mut v, key)?;
                if let Some(value) = values.remove(old) {
                    values.insert(recipient.into(), value);
                }
            }
        }
        let aliases = map(&mut v, "aliases")?;
        if self.label.trim().is_empty() {
            aliases.remove(recipient);
        } else {
            aliases.insert(recipient.into(), json!(self.label.trim()));
        }
        let username = self.username.trim();
        let same_login = v["relay_host"].as_str().unwrap_or_default() == relay
            && v["relay_username"].as_str().unwrap_or_default() == username;
        if username.is_empty() {
            v["relay_password"] = Value::Null;
        } else if !self.password.is_empty() {
            let encoded = self
                .password
                .as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            v["relay_password"] = json!(encoded);
        } else if !same_login || v["relay_password"].as_str().unwrap_or_default().is_empty() {
            return Err("Enter the relay password for this login.".into());
        }
        v["relay_username"] = json!(username);
        v["from_"] = json!(self.sender.trim());
        v["relay_host"] = json!(relay);
        v["encryption"] = json!(security);
        v["relay_port"] = json!(port);
        let mut bytes = serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        let settings = Settings::from_json(&bytes)?;
        let tmp = dir.join(format!(".smtp-{}.tmp", uuid::Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).map_err(|e| e.to_string())?;
        let result = file
            .write_all(&bytes)
            .and_then(|_| file.sync_all())
            .and_then(|_| {
                drop(file);
                fs::rename(&tmp, path)
            });
        if let Err(e) = result {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        Ok(settings)
    }
}
