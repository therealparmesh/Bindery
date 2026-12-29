use crate::config::config_dir;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    env, fmt, fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_COOLDOWN_SECS: f64 = 86_400.0;

pub(crate) struct Reply {
    pub status: u16,
    pub retry_after: Option<String>,
    pub location: Option<String>,
    pub bytes: Vec<u8>,
}

pub(crate) trait Wire: Send + Sync {
    fn get(&self, url: &Url) -> Result<Reply, String>;
    fn form(&self, url: &Url, body: &str) -> Result<Reply, String>;
}

struct Https(ureq::Agent);

impl Wire for Https {
    fn get(&self, url: &Url) -> Result<Reply, String> {
        let mut req = self.0.get(url.as_str());
        if url.host_str() == Some("www.edelweiss.plus") {
            req = req
                .header("Referer", "https://www.edelweiss.plus/")
                .header("X-Requested-With", "XMLHttpRequest");
        }
        reply(req.call().map_err(|e| e.to_string())?)
    }
    fn form(&self, url: &Url, body: &str) -> Result<Reply, String> {
        let res = self
            .0
            .post(url.as_str())
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Referer", "https://www.edelweiss.plus/")
            .header("X-Requested-With", "XMLHttpRequest")
            .send(body)
            .map_err(|e| e.to_string())?;
        reply(res)
    }
}
fn reply(mut response: ureq::http::Response<ureq::Body>) -> Result<Reply, String> {
    let header = |key| {
        response
            .headers()
            .get(key)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let status = response.status().as_u16();
    let retry_after = header("retry-after");
    let location = header("location");
    let bytes = if (200..300).contains(&status) {
        response
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| e.to_string())?
    } else {
        Vec::new()
    };
    Ok(Reply {
        status,
        retry_after,
        location,
        bytes,
    })
}

#[derive(Debug)]
pub(crate) enum FetchError {
    Refused(String),
    Unavailable(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(s) | Self::Unavailable(s) => f.write_str(s),
        }
    }
}

impl From<String> for FetchError {
    fn from(value: String) -> Self {
        Self::Unavailable(value)
    }
}

#[derive(Clone)]
pub struct Providers {
    pub(crate) wire: Arc<dyn Wire>,
    pub(crate) cache: PathBuf,
    pub(crate) config: PathBuf,
    pub(crate) now: Arc<dyn Fn() -> SystemTime + Send + Sync>,
    pub(crate) sleep: Arc<dyn Fn(Duration) + Send + Sync>,
}

impl Providers {
    pub fn new() -> Result<Self, String> {
        let cache = env::var_os("BINDERY_CACHE_DIRECTORY")
            .filter(|v| !v.is_empty())
            .or_else(|| env::var_os("CALIBRE_CACHE_DIRECTORY").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
            .or_else(|| bindery_shared::state::platform_cache_dir().map(|p| p.join("bindery")))
            .ok_or("No local cache directory")?;
        let config = config_dir().ok_or("No configuration directory")?;
        let config_http = ureq::Agent::config_builder()
            .user_agent("Bindery/0.2")
            .timeout_global(Some(REQUEST_TIMEOUT))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        Ok(Self {
            wire: Arc::new(Https(config_http.into())),
            cache,
            config,
            now: Arc::new(SystemTime::now),
            sleep: Arc::new(std::thread::sleep),
        })
    }

    pub(crate) fn db(&self) -> Result<Connection, String> {
        fs::create_dir_all(&self.cache).map_err(|e| e.to_string())?;
        let conn = Connection::open(self.cache.join("retailer-retry-after.sqlite"))
            .map_err(|e| e.to_string())?;
        conn.busy_timeout(Duration::from_secs(10))
            .map_err(|e| e.to_string())?;
        // The cache can be cleared between requests, even while this provider is alive.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS cooldown(origin TEXT PRIMARY KEY, status INTEGER, until REAL);
            CREATE TABLE IF NOT EXISTS provider_pacing(engine TEXT PRIMARY KEY, last REAL);
            CREATE TABLE IF NOT EXISTS provider_covers(source TEXT, identifier TEXT, url TEXT, PRIMARY KEY(source, identifier));
            CREATE TABLE IF NOT EXISTS provider_isbns(source TEXT, isbn TEXT, identifier TEXT, PRIMARY KEY(source, isbn));",
        )
        .map_err(|e| e.to_string())?;
        Ok(conn)
    }

    pub(crate) fn seconds(&self) -> f64 {
        (self.now)()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }

    pub(crate) fn pace_search(&self, engine: &str) -> Result<(), FetchError> {
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let last: Option<f64> = tx
            .query_row(
                "SELECT last FROM provider_pacing WHERE engine=?1",
                [engine],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let now = self.seconds();
        let reserved = last.map_or(now, |last| now.max(last + 2.0));
        // A clock correction or a full queue must not stall the worker or
        // reserve another slot beyond the normal request timeout.
        let wait = reserved - now;
        if wait > REQUEST_TIMEOUT.as_secs_f64() {
            return Err(FetchError::Refused(format!(
                "The next {engine} request would take too long. Try again later."
            )));
        }
        tx.execute(
            "INSERT OR REPLACE INTO provider_pacing VALUES(?1,?2)",
            params![engine, reserved],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        if wait > 0.0 {
            (self.sleep)(Duration::from_secs_f64(wait));
        }
        Ok(())
    }

    pub(crate) fn get(&self, url: Url) -> Result<Vec<u8>, FetchError> {
        self.request(url, None)
    }
    pub(crate) fn request(&self, url: Url, form: Option<&str>) -> Result<Vec<u8>, FetchError> {
        self.request_final(url, form, None).map(|(_, bytes)| bytes)
    }
    pub(crate) fn request_final(
        &self,
        mut url: Url,
        mut form: Option<&str>,
        scope: Option<fn(&Url) -> bool>,
    ) -> Result<(Url, Vec<u8>), FetchError> {
        let mut db_conn: Option<Connection> = None;
        for _ in 0..=5 {
            if scope.is_some_and(|allowed| !allowed(&url)) {
                return Err(FetchError::Refused(
                    "Provider redirected outside its public service.".into(),
                ));
            }
            if !public_web_url(&url) {
                return Err(format!("Invalid retailer URL: {url}").into());
            }
            let host = url.host_str().unwrap_or_default().trim_end_matches('.');
            if is_verification_url(&url, host) {
                return Err(FetchError::Refused(format!(
                    "{host} requested verification or sign-in."
                )));
            }
            let origin = format!(
                "{}://{}:{}",
                url.scheme(),
                host,
                url.port_or_known_default().unwrap_or(443)
            );
            let db = match db_conn.as_ref() {
                Some(conn) => conn,
                None => db_conn.insert(self.db()?),
            };
            let now = self.seconds();
            let blocked = db
                .query_row(
                    "SELECT status, until FROM cooldown WHERE origin=?1 AND until>?2",
                    params![origin, now],
                    |r| Ok((r.get::<_, u16>(0)?, r.get::<_, f64>(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((status, deadline)) = blocked {
                let wait = (deadline - now).ceil().max(1.0);
                return Err(FetchError::Refused(format!(
                    "{host} requested a cooldown (HTTP {status}, {wait} seconds remaining)."
                )));
            }
            let reply = match form {
                Some(body) => self.wire.form(&url, body)?,
                None => self.wire.get(&url)?,
            };
            if matches!(reply.status, 403 | 429 | 503) {
                if matches!(reply.status, 429 | 503)
                    && let Some(raw) = reply.retry_after
                {
                    let now = self.seconds();
                    let until = raw
                        .trim()
                        .parse::<u64>()
                        .ok()
                        .map(|v| now + (v as f64).min(MAX_COOLDOWN_SECS))
                        .or_else(|| {
                            httpdate::parse_http_date(raw.trim())
                                .ok()?
                                .duration_since(UNIX_EPOCH)
                                .ok()
                                .map(|d| d.as_secs_f64().min(now + MAX_COOLDOWN_SECS))
                        });
                    if let Some(until) = until.filter(|t| *t > now) {
                        db.execute("INSERT INTO cooldown VALUES (?1,?2,?3) ON CONFLICT(origin) DO UPDATE SET status=excluded.status, until=excluded.until WHERE excluded.until>cooldown.until",
                            params![origin,reply.status,until]).map_err(|e| e.to_string())?;
                    }
                }
                return Err(FetchError::Refused(format!(
                    "{host} refused the request (HTTP {}).",
                    reply.status
                )));
            }
            if matches!(reply.status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = reply.location
            {
                let next = url.join(&location).map_err(|e| e.to_string())?;
                if url.scheme() == "https" && next.scheme() != "https" {
                    return Err("The retailer redirected to an insecure URL."
                        .to_owned()
                        .into());
                }
                if form.is_some() {
                    if matches!(reply.status, 307 | 308) {
                        return Err("Retailer redirected the form submission.".to_owned().into());
                    }
                    form = None;
                }
                url = next;
                continue;
            }
            if !(200..300).contains(&reply.status) {
                return Err(format!("{host} returned HTTP {}.", reply.status).into());
            }
            return Ok((url, reply.bytes));
        }
        Err("Too many retailer redirects.".to_owned().into())
    }

    pub(crate) fn prefs(&self, relative: &Path) -> serde_json::Value {
        crate::preferences::read_prefs_value(&self.config.join(relative))
    }
}

pub(crate) fn is_verification_url(url: &Url, host: &str) -> bool {
    (host_matches(host, "google.com") && url.path().starts_with("/sorry/"))
        || ((host.starts_with("amazon.") || host.contains(".amazon."))
            && url.path().starts_with("/ap/"))
        || host == "consent.google.com"
}

pub(crate) fn host_matches(host: &str, domain: &str) -> bool {
    let host = host.trim_end_matches('.');
    host == domain || host.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
}

pub fn public_web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.domain().is_some_and(|raw| {
            let host = raw.trim_end_matches('.').to_ascii_lowercase();
            host.contains('.')
                && !host.ends_with(".local")
                && !host.ends_with(".localhost")
                && !host.ends_with(".internal")
        })
}

#[cfg(test)]
pub(crate) struct DummyWire;

#[cfg(test)]
impl Wire for DummyWire {
    fn get(&self, _url: &Url) -> Result<Reply, String> {
        Err("offline".into())
    }
    fn form(&self, _url: &Url, _body: &str) -> Result<Reply, String> {
        Err("offline".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{platform_config_base, resolve_config_dir};
    use std::ffi::OsString;

    #[test]
    fn creating_state_directories_does_not_switch_active_preferences() {
        let base = tempfile::tempdir().unwrap();
        let calibre = base.path().join("calibre");
        let bindery = base.path().join("bindery");
        let active = || resolve_config_dir(None, None, Some(base.path().to_owned())).unwrap();
        fs::create_dir(&calibre).unwrap();
        assert_eq!(active(), calibre);
        fs::create_dir(&bindery).unwrap();
        assert_eq!(active(), calibre);
        for state in ["locks", "exports", "rune-full-text"] {
            fs::create_dir_all(bindery.join(state)).unwrap();
            assert_eq!(active(), calibre);
        }
        for state_file in ["ui_state.json", ".ui_state.1234.tmp"] {
            fs::write(bindery.join(state_file), "{}").unwrap();
            assert_eq!(active(), calibre, "{state_file}");
        }
        for filename in [
            ".DS_Store",
            "Thumbs.db",
            "desktop.ini",
            "Desktop.ini",
            "THUMBS.DB",
        ] {
            fs::write(bindery.join(filename), []).unwrap();
            assert_eq!(active(), calibre, "{filename}");
            fs::remove_file(bindery.join(filename)).unwrap();
        }
        fs::write(bindery.join("gui.json"), "{}").unwrap();
        assert_eq!(active(), bindery);
    }

    #[test]
    fn config_dir_ignores_empty_env_vars() {
        let base = tempfile::tempdir().unwrap();
        let expected_default = base.path().join("bindery");

        // Empty BINDERY_CONFIG_DIRECTORY falls back to CALIBRE_CONFIG_DIRECTORY.
        let calibre_override = base.path().join("custom-calibre");
        assert_eq!(
            resolve_config_dir(
                Some(OsString::new()),
                Some(calibre_override.as_os_str().to_os_string()),
                Some(base.path().to_path_buf()),
            ),
            Some(calibre_override),
        );

        // Both empty fall back to the default base directory rather than CWD.
        assert_eq!(
            resolve_config_dir(
                Some(OsString::new()),
                Some(OsString::new()),
                Some(base.path().to_path_buf()),
            ),
            Some(expected_default.clone()),
        );

        // Unset BINDERY_CONFIG_DIRECTORY with empty CALIBRE_CONFIG_DIRECTORY falls back to default.
        assert_eq!(
            resolve_config_dir(None, Some(OsString::new()), Some(base.path().to_path_buf()),),
            Some(expected_default),
        );
    }

    #[test]
    fn platform_config_base_returns_none_when_env_vars_are_unset() {
        let child = "BINDERY_PROVIDERS_UNSET_ENV_CHILD";
        if env::var_os(child).is_none() {
            let status = std::process::Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "http::tests::platform_config_base_returns_none_when_env_vars_are_unset",
                    "--nocapture",
                ])
                .env(child, "1")
                .env_remove("HOME")
                .env_remove("APPDATA")
                .env_remove("XDG_CONFIG_HOME")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        assert_eq!(platform_config_base(), None);
    }

    #[test]
    fn sqlite_db_sets_busy_timeout_and_waits_for_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let providers = Providers {
            wire: Arc::new(DummyWire),
            cache: dir.path().join("cache"),
            config: dir.path().join("config"),
            now: Arc::new(SystemTime::now),
            sleep: Arc::new(|_| {}),
        };
        let conn = providers.db().unwrap();
        let timeout_ms: i64 = conn
            .pragma_query_value(None, "busy_timeout", |r| r.get(0))
            .unwrap();
        assert_eq!(timeout_ms, 10_000);

        // Hold an IMMEDIATE write lock on one connection and release it after 150ms;
        // a concurrent pace_search must wait instead of failing immediately with SQLITE_BUSY.
        let mut locker = providers.db().unwrap();
        let tx = locker
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx.execute(
            "INSERT OR REPLACE INTO provider_pacing VALUES(?1, ?2)",
            params!["google", 0.0_f64],
        )
        .unwrap();

        let handle = std::thread::spawn(move || providers.pace_search("google"));
        std::thread::sleep(Duration::from_millis(150));
        tx.commit().unwrap();
        handle.join().unwrap().unwrap();
    }

    #[test]
    fn public_web_url_rejects_trailing_dot_local_and_single_label_hosts() {
        assert!(public_web_url(
            &Url::parse("https://example.com/book").unwrap()
        ));
        assert!(!public_web_url(
            &Url::parse("https://localhost./book").unwrap()
        ));
        assert!(!public_web_url(
            &Url::parse("https://foo.local./book").unwrap()
        ));
        assert!(!public_web_url(
            &Url::parse("https://foo.localhost./book").unwrap()
        ));
        assert!(!public_web_url(
            &Url::parse("https://127.0.0.1/book").unwrap()
        ));
        assert!(!public_web_url(
            &Url::parse("https://metadata.google.internal/book").unwrap()
        ));
        assert!(!public_web_url(
            &Url::parse("https://intranet/book").unwrap()
        ));
        assert!(!public_web_url(
            &Url::parse("https://example.com:8443/book").unwrap()
        ));
        assert!(public_web_url(
            &Url::parse("https://example.com:443/book").unwrap()
        ));
    }
}
