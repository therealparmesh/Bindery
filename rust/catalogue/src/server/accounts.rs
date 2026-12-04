//! The upstream Content server account database and library access restrictions.
use crate::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};
use unicode_normalization::UnicodeNormalization;
#[derive(Clone)]
pub struct Users(PathBuf);
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Restriction {
    pub allowed_library_names: BTreeSet<String>,
    pub blocked_library_names: BTreeSet<String>,
    pub library_restrictions: BTreeMap<String, String>,
}
impl Restriction {
    pub(super) fn allows(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        (self.allowed_library_names.is_empty()
            || self
                .allowed_library_names
                .iter()
                .any(|n| n.to_lowercase() == name))
            && !self
                .blocked_library_names
                .iter()
                .any(|n| n.to_lowercase() == name)
    }
    pub(super) fn filter(&self, name: &str) -> Option<&str> {
        self.library_restrictions
            .iter()
            .find(|(n, _)| n.to_lowercase() == name.to_lowercase())
            .map(|(_, v)| v.as_str())
            .filter(|s| !s.is_empty())
    }
}
pub(super) struct Account {
    pub name: String,
    pub password: String,
    pub readonly: bool,
    pub restrictions: Restriction,
}
fn password(s: &str) -> Result<String> {
    if s.is_empty()
        || s.chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("Password cannot be empty or contain control characters".into());
    }
    Ok(s.nfc().collect())
}
impl Users {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let mut opt = fs::OpenOptions::new();
        opt.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opt.mode(0o600);
        }
        if let Err(e) = opt.open(path)
            && e.kind() != ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        let users = Self(path.to_owned());
        let db = users.db()?;
        db.execute_batch("BEGIN IMMEDIATE; CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY,name TEXT UNIQUE NOT NULL,pw TEXT NOT NULL,timestamp TEXT DEFAULT CURRENT_TIMESTAMP,session_data TEXT NOT NULL DEFAULT '{}',restriction TEXT NOT NULL DEFAULT '{}',readonly TEXT NOT NULL DEFAULT 'n',misc_data TEXT NOT NULL DEFAULT '{}'); COMMIT;")?;
        if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 0 {
            db.pragma_update(None, "user_version", 1)?;
        }
        Ok(users)
    }
    fn db(&self) -> Result<Connection> {
        let db = Connection::open(&self.0)?;
        db.busy_timeout(Duration::from_secs(5))?;
        Ok(db)
    }
    pub(super) fn account(&self, name: &str) -> Result<Option<Account>> {
        let row = self
            .db()?
            .query_row(
                "SELECT pw,readonly,restriction FROM users WHERE name=?",
                [name],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(pw, ro, restriction)| {
            Ok(Account {
                name: name.to_owned(),
                password: pw,
                readonly: ro != "n",
                restrictions: serde_json::from_str(&restriction)?,
            })
        })
        .transpose()
    }
    pub fn names(&self) -> Result<Vec<String>> {
        let db = self.db()?;
        Ok(db
            .prepare("SELECT name FROM users ORDER BY name")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn add(&self, name: &str, pw: &str, readonly: bool) -> Result<()> {
        if name.trim().is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" -_".contains(&b))
        {
            return Err("Invalid username".into());
        }
        self.db()?.execute(
            "INSERT INTO users(name,pw,readonly) VALUES(?,?,?)",
            params![name, password(pw)?, if readonly { "y" } else { "n" }],
        )?;
        Ok(())
    }
    fn required(n: usize) -> Result<()> {
        if n == 0 {
            Err("No such user".into())
        } else {
            Ok(())
        }
    }
    pub fn remove(&self, name: &str) -> Result<()> {
        Self::required(
            self.db()?
                .execute("DELETE FROM users WHERE name=?", [name])?,
        )
    }
    pub fn passwd(&self, name: &str, pw: &str) -> Result<()> {
        Self::required(self.db()?.execute(
            "UPDATE users SET pw=? WHERE name=?",
            params![password(pw)?, name],
        )?)
    }
    pub fn change_set_password(&self, name: &str, op: &str) -> Result<bool> {
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let raw: String =
            tx.query_row("SELECT misc_data FROM users WHERE name=?", [name], |r| {
                r.get(0)
            })?;
        let mut meta: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&raw)?;
        let current = meta
            .get("allow_change_password_via_http")
            .map(|v| v.as_bool().unwrap_or(false))
            .unwrap_or(true);
        let next = match op {
            "set" => true,
            "reset" => false,
            "toggle" => !current,
            "show" => return Ok(current),
            _ => return Err("Choose set, reset, toggle or show".into()),
        };
        meta.insert("allow_change_password_via_http".into(), next.into());
        tx.execute(
            "UPDATE users SET misc_data=? WHERE name=?",
            params![serde_json::to_string(&meta)?, name],
        )?;
        tx.commit()?;
        Ok(next)
    }
    pub(super) fn change_own_password(&self, name: &str, old: &str, new: &str) -> Result<()> {
        // Recheck the password and permission in one statement if an administrator changes either mid-request.
        let count=self.db()?.execute("UPDATE users SET pw=?1 WHERE name=?2 AND pw=?3 AND COALESCE(json_extract(misc_data,'$.allow_change_password_via_http'),1)=1",params![password(new)?,name,password(old)?])?;
        if count == 1 {
            Ok(())
        } else {
            Err("Existing password is incorrect or changes are disabled".into())
        }
    }
    pub fn readonly(&self, name: &str, operation: &str) -> Result<bool> {
        let db = self.db()?;
        let expr = match operation {
            "set" => Some("'y'"),
            "reset" => Some("'n'"),
            "toggle" => Some("CASE readonly WHEN 'y' THEN 'n' ELSE 'y' END"),
            "show" => None,
            _ => return Err("Choose set, reset, toggle or show".into()),
        };
        if let Some(expr) = expr {
            Self::required(db.execute(
                &format!("UPDATE users SET readonly={expr} WHERE name=?"),
                [name],
            )?)?;
        }
        Ok(
            db.query_row("SELECT readonly FROM users WHERE name=?", [name], |r| {
                r.get::<_, String>(0)
            })? == "y",
        )
    }
    pub fn libraries(&self, name: &str, action: &str, values: &[String]) -> Result<Restriction> {
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut rest: Restriction = serde_json::from_str(&tx.query_row(
            "SELECT restriction FROM users WHERE name=?",
            [name],
            |r| r.get::<_, String>(0),
        )?)?;
        match action {
            "show" => return Ok(rest),
            "allow-all" => rest = Restriction::default(),
            "allow" | "block" if !values.is_empty() => {
                rest.allowed_library_names.clear();
                rest.blocked_library_names.clear();
                let names = if action == "allow" {
                    &mut rest.allowed_library_names
                } else {
                    &mut rest.blocked_library_names
                };
                names.extend(values.iter().map(|s| s.to_lowercase()));
            }
            "per-library" if !values.is_empty() && values.len().is_multiple_of(2) => {
                for pair in values.as_chunks::<2>().0 {
                    let name = pair[0].to_lowercase();
                    if pair[1] == "=" {
                        rest.library_restrictions.remove(&name);
                    } else {
                        rest.library_restrictions.insert(name, pair[1].clone());
                    }
                }
            }
            _ => return Err("Invalid library restriction action or arguments".into()),
        }
        tx.execute(
            "UPDATE users SET restriction=? WHERE name=?",
            params![serde_json::to_string(&rest)?, name],
        )?;
        tx.commit()?;
        Ok(rest)
    }
}
