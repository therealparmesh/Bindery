use rusqlite::{Connection, OptionalExtension, params};
use std::{
    env, fmt, fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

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
        Self::with_timeout(Duration::from_secs(30))
    }

    pub fn with_timeout(timeout: Duration) -> Result<Self, String> {
        let cache = env::var_os("BINDERY_CACHE_DIRECTORY")
            .or_else(|| env::var_os("CALIBRE_CACHE_DIRECTORY"))
            .map(PathBuf::from)
            .or_else(|| dirs::cache_dir().map(|p| p.join("bindery")))
            .ok_or("No local cache directory")?;
        let config = env::var_os("BINDERY_CONFIG_DIRECTORY")
            .or_else(|| env::var_os("CALIBRE_CONFIG_DIRECTORY"))
            .map(PathBuf::from)
            .or_else(|| {
                let base = if cfg!(target_os = "macos") {
                    dirs::home_dir().map(|p| p.join("Library/Preferences"))
                } else {
                    dirs::config_dir()
                }?;
                let bindery = base.join("bindery");
                if bindery.is_dir() {
                    return Some(bindery);
                }
                let calibre = base.join("calibre");
                if calibre.is_dir() {
                    return Some(calibre);
                }
                Some(bindery)
            })
            .ok_or("No configuration directory")?;
        let config_http = ureq::Agent::config_builder()
            .user_agent("Bindery/0.2")
            .timeout_global(Some(timeout))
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
        conn.execute_batch("CREATE TABLE IF NOT EXISTS cooldown(origin TEXT PRIMARY KEY, status INTEGER, until REAL);
            CREATE TABLE IF NOT EXISTS provider_pacing(engine TEXT PRIMARY KEY, last REAL);
            CREATE TABLE IF NOT EXISTS provider_covers(source TEXT, identifier TEXT, url TEXT, PRIMARY KEY(source, identifier));
            CREATE TABLE IF NOT EXISTS provider_isbns(source TEXT, isbn TEXT, identifier TEXT, PRIMARY KEY(source, isbn));")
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
        tx.execute(
            "INSERT OR REPLACE INTO provider_pacing VALUES(?1,?2)",
            params![engine, reserved],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        if reserved > now {
            (self.sleep)(Duration::from_secs_f64(reserved - now));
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
        for _ in 0..=5 {
            if scope.is_some_and(|allowed| !allowed(&url)) {
                return Err(FetchError::Refused(
                    "Provider redirected outside its public service.".into(),
                ));
            }
            if !public_web_url(&url) {
                return Err(format!("Invalid retailer URL: {url}").into());
            }
            let host = url.host_str().unwrap_or_default();
            if (host.ends_with(".google.com") && url.path().starts_with("/sorry/"))
                || (host.contains(".amazon.") && url.path().starts_with("/ap/"))
                || host == "consent.google.com"
            {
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
            let db = self.db()?;
            let blocked = db
                .query_row(
                    "SELECT status, until FROM cooldown WHERE origin=?1 AND until>?2",
                    params![origin, self.seconds()],
                    |r| Ok((r.get::<_, u16>(0)?, r.get::<_, f64>(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((status, deadline)) = blocked {
                let wait = (deadline - self.seconds()).ceil().max(1.0);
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
                    let until = raw
                        .trim()
                        .parse::<u64>()
                        .ok()
                        .map(|v| self.seconds() + v as f64)
                        .or_else(|| {
                            httpdate::parse_http_date(raw.trim())
                                .ok()?
                                .duration_since(UNIX_EPOCH)
                                .ok()
                                .map(|d| d.as_secs_f64())
                        });
                    if let Some(until) = until.filter(|t| *t > self.seconds()) {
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
        fs::read(self.config.join(relative))
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default()
    }
}

pub(crate) fn public_web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.domain().is_some_and(|host| {
            host.contains('.') && !host.ends_with(".local") && !host.ends_with(".localhost")
        })
}
