use super::accounts::{Account, Users};
use crate::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use digest_auth::{Algorithm, AuthContext, AuthorizationHeader, HttpMethod, Qop};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tiny_http::Request;
use unicode_normalization::UnicodeNormalization;
#[derive(Clone, Copy, PartialEq)]
pub enum Scheme {
    Basic,
    Digest,
}
const REALM: &str = "calibre";
pub(super) struct Auth {
    pub users: Users,
    pub scheme: Scheme,
    nonces: Mutex<HashMap<String, (Instant, u32)>>,
}
impl Auth {
    pub fn new(users: Users, scheme: Scheme) -> Self {
        Self {
            users,
            scheme,
            nonces: Mutex::default(),
        }
    }
    pub fn challenge(&self) -> String {
        if self.scheme == Scheme::Basic {
            return format!("Basic realm=\"{REALM}\", charset=\"UTF-8\"");
        }
        let mut nonces = self.nonces.lock().unwrap();
        nonces.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(300));
        if nonces.len() >= 4096
            && let Some(oldest) = nonces
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone())
        {
            nonces.remove(&oldest);
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        nonces.insert(token.clone(), (Instant::now(), 0));
        format!(
            "Digest realm=\"{REALM}\", nonce=\"{token}\", algorithm=MD5, qop=\"auth\", charset=UTF-8"
        )
    }
    pub fn check(&self, r: &Request) -> Result<Option<Account>> {
        let Some(value) = r
            .headers()
            .iter()
            .find(|h| h.field.equiv("Authorization"))
            .map(|h| h.value.as_str())
        else {
            return Ok(None);
        };
        if self.scheme == Scheme::Basic {
            let Some((_, token)) = value
                .split_once(' ')
                .filter(|(k, _)| k.eq_ignore_ascii_case("Basic"))
            else {
                return Ok(None);
            };
            let Some(pair) = STANDARD
                .decode(token)
                .ok()
                .and_then(|v| String::from_utf8(v).ok())
            else {
                return Ok(None);
            };
            let Some((name, pw)) = pair.split_once(':') else {
                return Ok(None);
            };
            return Ok(self.users.account(name)?.filter(|a| {
                bool::from(
                    a.password
                        .as_bytes()
                        .ct_eq(pw.nfc().collect::<String>().as_bytes()),
                )
            }));
        }
        if !value.starts_with("Digest ") {
            return Ok(None);
        }
        let Ok(mut a) = value.parse::<AuthorizationHeader>() else {
            return Ok(None);
        };
        if a.realm != REALM
            || a.uri != r.url()
            || a.qop != Some(Qop::AUTH)
            || a.algorithm != Algorithm::default()
            || a.nc == 0
            || a.cnonce.as_deref().is_none_or(str::is_empty)
        {
            return Ok(None);
        }
        let Some(user) = self.users.account(&a.username)? else {
            return Ok(None);
        };
        let original = a.response.clone();
        let name = a.username.clone();
        a.digest(&AuthContext::new_with_method(
            &*name,
            &*user.password,
            r.url(),
            None::<&[u8]>,
            HttpMethod(r.method().as_str().into()),
        ));
        if !bool::from(a.response.as_bytes().ct_eq(original.as_bytes())) {
            return Ok(None);
        }
        let mut nonces = self.nonces.lock().unwrap();
        if let Some((issued, count)) = nonces.get_mut(&a.nonce)
            && issued.elapsed() < Duration::from_secs(300)
            && a.nc > *count
        {
            *count = a.nc;
            return Ok(Some(user));
        }
        Ok(None)
    }
}
