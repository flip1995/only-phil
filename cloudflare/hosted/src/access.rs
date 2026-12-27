//! The admin page's login: Cloudflare Access puts a signed token on every
//! request, and this checks the signature itself.

use std::cell::RefCell;
use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;

use crate::date::unix_now;
use crate::db::Site;
use crate::host;

/// Whose logins count.
pub struct Access {
    issuer: String,
    aud: String,
}

impl Access {
    /// `access_team` and `access_aud` in `site`; None: not set up.
    pub fn from_site(site: &Site) -> Option<Self> {
        let team = site.get("access_team").trim().to_lowercase();
        let team = team.strip_prefix("https://").unwrap_or(&team);
        let team = team.strip_suffix('/').unwrap_or(team);
        let team = team.strip_suffix(".cloudflareaccess.com").unwrap_or(team);
        let aud = site.get("access_aud").trim();
        let name = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
        let team_ok = (1..=63).contains(&team.len())
            && team.starts_with(name)
            && team.ends_with(name)
            && team.chars().all(|c| name(c) || c == '-');
        let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
        (team_ok && aud.len() == 64 && aud.chars().all(hex)).then(|| Self {
            issuer: format!("https://{team}.cloudflareaccess.com"),
            aud: aud.to_owned(),
        })
    }

    /// Checks a token. None: not a valid login for this page; else its email
    /// address, if it has one. Err: Access's keys aren't to be had.
    pub async fn check(&self, token: &str) -> Result<Option<Login>, String> {
        let Some((kid, email)) = self.claims(token) else {
            return Ok(None);
        };
        let Some((signed, signature)) = token.rsplit_once('.') else {
            return Ok(None);
        };
        let Some((n, e)) = key(&self.issuer, &kid).await? else {
            return Ok(None);
        };
        let signature = URL_SAFE_NO_PAD.decode(signature).unwrap_or_default();
        let valid = host::verify_rsa(&n, &e, &signature, signed).await;
        Ok(valid.then_some(Login { email }))
    }

    /// The key's id and the email address, if everything but the signature
    /// is right: no request to Access for tokens that can't count.
    fn claims(&self, token: &str) -> Option<(String, Option<String>)> {
        if token.len() > 16384 {
            return None;
        }
        let parts: Vec<&str> = token.split('.').collect();
        let [header, claims, signature] = parts[..] else {
            return None;
        };
        URL_SAFE_NO_PAD.decode(signature).ok()?;
        let read = |part: &str| -> Option<Value> {
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).ok()?).ok()
        };
        let (header, claims) = (read(header)?, read(claims)?);
        let kid = header["kid"].as_str()?;
        let for_us = match &claims["aud"] {
            Value::Array(all) => all.iter().any(|a| *a == self.aud),
            one => *one == self.aud,
        };
        let now = unix_now() as f64;
        // 30 s: clocks differ a little right after logging in.
        let begun = match claims.get("nbf") {
            None => true,
            Some(nbf) => nbf.as_f64().is_some_and(|nbf| nbf <= now + 30.0),
        };
        let valid = header["alg"] == "RS256"
            && claims["iss"] == self.issuer
            && for_us
            && claims["type"] == "app"
            && claims["exp"].as_f64().is_some_and(|exp| exp > now)
            && begun;
        let email = claims["email"].as_str().map(str::to_owned);
        valid.then(|| (kid.to_owned(), email))
    }
}

pub struct Login {
    pub email: Option<String>,
}

const FRESH: u64 = 3600;
/// Without an answer from Access, known keys count for a day at most.
const KEPT: u64 = 24 * 3600;
const RETRY: u64 = 30;

/// Access's public keys: by id, `n` and `e`.
#[derive(Clone, Default)]
struct Keys {
    issuer: String,
    keys: HashMap<String, (String, String)>,
    at: u64,
    tried: u64,
}

thread_local! {
    static KEYS: RefCell<Keys> = RefCell::default();
}

/// The key `kid`; asks Access when it is unknown or the keys are old, but
/// not too often.
async fn key(issuer: &str, kid: &str) -> Result<Option<(String, String)>, String> {
    let mut known = KEYS.with_borrow(Clone::clone);
    if known.issuer != issuer {
        known = Keys {
            issuer: issuer.to_owned(),
            ..Keys::default()
        };
    }
    let now = unix_now();
    let wanted = !known.keys.contains_key(kid) || now.saturating_sub(known.at) > FRESH;
    if wanted && now.saturating_sub(known.tried) > RETRY {
        let found = ask(issuer).await;
        known.tried = unix_now();
        let failed = match found {
            Ok(keys) => {
                (known.keys, known.at) = (keys, known.tried);
                None
            }
            Err(e) => Some(e),
        };
        KEYS.set(known.clone());
        if let Some(e) = failed {
            tracing::error!("{e}");
        }
    }
    if unix_now().saturating_sub(known.at) > KEPT {
        return Err("no current keys from Access".into());
    }
    Ok(known.keys.remove(kid))
}

async fn ask(issuer: &str) -> Result<HashMap<String, (String, String)>, String> {
    let page = host::get(&format!("{issuer}/cdn-cgi/access/certs"), 1_000_000).await?;
    if page.status != 200 {
        return Err(format!("Access's keys: HTTP {}", page.status));
    }
    let answer: Value = serde_json::from_slice(&page.body.unwrap_or_default())
        .map_err(|e| format!("Access's keys: {e}"))?;
    let keys = answer["keys"].as_array().map_or(&[][..], Vec::as_slice);
    Ok(keys
        .iter()
        .filter(|k| k["kty"] == "RSA")
        .filter_map(|k| {
            let part = |name: &str| k[name].as_str().map(str::to_owned);
            Some((part("kid")?, (part("n")?, part("e")?)))
        })
        .collect())
}
