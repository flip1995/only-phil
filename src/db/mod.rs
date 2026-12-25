//! Where only-phil keeps its data: SQL against a local SQLite file, or (in
//! hosted mode) against Cloudflare D1, so a Worker can serve the site while
//! the PC is off. Both run the same SQL ([`schema`]).
//!
//! Writes go through [`Db::push`]: locally they run right away (one
//! transaction per call); for D1 they are queued and sent in order by a
//! background task, so a slow or broken connection never blocks the app (the
//! queue is kept in a file until D1 has it). Parameters are always sent as
//! text (D1's REST API takes strings); SQL casts numbers where it matters.

pub mod d1;
pub mod local;
pub mod schema;
pub mod store;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// One result row: column → value.
pub type Row = serde_json::Map<String, serde_json::Value>;

/// One SQL statement with its parameters (`?1`, `?2`, … as text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stmt {
    pub sql: String,
    #[serde(default)]
    pub params: Vec<String>,
}

/// `sql!("UPDATE … WHERE a = ?1", value)`: a [`Stmt`] with its parameters
/// turned into text.
#[macro_export]
macro_rules! sql {
    ($sql:expr $(, $param:expr)* $(,)?) => {
        $crate::db::Stmt {
            sql: ($sql).to_string(),
            params: vec![$(($param).to_string()),*],
        }
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbError {
    /// Couldn't reach the database (try again later).
    Network(String),
    /// The database refused a statement.
    Sql(String),
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DbError::Network(e) => write!(f, "can't reach the database: {e}"),
            DbError::Sql(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for DbError {}

pub enum Backend {
    Local(local::Local),
    D1(d1::D1),
}

impl Backend {
    async fn batch(&self, stmts: Vec<Stmt>) -> Result<Vec<Vec<Row>>, DbError> {
        match self {
            Backend::Local(db) => db.batch(stmts).await,
            Backend::D1(db) => db.batch(&stmts).await,
        }
    }
}

/// How the D1 queue is doing, for the control panel.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncStatus {
    /// Unix seconds of the last successful exchange with D1.
    pub last_ok: Option<u64>,
    pub last_error: Option<String>,
    pub pending: usize,
}

/// Statements per D1 request.
const BATCH: usize = 50;

pub struct Db {
    backend: Backend,
    /// D1 only: writes not sent yet, oldest first.
    queue: Mutex<VecDeque<Stmt>>,
    /// Statements ever pushed (a reload checks nothing came in meanwhile).
    pushed: AtomicU64,
    wake: tokio::sync::Notify,
    flushing: tokio::sync::Mutex<()>,
    /// D1 only: where unsent writes wait across restarts.
    pending_path: Option<PathBuf>,
    status: Mutex<SyncStatus>,
    /// D1 only: Wrapped lines this PC read already (D1 bills rows read).
    wrapped: Mutex<WrappedMirror>,
    /// D1 only: the calendar as last read (see [`crate::calendar`]).
    calendar: Mutex<Option<(std::time::Instant, serde_json::Value)>>,
    /// Set when the app switches away from this database.
    retired: std::sync::atomic::AtomicBool,
}

impl Db {
    fn with(backend: Backend, pending_path: Option<PathBuf>) -> Arc<Self> {
        let queue: VecDeque<Stmt> = pending_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if !queue.is_empty() {
            tracing::info!(
                pending = queue.len(),
                "database writes from the last run are still to be sent"
            );
        }
        Arc::new(Self {
            backend,
            queue: Mutex::new(queue),
            pushed: AtomicU64::new(0),
            wake: tokio::sync::Notify::new(),
            flushing: tokio::sync::Mutex::new(()),
            pending_path,
            status: Mutex::default(),
            wrapped: Mutex::default(),
            calendar: Mutex::default(),
            retired: Default::default(),
        })
    }

    /// The local SQLite file (created if missing).
    pub fn open_local(path: PathBuf) -> anyhow::Result<Arc<Self>> {
        Ok(Self::with(Backend::Local(local::Local::open(path)?), None))
    }

    /// A private in-memory database (tests).
    #[cfg(all(test, feature = "sqlite"))]
    pub fn memory() -> Arc<Self> {
        Self::with(Backend::Local(local::Local::memory()), None)
    }

    /// Cloudflare D1; unsent writes are kept in `pending_path`.
    pub fn open_d1(config: d1::D1Config, pending_path: PathBuf) -> Arc<Self> {
        Self::with(Backend::D1(d1::D1::new(config)), Some(pending_path))
    }

    pub fn is_hosted(&self) -> bool {
        matches!(self.backend, Backend::D1(_))
    }

    /// Runs writes: locally now, on D1 soon (in order).
    pub fn push(&self, stmts: Vec<Stmt>) {
        if stmts.is_empty() {
            return;
        }
        self.pushed.fetch_add(stmts.len() as u64, Ordering::SeqCst);
        match &self.backend {
            Backend::Local(db) => {
                if let Err(e) = db.batch_now(&stmts) {
                    tracing::error!("couldn't save to the database: {e}");
                }
            }
            Backend::D1(_) => {
                let mut queue = self.queue.lock().unwrap();
                queue.extend(stmts);
                self.status.lock().unwrap().pending = queue.len();
                drop(queue);
                self.wake.notify_one();
            }
        }
    }

    /// Statements pushed so far (see [`Self::settled_since`]).
    pub fn pushed(&self) -> u64 {
        self.pushed.load(Ordering::SeqCst)
    }

    /// Nothing was pushed since `pushed` and nothing waits to be sent: what
    /// was read from the database is still what the app has.
    pub fn settled_since(&self, pushed: u64) -> bool {
        self.pushed() == pushed && self.queue.lock().unwrap().is_empty()
    }

    /// Runs statements now and returns their rows (reads; setup).
    pub async fn query(&self, stmts: Vec<Stmt>) -> Result<Vec<Vec<Row>>, DbError> {
        let result = self.backend.batch(stmts).await;
        self.note(&result);
        result
    }

    /// One statement's rows.
    pub async fn rows(&self, stmt: Stmt) -> Result<Vec<Row>, DbError> {
        Ok(self.query(vec![stmt]).await?.pop().unwrap_or_default())
    }

    fn note<T>(&self, result: &Result<T, DbError>) {
        if !self.is_hosted() {
            return;
        }
        let mut status = self.status.lock().unwrap();
        match result {
            Ok(_) => {
                status.last_ok = Some(crate::net::date::unix_now());
                status.last_error = None;
            }
            Err(e) => status.last_error = Some(e.to_string()),
        }
    }

    pub fn status(&self) -> SyncStatus {
        let mut status = self.status.lock().unwrap().clone();
        status.pending = self.queue.lock().unwrap().len();
        status
    }

    /// Sends every queued write (D1). A statement D1 refuses is logged and
    /// dropped, so one bad write can't block the rest forever.
    pub async fn flush(&self) -> Result<(), DbError> {
        let _flushing = self.flushing.lock().await;
        loop {
            let chunk: Vec<Stmt> = {
                let queue = self.queue.lock().unwrap();
                queue.iter().take(BATCH).cloned().collect()
            };
            if chunk.is_empty() {
                self.save_pending();
                return Ok(());
            }
            match self.backend.batch(chunk.clone()).await {
                Ok(_) => {}
                Err(DbError::Sql(e)) if chunk.len() > 1 => {
                    tracing::warn!("a database batch was refused ({e}); sending one by one");
                    for stmt in &chunk {
                        match self.backend.batch(vec![stmt.clone()]).await {
                            Ok(_) => {}
                            Err(DbError::Sql(e)) => {
                                tracing::error!(sql = %stmt.sql, "write refused, dropped: {e}");
                            }
                            Err(e) => {
                                self.note::<()>(&Err(e.clone()));
                                self.save_pending();
                                return Err(e);
                            }
                        }
                        self.queue.lock().unwrap().pop_front();
                    }
                    continue;
                }
                Err(DbError::Sql(e)) => {
                    tracing::error!(sql = %chunk[0].sql, "write refused, dropped: {e}");
                }
                Err(e) => {
                    self.note::<()>(&Err(e.clone()));
                    self.save_pending();
                    return Err(e);
                }
            }
            self.note::<()>(&Ok(()));
            let mut queue = self.queue.lock().unwrap();
            for _ in 0..chunk.len() {
                queue.pop_front();
            }
        }
    }

    /// Keeps unsent writes in a file (or removes it when there are none).
    fn save_pending(&self) {
        let Some(path) = &self.pending_path else {
            return;
        };
        let queue = self.queue.lock().unwrap();
        if queue.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        let text = serde_json::to_string(&*queue).unwrap_or_default();
        drop(queue);
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path)) {
            tracing::warn!("couldn't keep the unsent database writes: {e}");
        }
    }

    /// D1: sends queued writes in the background, shortly after they come in
    /// and again every few seconds while D1 can't be reached.
    pub fn start_writer(self: &Arc<Self>) {
        if !self.is_hosted() {
            return;
        }
        let db = self.clone();
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(2);
            while !db.retired() {
                let _ = tokio::time::timeout(Duration::from_secs(10), db.wake.notified()).await;
                // Collect what comes in at about the same time into one request.
                tokio::time::sleep(Duration::from_millis(300)).await;
                match db.flush().await {
                    Ok(()) => backoff = Duration::from_secs(2),
                    Err(e) => {
                        tracing::warn!("{e}; retrying in {} s", backoff.as_secs());
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(60));
                    }
                }
            }
        });
    }

    /// The app no longer uses this database: background tasks end.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    pub fn retired(&self) -> bool {
        self.retired.load(Ordering::SeqCst)
    }

    /// D1: the Wrapped lines this PC already read (see [`crate::wrapped`]).
    pub(crate) fn wrapped_mirror(&self) -> &Mutex<WrappedMirror> {
        &self.wrapped
    }

    /// D1: the friends' calendar as last read, and when.
    pub(crate) fn calendar_copy(&self) -> &Mutex<Option<(std::time::Instant, serde_json::Value)>> {
        &self.calendar
    }
}

/// Hosted mode keeps the Wrapped lines it read in memory: summaries read a
/// whole year, and D1 bills every row read.
#[derive(Debug, Default)]
pub struct WrappedMirror {
    /// Years with lines, once known.
    pub years: Option<std::collections::BTreeSet<i32>>,
    /// Lines (JSON) per year, oldest first, for years read already.
    pub lines: HashMap<i32, Vec<String>>,
}

/// The database the app uses now (set at start and when switching modes),
/// for code without a handle of its own (the Wrapped collector).
static CURRENT: RwLock<Option<Arc<Db>>> = RwLock::new(None);

pub fn set_current(db: Arc<Db>) {
    *CURRENT.write().unwrap() = Some(db);
}

pub fn current() -> Option<Arc<Db>> {
    CURRENT.read().unwrap().clone()
}

/// The file name of the local database in the data folder.
pub const LOCAL_FILE: &str = "only-phil.sqlite";

// ---------- Row helpers ----------

pub fn text(row: &Row, column: &str) -> String {
    match row.get(column) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

pub fn int(row: &Row, column: &str) -> i64 {
    match row.get(column) {
        Some(serde_json::Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(serde_json::Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

pub fn uint(row: &Row, column: &str) -> u64 {
    int(row, column).max(0) as u64
}
