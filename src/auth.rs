//! Passwords, the viewer password's logins, and cookie tokens.
//!
//! Passwords are PBKDF2-HMAC-SHA256 hashes
//! (`$pbkdf2-sha256$i=<rounds>$<salt>$<hash>`, base64 without padding): the
//! Cloudflare Worker checks the same hashes with Web Crypto while the PC is
//! off. Cookie tokens are random; only their SHA-256 is stored.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

use crate::db::Db;
use crate::db::store::diff_sessions;

/// Name of the session cookie on the viewer port.
pub const SESSION_COOKIE: &str = "op_session";

/// How long a login stays valid without being used: 400 days, the longest a
/// browser keeps a cookie. Every visit renews it.
pub const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(400 * 24 * 60 * 60);

/// PBKDF2 rounds for new hashes (Cloudflare Workers allow at most 100 000).
pub const PBKDF2_ROUNDS: u32 = 100_000;
const PREFIX: &str = "$pbkdf2-sha256$";

fn pbkdf2(password: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    let mac = Hmac::<Sha256>::new_from_slice(password).expect("HMAC takes any key");
    let mut first = mac.clone();
    first.update(salt);
    first.update(&1u32.to_be_bytes());
    let mut u: [u8; 32] = first.finalize().into_bytes().into();
    let mut out = u;
    for _ in 1..rounds {
        let mut next = mac.clone();
        next.update(&u);
        u = next.finalize().into_bytes().into();
        for (o, b) in out.iter_mut().zip(u) {
            *o ^= b;
        }
    }
    out
}

pub fn hash_password(password: &str) -> String {
    let salt: [u8; 16] = rand::random();
    hash_with(password, &salt, PBKDF2_ROUNDS)
}

fn hash_with(password: &str, salt: &[u8], rounds: u32) -> String {
    let hash = pbkdf2(password.as_bytes(), salt, rounds);
    format!(
        "{PREFIX}i={rounds}${}${}",
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(hash)
    )
}

/// Whether `hash` is a password hash this version can check.
pub fn is_password_hash(hash: &str) -> bool {
    parse(hash).is_some()
}

fn parse(hash: &str) -> Option<(u32, Vec<u8>, Vec<u8>)> {
    let rest = hash.strip_prefix(PREFIX)?;
    let mut parts = rest.split('$');
    let rounds: u32 = parts.next()?.strip_prefix("i=")?.parse().ok()?;
    let decode = |s: &str| STANDARD_NO_PAD.decode(s.trim_end_matches('=')).ok();
    let salt = decode(parts.next()?)?;
    let expected = decode(parts.next()?)?;
    (parts.next().is_none() && (1..=10_000_000).contains(&rounds) && expected.len() == 32)
        .then_some((rounds, salt, expected))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    let Some((rounds, salt, expected)) = parse(hash) else {
        return false;
    };
    let actual = pbkdf2(password.as_bytes(), &salt, rounds);
    // Constant time: every byte is compared.
    actual
        .iter()
        .zip(&expected)
        .fold(0u8, |diff, (a, b)| diff | (a ^ b))
        == 0
}

/// The shortest password the pages accept for new passwords.
pub const MIN_PASSWORD_CHARS: usize = 4;

/// Refusing a new viewer password (the Worker's admin page says the same).
pub fn short_viewer_password() -> String {
    format!("The password needs at least {MIN_PASSWORD_CHARS} characters.")
}

/// What is stored for a cookie token: its SHA-256, in hex.
pub fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn random_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
struct SessionState {
    /// Token hash → Unix seconds of its last use.
    tokens: HashMap<String, u64>,
    /// What the database has (see [`crate::db::store`]).
    shadow: HashMap<String, u64>,
    /// Logins made here since the start or the last password change.
    own: HashSet<String>,
}

/// Viewer logins, kept in the database so friends stay logged in across
/// restarts; a new viewer password logs everybody out.
pub struct Sessions {
    state: Mutex<SessionState>,
    db: RwLock<Option<Arc<Db>>>,
    /// Bumped when everybody is logged out; open viewer connections watch it.
    generation: tokio::sync::watch::Sender<u64>,
    pub limiter: LoginLimiter,
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            db: RwLock::new(None),
            generation: tokio::sync::watch::Sender::new(0),
            limiter: LoginLimiter::default(),
        }
    }
}

impl Sessions {
    /// The logins read from `db` (expired ones dropped).
    pub fn open(db: Arc<Db>, tokens: HashMap<String, u64>) -> Self {
        let sessions = Self::default();
        sessions.switch(db, tokens);
        sessions
    }

    /// Uses another database from now on (switching modes), with its logins.
    pub fn switch(&self, db: Arc<Db>, tokens: HashMap<String, u64>) {
        let mut state = self.state.lock().unwrap();
        *self.db.write().unwrap() = Some(db);
        state.shadow = tokens.clone();
        state.tokens = tokens;
        let cutoff = now().saturating_sub(SESSION_IDLE_TIMEOUT.as_secs());
        state.tokens.retain(|_, last| *last >= cutoff);
        self.save(&mut state);
    }

    /// Takes the logins read from the database again (the Worker may have
    /// added some), unless `unchanged` says something changed meanwhile.
    pub fn reload(&self, tokens: HashMap<String, u64>, unchanged: impl FnOnce() -> bool) -> bool {
        let mut state = self.state.lock().unwrap();
        if !unchanged() {
            return false;
        }
        state.shadow = tokens.clone();
        state.tokens = tokens;
        true
    }

    fn save(&self, state: &mut SessionState) {
        let Some(db) = self.db.read().unwrap().clone() else {
            return;
        };
        let stmts = diff_sessions(&state.shadow, &state.tokens);
        state.shadow = state.tokens.clone();
        db.push(stmts);
    }

    /// Creates a new session and returns its token.
    pub fn create(&self) -> String {
        let token = random_token();
        let mut state = self.state.lock().unwrap();
        let now = now();
        let cutoff = now.saturating_sub(SESSION_IDLE_TIMEOUT.as_secs());
        state.tokens.retain(|_, last| *last >= cutoff);
        state.tokens.insert(token_hash(&token), now);
        state.own.insert(token_hash(&token));
        self.save(&mut state);
        token
    }

    /// Checks a token and renews it (saved at most once a day).
    pub fn validate(&self, token: &str) -> bool {
        let key = token_hash(token);
        let mut state = self.state.lock().unwrap();
        let now = now();
        match state.tokens.get_mut(&key) {
            Some(last) if now.saturating_sub(*last) < SESSION_IDLE_TIMEOUT.as_secs() => {
                let stale = now.saturating_sub(*last) > 24 * 3600;
                *last = now;
                if stale {
                    self.save(&mut state);
                }
                true
            }
            Some(_) => {
                state.tokens.remove(&key);
                self.save(&mut state);
                false
            }
            None => false,
        }
    }

    /// Logs everybody out, e.g. after the password changed. Open viewer
    /// connections are closed too (they watch [`Self::logged_out`]).
    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap();
        state.tokens.clear();
        state.shadow.clear();
        state.own.clear();
        // All of them, also logins the PC hasn't read yet (made by the Worker).
        if let Some(db) = self.db.read().unwrap().clone() {
            db.push(vec![crate::sql!("DELETE FROM viewer_sessions")]);
        }
        drop(state);
        self.generation.send_modify(|g| *g += 1);
    }

    /// The viewer password was changed on the admin page, which ended every
    /// login there was. Logins made here since then used the old password:
    /// they end too. Logins the Worker made with the new one stay.
    pub fn password_changed_online(&self) {
        let mut state = self.state.lock().unwrap();
        for token in std::mem::take(&mut state.own) {
            state.tokens.remove(&token);
        }
        self.save(&mut state);
        drop(state);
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
        let hash = hash_password("hunter42");
        assert!(hash.starts_with("$pbkdf2-sha256$i=100000$"));
        assert!(verify_password("hunter42", &hash));
        assert!(!verify_password("hunter43", &hash));
        assert!(!verify_password("hunter42", "not a hash"));
        assert!(!verify_password("", ""));
        // Other formats (Argon2) aren't accepted.
        assert!(!is_password_hash(
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGg"
        ));
    }

    #[test]
    fn hashes_match_the_workers() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../cloudflare/hosted/test-vectors.json")).unwrap();
        for case in vectors["hashes"].as_array().unwrap() {
            let (password, hash) = (
                case["password"].as_str().unwrap(),
                case["hash"].as_str().unwrap(),
            );
            assert!(verify_password(password, hash), "{hash}");
            assert!(!verify_password("wrong", hash));
            let (rounds, salt, _) = parse(hash).unwrap();
            assert_eq!(hash_with(password, &salt, rounds), hash, "same encoding");
        }
        assert_eq!(
            vectors["messages"]["short_viewer_password"],
            short_viewer_password()
        );
    }

    #[test]
    fn pbkdf2_matches_the_rfc_7914_vector() {
        // RFC 7914 §11: P = "passwd", S = "salt", c = 1, dkLen = 64 (first 32 bytes).
        let out = pbkdf2(b"passwd", b"salt", 1);
        let hex: String = out.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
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

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sessions_survive_a_restart_until_cleared() {
        let db = Db::memory();
        crate::db::schema::migrate(&db).await.unwrap();
        let load = || async { crate::db::store::load(&db).await.unwrap().sessions };
        let token = Sessions::open(db.clone(), load().await).create();
        let stored = load().await;
        assert!(stored.contains_key(&token_hash(&token)));
        assert!(!stored.contains_key(&token), "only the hash is stored");
        let reloaded = Sessions::open(db.clone(), stored);
        assert!(reloaded.validate(&token));
        reloaded.clear();
        assert!(!Sessions::open(db.clone(), load().await).validate(&token));
        // Logins the PC never read (the Worker made them) end too.
        db.push(vec![crate::sql!(
            "INSERT INTO viewer_sessions (token_hash, last_used) VALUES (?1, CAST(?2 AS INTEGER))",
            token_hash("worker-cookie"),
            now()
        )]);
        Sessions::open(db.clone(), HashMap::new()).clear();
        assert!(!Sessions::open(db.clone(), load().await).validate("worker-cookie"));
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
