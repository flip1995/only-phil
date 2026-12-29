//! Notifications on the friends' phones and PCs (Web Push), also while the
//! page is closed: "Phil is live" ([`live`]) and reminders before calendar
//! entries ([`reminders`]). For friends with an account: what they want is
//! kept per account, where to send it per browser.
//!
//! A browser that wants them sends its address at its push service (Google,
//! Mozilla, Microsoft or Apple); the message is encrypted, so the service
//! can't read it ([`crypto`]). This PC sends "Phil is live". The reminders
//! come from the Worker in hosted mode (also while the PC is off), else from
//! this PC while only-phil runs.

pub mod crypto;
#[cfg(not(target_arch = "wasm32"))]
mod live;
mod post;
pub mod reminders;

use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashSet;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
use crate::config::SettingsStore;
#[cfg(not(target_arch = "wasm32"))]
use crate::db::set_site;
use crate::db::{Db, DbError, Row, int, text, uint};
#[cfg(not(target_arch = "wasm32"))]
use crate::media::Registry;
use crate::net::date::unix_now;
use crate::sql;
use crypto::Keys;
use reminders::Wants;

/// `site` key of this site's [`Keys`]; the private one never leaves the
/// database (not even into the PC's copy file).
pub const KEYS_SETTING: &str = "push_keys";
/// `site` key: when something was last streamed in an evening friends were
/// told of.
#[cfg(not(target_arch = "wasm32"))]
const LIVE_SETTING: &str = "push_live";

const MAX_SUBSCRIPTIONS: usize = 500;
const MAX_MUTED: usize = 50;
/// Seconds between test notifications.
const TEST_EVERY: u64 = 10;
/// "Phil is live" is dropped if the device can't be reached for this long.
#[cfg(not(target_arch = "wasm32"))]
const LIVE_TTL: u64 = 3600;
const TEST_TTL: u64 = 60;

const BAD_SUBSCRIPTION: &str = "Your browser's push service isn't supported.";
const TOO_MANY: &str = "Too many devices get notifications already.";
const NOT_ON: &str = "Notifications aren't on here. Turn them on again.";
const TOO_SOON: &str = "Wait a few seconds before the next test.";
const REFUSED: &str = "Your browser's push service didn't take the notification.";

/// Browsers get something only while both their logins are valid: a new viewer
/// password, a new account password or logging out ends it, until the friend
/// logs in again. `?1`: [`oldest_login`].
const DEVICES: &str = "push_devices WHERE last_used > CAST(?1 AS INTEGER)";

fn oldest_login() -> u64 {
    unix_now().saturating_sub(crate::auth::SESSION_IDLE_TIMEOUT.as_secs())
}

// ---------- Subscriptions ----------

/// The browser asking, by the logins in its cookies (token hashes), and its
/// account.
pub struct Browser {
    pub session: String,
    pub login: String,
    pub name_key: String,
}

/// What the page sends in, on every load.
#[derive(Debug, Clone, Deserialize)]
pub struct Subscription {
    endpoint: String,
    p256dh: String,
    auth: String,
}

/// What an account wants to hear of.
#[derive(Debug, Clone, Deserialize)]
pub struct Choices {
    live: bool,
    /// Before Phil's streams.
    reminders: bool,
    /// Leagues (and `own`) without them.
    muted: Vec<String>,
    /// Before the games in the own calendar.
    #[serde(default)]
    mine: bool,
    /// Leagues without them.
    #[serde(default)]
    mine_muted: Vec<String>,
}

/// `https://host` of a known push service's address. Anything else is
/// refused: this PC and the Worker send requests there.
fn push_service(endpoint: &str) -> Option<&str> {
    let (host, path) = endpoint.strip_prefix("https://")?.split_once('/')?;
    let known = [
        "fcm.googleapis.com",
        "jmt17.google.com",
        "web.push.apple.com",
    ]
    .contains(&host)
        || [".push.services.mozilla.com", ".notify.windows.com"]
            .iter()
            .any(|end| host.strip_suffix(end).is_some_and(|name| !name.is_empty()));
    let plain = host
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-".contains(c));
    (known && plain && endpoint.len() <= 1000 && path.chars().all(|c| c.is_ascii_graphic()))
        .then(|| &endpoint[.."https://".len() + host.len()])
}

/// The site's key pair, made on first use.
async fn keys(db: &Db) -> Result<Keys, DbError> {
    let read = || sql!("SELECT value FROM site WHERE key = ?1", KEYS_SETTING);
    let parse = |rows: &[Row]| {
        rows.first()
            .and_then(|r| serde_json::from_str(&text(r, "value")).ok())
    };
    if let Some(keys) = parse(&db.rows(read()).await?) {
        return Ok(keys);
    }
    let new = serde_json::to_string(&Keys::new()).unwrap_or_default();
    // The Worker may make one at the same moment: the first counts.
    let add = sql!(
        "INSERT INTO site (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO NOTHING",
        KEYS_SETTING,
        new
    );
    let rows = db.query(vec![add, read()]).await?;
    rows.get(1)
        .and_then(|r| parse(r))
        .ok_or_else(|| DbError::Sql("the push keys are unreadable".into()))
}

/// What the page needs: the public key, the leagues to pick from (Phil's, and
/// those in the own calendar), and the account's choices.
pub async fn info(db: &Db, browser: &Browser) -> Result<Value, DbError> {
    let key = keys(db).await?.public;
    let name = &browser.name_key;
    let rows = db
        .query(vec![
            sql!("SELECT id, name FROM calendar_leagues ORDER BY added, id"),
            sql!(
                "SELECT live, reminders, muted FROM push_choices WHERE name_key = ?1",
                name
            ),
            sql!(
                "SELECT remind, muted FROM calendar_choices WHERE name_key = ?1",
                name
            ),
            sql!(
                "SELECT id, name FROM calendar_leagues WHERE id IN \
                 (SELECT p.key FROM calendar_choices c, json_each(c.games) p WHERE c.name_key = ?1) \
                 ORDER BY added, id",
                name
            ),
        ])
        .await?;
    let (choices, mine) = (rows[1].first(), rows[2].first());
    let on = |column| choices.is_none_or(|r| int(r, column) != 0);
    Ok(json!({
        "key": key,
        "leagues": rows[0],
        "my_leagues": rows[3],
        "choices": {
            "live": on("live"),
            "reminders": on("reminders"),
            "muted": choices.map(|r| list(r, "muted")).unwrap_or_default(),
            "mine": mine.is_some_and(|r| int(r, "remind") != 0),
            "mine_muted": mine.map(|r| list(r, "muted")).unwrap_or_default(),
        },
    }))
}

/// A column with a JSON list of texts.
fn list(r: &Row, column: &str) -> Vec<String> {
    serde_json::from_str(&text(r, column)).unwrap_or_default()
}

/// Saves where to reach a browser. Each browser has one address: a new one
/// replaces it, known by its logins (some browsers forget to unsubscribe).
pub async fn subscribe(db: &Db, sub: Subscription, browser: &Browser) -> Result<(), String> {
    if push_service(&sub.endpoint).is_none() || !crypto::valid_keys(&sub.p256dh, &sub.auth) {
        return Err(BAD_SUBSCRIPTION.into());
    }
    let rows = db
        .query(vec![
            sql!(
                "INSERT INTO push_subscriptions (endpoint, p256dh, auth, session, login, reminded, at) \
                 SELECT ?1, ?2, ?3, ?4, ?5, \
                   (SELECT COALESCE(MAX(reminded), 0) FROM push_subscriptions WHERE session = ?4 OR login = ?5), \
                   CAST(?6 AS INTEGER) \
                 WHERE (SELECT COUNT(*) FROM push_subscriptions) < CAST(?7 AS INTEGER) \
                 ON CONFLICT (endpoint) DO UPDATE SET p256dh = excluded.p256dh, auth = excluded.auth, \
                   session = excluded.session, login = excluded.login, at = excluded.at \
                 RETURNING endpoint",
                sub.endpoint,
                sub.p256dh,
                sub.auth,
                browser.session,
                browser.login,
                unix_now(),
                MAX_SUBSCRIPTIONS
            ),
            sql!(
                "DELETE FROM push_subscriptions WHERE endpoint <> ?1 \
                 AND (session = ?2 OR login = ?3 OR at < CAST(?4 AS INTEGER))",
                sub.endpoint,
                browser.session,
                browser.login,
                oldest_login()
            ),
        ])
        .await
        .map_err(|e| e.to_string())?;
    match rows[0].is_empty() {
        false => Ok(()),
        true => Err(TOO_MANY.into()),
    }
}

/// Saves what the account wants, on all its devices.
pub async fn choose(db: &Db, choices: Choices, browser: &Browser) -> Result<(), String> {
    let is_source = |s: &String| {
        s == reminders::OWN
            || ((1..=10).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
    };
    let sources = |list: Vec<String>| -> Value {
        let list = list.into_iter().filter(is_source).take(MAX_MUTED);
        list.collect::<Vec<_>>().into()
    };
    db.query(vec![
        sql!("DELETE FROM push_choices WHERE name_key NOT IN (SELECT name_key FROM accounts)"),
        sql!(
            "INSERT INTO push_choices (name_key, live, reminders, muted) \
             VALUES (?1, CAST(?2 AS INTEGER), CAST(?3 AS INTEGER), ?4) \
             ON CONFLICT (name_key) DO UPDATE SET live = excluded.live, \
               reminders = excluded.reminders, muted = excluded.muted",
            browser.name_key,
            u8::from(choices.live),
            u8::from(choices.reminders),
            sources(choices.muted)
        ),
        sql!(
            "INSERT INTO calendar_choices (name_key, remind, muted) VALUES (?1, CAST(?2 AS INTEGER), ?3) \
             ON CONFLICT (name_key) DO UPDATE SET remind = excluded.remind, muted = excluded.muted",
            browser.name_key,
            u8::from(choices.mine),
            sources(choices.mine_muted)
        ),
    ])
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub async fn unsubscribe(db: &Db, browser: &Browser) -> Result<(), String> {
    let stmt = sql!(
        "DELETE FROM push_subscriptions WHERE session = ?1 OR login = ?2",
        browser.session,
        browser.login
    );
    db.rows(stmt).await.map(|_| ()).map_err(|e| e.to_string())
}

/// How many browsers get notifications (control panel).
pub async fn devices(db: &Db) -> Result<i64, DbError> {
    let count = format!("SELECT COUNT(*) AS n FROM {DEVICES}");
    let rows = db.rows(sql!(count, oldest_login())).await?;
    Ok(rows.first().map_or(0, |r| int(r, "n")))
}

// ---------- Sending ----------

/// Where to send, from a `push_subscriptions` row.
struct Target {
    endpoint: String,
    p256dh: String,
    auth: String,
}

impl Target {
    fn from_row(r: &Row) -> Self {
        Self {
            endpoint: text(r, "endpoint"),
            p256dh: text(r, "p256dh"),
            auth: text(r, "auth"),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Sent,
    /// The browser unsubscribed.
    Gone,
    Failed,
}

/// Sends `body` to one browser; tries twice.
async fn send_one(
    service: &str,
    authorization: &str,
    to: &Target,
    body: &[u8],
    ttl: u64,
) -> Outcome {
    for last in [false, true] {
        // Never the address: it identifies a friend's browser.
        let problem = match post::post(&to.endpoint, authorization, ttl, body).await {
            Ok(200..=299) => return Outcome::Sent,
            Ok(404 | 410) => return Outcome::Gone,
            Ok(status) => format!("HTTP {status}"),
            Err(e) => e,
        };
        tracing::warn!("{service} didn't take a notification: {problem}");
        if !last {
            post::pause(Duration::from_secs(2)).await;
        }
    }
    Outcome::Failed
}

/// Sends the messages and forgets the browsers that are gone. Returns how
/// many got theirs.
async fn send(db: &Db, messages: Vec<(Target, Value)>, ttl: u64) -> Result<usize, DbError> {
    if messages.is_empty() {
        return Ok(0);
    }
    let keys = keys(db).await?;
    // Signed once per service, not once per browser.
    let mut signed = BTreeMap::new();
    for (to, _) in &messages {
        let service = push_service(&to.endpoint).unwrap_or_default();
        if !signed.contains_key(service) {
            let authorization = post::sign(&keys, service).await.unwrap_or_default();
            signed.insert(service.to_owned(), authorization);
        }
    }
    let outcomes: Vec<(Outcome, String)> = futures_util::stream::iter(messages)
        .map(|(to, message)| {
            let signed = &signed;
            async move {
                let service = push_service(&to.endpoint).unwrap_or_default();
                let body =
                    post::encrypt(message.to_string().as_bytes(), &to.p256dh, &to.auth).await;
                let outcome = match body {
                    Some(body) => send_one(service, &signed[service], &to, &body, ttl).await,
                    None => Outcome::Failed,
                };
                (outcome, to.endpoint)
            }
        })
        .buffer_unordered(8)
        .collect()
        .await;
    let gone: Vec<_> = outcomes
        .iter()
        .filter(|(o, _)| *o == Outcome::Gone)
        .map(|(_, endpoint)| {
            sql!(
                "DELETE FROM push_subscriptions WHERE endpoint = ?1",
                endpoint
            )
        })
        .collect();
    // Not an error: a caller that tries again would send everything twice.
    if !gone.is_empty()
        && let Err(e) = db.query(gone).await
    {
        tracing::warn!("couldn't forget browsers that unsubscribed: {e}");
    }
    Ok(outcomes.iter().filter(|(o, _)| *o == Outcome::Sent).count())
}

/// A test notification, asked for by the browser that gets it.
pub async fn test(db: &Db, browser: &Browser) -> Result<(), String> {
    let fail = |e: DbError| e.to_string();
    let now = unix_now();
    let rows = db
        .query(vec![
            sql!(
                "SELECT endpoint FROM push_subscriptions WHERE session = ?1 AND login = ?2",
                browser.session,
                browser.login
            ),
            sql!(
                "UPDATE push_subscriptions SET tested = CAST(?3 AS INTEGER) \
                 WHERE session = ?1 AND login = ?2 AND tested <= CAST(?4 AS INTEGER) \
                 RETURNING endpoint, p256dh, auth",
                browser.session,
                browser.login,
                now,
                now - TEST_EVERY
            ),
        ])
        .await
        .map_err(fail)?;
    if rows[0].is_empty() {
        return Err(NOT_ON.into());
    }
    let to: Vec<Target> = rows[1].iter().map(Target::from_row).collect();
    if to.is_empty() {
        return Err(TOO_SOON.into());
    }
    let message = json!({ "title": "It works", "body": "Notifications from OnlyPhil arrive here.", "tag": "test" });
    let to = to.into_iter().map(|t| (t, message.clone())).collect();
    match send(db, to, TEST_TTL).await.map_err(fail)? {
        0 => Err(REFUSED.into()),
        _ => Ok(()),
    }
}

/// Tells everybody who wants to know, except the accounts already watching.
/// Returns how many got it.
#[cfg(not(target_arch = "wasm32"))]
async fn tell_live(
    db: &Db,
    names: &[String],
    watching: &HashSet<String>,
) -> Result<usize, DbError> {
    let wanted = format!("SELECT endpoint, p256dh, auth, name_key FROM {DEVICES} AND live = 1");
    let rows = db.rows(sql!(wanted, oldest_login())).await?;
    let to = rows
        .iter()
        .filter(|r| !watching.contains(&text(r, "name_key")))
        .map(|r| (Target::from_row(r), live::message(names)))
        .collect();
    send(db, to, LIVE_TTL).await
}

/// Sends the reminders that are due, at most `limit` of them, the earliest
/// starts first. Each start is claimed per browser first, so nobody gets one
/// twice. `zone`: Phil's; None: this is the Worker, the site knows it.
pub async fn remind(db: &Db, zone: Option<TimeZone>, limit: usize) -> Result<(), DbError> {
    let now = unix_now();
    let wanting = format!(
        "SELECT endpoint, p256dh, auth, reminded, reminders, muted, mine, mine_muted, games \
         FROM {DEVICES} AND (reminders = 1 OR mine = 1) ORDER BY endpoint"
    );
    let mut stmts = vec![
        sql!("SELECT key, value FROM site WHERE key IN ('active', 'tz', 'zone')"),
        sql!(wanting, oldest_login()),
    ];
    stmts.extend(crate::calendar::starting(now, now + reminders::LEAD));
    let rows = db.query(stmts).await?;
    let [site, devices, entries, games, free] = &rows[..] else {
        return Ok(());
    };
    let site = |key: &str| {
        let row = site.iter().find(|r| text(r, "key") == key);
        row.map(|r| text(r, "value")).unwrap_or_default()
    };
    // Hosting is off: the PC sends them itself.
    if devices.is_empty() || (zone.is_none() && site("active") != "1") {
        return Ok(());
    }
    if entries.is_empty() && games.is_empty() {
        return Ok(());
    }
    let zone = zone.unwrap_or_else(|| phils_zone(&site("zone"), &site("tz")));
    fn read<T: serde::de::DeserializeOwned>(rows: &[Row]) -> Vec<T> {
        rows.iter().filter_map(|r| T::deserialize(r).ok()).collect()
    }
    let (entries, games, free) = (read(entries), read(games), crate::calendar::days(free));
    // Browsers with the same choices get the same messages.
    let mut groups: BTreeMap<Wants, Vec<&Row>> = BTreeMap::new();
    for r in devices {
        let wants = Wants {
            reminders: int(r, "reminders") != 0,
            muted: list(r, "muted"),
            mine: int(r, "mine") != 0,
            mine_muted: list(r, "mine_muted"),
            games: serde_json::from_str(&text(r, "games")).unwrap_or_default(),
        };
        groups.entry(wants).or_default().push(r);
    }
    let mut due: BTreeMap<u64, BTreeMap<String, Value>> = BTreeMap::new();
    for (wants, devices) in groups {
        let items = reminders::soon(
            &entries,
            &games,
            &free,
            now,
            now + reminders::LEAD,
            &zone,
            &wants,
        );
        for items in items.chunk_by(|a, b| a.start == b.start) {
            let start = items[0].start;
            let message = reminders::message(items);
            for r in devices.iter().filter(|r| uint(r, "reminded") < start) {
                due.entry(start)
                    .or_default()
                    .insert(text(r, "endpoint"), message.clone());
            }
        }
    }
    let mut left = limit;
    for (start, mut messages) in due {
        let endpoints: Vec<&String> = messages.keys().take(left).collect();
        if endpoints.is_empty() {
            break;
        }
        let claimed = db
            .rows(sql!(
                "UPDATE push_subscriptions SET reminded = CAST(?1 AS INTEGER) \
                 WHERE endpoint IN (SELECT value FROM json_each(?2)) AND reminded < CAST(?1 AS INTEGER) \
                 RETURNING endpoint, p256dh, auth",
                start,
                json!(endpoints)
            ))
            .await?;
        left -= claimed.len();
        let to = claimed
            .iter()
            .filter_map(|r| Some((Target::from_row(r), messages.remove(&text(r, "endpoint"))?)))
            .collect();
        let ttl = start.saturating_sub(unix_now()).max(60);
        let sent = send(db, to, ttl).await?;
        tracing::info!(sent, "reminders sent");
    }
    Ok(())
}

/// Phil's time zone from the `site` values; an older only-phil saved just the
/// minutes from UTC.
pub fn phils_zone(name: &str, minutes: &str) -> TimeZone {
    TimeZone::get(name).unwrap_or_else(|_| {
        let hours = (minutes.parse::<f64>().unwrap_or(0.0) / 60.0).round() as i8;
        jiff::tz::Offset::from_hours(hours).map_or(TimeZone::UTC, TimeZone::fixed)
    })
}

/// Phil's time zone by name, for the Worker's reminders (stream-free days).
#[cfg(not(target_arch = "wasm32"))]
pub fn zone_name() -> String {
    let zone = TimeZone::system();
    zone.iana_name().unwrap_or_default().to_owned()
}

// ---------- In the background ----------

#[cfg(not(target_arch = "wasm32"))]
pub fn start(settings: Arc<SettingsStore>, registry: Arc<Registry>) {
    tokio::spawn(watch_live(settings, registry));
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            // Hosted mode: the Worker does it.
            let Some(db) = crate::db::current().filter(|db| !db.is_hosted()) else {
                continue;
            };
            if let Err(e) = remind(&db, Some(TimeZone::system()), usize::MAX).await {
                tracing::warn!("reminders: {e}");
            }
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
async fn watch_live(settings: Arc<SettingsStore>, registry: Arc<Registry>) {
    let mut saved = told_before().await;
    let mut evening = live::Evening::new(saved);
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let now = unix_now();
        let streaming = !registry.streams().is_empty();
        if evening.step(now, streaming, settings.get().notify_live) {
            let registry = registry.clone();
            tokio::spawn(async move { live_now(&registry).await });
        }
        // Kept for a restart in the middle of the evening.
        if evening.told(now)
            && saved.is_none_or(|at| now.saturating_sub(at) >= 300)
            && let Some(db) = crate::db::current()
        {
            db.push(vec![set_site(LIVE_SETTING, now)]);
            saved = Some(now);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn told_before() -> Option<u64> {
    let db = crate::db::current()?;
    let rows = db
        .rows(sql!(
            "SELECT CAST(value AS INTEGER) AS at FROM site WHERE key = ?1",
            LIVE_SETTING
        ))
        .await;
    rows.ok()?.first().map(|r| uint(r, "at"))
}

#[cfg(not(target_arch = "wasm32"))]
async fn live_now(registry: &Registry) {
    // The database may be out of reach for a moment.
    for _ in 0..5 {
        let Some(db) = crate::db::current() else {
            return;
        };
        let mut names: Vec<String> = Vec::new();
        for name in registry.details().into_iter().filter_map(|s| s.name) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let watching = registry
            .watching_accounts()
            .iter()
            .map(|n| crate::game::accounts::fold(n))
            .collect();
        match tell_live(&db, &names, &watching).await {
            Ok(sent) => return tracing::info!(sent, "told friends that Phil is live"),
            Err(e) => tracing::warn!("couldn't tell friends that Phil is live: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(20)).await;
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use axum::extract::Path;
    use axum::http::{HeaderMap, StatusCode};
    use std::sync::Mutex;

    /// A push service that answers 201, or the status in the address.
    async fn service() -> (String, Arc<Mutex<Vec<(String, HeaderMap)>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = got.clone();
        let router = axum::Router::new().route(
            "/{status}/{name}",
            axum::routing::post(
                move |Path((status, name)): Path<(u16, String)>, headers: HeaderMap| async move {
                    seen.lock().unwrap().push((name, headers));
                    StatusCode::from_u16(status).unwrap()
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        (base, got)
    }

    /// Friends `max` and `anna` with a login each, `old` with an expired one.
    async fn db() -> Arc<Db> {
        let db = Db::memory();
        crate::db::schema::migrate(&db).await.unwrap();
        let mut stmts = Vec::new();
        for (name, used) in [("max", unix_now()), ("anna", unix_now()), ("old", 5)] {
            stmts.extend([
                sql!("INSERT INTO accounts (name_key, username, hash) VALUES (?1, ?1, 'x')", name),
                sql!("INSERT INTO viewer_sessions (token_hash, last_used) VALUES ('s-' || ?1, CAST(?2 AS INTEGER))", name, used),
                sql!("INSERT INTO logins (token_hash, name_key, last_used) VALUES ('l-' || ?1, ?1, CAST(?2 AS INTEGER))", name, used),
            ]);
        }
        db.query(stmts).await.unwrap();
        db
    }

    fn browser(name: &str) -> Browser {
        Browser {
            session: format!("s-{name}"),
            login: format!("l-{name}"),
            name_key: name.into(),
        }
    }

    fn subscription(endpoint: &str) -> Subscription {
        Subscription {
            endpoint: endpoint.into(),
            p256dh: Keys::new().public,
            auth: crypto::encode(&[7; 16]),
        }
    }

    fn choices(live: bool, muted: &[&str]) -> Choices {
        Choices {
            live,
            reminders: true,
            muted: muted.iter().map(|&m| m.into()).collect(),
            mine: false,
            mine_muted: Vec::new(),
        }
    }

    /// Straight into the table: the pretend service isn't a known one.
    async fn add(db: &Db, endpoint: &str, friend: &str) {
        let s = subscription(endpoint);
        db.rows(sql!(
            "INSERT INTO push_subscriptions (endpoint, p256dh, auth, session, login, at) \
             VALUES (?1, ?2, ?3, 's-' || ?4, 'l-' || ?4, 1)",
            s.endpoint,
            s.p256dh,
            s.auth,
            friend
        ))
        .await
        .unwrap();
    }

    fn names(got: &Mutex<Vec<(String, HeaderMap)>>) -> Vec<String> {
        let mut names: Vec<_> = got.lock().unwrap().drain(..).map(|(n, _)| n).collect();
        names.sort();
        names
    }

    #[test]
    fn only_known_push_services() {
        let all: Value =
            serde_json::from_str(include_str!("../../cloudflare/hosted/test-vectors.json"))
                .unwrap();
        for case in all["push"]["endpoints"].as_array().unwrap() {
            let ok = push_service(case["in"].as_str().unwrap()).is_some();
            assert_eq!(ok, case["ok"], "{case}");
        }
    }

    #[tokio::test]
    async fn one_address_per_browser_and_choices_per_account() {
        let db = db().await;
        let max = browser("max");
        let before = info(&db, &max).await.unwrap();
        assert_eq!(
            before["choices"],
            json!({ "live": true, "reminders": true, "muted": [], "mine": false, "mine_muted": [] })
        );
        let address = |n: &str| format!("https://fcm.googleapis.com/fcm/send/{n}");

        subscribe(&db, subscription(&address("a")), &max)
            .await
            .unwrap();
        db.rows(sql!("UPDATE push_subscriptions SET reminded = 99"))
            .await
            .unwrap();
        // The same again, then with a new address: still one, and no reminder twice.
        subscribe(&db, subscription(&address("a")), &max)
            .await
            .unwrap();
        subscribe(&db, subscription(&address("b")), &max)
            .await
            .unwrap();
        subscribe(&db, subscription(&address("c")), &browser("anna"))
            .await
            .unwrap();
        let rows = db
            .rows(sql!(
                "SELECT endpoint, reminded FROM push_subscriptions ORDER BY endpoint"
            ))
            .await
            .unwrap();
        let got: Vec<_> = rows
            .iter()
            .map(|r| (text(r, "endpoint"), int(r, "reminded")))
            .collect();
        assert_eq!(got, [(address("b"), 99), (address("c"), 0)]);
        assert_eq!(devices(&db).await, Ok(2));

        choose(&db, choices(false, &["own", "4391", "'; DROP"]), &max)
            .await
            .unwrap();
        let after = info(&db, &max).await.unwrap();
        assert_eq!(after["key"], before["key"], "stays the same");
        assert_eq!(
            after["choices"],
            json!({ "live": false, "reminders": true, "muted": ["own", "4391"], "mine": false, "mine_muted": [] })
        );
        assert_eq!(
            info(&db, &browser("anna")).await.unwrap()["choices"],
            before["choices"]
        );

        let bad = subscription("https://192.168.1.1/x");
        assert!(subscribe(&db, bad, &max).await.is_err());
        unsubscribe(&db, &max).await.unwrap();
        assert_eq!(devices(&db).await, Ok(1));
        assert_eq!(test(&db, &max).await, Err(NOT_ON.into()));
        // Logging out of the account (or a new password) ends it.
        db.rows(sql!("DELETE FROM logins WHERE name_key = 'anna'"))
            .await
            .unwrap();
        assert_eq!(devices(&db).await, Ok(0));
    }

    #[tokio::test]
    async fn live_goes_to_friends_who_are_not_watching() {
        let db = db().await;
        let (base, got) = service().await;
        add(&db, &format!("{base}/201/max-phone"), "max").await;
        add(&db, &format!("{base}/410/max-unsubscribed"), "max").await;
        add(&db, &format!("{base}/201/anna"), "anna").await;
        add(&db, &format!("{base}/201/logged-out"), "gone").await;
        add(&db, &format!("{base}/201/expired"), "old").await;
        let nobody = HashSet::new();
        let anna = HashSet::from(["anna".to_owned()]);
        assert_eq!(tell_live(&db, &["Darts".into()], &anna).await, Ok(1));
        {
            let got = got.lock().unwrap();
            let headers = &got.iter().find(|(n, _)| n == "max-phone").unwrap().1;
            assert_eq!(headers["ttl"], "3600");
            assert_eq!(headers["content-encoding"], "aes128gcm");
            let signature = headers["authorization"].to_str().unwrap();
            assert!(signature.starts_with("vapid t="));
        }
        assert_eq!(names(&got), ["max-phone", "max-unsubscribed"]);
        // Who is gone is forgotten.
        assert_eq!(tell_live(&db, &[], &nobody).await, Ok(2));
        assert_eq!(names(&got), ["anna", "max-phone"]);
        choose(&db, choices(false, &[]), &browser("max"))
            .await
            .unwrap();
        assert_eq!(tell_live(&db, &[], &nobody).await, Ok(1));
        assert_eq!(names(&got), ["anna"]);
    }

    #[tokio::test]
    async fn each_reminder_once_and_not_for_muted_leagues() {
        let db = db().await;
        let (base, got) = service().await;
        add(&db, &format!("{base}/201/all"), "max").await;
        add(&db, &format!("{base}/201/no-nfl"), "anna").await;
        add(&db, &format!("{base}/201/logged-out"), "gone").await;
        choose(&db, choices(true, &["1"]), &browser("anna"))
            .await
            .unwrap();
        let game = |id: &str, league: &str, start: u64, status: &str| {
            sql!(
                "INSERT INTO calendar_games (id, league_id, title, start, status) \
                 VALUES (?1, ?2, ?1, CAST(?3 AS INTEGER), ?4)",
                id,
                league,
                start,
                status
            )
        };
        let now = unix_now();
        db.query(vec![
            sql!("INSERT INTO calendar_leagues (id, name) VALUES ('1', 'NFL'), ('2', 'NBA')"),
            game("10", "1", now + 600, ""),
            game("11", "2", now + 900, "postponed"),
            game("12", "2", now + 3600, ""),
        ])
        .await
        .unwrap();
        remind(&db, Some(TimeZone::UTC), usize::MAX).await.unwrap();
        remind(&db, Some(TimeZone::UTC), usize::MAX).await.unwrap();
        assert_eq!(names(&got), ["all"]);
        // Phil moves the hidden one back in and the late one to an earlier time.
        db.rows(sql!(
            "INSERT INTO calendar_edits (game_id, start, at) VALUES ('12', CAST(?1 AS INTEGER), 1)",
            now + 1200
        ))
        .await
        .unwrap();
        remind(&db, Some(TimeZone::UTC), usize::MAX).await.unwrap();
        remind(&db, Some(TimeZone::UTC), usize::MAX).await.unwrap();
        assert_eq!(names(&got), ["all", "no-nfl"]);
        // A game Phil doesn't stream, in Anna's own calendar.
        db.query(vec![
            sql!("UPDATE calendar_leagues SET teams = '[\"Red\"]' WHERE id = '2'"),
            sql!(
                "INSERT INTO calendar_games (id, league_id, title, home, start) VALUES ('13', '2', 'x', 'Blue', CAST(?1 AS INTEGER))",
                now + 1500
            ),
            sql!("UPDATE push_subscriptions SET reminded = CAST(?1 AS INTEGER)", now + 1200),
            sql!("INSERT INTO calendar_choices (name_key, games) VALUES ('anna', '{\"2\":[\"Blue\"]}') \
                 ON CONFLICT (name_key) DO UPDATE SET games = excluded.games"),
        ])
        .await
        .unwrap();
        remind(&db, Some(TimeZone::UTC), usize::MAX).await.unwrap();
        assert!(
            names(&got).is_empty(),
            "only once she wants reminders for it"
        );
        let wants = Choices {
            mine: true,
            ..choices(true, &["1"])
        };
        choose(&db, wants, &browser("anna")).await.unwrap();
        assert_eq!(
            info(&db, &browser("anna")).await.unwrap()["my_leagues"][0]["name"],
            "NBA"
        );
        remind(&db, Some(TimeZone::UTC), usize::MAX).await.unwrap();
        remind(&db, Some(TimeZone::UTC), usize::MAX).await.unwrap();
        assert_eq!(names(&got), ["no-nfl"]);
    }
}
