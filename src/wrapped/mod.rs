//! "only-phil Wrapped": a yearly look back, kept in only-phil's database.
//!
//! While anything is streamed or watched, a collector adds one JSON line per
//! minute to the database's `wrapped_lines` (see [`Line`]); points and
//! predictions add their own lines when they happen. The raw minutes are
//! kept, so new numbers can be computed for past years later. The Wrapped
//! page asks for a [`summary::Summary`] of a year (plus the asking friend's
//! own numbers), computed from that year's lines. Only logged-in friends can
//! load it. In hosted mode the PC also stores the summaries for the Worker
//! (`wrapped_cache`), so Wrapped works while the PC is off.
//!
//! Keys are short to keep the lines small (a few MB per year).

pub mod sample;
pub mod summary;

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::db::{Db, DbError};
use crate::sql;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::SettingsStore;
use crate::media::{Registry, StreamId};

/// Bytes the direct transport sent (all viewers), for "data sent".
pub static DIRECT_BYTES: AtomicU64 = AtomicU64::new(0);
/// Full-quality video frames encoded (all streams), for "frames sent".
pub static FRAMES: AtomicU64 = AtomicU64::new(0);

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// One line of `wrapped_lines`. Times are Unix seconds (`ts`) plus the PC's
/// offset from UTC in minutes (`tz`), so hours and evenings come out in local
/// time even across daylight saving changes. Names are account names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum Line {
    /// One collector tick (normally a minute, `s` seconds long).
    Min {
        ts: i64,
        tz: i32,
        s: u32,
        #[serde(rename = "st", default, skip_serializing_if = "Vec::is_empty")]
        streams: Vec<LineStream>,
        /// Every open viewer page, by account (`null`: a guest).
        #[serde(rename = "o", default, skip_serializing_if = "Vec::is_empty")]
        online: Vec<Option<String>>,
        /// Bytes sent directly to viewers during the tick.
        #[serde(rename = "b", default, skip_serializing_if = "is_zero")]
        bytes: u64,
        /// Full-quality frames encoded during the tick.
        #[serde(rename = "f", default, skip_serializing_if = "is_zero")]
        frames: u64,
    },
    /// A stream appeared, ended or got a new name (seen at a tick).
    Start {
        ts: i64,
        tz: i32,
        id: StreamId,
        #[serde(rename = "l")]
        label: String,
    },
    End {
        ts: i64,
        tz: i32,
        id: StreamId,
        #[serde(rename = "l")]
        label: String,
    },
    Rename {
        ts: i64,
        tz: i32,
        id: StreamId,
        #[serde(rename = "l")]
        label: String,
    },
    /// only-phil ended unexpectedly (written by the watchdog).
    Exit { ts: i64, tz: i32, code: u32 },
    /// An account earned points by watching.
    Pts {
        ts: i64,
        tz: i32,
        #[serde(rename = "u")]
        user: String,
        n: u64,
    },
    /// An account put points on a prediction (`n`: this time).
    Bet {
        ts: i64,
        tz: i32,
        #[serde(rename = "u")]
        user: String,
        id: u64,
        #[serde(rename = "a")]
        answer: usize,
        n: u64,
    },
    /// A friend gifted another friend points.
    Gift {
        ts: i64,
        tz: i32,
        #[serde(rename = "f")]
        from: String,
        #[serde(rename = "t")]
        to: String,
        n: u64,
    },
    /// A prediction ended (resolved, cancelled or refunded later): what each
    /// bettor staked and got back. A later line for the same `id` replaces
    /// an earlier one (a refund after the result).
    Pred {
        ts: i64,
        tz: i32,
        id: u64,
        #[serde(rename = "q")]
        question: String,
        /// `resolved`, `cancelled` or `refunded`.
        #[serde(rename = "st")]
        state: String,
        /// The winning answer's text, if resolved.
        #[serde(rename = "w", default, skip_serializing_if = "Option::is_none")]
        winner: Option<String>,
        /// `[account, staked, got back]`.
        #[serde(rename = "p", default)]
        payouts: Vec<(String, u64, u64)>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineStream {
    pub id: StreamId,
    /// The stream's name, else its app or site (never a window title).
    #[serde(rename = "l")]
    pub label: String,
    /// Pages watching it, by account.
    #[serde(rename = "v", default, skip_serializing_if = "Vec::is_empty")]
    pub viewers: Vec<Option<String>>,
    /// How many of them through the Cloudflare relay.
    #[serde(rename = "r", default, skip_serializing_if = "is_zero_u32")]
    pub relay: u32,
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

/// The local calendar year of a moment.
pub fn local_year(ts: i64, tz: i32) -> i32 {
    summary::local_date(ts, tz).year
}

/// This year, in the PC's local time.
pub fn current_year() -> i32 {
    local_year(
        crate::net::date::unix_now() as i64,
        crate::platform::utc_offset_minutes(),
    )
}

/// Now, as a line's `(ts, tz)`.
pub fn now() -> (i64, i32) {
    (
        crate::net::date::unix_now() as i64,
        crate::platform::utc_offset_minutes(),
    )
}

/// Years with collected data, newest first.
pub async fn years(db: &Db) -> Result<Vec<i32>, DbError> {
    if let Some(years) = &db.wrapped_mirror().lock().unwrap().years {
        return Ok(years.iter().rev().copied().collect());
    }
    let rows = db
        .rows(sql!(
            "SELECT DISTINCT year FROM wrapped_lines ORDER BY year DESC"
        ))
        .await?;
    let years: Vec<i32> = rows
        .iter()
        .map(|r| crate::db::int(r, "year") as i32)
        .collect();
    if db.is_hosted() {
        db.wrapped_mirror().lock().unwrap().years = Some(years.iter().copied().collect());
    }
    Ok(years)
}

/// Lines read per request.
const PAGE: usize = 5000;

/// A year's lines, oldest first. Unreadable lines are skipped.
pub async fn read_year(db: &Db, year: i32) -> Result<Vec<Line>, DbError> {
    let cached = db
        .wrapped_mirror()
        .lock()
        .unwrap()
        .lines
        .get(&year)
        .cloned();
    let texts = match cached {
        Some(texts) => texts,
        None => {
            let mut texts = Vec::new();
            let mut last = 0i64;
            loop {
                let rows = db
                    .rows(sql!(
                        "SELECT id, line FROM wrapped_lines \
                         WHERE year = CAST(?1 AS INTEGER) AND id > CAST(?2 AS INTEGER) \
                         ORDER BY id LIMIT CAST(?3 AS INTEGER)",
                        year,
                        last,
                        PAGE
                    ))
                    .await?;
                let n = rows.len();
                for row in rows {
                    last = crate::db::int(&row, "id");
                    texts.push(crate::db::text(&row, "line"));
                }
                if n < PAGE {
                    break;
                }
            }
            if db.is_hosted() {
                db.wrapped_mirror()
                    .lock()
                    .unwrap()
                    .lines
                    .insert(year, texts.clone());
            }
            texts
        }
    };
    Ok(texts
        .iter()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect())
}

/// Lines and bytes per year, newest first (for the control panel).
pub async fn year_sizes(db: &Db) -> Result<Vec<(i32, u64, u64)>, DbError> {
    let rows = db
        .rows(sql!(
            "SELECT year, COUNT(*) AS n, SUM(LENGTH(line)) AS bytes FROM wrapped_lines \
             GROUP BY year ORDER BY year DESC"
        ))
        .await?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                crate::db::int(r, "year") as i32,
                crate::db::uint(r, "n"),
                crate::db::uint(r, "bytes"),
            )
        })
        .collect())
}

/// Deletes a year's data. Returns whether there was any.
pub async fn delete_year(db: &Db, year: i32) -> Result<bool, DbError> {
    let rows = db
        .query(vec![
            sql!(
                "SELECT COUNT(*) AS n FROM wrapped_lines WHERE year = CAST(?1 AS INTEGER)",
                year
            ),
            sql!(
                "DELETE FROM wrapped_lines WHERE year = CAST(?1 AS INTEGER)",
                year
            ),
            sql!(
                "DELETE FROM wrapped_cache WHERE year = CAST(?1 AS INTEGER)",
                year
            ),
        ])
        .await?;
    let mut mirror = db.wrapped_mirror().lock().unwrap();
    mirror.lines.remove(&year);
    if let Some(years) = &mut mirror.years {
        years.remove(&year);
    }
    Ok(rows
        .first()
        .and_then(|r| r.first())
        .is_some_and(|r| crate::db::int(r, "n") > 0))
}

/// Adds lines to the database (and to what hosted mode read already).
pub fn add_lines(db: &Db, lines: &[Line]) {
    let lines: Vec<(i32, String)> = lines
        .iter()
        .filter_map(|line| {
            let (ts, tz) = line.time();
            Some((local_year(ts, tz), serde_json::to_string(line).ok()?))
        })
        .collect();
    if lines.is_empty() {
        return;
    }
    db.push(
        lines
            .iter()
            .map(|(year, text)| {
                sql!(
                    "INSERT INTO wrapped_lines (year, line) VALUES (CAST(?1 AS INTEGER), ?2)",
                    year,
                    text
                )
            })
            .collect(),
    );
    note_lines(db, lines);
}

/// Hosted mode: keeps what was read already up to date, and marks the
/// Worker's copy as out of date.
pub fn note_lines(db: &Db, lines: Vec<(i32, String)>) {
    if !db.is_hosted() {
        return;
    }
    let mut mirror = db.wrapped_mirror().lock().unwrap();
    for (year, text) in lines {
        if let Some(years) = &mut mirror.years {
            years.insert(year);
        }
        if let Some(texts) = mirror.lines.get_mut(&year) {
            texts.push(text);
        }
    }
    CHANGED.store(true, Ordering::Relaxed);
}

/// Set when lines were added (hosted mode then refreshes the Worker's copy).
pub static CHANGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Records event lines (points, bets, predictions) right away, unless the
/// streamer turned collecting off.
pub fn record(db: &Db, settings: &SettingsStore, lines: &[Line]) {
    if lines.is_empty() || !settings.get().wrapped_collect {
        return;
    }
    add_lines(db, lines);
}

impl Line {
    pub fn time(&self) -> (i64, i32) {
        match *self {
            Line::Min { ts, tz, .. }
            | Line::Start { ts, tz, .. }
            | Line::End { ts, tz, .. }
            | Line::Rename { ts, tz, .. }
            | Line::Exit { ts, tz, .. }
            | Line::Pts { ts, tz, .. }
            | Line::Bet { ts, tz, .. }
            | Line::Gift { ts, tz, .. }
            | Line::Pred { ts, tz, .. } => (ts, tz),
        }
    }
}

/// How often the collector writes. `ONLY_PHIL_WRAPPED_INTERVAL_SECS` shortens
/// it for development only.
fn interval_secs() -> u64 {
    std::env::var("ONLY_PHIL_WRAPPED_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&s| s > 0)
        .unwrap_or(60)
}

/// Starts the collector: a tick per minute, a line while anything is
/// streamed or watched (and only if the streamer leaves collecting on).
pub fn start_collector(settings: Arc<SettingsStore>, registry: Arc<Registry>) {
    tokio::spawn(async move {
        let secs = interval_secs();
        let period = Duration::from_secs(secs);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut known: HashMap<StreamId, String> = HashMap::new();
        let mut bytes = DIRECT_BYTES.load(Ordering::Relaxed);
        let mut frames = FRAMES.load(Ordering::Relaxed);
        loop {
            tick.tick().await;
            let snapshot = registry.snapshot();
            let (bytes_now, frames_now) = (
                DIRECT_BYTES.load(Ordering::Relaxed),
                FRAMES.load(Ordering::Relaxed),
            );
            let (bytes_delta, frames_delta) = (bytes_now - bytes, frames_now - frames);
            (bytes, frames) = (bytes_now, frames_now);
            let current: HashMap<StreamId, String> = snapshot
                .streams
                .iter()
                .map(|s| (s.id, s.label.clone()))
                .collect();
            let previous = std::mem::replace(&mut known, current);
            if !settings.get().wrapped_collect {
                continue;
            }
            let (ts, tz) = now();
            let mut lines = changes(&previous, &known, ts, tz);
            if !snapshot.streams.is_empty() || !snapshot.online.is_empty() {
                lines.push(Line::Min {
                    ts,
                    tz,
                    s: secs as u32,
                    streams: snapshot
                        .streams
                        .into_iter()
                        .map(|s| LineStream {
                            id: s.id,
                            label: s.label,
                            viewers: s.viewers,
                            relay: s.relay,
                        })
                        .collect(),
                    online: snapshot.online,
                    bytes: bytes_delta,
                    frames: frames_delta,
                });
            }
            if let Some(db) = crate::db::current() {
                add_lines(&db, &lines);
            }
        }
    });
}

/// Start/end/rename lines between two ticks' streams.
fn changes(
    before: &HashMap<StreamId, String>,
    now: &HashMap<StreamId, String>,
    ts: i64,
    tz: i32,
) -> Vec<Line> {
    let mut lines = Vec::new();
    for (&id, label) in now {
        match before.get(&id) {
            None => lines.push(Line::Start {
                ts,
                tz,
                id,
                label: label.clone(),
            }),
            Some(old) if old != label => lines.push(Line::Rename {
                ts,
                tz,
                id,
                label: label.clone(),
            }),
            Some(_) => {}
        }
    }
    for (&id, label) in before {
        if !now.contains_key(&id) {
            lines.push(Line::End {
                ts,
                tz,
                id,
                label: label.clone(),
            });
        }
    }
    lines.sort_by_key(|l| match l {
        Line::Start { id, .. } | Line::End { id, .. } | Line::Rename { id, .. } => *id,
        _ => 0,
    });
    lines
}

/// Where the watchdog (a separate process) leaves exit lines; the next start
/// moves them into the database.
fn exits_file(data_dir: &Path) -> PathBuf {
    data_dir.join("wrapped-exits.jsonl")
}

/// Notes an unexpected exit (from the watchdog), unless the streamer turned
/// collecting off.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn log_exit(code: u32) {
    let collect = SettingsStore::default_path()
        .and_then(|p| SettingsStore::load(&p))
        .map(|s| (s.get().wrapped_collect, s.data_dir()));
    let Ok((true, data_dir)) = collect else {
        return;
    };
    let (ts, tz) = now();
    let line = serde_json::to_string(&Line::Exit { ts, tz, code }).unwrap_or_default();
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(exits_file(&data_dir))
        .and_then(|mut f| writeln!(f, "{line}"));
}

/// Moves exit lines the watchdog left into the database.
pub fn take_exits(db: &Db, data_dir: &Path) {
    let path = exits_file(data_dir);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let lines: Vec<Line> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    add_lines(db, &lines);
    let _ = std::fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_compact_round_trip_and_tolerate_missing_fields() {
        let line = Line::Min {
            ts: 1_700_000_000,
            tz: 60,
            s: 60,
            streams: vec![LineStream {
                id: 1,
                label: "Bundesliga".into(),
                viewers: vec![Some("Max".into()), None],
                relay: 1,
            }],
            online: vec![Some("Max".into()), None],
            bytes: 10,
            frames: 1800,
        };
        let text = serde_json::to_string(&line).unwrap();
        assert_eq!(
            text,
            r#"{"k":"min","ts":1700000000,"tz":60,"s":60,"st":[{"id":1,"l":"Bundesliga","v":["Max",null],"r":1}],"o":["Max",null],"b":10,"f":1800}"#
        );
        assert_eq!(serde_json::from_str::<Line>(&text).unwrap(), line);
        let short: Line = serde_json::from_str(r#"{"k":"min","ts":1,"tz":0,"s":60}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&short).unwrap(),
            r#"{"k":"min","ts":1,"tz":0,"s":60}"#
        );
        let pred = Line::Pred {
            ts: 1,
            tz: 0,
            id: 7,
            question: "Who wins?".into(),
            state: "resolved".into(),
            winner: Some("Bayern".into()),
            payouts: vec![("Max".into(), 100, 250)],
        };
        let text = serde_json::to_string(&pred).unwrap();
        assert_eq!(
            text,
            r#"{"k":"pred","ts":1,"tz":0,"id":7,"q":"Who wins?","st":"resolved","w":"Bayern","p":[["Max",100,250]]}"#
        );
        assert_eq!(serde_json::from_str::<Line>(&text).unwrap(), pred);
        let gift = Line::Gift {
            ts: 1,
            tz: 0,
            from: "Max".into(),
            to: "Anna".into(),
            n: 500,
        };
        let text = serde_json::to_string(&gift).unwrap();
        assert_eq!(
            text,
            r#"{"k":"gift","ts":1,"tz":0,"f":"Max","t":"Anna","n":500}"#
        );
        assert_eq!(serde_json::from_str::<Line>(&text).unwrap(), gift);
    }

    #[test]
    fn changes_find_starts_ends_and_renames() {
        let before = HashMap::from([(1, "A".to_owned()), (2, "B".to_owned())]);
        let now = HashMap::from([(2, "B2".to_owned()), (3, "C".to_owned())]);
        let lines = changes(&before, &now, 5, 0);
        assert_eq!(lines.len(), 3);
        assert!(matches!(&lines[0], Line::End { id: 1, .. }));
        assert!(matches!(&lines[1], Line::Rename { id: 2, label, .. } if label == "B2"));
        assert!(matches!(&lines[2], Line::Start { id: 3, .. }));
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn lines_go_to_their_local_year_and_read_back() {
        let db = Db::memory();
        crate::db::schema::migrate(&db).await.unwrap();
        // 2025-12-31 23:30 UTC is already 2026 at UTC+1.
        let ts = 1_767_223_800;
        let lines = [
            Line::Exit { ts, tz: 0, code: 1 },
            Line::Exit {
                ts,
                tz: 60,
                code: 2,
            },
        ];
        add_lines(&db, &lines);
        assert_eq!(years(&db).await.unwrap(), vec![2026, 2025]);
        assert_eq!(read_year(&db, 2025).await.unwrap(), vec![lines[0].clone()]);
        assert_eq!(read_year(&db, 2026).await.unwrap(), vec![lines[1].clone()]);
        assert!(read_year(&db, 2024).await.unwrap().is_empty());
        assert_eq!(year_sizes(&db).await.unwrap()[0].1, 1);
        assert!(delete_year(&db, 2025).await.unwrap());
        assert!(!delete_year(&db, 2025).await.unwrap());
        assert_eq!(years(&db).await.unwrap(), vec![2026]);
    }
}
