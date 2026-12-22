//! "only-phil Wrapped": a yearly look back, collected on this PC only.
//!
//! While anything is streamed or watched, a collector appends one JSON line
//! per minute to `<data dir>/wrapped/<year>.jsonl` (see [`Line`]). The
//! Wrapped page asks for a [`summary::Summary`] of a year, computed by
//! reading that file once. Nothing leaves the PC except that summary, which
//! only logged-in friends can load.

pub mod sample;
pub mod summary;

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::SettingsStore;
use crate::media::{Registry, StreamId};

/// Bytes the direct transport sent (all viewers), for "data sent".
pub static DIRECT_BYTES: AtomicU64 = AtomicU64::new(0);
/// Full-quality video frames encoded (all streams), for "frames sent".
pub static FRAMES: AtomicU64 = AtomicU64::new(0);

/// One line of a year file. Times are Unix seconds (`ts`) plus the PC's
/// offset from UTC in minutes at that moment (`tz`), so hours and evenings
/// come out in local time even across daylight saving changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum Line {
    /// One collector tick (normally a minute, `s` seconds long).
    Min {
        ts: i64,
        tz: i32,
        s: u32,
        #[serde(default)]
        streams: Vec<LineStream>,
        /// Every open viewer page, by name (`null`: no name given).
        #[serde(default)]
        online: Vec<Option<String>>,
        /// Bytes sent directly to viewers during the tick.
        #[serde(default)]
        bytes: u64,
        /// Full-quality frames encoded during the tick.
        #[serde(default)]
        frames: u64,
    },
    /// A stream appeared, ended or got a new name (seen at a tick).
    Start {
        ts: i64,
        tz: i32,
        id: StreamId,
        label: String,
    },
    End {
        ts: i64,
        tz: i32,
        id: StreamId,
        label: String,
    },
    Rename {
        ts: i64,
        tz: i32,
        id: StreamId,
        label: String,
    },
    /// only-phil ended unexpectedly (written by the watchdog).
    Exit { ts: i64, tz: i32, code: u32 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineStream {
    pub id: StreamId,
    /// The stream's name, else its app or site (never a window title).
    pub label: String,
    /// Pages watching it, by name.
    #[serde(default)]
    pub viewers: Vec<Option<String>>,
    /// How many of them through the Cloudflare relay.
    #[serde(default)]
    pub relay: u32,
}

/// The year files' folder.
pub fn dir(settings: &SettingsStore) -> PathBuf {
    settings.data_dir().join("wrapped")
}

fn year_file(dir: &Path, year: i32) -> PathBuf {
    dir.join(format!("{year}.jsonl"))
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

/// Years with collected data, newest first.
pub fn years(dir: &Path) -> Vec<i32> {
    let mut years: Vec<i32> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            name.strip_suffix(".jsonl")?.parse().ok()
        })
        .collect();
    years.sort_unstable_by(|a, b| b.cmp(a));
    years
}

/// Reads a year file; unreadable lines are skipped.
pub fn read_year(dir: &Path, year: i32) -> Vec<Line> {
    use std::io::BufRead as _;
    let Ok(file) = std::fs::File::open(year_file(dir, year)) else {
        return Vec::new();
    };
    std::io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect()
}

/// Deletes a year's data. Returns whether there was any.
pub fn delete_year(dir: &Path, year: i32) -> std::io::Result<bool> {
    match std::fs::remove_file(year_file(dir, year)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Appends lines to the year files they belong to.
fn append(dir: &Path, lines: &[Line]) -> std::io::Result<()> {
    let mut by_year: HashMap<i32, String> = HashMap::new();
    for line in lines {
        let (ts, tz) = line.time();
        let text = by_year.entry(local_year(ts, tz)).or_default();
        text.push_str(&serde_json::to_string(line).map_err(std::io::Error::other)?);
        text.push('\n');
    }
    std::fs::create_dir_all(dir)?;
    for (year, text) in by_year {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(year_file(dir, year))?
            .write_all(text.as_bytes())?;
    }
    Ok(())
}

impl Line {
    pub fn time(&self) -> (i64, i32) {
        match *self {
            Line::Min { ts, tz, .. }
            | Line::Start { ts, tz, .. }
            | Line::End { ts, tz, .. }
            | Line::Rename { ts, tz, .. }
            | Line::Exit { ts, tz, .. } => (ts, tz),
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
            let ts = crate::net::date::unix_now() as i64;
            let tz = crate::platform::utc_offset_minutes();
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
            if lines.is_empty() {
                continue;
            }
            let dir = dir(&settings);
            let written = tokio::task::spawn_blocking(move || append(&dir, &lines)).await;
            if let Ok(Err(e)) = written {
                tracing::warn!("couldn't save the Wrapped stats: {e}");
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

/// Notes an unexpected exit (from the watchdog, a separate process), unless
/// the streamer turned collecting off.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn log_exit(code: u32) {
    let collect = SettingsStore::default_path()
        .and_then(|p| SettingsStore::load(&p))
        .map(|s| (s.get().wrapped_collect, s.data_dir()));
    let Ok((true, data_dir)) = collect else {
        return;
    };
    let line = Line::Exit {
        ts: crate::net::date::unix_now() as i64,
        tz: crate::platform::utc_offset_minutes(),
        code,
    };
    let _ = append(&data_dir.join("wrapped"), &[line]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_round_trip_and_tolerate_missing_fields() {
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
        assert!(text.starts_with(r#"{"k":"min""#), "{text}");
        assert_eq!(serde_json::from_str::<Line>(&text).unwrap(), line);
        let short: Line = serde_json::from_str(r#"{"k":"min","ts":1,"tz":0,"s":60}"#).unwrap();
        assert!(matches!(short, Line::Min { bytes: 0, .. }));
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

    #[test]
    fn append_splits_by_local_year_and_reads_back() {
        let dir = std::env::temp_dir().join(format!("only-phil-wrapped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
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
        append(&dir, &lines).unwrap();
        assert_eq!(years(&dir), vec![2026, 2025]);
        assert_eq!(read_year(&dir, 2025), vec![lines[0].clone()]);
        assert_eq!(read_year(&dir, 2026), vec![lines[1].clone()]);
        assert!(delete_year(&dir, 2025).unwrap());
        assert_eq!(years(&dir), vec![2026]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
