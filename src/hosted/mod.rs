//! Hosted mode: the data lives in Cloudflare D1, and a Worker on the site's
//! address serves the pages while the PC is off (logins, accounts, gifts,
//! Wrapped; no streams). While the PC is on, the Worker passes everything
//! through to it.
//!
//! The PC keeps working from memory and writes to D1 in the background
//! ([`crate::db`]). Every 30 s it checks whether the Worker changed anything
//! (`site.worker_changes`) and then reads the data again. It also keeps the
//! Worker's copy of Wrapped up to date (`wrapped_cache`).
//!
//! The Worker also has an admin page (`/admin`, behind Cloudflare Access)
//! that works with the PC on or off; its changes arrive the same way. That
//! includes the viewer password: D1's is the one that counts, and the PC's
//! settings follow it ([`take_viewer_password`]).
//!
//! Setting up (and going back to local) copies all tables between the local
//! SQLite file and D1 ([`crate::db::store::copy_all`]).

pub mod cloudflare;
pub mod worker;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::auth::Sessions;
use crate::config::{HostingSettings, SettingsStore};
use crate::db::store::{self, Snapshot, set_site};
use crate::db::{Db, DbError, LOCAL_FILE, Stmt, schema};
use crate::game::Game;
use crate::sql;

/// The Worker's name in Cloudflare (and the D1 database's).
pub const WORKER_NAME: &str = "only-phil";
pub const DATABASE_NAME: &str = "only-phil";

/// When the Worker updates the calendar (UTC): one league per run, so 20
/// chances a night for [`crate::calendar::MAX_LEAGUES`] leagues.
const CALENDAR_CRON: &str = "*/3 3 * * *";
/// When the Worker looks for reminders to send: every minute, a few each time.
const REMINDER_CRON: &str = "* * * * *";

/// How often the PC looks for the Worker's changes.
const POLL: Duration = Duration::from_secs(30);
/// How often the Worker's Wrapped copy is refreshed while lines come in.
const WRAPPED_EVERY: Duration = Duration::from_secs(10 * 60);

fn cache_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("hosted-cache.json")
}

fn pending_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("hosted-pending.json")
}

/// What [`open`] found.
pub struct Opened {
    pub db: Arc<Db>,
    pub snapshot: Snapshot,
    /// Hosted mode couldn't reach D1: `snapshot` is the copy from an earlier
    /// run (see [`Game::wait_for_database`]).
    pub from_cache: bool,
}

/// Opens the database the settings ask for, migrated, with its data. In
/// hosted mode without a connection, the copy from the last run is used
/// (writes wait in a file until D1 is back).
pub async fn open(settings: &SettingsStore) -> anyhow::Result<Opened> {
    let data_dir = settings.data_dir();
    let hosting = settings.get().hosting;
    if let (true, Some(config)) = (hosting.enabled, hosting.d1()) {
        let db = Db::open_d1(config, pending_path(&data_dir));
        let loaded = tokio::time::timeout(Duration::from_secs(20), async {
            schema::migrate(&db).await?;
            store::load(&db).await
        })
        .await
        .unwrap_or_else(|_| Err(DbError::Network("no answer within 20 s".into())));
        match loaded {
            Ok(snapshot) => {
                save_cache(&data_dir, &snapshot);
                return Ok(Opened {
                    db,
                    snapshot,
                    from_cache: false,
                });
            }
            Err(DbError::Sql(e)) => anyhow::bail!("the hosted database (D1) refused: {e}"),
            Err(e) => {
                let Some(snapshot) = read_cache(&data_dir) else {
                    anyhow::bail!("{e}, and there is no copy from an earlier start");
                };
                tracing::warn!(
                    "{e}; starting with the copy from the last run \
                     (new accounts and predictions wait for the database)"
                );
                return Ok(Opened {
                    db,
                    snapshot,
                    from_cache: true,
                });
            }
        }
    }
    let db = Db::open_local(data_dir.join(LOCAL_FILE))?;
    schema::migrate(&db).await?;
    let snapshot = store::load(&db).await?;
    Ok(Opened {
        db,
        snapshot,
        from_cache: false,
    })
}

/// At shutdown (hosted mode): sends what D1 doesn't have yet, then keeps a
/// fresh copy of D1's data for a start without a connection. Each step is
/// skipped if the one before failed; unsent writes stay in their file.
pub async fn shutdown(db: &Db, data_dir: &Path) {
    if db.flush().await.is_err() {
        return;
    }
    match store::load(db).await {
        Ok(snapshot) => save_cache(data_dir, &snapshot),
        Err(e) => tracing::debug!("no fresh copy of the hosted data at shutdown: {e}"),
    }
}

fn read_cache(data_dir: &Path) -> Option<Snapshot> {
    std::fs::read_to_string(cache_path(data_dir))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

fn save_cache(data_dir: &Path, snapshot: &Snapshot) {
    let path = cache_path(data_dir);
    let tmp = path.with_extension("json.tmp");
    let written = serde_json::to_string(snapshot)
        .map_err(std::io::Error::other)
        .and_then(|text| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, &path));
    if let Err(e) = written {
        tracing::warn!("couldn't keep a copy of the hosted data: {e}");
    }
}

/// Values the Worker reads from `site`, as the PC has them now.
fn site_values(settings: &SettingsStore, hosted: bool) -> Vec<(&'static str, String)> {
    let s = settings.get();
    vec![
        ("tz", crate::platform::utc_offset_minutes().to_string()),
        ("zone", crate::push::zone_name()),
        ("wrapped_collect", u8::from(s.wrapped_collect).to_string()),
        ("wrapped_button", u8::from(s.wrapped_button).to_string()),
    ]
    .into_iter()
    // Only D1 serves a site: the Worker shows just the "PC is off" page
    // unless `active` is 1.
    .chain(hosted.then(|| ("active", "1".to_owned())))
    .collect()
}

/// The PC's viewer password for `site`, if it has one.
fn viewer_hash(settings: &SettingsStore) -> Option<Stmt> {
    let hash = settings.get().password_hash?;
    crate::auth::is_password_hash(&hash).then(|| set_site("viewer_hash", hash))
}

/// Sets the viewer password (its hash) on the PC, in the settings and the
/// database.
pub fn set_viewer_password(settings: &SettingsStore, db: &Db, hash: String) -> anyhow::Result<()> {
    let before = viewer_hash(settings);
    // Pushed while the settings are locked, so `take_viewer_password` can't
    // put the old one back in between.
    let saved = settings.update(|s| {
        db.push(vec![set_site("viewer_hash", &hash)]);
        s.password_hash = Some(hash);
    });
    if saved.is_err() {
        db.push(before.into_iter().collect());
    }
    saved
}

/// Takes over a viewer password changed on the admin page. `false`: this
/// side wrote meanwhile (`unchanged`), or it couldn't be saved; try again.
fn take_viewer_password(
    settings: &SettingsStore,
    sessions: &Sessions,
    snapshot: &Snapshot,
    unchanged: impl FnOnce() -> bool,
) -> bool {
    let Some(hash) = snapshot
        .site
        .get("viewer_hash")
        .filter(|h| crate::auth::is_password_hash(h))
    else {
        return true;
    };
    if settings.get().password_hash.as_ref() == Some(hash) {
        return true;
    }
    let taken = settings.update(|s| {
        let ok = unchanged();
        if ok {
            s.password_hash = Some(hash.clone());
        }
        ok
    });
    match taken {
        Ok(true) => {
            tracing::info!("took over the viewer password from the hosted database");
            sessions.password_changed_online();
            true
        }
        Ok(false) => false,
        Err(e) => {
            tracing::warn!("couldn't save the new viewer password: {e:#}");
            false
        }
    }
}

/// Keeps `site` in step with the settings (at start and after changes),
/// except for the viewer password: only a change of it is written.
pub fn publish_site(settings: Arc<SettingsStore>) {
    tokio::spawn(async move {
        let mut changed = settings.subscribe();
        let mut sent = Vec::new();
        loop {
            if let Some(db) = crate::db::current() {
                let now = site_values(&settings, db.is_hosted());
                if now != sent {
                    db.push(now.iter().map(|(k, v)| set_site(k, v)).collect());
                    sent = now;
                }
            }
            // Also every few minutes: the UTC offset changes with daylight saving.
            let _ = tokio::time::timeout(Duration::from_secs(300), changed.changed()).await;
        }
    });
}

/// Hosted mode's background work for `db`, until the app switches away.
pub fn start(db: Arc<Db>, game: Arc<Game>, sessions: Arc<Sessions>, settings: Arc<SettingsStore>) {
    if !db.is_hosted() {
        return;
    }
    db.start_writer();
    tokio::spawn(async move {
        let mut seen: Option<String> = None;
        let mut wrapped_done: Option<Instant> = None;
        while !db.retired() {
            if db.flush().await.is_ok() {
                if let Err(e) = poll(
                    &db,
                    &game,
                    &sessions,
                    &settings,
                    &settings.data_dir(),
                    &mut seen,
                )
                .await
                {
                    tracing::debug!("hosted sync: {e}");
                }
                let due = wrapped_done.is_none_or(|t| t.elapsed() >= WRAPPED_EVERY);
                if due
                    && (wrapped_done.is_none()
                        || crate::wrapped::CHANGED
                            .swap(false, std::sync::atomic::Ordering::Relaxed))
                {
                    match publish_wrapped(&db, &game, wrapped_done.is_none()).await {
                        Ok(()) => wrapped_done = Some(Instant::now()),
                        Err(e) => tracing::warn!("couldn't update Wrapped for the site: {e}"),
                    }
                }
            }
            tokio::time::sleep(POLL).await;
        }
    });
}

/// Reads everything again if the Worker changed something.
async fn poll(
    db: &Arc<Db>,
    game: &Game,
    sessions: &Sessions,
    settings: &SettingsStore,
    data_dir: &Path,
    seen: &mut Option<String>,
) -> Result<(), DbError> {
    let rows = db
        .rows(sql!("SELECT value FROM site WHERE key = 'worker_changes'"))
        .await?;
    let now = rows.first().map(|r| crate::db::text(r, "value"));
    let now = Some(now.unwrap_or_default());
    if *seen == now {
        return Ok(());
    }
    let waiting = game.waiting_for_database();
    if waiting {
        // Started without D1: its schema wasn't checked yet either.
        schema::migrate(db).await?;
    }
    let before = db.pushed();
    let snapshot = store::load(db).await?;
    let fresh = || db.settled_since(before);
    let sessions_snapshot = snapshot.sessions.clone();
    if game.reload(snapshot.clone(), fresh)
        && sessions.reload(sessions_snapshot, fresh)
        && take_viewer_password(settings, sessions, &snapshot, fresh)
    {
        if waiting {
            tracing::info!("the hosted database is back: using its data");
        } else if seen.is_some() {
            tracing::info!("took over changes made on the site");
            // Lines the Worker added (gifts): read the years again when needed.
            *db.wrapped_mirror().lock().unwrap() = Default::default();
            crate::calendar::changed(db);
        }
        *seen = now;
        save_cache(data_dir, &snapshot);
    }
    Ok(())
}

/// Stores the Wrapped summaries for the Worker: every year the first time,
/// then this year.
async fn publish_wrapped(db: &Db, game: &Game, all_years: bool) -> Result<(), DbError> {
    use crate::wrapped::summary::summarize_for;
    let current = crate::wrapped::current_year();
    let mut years = if all_years {
        crate::wrapped::years(db).await?
    } else {
        Vec::new()
    };
    if !years.contains(&current) {
        years.push(current);
    }
    let names: Vec<String> = game
        .users(&Default::default())
        .into_iter()
        .map(|u| u.username)
        .collect();
    let now = crate::net::date::unix_now();
    for year in years {
        let lines = crate::wrapped::read_year(db, year).await?;
        let names = names.clone();
        let stmts = tokio::task::spawn_blocking(move || {
            let row = |who: &str, data: serde_json::Value| {
                sql!(
                    "INSERT INTO wrapped_cache (year, who, data, updated) \
                     VALUES (CAST(?1 AS INTEGER), ?2, ?3, CAST(?4 AS INTEGER)) \
                     ON CONFLICT (year, who) DO UPDATE SET data = excluded.data, updated = excluded.updated",
                    year,
                    who,
                    data,
                    now
                )
            };
            let (summary, _) = summarize_for(year, lines.clone(), None);
            let mut stmts = vec![row("", serde_json::to_value(&summary).unwrap_or_default())];
            if year == crate::wrapped::current_year() {
                let me = crate::wrapped::sample::SAMPLE_YOU;
                let (mut sample, you) =
                    summarize_for(year, crate::wrapped::sample::lines(year), Some(me));
                sample.sample = true;
                stmts.push(row(
                    "#sample",
                    serde_json::json!({ "summary": sample, "you": you }),
                ));
            }
            for name in names {
                if let (_, Some(you)) = summarize_for(year, lines.clone(), Some(&name)) {
                    stmts.push(row(
                        &crate::game::accounts::fold(&name),
                        serde_json::to_value(&you).unwrap_or_default(),
                    ));
                }
            }
            stmts
        })
        .await
        .map_err(|e| DbError::Sql(e.to_string()))?;
        db.push(stmts);
    }
    Ok(())
}

// ---------- Setting up, and going back ----------

#[derive(Debug, Clone, Deserialize)]
pub struct SetupRequest {
    pub account_id: String,
    /// Empty: keep the stored one.
    #[serde(default)]
    pub api_token: String,
    pub hostname: String,
}

/// `stream.example.com` from whatever was typed (a URL, a trailing slash).
pub fn clean_hostname(raw: &str) -> Result<String, String> {
    let host = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let ok = host.contains('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && !host.starts_with('.')
        && !host.ends_with('.');
    ok.then_some(host)
        .ok_or_else(|| "Enter the site's address, e.g. stream.example.com.".into())
}

/// Sets up hosted mode and switches to it. Returns what was done, step by
/// step (shown in the control panel).
pub async fn setup(
    settings: &Arc<SettingsStore>,
    game: &Arc<Game>,
    sessions: &Arc<Sessions>,
    request: SetupRequest,
) -> Result<Vec<String>, (Vec<String>, String)> {
    let mut log = Vec::new();
    let fail = |log: &Vec<String>, e: String| (log.clone(), e);
    let current = settings.get();
    if current.hosting.enabled {
        return Err(fail(&log, "Hosting is set up already.".into()));
    }
    let hostname = clean_hostname(&request.hostname).map_err(|e| fail(&log, e))?;
    let account_id = request.account_id.trim().to_owned();
    if account_id.is_empty() {
        return Err(fail(&log, "Enter your Cloudflare account ID.".into()));
    }
    let token = match request.api_token.trim() {
        "" => current.hosting.api_token.clone().unwrap_or_default(),
        t => t.to_owned(),
    };
    if token.is_empty() {
        return Err(fail(&log, "Enter an API token.".into()));
    }
    let api = cloudflare::Api::new(&account_id, &token);

    let database_id = api
        .find_or_create_database(DATABASE_NAME)
        .await
        .map_err(|e| fail(&log, format!("D1 database: {e}")))?;
    log.push(format!("D1 database \"{DATABASE_NAME}\" ready."));
    let config = crate::db::d1::D1Config {
        account_id: account_id.clone(),
        database_id: database_id.clone(),
        api_token: token.clone(),
        api_base: crate::db::d1::API_BASE.to_owned(),
    };
    let d1 = Db::open_d1(config, pending_path(&settings.data_dir()));
    schema::migrate(&d1)
        .await
        .map_err(|e| fail(&log, format!("D1 tables: {e}")))?;

    let local = game.db();
    let local_has = store::has_data(&local).await.unwrap_or(false);
    let d1_has = store::has_data(&d1)
        .await
        .map_err(|e| fail(&log, e.to_string()))?;
    if local_has || !d1_has {
        let counts = store::copy_all(&local, &d1)
            .await
            .map_err(|e| fail(&log, format!("Copying to D1: {e}")))?;
        log.push(format!(
            "Copied this PC's data to D1 ({}).",
            count_text(&counts)
        ));
    } else {
        log.push("This PC has no data yet; using what is in D1 already.".into());
    }
    // Without `active` for now: if the upload or the routes fail, a Worker
    // from an earlier setup must not start serving this copy.
    d1.query(
        site_values(settings, false)
            .iter()
            .map(|(k, v)| set_site(k, v))
            // Without one here, D1 keeps its own (and the PC takes it over).
            .chain(viewer_hash(settings))
            .chain([set_site("active", 0)])
            .collect(),
    )
    .await
    .map_err(|e| fail(&log, e.to_string()))?;

    deploy(&api, &database_id, &hostname, &mut log)
        .await
        .map_err(|e| fail(&log, e))?;
    d1.query(vec![set_site("active", 1)])
        .await
        .map_err(|e| fail(&log, e.to_string()))?;

    let hosting = HostingSettings {
        enabled: true,
        account_id,
        database_id,
        api_token: Some(token),
        hostname,
        worker_version: worker::fingerprint(),
    };
    if let Err(e) = settings.update(|s| s.hosting = hosting) {
        // Still in local mode: the Worker goes back to the "PC is off" page.
        let _ = d1.query(vec![set_site("active", 0)]).await;
        return Err(fail(&log, format!("{e:#}")));
    }
    let snapshot = store::load(&d1)
        .await
        .map_err(|e| fail(&log, e.to_string()))?;
    save_cache(&settings.data_dir(), &snapshot);
    switch_to(d1.clone(), snapshot, game, sessions);
    start(d1, game.clone(), sessions.clone(), settings.clone());
    log.push("Switched to hosted mode.".into());
    Ok(log)
}

fn count_text(counts: &[(String, usize)]) -> String {
    let get = |t: &str| counts.iter().find(|(n, _)| n == t).map_or(0, |(_, c)| *c);
    format!(
        "{} accounts, {} predictions, {} gifts, {} Wrapped lines",
        get("accounts"),
        get("predictions"),
        get("gifts"),
        get("wrapped_lines")
    )
}

/// Uploads the Worker (with the pages) and points the site's routes at it.
async fn deploy(
    api: &cloudflare::Api,
    database_id: &str,
    hostname: &str,
    log: &mut Vec<String>,
) -> Result<(), String> {
    let modules = worker::modules();
    let size: usize = modules.iter().map(|(_, code)| code.len()).sum();
    api.upload_worker(WORKER_NAME, modules, database_id)
        .await
        .map_err(|e| format!("Uploading the Worker: {e}"))?;
    log.push(format!(
        "Worker \"{WORKER_NAME}\" uploaded ({} KB).",
        size / 1024
    ));
    let zone = api
        .zone_for(hostname)
        .await
        .map_err(|e| format!("Finding the domain of {hostname}: {e}"))?;
    let notes = api
        .route_site(&zone, hostname, WORKER_NAME)
        .await
        .map_err(|e| format!("Routes: {e}"))?;
    log.extend(notes);
    // The site works without it, so it doesn't fail the setup.
    match api
        .schedule_worker(WORKER_NAME, &[CALENDAR_CRON, REMINDER_CRON])
        .await
    {
        Ok(()) => log.push("Nightly calendar update and reminders set.".into()),
        Err(e) => {
            tracing::warn!("couldn't set the nightly calendar update and the reminders: {e}");
            log.push(format!(
                "The nightly calendar update and the reminders couldn't be set: {e}"
            ));
        }
    }
    Ok(())
}

/// Uploads the Worker again if it is from another only-phil build.
pub async fn redeploy_if_outdated(settings: &SettingsStore) {
    let hosting = settings.get().hosting;
    let version = worker::fingerprint();
    if !hosting.enabled || hosting.worker_version == version {
        return;
    }
    let Some(token) = hosting.api_token.clone() else {
        return;
    };
    let api = cloudflare::Api::new(&hosting.account_id, &token);
    let mut log = Vec::new();
    match deploy(&api, &hosting.database_id, &hosting.hostname, &mut log).await {
        Ok(()) => {
            tracing::info!(%version, "site Worker updated");
            let _ = settings.update(|s| s.hosting.worker_version = version);
        }
        Err(e) => tracing::warn!("couldn't update the site Worker: {e}"),
    }
}

/// Uploads the Worker again now (control panel).
pub async fn redeploy(settings: &SettingsStore) -> Result<Vec<String>, String> {
    let hosting = settings.get().hosting;
    let token = hosting.api_token.clone().ok_or("No API token stored.")?;
    let api = cloudflare::Api::new(&hosting.account_id, &token);
    let mut log = Vec::new();
    deploy(&api, &hosting.database_id, &hosting.hostname, &mut log).await?;
    let version = worker::fingerprint();
    let _ = settings.update(|s| s.hosting.worker_version = version);
    Ok(log)
}

/// Copies D1 into the local file and switches back to local mode. The Worker
/// stays but only shows the "PC is off" page from now on.
pub async fn to_local(
    settings: &Arc<SettingsStore>,
    game: &Arc<Game>,
    sessions: &Arc<Sessions>,
) -> Result<Vec<String>, String> {
    let d1 = game.db();
    if !d1.is_hosted() {
        return Err("Hosting isn't on.".into());
    }
    d1.flush()
        .await
        .map_err(|e| format!("Unsent changes can't reach D1: {e}"))?;
    let local = Db::open_local(settings.data_dir().join(LOCAL_FILE)).map_err(|e| e.to_string())?;
    schema::migrate(&local).await.map_err(|e| e.to_string())?;
    let counts = store::copy_all(&d1, &local)
        .await
        .map_err(|e| format!("Copying from D1: {e}"))?;
    d1.query(vec![set_site("active", 0)])
        .await
        .map_err(|e| e.to_string())?;
    settings
        .update(|s| s.hosting.enabled = false)
        .map_err(|e| format!("{e:#}"))?;
    let snapshot = store::load(&local).await.map_err(|e| e.to_string())?;
    switch_to(local, snapshot.clone(), game, sessions);
    // In case it was changed on the admin page a moment ago.
    take_viewer_password(settings, sessions, &snapshot, || true);
    d1.retire();
    let _ = std::fs::remove_file(cache_path(&settings.data_dir()));
    Ok(vec![
        format!("Copied D1 to this PC ({}).", count_text(&counts)),
        "Switched to local mode. While the PC is off, the site shows the \"PC is off\" page."
            .into(),
    ])
}

fn switch_to(db: Arc<Db>, snapshot: Snapshot, game: &Game, sessions: &Sessions) {
    let tokens = snapshot.sessions.clone();
    game.switch(db.clone(), snapshot);
    sessions.switch(db.clone(), tokens);
    crate::db::set_current(db);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn hosted_mode_against_a_fake_d1() {
        use crate::db::d1::{D1Config, fake};
        use std::sync::atomic::Ordering;
        let (base, fake) = fake::start().await;
        let dir =
            std::env::temp_dir().join(format!("only-phil-hosted-{}", crate::auth::random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = SettingsStore::load(&dir.join("settings.json")).unwrap();
        let config = D1Config {
            account_id: "acc".into(),
            database_id: "db".into(),
            api_token: "t".into(),
            api_base: base,
        };
        let db = Db::open_d1(config.clone(), pending_path(&dir));
        schema::migrate(&db).await.unwrap();
        let game = Game::open(db.clone(), store::load(&db).await.unwrap(), None);
        let sessions = Arc::new(Sessions::open(db.clone(), Default::default()));
        game.create_account("Max", "pass1").unwrap();
        game.create_account("Anna", "pass1").unwrap();
        game.give_points("Max", 500).unwrap();
        let viewer = sessions.create();
        db.flush().await.unwrap();
        let mut seen = None;
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert_eq!(seen.as_deref(), Some(""));

        // While the PC was unreachable, the Worker moved points and left a notice.
        crate::db::local::run(
            &mut fake.conn.lock().unwrap(),
            &[
                sql!("UPDATE accounts SET points = points - 100 WHERE name_key = 'max'"),
                sql!("UPDATE accounts SET points = points + 100 WHERE name_key = 'anna'"),
                sql!("INSERT INTO notices (name_key, text, at) VALUES ('anna', 'Max gave you 100 ★.', 1)"),
                sql!("INSERT INTO site (key, value) VALUES ('worker_changes', '1')"),
            ],
        )
        .unwrap();
        // Meanwhile the PC gave Max 50 more (not sent yet): the PC must not
        // take the Worker's changes over its own unsent ones.
        game.give_points("Max", 50).unwrap();
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert_eq!(seen.as_deref(), Some(""), "waits for its own write first");
        db.flush().await.unwrap();
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert_eq!(seen.as_deref(), Some("1"));
        let points = |name: &str| game.view(name).unwrap().points;
        assert_eq!((points("Max"), points("Anna")), (450, 100));
        assert_eq!(game.take_notices("anna"), ["Max gave you 100 ★."]);
        assert!(sessions.validate(&viewer));

        // D1 can't be reached: writes wait in a file, also across a restart.
        fake.down.store(true, Ordering::SeqCst);
        game.give_points("Anna", 7).unwrap();
        assert!(db.flush().await.is_err());
        assert_eq!(
            db.status().pending,
            3,
            "the notice handed out + points + the gift list"
        );
        assert!(pending_path(&dir).exists());
        let again = Db::open_d1(config, pending_path(&dir));
        assert_eq!(again.status().pending, 3);
        fake.down.store(false, Ordering::SeqCst);
        again.flush().await.unwrap();
        assert!(!pending_path(&dir).exists());
        let snap = store::load(&again).await.unwrap();
        assert_eq!(snap.accounts.find("anna").unwrap().points, 107);
        assert!(snap.notices.is_empty(), "handed out");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Started from an old copy (D1 unreachable): nothing new may reuse an
    /// id or name D1 gave out since; once D1 answers, its data takes over.
    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn starting_from_the_copy_waits_for_d1_before_creating() {
        use crate::db::d1::{D1Config, fake};
        use crate::game::{Actor, WAITING_FOR_DB};
        use std::sync::atomic::Ordering;
        let (base, fake) = fake::start().await;
        let dir =
            std::env::temp_dir().join(format!("only-phil-cache-{}", crate::auth::random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = SettingsStore::load(&dir.join("settings.json")).unwrap();
        let config = D1Config {
            account_id: "acc".into(),
            database_id: "db".into(),
            api_token: "t".into(),
            api_base: base,
        };
        let answers = ["a".to_owned(), "b".to_owned()];

        // Last run: Max, then the copy is saved at shutdown; afterwards Anna
        // and prediction 1 reach D1 but not the copy.
        let db = Db::open_d1(config.clone(), pending_path(&dir));
        schema::migrate(&db).await.unwrap();
        let game = Game::open(db.clone(), store::load(&db).await.unwrap(), None);
        game.create_account("Max", "pass1").unwrap();
        shutdown(&db, &dir).await;
        assert_eq!(read_cache(&dir).unwrap().accounts.accounts.len(), 1);
        game.create_account("Anna", "pass1").unwrap();
        game.set_streaming(true);
        assert_eq!(game.create(&Actor::Phil, "Q?", &answers, None), Ok(1));
        db.flush().await.unwrap();

        // This start: D1 can't be reached, so the game runs on the copy.
        fake.down.store(true, Ordering::SeqCst);
        let db = Db::open_d1(config, pending_path(&dir));
        let cached = read_cache(&dir).unwrap();
        let sessions = Arc::new(Sessions::open(db.clone(), cached.sessions.clone()));
        let game = Game::open(db.clone(), cached, None);
        game.wait_for_database();
        game.set_streaming(true);
        assert!(game.waiting_for_database());
        assert_eq!(
            game.create(&Actor::Phil, "Q?", &answers, None),
            Err(WAITING_FOR_DB.into()),
            "id 1 is taken in D1"
        );
        assert_eq!(
            game.create_account("Bob", "pass1"),
            Err(WAITING_FOR_DB.into())
        );
        assert_eq!(game.password_link("Max"), Err(WAITING_FOR_DB.into()));
        assert_eq!(game.give_points("Max", 5), Ok(5), "deltas still work");
        let mut seen = None;
        assert!(
            poll(&db, &game, &sessions, &settings, &dir, &mut seen)
                .await
                .is_err()
        );
        assert!(game.waiting_for_database());

        // D1 answers again: its data takes over and creating works.
        fake.down.store(false, Ordering::SeqCst);
        db.flush().await.unwrap();
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert!(!game.waiting_for_database());
        assert!(game.view("Anna").is_some());
        assert_eq!(game.view("Max").unwrap().points, 5);
        assert_eq!(game.create(&Actor::Phil, "Q2?", &answers, None), Ok(2));
        assert!(game.create_account("Bob", "pass1").is_ok());
        assert!(game.password_link("Max").is_ok());
        assert_eq!(read_cache(&dir).unwrap().accounts.accounts.len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Changes from the Worker's admin page while the PC runs (or was off).
    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn the_pc_takes_over_admin_page_changes() {
        use crate::auth::{hash_password, token_hash, verify_password};
        use crate::db::d1::{D1Config, fake};
        use crate::game::Actor;
        let (base, fake) = fake::start().await;
        let dir =
            std::env::temp_dir().join(format!("only-phil-admin-{}", crate::auth::random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = SettingsStore::load(&dir.join("settings.json")).unwrap();
        let config = D1Config {
            account_id: "acc".into(),
            database_id: "db".into(),
            api_token: "t".into(),
            api_base: base,
        };
        let worker = |stmts: Vec<Stmt>, changes: u32| {
            let mut conn = fake.conn.lock().unwrap();
            crate::db::local::run(&mut conn, &stmts).unwrap();
            let bump = [set_site("worker_changes", changes)];
            crate::db::local::run(&mut conn, &bump).unwrap();
        };
        let password_is = |password: &str| {
            let hash = settings.get().password_hash.unwrap();
            verify_password(password, &hash)
        };
        let db = Db::open_d1(config, pending_path(&dir));
        schema::migrate(&db).await.unwrap();
        db.query(vec![
            set_site("access_team", "team"),
            set_site("access_aud", "aud"),
        ])
        .await
        .unwrap();
        let sessions = Arc::new(Sessions::open(db.clone(), Default::default()));
        set_viewer_password(&settings, &db, hash_password("first")).unwrap();
        let game = Game::open(db.clone(), store::load(&db).await.unwrap(), None);
        game.set_streaming(true);
        for name in ["Max", "Anna", "Bob"] {
            game.create_account(name, "pass1").unwrap();
            game.give_points(name, 500).unwrap();
        }
        let answers = ["a".to_owned(), "b".to_owned()];
        game.create(&Actor::Phil, "Q?", &answers, None).unwrap();
        game.bet("Max", 1, 0, 100).unwrap();
        game.bet("Anna", 1, 1, 100).unwrap();
        let page = sessions.create();
        game.link_viewer(&page, Some("Anna".into()));
        let mut seen = None;
        db.flush().await.unwrap();
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert!(password_is("first"));
        assert!(sessions.validate(&page));

        // Anna is deleted, Bob blocked, Max gets points.
        worker(
            vec![
                sql!("DELETE FROM accounts WHERE name_key = 'anna'"),
                sql!("DELETE FROM logins WHERE name_key = 'anna'"),
                sql!("UPDATE accounts SET blocked = 1 WHERE name_key = 'bob'"),
                sql!("UPDATE accounts SET points = points + 50 WHERE name_key = 'max'"),
                sql!(
                    "INSERT INTO notices (name_key, text, at) VALUES ('max', 'Phil gave you 50 ★.', 1)"
                ),
            ],
            1,
        );
        let mut changed = game.subscribe();
        changed.mark_unchanged();
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert!(changed.has_changed().unwrap(), "open pages update");
        assert_eq!(
            game.viewer_account(&page),
            None,
            "Anna's page is logged out"
        );
        assert!(game.view("Bob").unwrap().blocked);
        assert_eq!(game.take_notices("Max"), ["Phil gave you 50 ★."]);
        // A new Anna isn't tied to the old one's open page; the old bet
        // stays in the pot, which still pays out.
        game.create_account("Anna", "other").unwrap();
        assert_eq!(game.viewer_account(&page), None);
        assert_eq!(game.view("Anna").unwrap().points, 0);
        game.resolve(&Actor::Phil, 1, 0).unwrap();
        assert_eq!(game.view("Max").unwrap().points, 650);

        // The viewer password changes on the admin page. A friend logs in
        // here with the old one before the PC knows; another one logged in
        // at the Worker with the new one.
        db.flush().await.unwrap();
        worker(
            vec![
                set_site("viewer_hash", hash_password("second")),
                sql!("DELETE FROM viewer_sessions"),
                sql!(
                    "INSERT INTO viewer_sessions (token_hash, last_used) VALUES (?1, CAST(?2 AS INTEGER))",
                    token_hash("from-worker"),
                    crate::net::date::unix_now()
                ),
            ],
            2,
        );
        let late = sessions.create();
        let logged_out = sessions.logged_out();
        // Not while the PC has something to send itself.
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert!(password_is("first"));
        db.flush().await.unwrap();
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert!(password_is("second"));
        assert!(logged_out.has_changed().unwrap(), "open pages are closed");
        assert!(!sessions.validate(&page) && !sessions.validate(&late));
        assert!(sessions.validate("from-worker"));

        // Nothing the PC writes puts the old password back, or touches who
        // may open the admin page.
        let sent = site_values(&settings, true);
        db.push(sent.iter().map(|(k, v)| set_site(k, v)).collect());
        db.flush().await.unwrap();
        let snapshot = store::load(&db).await.unwrap();
        assert_eq!(
            snapshot.site.get("viewer_hash").cloned(),
            settings.get().password_hash
        );
        assert_eq!(snapshot.site["access_team"], "team");
        assert_eq!(snapshot.site["access_aud"], "aud");
        assert_eq!(snapshot.sessions.len(), 1, "only the Worker's login");

        // Changed on the PC: D1 gets it, and the next poll keeps it.
        set_viewer_password(&settings, &db, hash_password("third")).unwrap();
        sessions.clear();
        db.flush().await.unwrap();
        let mut seen = None;
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert!(password_is("third"));

        // Changed while the PC was off: a fresh start takes it over.
        worker(vec![set_site("viewer_hash", hash_password("fourth"))], 3);
        let snapshot = store::load(&db).await.unwrap();
        let sessions = Arc::new(Sessions::open(db.clone(), snapshot.sessions.clone()));
        let game = Game::open(db.clone(), snapshot, None);
        let mut seen = None;
        poll(&db, &game, &sessions, &settings, &dir, &mut seen)
            .await
            .unwrap();
        assert!(password_is("fourth"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hostnames_are_cleaned() {
        assert_eq!(
            clean_hostname(" https://Stream.Example.com/x ").unwrap(),
            "stream.example.com"
        );
        assert!(clean_hostname("localhost").is_err());
        assert!(clean_hostname("a b.com").is_err());
    }
}
