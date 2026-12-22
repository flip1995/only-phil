//! Viewer password and login sessions.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use serde::{Deserialize, Serialize};

/// Name of the session cookie on the viewer port.
pub const SESSION_COOKIE: &str = "op_session";

/// How long a login stays valid without being used: 400 days, the longest a
/// browser keeps a cookie. Every visit renews it.
pub const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(400 * 24 * 60 * 60);

pub fn hash_password(password: &str) -> anyhow::Result<String> {
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| anyhow::anyhow!("failed to hash password: {e}"))?;
    Ok(hash.to_string())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// The shortest password the control panel accepts for new passwords.
pub const MIN_PASSWORD_CHARS: usize = 4;

/// Viewer logins. Kept in `viewer-logins.json` (when given a path), so
/// friends stay logged in across restarts; a new viewer password logs
/// everybody out and empties the file.
pub struct Sessions {
    /// Token → Unix seconds of its last use.
    tokens: Mutex<HashMap<String, u64>>,
    path: Option<PathBuf>,
    /// Bumped when everybody is logged out; open viewer connections watch it.
    generation: tokio::sync::watch::Sender<u64>,
    pub limiter: LoginLimiter,
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            tokens: Mutex::default(),
            path: None,
            generation: tokio::sync::watch::Sender::new(0),
            limiter: LoginLimiter::default(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct SavedSessions {
    tokens: HashMap<String, u64>,
}

impl Sessions {
    /// Sessions saved in `path` (missing or broken: none).
    pub fn load(path: PathBuf) -> Self {
        let saved: SavedSessions = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let mut tokens = saved.tokens;
        let cutoff = now().saturating_sub(SESSION_IDLE_TIMEOUT.as_secs());
        tokens.retain(|_, last| *last >= cutoff);
        Self {
            tokens: Mutex::new(tokens),
            path: Some(path),
            ..Self::default()
        }
    }

    fn save(&self, tokens: &HashMap<String, u64>) {
        let Some(path) = &self.path else {
            return;
        };
        let saved = SavedSessions {
            tokens: tokens.clone(),
        };
        let written = (|| {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("json.tmp");
            std::fs::write(
                &tmp,
                serde_json::to_string(&saved).map_err(std::io::Error::other)?,
            )?;
            std::fs::rename(&tmp, path)
        })();
        if let Err(e) = written {
            tracing::warn!("couldn't save the viewer logins: {e}");
        }
    }

    /// Creates a new session and returns its token.
    pub fn create(&self) -> String {
        let token = random_token();
        let mut tokens = self.tokens.lock().unwrap();
        let now = now();
        let cutoff = now.saturating_sub(SESSION_IDLE_TIMEOUT.as_secs());
        tokens.retain(|_, last| *last >= cutoff);
        tokens.insert(token.clone(), now);
        self.save(&tokens);
        token
    }

    /// Checks a token and renews it (saved at most once a day).
    pub fn validate(&self, token: &str) -> bool {
        let mut tokens = self.tokens.lock().unwrap();
        let now = now();
        match tokens.get_mut(token) {
            Some(last) if now.saturating_sub(*last) < SESSION_IDLE_TIMEOUT.as_secs() => {
                let stale = now.saturating_sub(*last) > 24 * 3600;
                *last = now;
                if stale {
                    self.save(&tokens);
                }
                true
            }
            Some(_) => {
                tokens.remove(token);
                self.save(&tokens);
                false
            }
            None => false,
        }
    }

    /// Logs everybody out, e.g. after the password changed. Open viewer
    /// connections are closed too (they watch [`Self::logged_out`]).
    pub fn clear(&self) {
        let mut tokens = self.tokens.lock().unwrap();
        tokens.clear();
        self.save(&tokens);
        drop(tokens);
        self.generation.send_modify(|g| *g += 1);
    }

    /// Changes when everybody gets logged out.
    pub fn logged_out(&self) -> tokio::sync::watch::Receiver<u64> {
        self.generation.subscribe()
    }
}

fn now() -> u64 {
    crate::net::date::unix_now()
}

/// Failed logins per client before it has to wait.
const FAILURES_BEFORE_LOCK: usize = 5;
/// Failures older than this are forgotten.
const FAILURE_WINDOW: Duration = Duration::from_secs(10 * 60);
const FIRST_LOCK: Duration = Duration::from_secs(30);
const MAX_LOCK: Duration = Duration::from_secs(15 * 60);
/// More failed logins than this per minute, from anywhere, pause all logins
/// for a minute (guessing from many addresses at once).
const GLOBAL_FAILURES_PER_MINUTE: usize = 30;
const MINUTE: Duration = Duration::from_secs(60);

/// Slows down password guessing on the viewer page: per client address
/// (exponential lockouts) and in total.
#[derive(Default)]
pub struct LoginLimiter {
    state: Mutex<LimiterState>,
}

#[derive(Default)]
struct LimiterState {
    clients: HashMap<IpAddr, ClientFailures>,
    recent: VecDeque<Instant>,
}

struct ClientFailures {
    failures: Vec<Instant>,
    locked_until: Option<Instant>,
    /// How often this client was locked out (each lockout doubles).
    lockouts: u32,
    last_failure: Instant,
}

impl LoginLimiter {
    /// `Err(wait)` if this client may not try now.
    pub fn check(&self, client: IpAddr, now: Instant) -> Result<(), Duration> {
        let mut state = self.state.lock().unwrap();
        state.recent.retain(|t| now.duration_since(*t) < MINUTE);
        if state.recent.len() >= GLOBAL_FAILURES_PER_MINUTE {
            let oldest = state.recent[0];
            return Err(MINUTE.saturating_sub(now.duration_since(oldest)));
        }
        match state.clients.get(&client).and_then(|c| c.locked_until) {
            Some(until) if until > now => Err(until - now),
            _ => Ok(()),
        }
    }

    pub fn failed(&self, client: IpAddr, now: Instant) {
        let mut state = self.state.lock().unwrap();
        state.recent.push_back(now);
        // Forget clients that have been quiet for a while (lockouts included).
        state
            .clients
            .retain(|_, c| now.duration_since(c.last_failure) < MAX_LOCK + FAILURE_WINDOW);
        let entry = state.clients.entry(client).or_insert(ClientFailures {
            failures: Vec::new(),
            locked_until: None,
            lockouts: 0,
            last_failure: now,
        });
        entry.last_failure = now;
        entry
            .failures
            .retain(|t| now.duration_since(*t) < FAILURE_WINDOW);
        entry.failures.push(now);
        if entry.failures.len() >= FAILURES_BEFORE_LOCK {
            let lock = FIRST_LOCK
                .saturating_mul(1 << entry.lockouts.min(10))
                .min(MAX_LOCK);
            entry.locked_until = Some(now + lock);
            entry.lockouts += 1;
            entry.failures.clear();
        }
    }

    pub fn succeeded(&self, client: IpAddr) {
        self.state.lock().unwrap().clients.remove(&client);
    }
}

fn random_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Extracts a cookie value from a `Cookie` header.
pub fn cookie_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header.split(';').find_map(|pair| {
        let (k, v) = pair.trim().split_once('=')?;
        (k == name).then_some(v)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_verifies() {
        let hash = hash_password("hunter42").unwrap();
        assert!(verify_password("hunter42", &hash));
        assert!(!verify_password("hunter43", &hash));
        assert!(!verify_password("hunter42", "not a hash"));
    }

    #[test]
    fn sessions() {
        let sessions = Sessions::default();
        let token = sessions.create();
        assert_eq!(token.len(), 64);
        assert!(sessions.validate(&token));
        assert!(!sessions.validate("nope"));
        sessions.clear();
        assert!(!sessions.validate(&token));
    }

    #[test]
    fn sessions_survive_a_restart_until_cleared() {
        let dir = std::env::temp_dir().join(format!("only-phil-sessions-{}", random_token()));
        let path = dir.join("viewer-logins.json");
        let token = Sessions::load(path.clone()).create();
        let reloaded = Sessions::load(path.clone());
        assert!(reloaded.validate(&token));
        reloaded.clear();
        assert!(!Sessions::load(path).validate(&token));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn logging_everybody_out_is_announced() {
        let sessions = Sessions::default();
        let rx = sessions.logged_out();
        assert!(!rx.has_changed().unwrap());
        sessions.clear();
        assert!(rx.has_changed().unwrap());
    }

    #[test]
    fn login_limiter() {
        let limiter = LoginLimiter::default();
        let now = Instant::now();
        let a: IpAddr = "203.0.113.1".parse().unwrap();
        let b: IpAddr = "203.0.113.2".parse().unwrap();
        for _ in 0..FAILURES_BEFORE_LOCK - 1 {
            limiter.failed(a, now);
        }
        assert!(limiter.check(a, now).is_ok());
        limiter.failed(a, now);
        // Locked for 30 s; other clients aren't affected.
        assert_eq!(limiter.check(a, now), Err(FIRST_LOCK));
        assert!(limiter.check(b, now).is_ok());
        let later = now + FIRST_LOCK;
        assert!(limiter.check(a, later).is_ok());
        // The next lockout is twice as long, up to the maximum.
        for _ in 0..FAILURES_BEFORE_LOCK {
            limiter.failed(a, later);
        }
        assert_eq!(limiter.check(a, later), Err(FIRST_LOCK * 2));
        // A successful login resets the client.
        limiter.succeeded(a);
        assert!(limiter.check(a, later).is_ok());

        // Many failures from many addresses pause everybody for a minute.
        let limiter = LoginLimiter::default();
        for i in 0..GLOBAL_FAILURES_PER_MINUTE {
            limiter.failed(IpAddr::from([198, 51, 100, i as u8]), now);
        }
        assert!(limiter.check(b, now).is_err());
        assert!(limiter.check(b, now + MINUTE).is_ok());
    }

    #[test]
    fn cookies() {
        let header = "a=1; op_session=abc; b=2";
        assert_eq!(cookie_value(header, SESSION_COOKIE), Some("abc"));
        assert_eq!(cookie_value(header, "c"), None);
    }
}
