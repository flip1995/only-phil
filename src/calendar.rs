//! The stream calendar: what Phil streams this week and next week.
//!
//! Games come from TheSportsDB. Only the hosted-mode Worker asks it (nightly
//! and with "Update"), so leagues need hosting; the PC and the Worker
//! both change everything else in the database, with the same rules
//! (`cloudflare/hosted/test-vectors.json`). The pages turn it into days in
//! the visitor's time zone (`web/src/calendar.ts`).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::db::{Db, DbError, Row, Stmt, int, text};
use crate::net::date::{Date, unix_now};
use crate::sql;

/// `site` key of Phil's own TheSportsDB key (without one, the Worker uses
/// the public free key).
pub const KEY_SETTING: &str = "sportsdb_key";

pub const MAX_LEAGUES: usize = 12;
const MAX_TEAMS: usize = 40;
const MAX_ENTRIES: usize = 200;
const MAX_FREE_DAYS: usize = 1000;
/// Days changed in one go (a drag over a year).
const MAX_DAYS_AT_ONCE: usize = 400;
pub const MAX_TITLE: usize = 80;
/// Like a stream's name ([`crate::media::registry`]).
const MAX_CATEGORY: usize = 60;
/// Own categories kept; the ones not used for longest go.
const MAX_CATEGORIES: usize = 50;
pub const MAX_TEAM: usize = 60;
/// Old entries and free days go after this long.
pub const KEPT_DAYS: u64 = 30;
/// Hosted mode: how long the friends' copy is used before asking D1 again.
const COPY_FRESH: Duration = Duration::from_secs(60);
pub const DAY: u64 = 24 * 3600;

const BAD_TITLE: &str = "Enter a title.";
const BAD_START: &str = "Enter a date and a time.";
const BAD_ZONE: &str = "Unknown time zone.";
const BAD_REPEAT: &str = "Repeat daily, weekly or not at all.";
const BAD_UNTIL: &str = "The repeat ends before it starts.";
const BAD_DAYS: &str = "Pick valid days.";
const BAD_TEAMS: &str = "Pick up to 40 teams.";
pub const BAD_LEAGUE: &str = "Paste a league's address from thesportsdb.com, or its number.";
const BAD_TIME: &str = "Enter a valid time.";
const NO_GAME: &str = "No such game.";
const NO_ENTRY: &str = "No such entry.";
pub const NO_LEAGUE: &str = "No such league.";
const BAD_PICKS: &str = "Pick from up to 12 leagues.";
const ENTRIES_FULL: &str = "The calendar is full. Delete old entries first.";
const LEAGUES_FULL: &str = "That's the most leagues that fit into one night's update (12).";
pub const NEEDS_HOSTING: &str = "Leagues need hosting: only the site's Worker looks up games.";

// ---------- Rules ----------

/// Control characters removed, single spaces, at most `max` characters.
pub fn clean(raw: &str, max: usize) -> String {
    let spaced: String = raw
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    let single = spaced
        .split(' ')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let cut: String = single.chars().take(max).collect();
    cut.trim_end().to_owned()
}

/// `YYYY-MM-DD`, a day that exists, from 2000 to 2099.
pub fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits = |r: std::ops::Range<usize>| {
        let part = &b[r];
        part.iter()
            .all(u8::is_ascii_digit)
            .then(|| part.iter().fold(0u32, |n, d| n * 10 + u32::from(d - b'0')))
    };
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (2000..2100).contains(&year) && (1..=days).contains(&day)
}

/// `HH:MM`, 24 hours.
pub fn is_time(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && [0, 1, 3, 4].iter().all(|&i| b[i].is_ascii_digit())
        && &s[..2] < "24"
        && &s[3..] < "60"
}

/// Shaped like an IANA time zone; the pages ignore ones they don't know.
fn is_zone(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_+-/".contains(c))
}

pub fn is_id(s: &str) -> bool {
    (1..=10).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// The league's number, from the number itself or a link to the league (or
/// one of its seasons) on thesportsdb.com.
pub fn league_id(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if is_id(s) {
        return Ok(s.to_owned());
    }
    let bad = || BAD_LEAGUE.to_owned();
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let s = s.strip_prefix("www.").unwrap_or(s);
    let s = s.strip_prefix("thesportsdb.com/").ok_or_else(bad)?;
    let s = s
        .strip_prefix("league/")
        .or_else(|| s.strip_prefix("season/"))
        .ok_or_else(bad)?;
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (id, rest) = s.split_at(end);
    let ends_well = rest.is_empty() || rest.starts_with(['-', '/', '?', '#']);
    (is_id(id) && ends_well)
        .then(|| id.to_owned())
        .ok_or_else(bad)
}

/// Team names, cleaned, without doubles. "" (part of every name) is "All
/// teams"; so is an empty list.
pub fn clean_teams(raw: &[String]) -> Result<Vec<String>, String> {
    let mut teams: Vec<String> = Vec::new();
    for team in raw {
        let team = clean(team, MAX_TEAM);
        let known = teams
            .iter()
            .any(|t| t.to_lowercase() == team.to_lowercase());
        if !team.is_empty() && !known {
            teams.push(team);
        }
    }
    if teams.len() > MAX_TEAMS {
        return Err(BAD_TEAMS.into());
    }
    if !teams.is_empty() && raw.iter().any(String::is_empty) {
        teams.insert(0, String::new());
    }
    Ok(teams)
}

/// A friend's own games: league numbers with team names; none: every game.
pub type Picks = BTreeMap<String, Vec<String>>;

fn clean_picks(raw: &Picks) -> Result<Picks, String> {
    let mut picks = Picks::new();
    for (id, teams) in raw.iter().filter(|(id, _)| is_id(id)) {
        let mut cleaned = clean_teams(teams)?;
        cleaned.retain(|t| !t.is_empty());
        // Names that were all empty must not become every game.
        if teams.is_empty() || !cleaned.is_empty() {
            picks.insert(id.clone(), cleaned);
        }
    }
    match picks.len() <= MAX_LEAGUES {
        true => Ok(picks),
        false => Err(BAD_PICKS.into()),
    }
}

/// One of Phil's own entries, as sent by the page.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Entry {
    title: String,
    category: String,
    day: String,
    time: String,
    zone: String,
    repeat: String,
    until: String,
    /// Only Phil sees it.
    hidden: bool,
}

/// Hidden entries that are gone.
const NO_LONGER_HIDDEN: &str =
    "DELETE FROM calendar_hidden WHERE entry_id NOT IN (SELECT id FROM calendar_entries)";

impl Entry {
    fn cleaned(mut self) -> Result<Self, String> {
        self.title = clean(&self.title, MAX_TITLE);
        self.category = clean(&self.category, MAX_CATEGORY);
        if self.title.is_empty() {
            return Err(BAD_TITLE.into());
        }
        if !is_day(&self.day) || !is_time(&self.time) {
            return Err(BAD_START.into());
        }
        if !is_zone(&self.zone) {
            return Err(BAD_ZONE.into());
        }
        if !["", "daily", "weekly"].contains(&self.repeat.as_str()) {
            return Err(BAD_REPEAT.into());
        }
        if self.repeat.is_empty() {
            self.until.clear();
        }
        if !self.until.is_empty() && (!is_day(&self.until) || self.until < self.day) {
            return Err(BAD_UNTIL.into());
        }
        Ok(self)
    }
}

/// Phil's change to a found game; empty and 0: as found.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Edit {
    hidden: bool,
    title: String,
    start: u64,
}

/// 2000-01-01 to 2099-12-31, like the days.
const STARTS: std::ops::Range<u64> = 946_684_800..4_102_444_800;

// ---------- Reading ----------

/// Games from here on (Unix seconds) to there can be in this week or the
/// next, in any time zone.
pub fn window(now: u64) -> (u64, u64) {
    (now.saturating_sub(9 * DAY), now + 16 * DAY)
}

pub fn day_before(now: u64, days: u64) -> String {
    let d = Date::from_days((now / DAY) as i64 - days as i64);
    format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)
}

/// Phil's own entries, without hidden ones.
const ENTRIES: &str = "SELECT id, title, note AS category, day, time, zone, repeat, until \
     FROM calendar_entries WHERE id NOT IN (SELECT entry_id FROM calendar_hidden) \
     ORDER BY day, time, id";
/// For Phil: all of them.
const ALL_ENTRIES: &str = "SELECT id, title, note AS category, day, time, zone, repeat, until, \
       id IN (SELECT entry_id FROM calendar_hidden) AS hidden \
     FROM calendar_entries ORDER BY day, time, id";
/// 1: shown because of "All teams", not for a picked team. Such games at the
/// same time become one entry, the conference (web/src/calendar-days.ts).
const CONFERENCE: &str = "(SELECT (l.teams = '[]' OR EXISTS (SELECT 1 FROM json_each(l.teams) WHERE value = '')) \
       AND NOT EXISTS (SELECT 1 FROM json_each(l.teams) t WHERE t.value <> '' \
         AND (instr(lower(g.home), lower(t.value)) > 0 OR instr(lower(g.away), lower(t.value)) > 0)) \
       FROM calendar_games g JOIN calendar_leagues l ON l.id = g.league_id \
       WHERE g.id = calendar_shown.id) AS conference";
/// A league's teams: those TheSportsDB named, and whoever plays in its games.
const KNOWN_TEAMS: &str = "(SELECT json_group_array(team) FROM ( \
       SELECT home AS team FROM calendar_games g WHERE g.league_id = l.id AND home <> '' \
       UNION SELECT away FROM calendar_games g WHERE g.league_id = l.id AND away <> '' \
       UNION SELECT value FROM calendar_teams t, json_each(t.teams) WHERE t.league_id = l.id ORDER BY 1 \
     )) AS known_teams";
const FREE_DAYS: &str = "SELECT day FROM calendar_free_days WHERE day >= ?1 ORDER BY day";

pub fn days(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|r| text(r, "day")).collect()
}

/// What friends see.
pub async fn for_friends(db: &Db) -> Result<Value, DbError> {
    if let Some((at, copy)) = &*db.calendar_copy().lock().unwrap()
        && at.elapsed() < COPY_FRESH
    {
        return Ok(copy.clone());
    }
    let now = unix_now();
    let (from, to) = window(now);
    let result = db
        .query(vec![
            sql!(ENTRIES),
            sql!(
                format!(
                    "SELECT id, league, title, start, day, status, \
                 {CONFERENCE} \
                 FROM calendar_shown \
                 WHERE hidden = 0 AND start >= CAST(?1 AS INTEGER) AND start < CAST(?2 AS INTEGER) \
                 ORDER BY start, title"
                ),
                from,
                to
            ),
            sql!(FREE_DAYS, day_before(now, 9)),
        ])
        .await;
    match result {
        Ok(rows) => {
            let calendar =
                json!({ "entries": rows[0], "games": rows[1], "free_days": days(&rows[2]) });
            // The Worker keeps its copy in Cloudflare's cache.
            if db.is_hosted() && cfg!(not(target_arch = "wasm32")) {
                *db.calendar_copy().lock().unwrap() = Some((Instant::now(), calendar.clone()));
            }
            Ok(calendar)
        }
        // D1 doesn't answer: rather an old calendar than none.
        Err(e) => match &*db.calendar_copy().lock().unwrap() {
            Some((_, copy)) => Ok(copy.clone()),
            None => Err(e),
        },
    }
}

/// Leagues with their columns that are JSON lists read.
fn leagues(rows: &[Row], lists: &[&str]) -> Vec<Value> {
    rows.iter()
        .map(|r| {
            let mut league = r.clone();
            for &column in lists {
                let list = serde_json::from_str(&text(r, column)).unwrap_or_else(|_| json!([]));
                league.insert(column.into(), list);
            }
            Value::Object(league)
        })
        .collect()
}

/// A friend's own calendar: whether it has Phil's streams, the games picked,
/// and what there is to pick from. The page puts it together with
/// [`for_friends`].
pub async fn mine(db: &Db, name_key: &str) -> Result<Value, DbError> {
    let (from, to) = window(unix_now());
    let rows = db
        .query(vec![
            sql!(
                "SELECT streams, games FROM calendar_choices WHERE name_key = ?1",
                name_key
            ),
            sql!(format!(
                "SELECT id, name, {KNOWN_TEAMS} FROM calendar_leagues l ORDER BY added, id"
            )),
            sql!(
                "SELECT a.id, a.league, a.title, a.start, a.day, a.status, \
                   json_array_length(p.value) = 0 AS conference \
                 FROM calendar_choices c, json_each(c.games) p, calendar_all a \
                 WHERE c.name_key = ?1 AND a.league_id = p.key \
                   AND (json_array_length(p.value) = 0 \
                     OR EXISTS (SELECT 1 FROM json_each(p.value) t WHERE t.value IN (a.home, a.away))) \
                   AND a.start >= CAST(?2 AS INTEGER) AND a.start < CAST(?3 AS INTEGER) \
                 ORDER BY a.start, a.title",
                name_key,
                from,
                to
            ),
        ])
        .await?;
    let saved = rows[0].first();
    let picks: Value = saved
        .and_then(|r| serde_json::from_str(&text(r, "games")).ok())
        .unwrap_or_else(|| json!({}));
    Ok(json!({
        "streams": saved.is_none_or(|r| int(r, "streams") != 0),
        "picks": picks,
        "leagues": leagues(&rows[1], &["known_teams"]),
        "games": rows[2],
    }))
}

/// What a friend wants in the own calendar.
#[derive(Debug, Clone, Deserialize)]
pub struct Mine {
    streams: bool,
    picks: Picks,
}

pub async fn set_mine(db: &Db, name_key: &str, mine: &Mine) -> Result<(), String> {
    let stmts = vec![
        sql!("DELETE FROM calendar_choices WHERE name_key NOT IN (SELECT name_key FROM accounts)"),
        sql!(
            "INSERT INTO calendar_choices (name_key, streams, games) VALUES (?1, CAST(?2 AS INTEGER), ?3) \
             ON CONFLICT (name_key) DO UPDATE SET streams = excluded.streams, games = excluded.games",
            name_key,
            u8::from(mine.streams),
            json!(clean_picks(&mine.picks)?)
        ),
    ];
    db.query(stmts).await.map(|_| ()).map_err(|e| e.to_string())
}

/// For the reminders ([`crate::push`]) and calendar apps ([`crate::ics`]): Phil's own entries, the games that
/// start after `from` and until `to` (Unix seconds), streamed or not, and the
/// stream-free days ([`days`]).
pub fn starting(from: u64, to: u64) -> Vec<Stmt> {
    vec![
        sql!(ENTRIES),
        sql!(
            "SELECT league_id, league, title, home, away, start, streamed, conference FROM calendar_all \
                     WHERE id IN (SELECT id FROM calendar_games \
                         WHERE start > CAST(?1 AS INTEGER) AND start <= CAST(?2 AS INTEGER) \
                       UNION SELECT game_id FROM calendar_edits \
                         WHERE start > CAST(?1 AS INTEGER) AND start <= CAST(?2 AS INTEGER)) \
                       AND start > CAST(?1 AS INTEGER) AND start <= CAST(?2 AS INTEGER) \
                       AND status = '' AND day = ''",
            from,
            to
        ),
        sql!(FREE_DAYS, day_before(from, 2)),
    ]
}

/// The database changed: read it again next time.
pub fn changed(db: &Db) {
    *db.calendar_copy().lock().unwrap() = None;
}

/// Everything, for the control panel.
pub async fn for_phil(db: &Db) -> Result<Value, DbError> {
    let now = unix_now();
    let (from, to) = window(now);
    let rows = db
        .query(vec![
            sql!(ALL_ENTRIES),
            sql!(
                format!("SELECT id, league_id, league, title, start, day, status, hidden, found_title, found_start, found_day, \
                 {CONFERENCE} \
                 FROM calendar_shown \
                 WHERE start >= CAST(?1 AS INTEGER) AND start < CAST(?2 AS INTEGER) ORDER BY start, title"),
                from,
                to
            ),
            sql!(FREE_DAYS, day_before(now, 9)),
            sql!(format!(
                "SELECT id, name, sport, teams, synced, error, {KNOWN_TEAMS}, \
                 COALESCE((SELECT at FROM calendar_teams t WHERE t.league_id = l.id), 0) AS teams_at \
                 FROM calendar_leagues l ORDER BY added, id"
            )),
            sql!("SELECT 1 AS n FROM site WHERE key = ?1", KEY_SETTING),
        ])
        .await?;
    Ok(json!({
        "categories": categories(db).await?,
        "hosted": db.is_hosted(),
        "own_key": !rows[4].is_empty(),
        "entries": rows[0],
        "games": rows[1],
        "free_days": days(&rows[2]),
        "leagues": leagues(&rows[3], &["teams", "known_teams"]),
    }))
}

// ---------- Categories ----------
// What a stream or an own entry is: a league, or a name Phil typed once.

/// Categories on now or soon come first in the list: from this long ago …
const SOON_FROM: u64 = 6 * 3600;
/// … to this far ahead.
const SOON_TO: u64 = 12 * 3600;

const LEAGUE_NAMES: &str = "SELECT name FROM calendar_leagues ORDER BY added, id";
const OWN_CATEGORIES: &str = "SELECT name FROM calendar_categories ORDER BY used DESC, name";

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// All categories: what's planned about now, then the leagues, then Phil's
/// own (`own`: can be removed).
async fn categories(db: &Db) -> Result<Value, DbError> {
    let now = unix_now();
    let (from, to) = (now.saturating_sub(SOON_FROM), now + SOON_TO);
    let rows = db
        .query(vec![
            sql!(LEAGUE_NAMES),
            sql!(OWN_CATEGORIES),
            sql!(ENTRIES),
            sql!(
                "SELECT league, MIN(start) AS start FROM calendar_shown \
                 WHERE hidden = 0 AND status = '' AND day = '' \
                   AND start > CAST(?1 AS INTEGER) AND start <= CAST(?2 AS INTEGER) GROUP BY league",
                from,
                to
            ),
        ])
        .await?;
    let names = |rows: &[Row]| -> Vec<String> { rows.iter().map(|r| text(r, "name")).collect() };
    let (leagues, own) = (names(&rows[0]), names(&rows[1]));
    let mut soon: Vec<(u64, String)> = rows[3]
        .iter()
        .map(|r| (int(r, "start") as u64, text(r, "league")))
        .collect();
    soon.extend(rows[2].iter().filter_map(|r| {
        let entry = serde_json::from_value(Value::Object(r.clone())).ok()?;
        let start = crate::push::reminders::starts(&entry, from, to, &jiff::tz::TimeZone::UTC);
        Some((*start.first()?, entry.category))
    }));
    soon.sort_by_cached_key(|(start, name)| (start.abs_diff(now), name.to_lowercase()));
    let mut list: Vec<String> = Vec::new();
    for name in soon
        .into_iter()
        .map(|(_, name)| name)
        .chain(leagues.clone())
        .chain(own.clone())
    {
        if !name.is_empty() && !list.iter().any(|n| same(n, &name)) {
            list.push(name);
        }
    }
    // One taken off the list still shows while an entry has it.
    let list = list.iter().map(|name| {
        let is_in = |names: &[String]| names.iter().any(|n| same(n, name));
        json!({ "name": name, "own": is_in(&own) && !is_in(&leagues) })
    });
    Ok(list.collect())
}

/// The category as it is spelled already, else a new one; "" stays "".
pub async fn category(db: &Db, name: &str) -> Result<String, String> {
    let name = clean(name, MAX_CATEGORY);
    if name.is_empty() {
        return Ok(name);
    }
    let known = db
        .query(vec![sql!(LEAGUE_NAMES), sql!(OWN_CATEGORIES)])
        .await
        .map_err(|e| e.to_string())?;
    let find = |rows: &[Row]| {
        rows.iter()
            .map(|r| text(r, "name"))
            .find(|n| same(n, &name))
    };
    if let Some(league) = find(&known[0]) {
        return Ok(league);
    }
    let name = find(&known[1]).unwrap_or(name);
    let stmts = vec![
        sql!(
            "INSERT INTO calendar_categories (name, used) VALUES (?1, CAST(?2 AS INTEGER)) \
             ON CONFLICT (name) DO UPDATE SET used = excluded.used",
            name,
            unix_now()
        ),
        sql!(
            "DELETE FROM calendar_categories WHERE name NOT IN \
             (SELECT name FROM calendar_categories ORDER BY used DESC, name LIMIT CAST(?1 AS INTEGER))",
            MAX_CATEGORIES
        ),
    ];
    db.query(stmts).await.map_err(|e| e.to_string())?;
    Ok(name)
}

/// Takes one of Phil's own off the list; what has it keeps it.
pub async fn forget_category(db: &Db, name: &str) -> Result<(), String> {
    let stmt = sql!("DELETE FROM calendar_categories WHERE name = ?1", name);
    write(db, vec![stmt], None).await
}

// ---------- Changing ----------

/// Runs `stmts` now (no queue: the page shows what the database has); the
/// first one must return a row, else `missing` is the answer.
async fn write(db: &Db, mut stmts: Vec<Stmt>, missing: Option<&str>) -> Result<(), String> {
    stmts.extend(db.change_note());
    let rows = db.query(stmts).await.map_err(|e| e.to_string())?;
    changed(db);
    match missing {
        Some(message) if rows.first().is_none_or(Vec::is_empty) => Err(message.into()),
        _ => Ok(()),
    }
}

pub async fn add_entry(db: &Db, entry: Entry) -> Result<(), String> {
    let mut e = entry.cleaned()?;
    e.category = category(db, &e.category).await?;
    let old = day_before(unix_now(), KEPT_DAYS);
    let id = &crate::auth::random_token()[..16];
    let mut stmts = vec![
        sql!(
            "DELETE FROM calendar_entries WHERE (repeat = '' AND day < ?1) OR (until <> '' AND until < ?1)",
            old
        ),
        sql!(NO_LONGER_HIDDEN),
        sql!(
            "INSERT INTO calendar_entries (id, title, note, day, time, zone, repeat, until) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 \
             WHERE (SELECT COUNT(*) FROM calendar_entries) < CAST(?9 AS INTEGER) RETURNING id",
            id,
            e.title,
            e.category,
            e.day,
            e.time,
            e.zone,
            e.repeat,
            e.until,
            MAX_ENTRIES
        ),
        hide(id, e.hidden),
    ];
    stmts.extend(db.change_note());
    let rows = db.query(stmts).await.map_err(|e| e.to_string())?;
    changed(db);
    if rows[2].is_empty() {
        return Err(ENTRIES_FULL.into());
    }
    Ok(())
}

fn hide(id: &str, hidden: bool) -> Stmt {
    match hidden {
        true => sql!(
            "INSERT INTO calendar_hidden (entry_id) SELECT id FROM calendar_entries WHERE id = ?1 \
             ON CONFLICT DO NOTHING",
            id
        ),
        false => sql!("DELETE FROM calendar_hidden WHERE entry_id = ?1", id),
    }
}

pub async fn change_entry(db: &Db, id: &str, entry: Entry) -> Result<(), String> {
    let mut e = entry.cleaned()?;
    e.category = category(db, &e.category).await?;
    let stmt = sql!(
        "UPDATE calendar_entries SET title = ?2, note = ?3, day = ?4, time = ?5, zone = ?6, \
         repeat = ?7, until = ?8 WHERE id = ?1 RETURNING id",
        id,
        e.title,
        e.category,
        e.day,
        e.time,
        e.zone,
        e.repeat,
        e.until
    );
    write(db, vec![stmt, hide(id, e.hidden)], Some(NO_ENTRY)).await
}

pub async fn delete_entry(db: &Db, id: &str) -> Result<(), String> {
    let stmt = sql!(
        "DELETE FROM calendar_entries WHERE id = ?1 RETURNING id",
        id
    );
    write(db, vec![stmt, sql!(NO_LONGER_HIDDEN)], Some(NO_ENTRY)).await
}

pub async fn set_free_days(db: &Db, days: &[String], free: bool) -> Result<(), String> {
    if days.is_empty() || days.len() > MAX_DAYS_AT_ONCE || !days.iter().all(|d| is_day(d)) {
        return Err(BAD_DAYS.into());
    }
    let list = json!(days);
    let stmts = if free {
        vec![
            sql!(
                "DELETE FROM calendar_free_days WHERE day < ?1",
                day_before(unix_now(), KEPT_DAYS)
            ),
            sql!(
                "INSERT INTO calendar_free_days (day) SELECT value FROM json_each(?1) \
                 WHERE (SELECT COUNT(*) FROM calendar_free_days) < CAST(?2 AS INTEGER) \
                 ON CONFLICT (day) DO NOTHING",
                list,
                MAX_FREE_DAYS
            ),
        ]
    } else {
        vec![sql!(
            "DELETE FROM calendar_free_days WHERE day IN (SELECT value FROM json_each(?1))",
            list
        )]
    };
    write(db, stmts, None).await
}

pub async fn edit_game(db: &Db, id: &str, edit: Edit) -> Result<(), String> {
    if edit.start != 0 && !STARTS.contains(&edit.start) {
        return Err(BAD_TIME.into());
    }
    let title = clean(&edit.title, MAX_TITLE);
    if !edit.hidden && title.is_empty() && edit.start == 0 {
        return undo_edit(db, id).await;
    }
    let stmt = sql!(
        "INSERT INTO calendar_edits (game_id, hidden, title, start, at) \
         SELECT id, CAST(?2 AS INTEGER), ?3, CAST(?4 AS INTEGER), CAST(?5 AS INTEGER) \
         FROM calendar_games WHERE id = ?1 \
         ON CONFLICT (game_id) DO UPDATE SET hidden = excluded.hidden, title = excluded.title, \
         start = excluded.start, at = excluded.at RETURNING game_id",
        id,
        u8::from(edit.hidden),
        title,
        edit.start,
        unix_now()
    );
    write(db, vec![stmt], Some(NO_GAME)).await
}

pub async fn undo_edit(db: &Db, id: &str) -> Result<(), String> {
    let stmt = sql!("DELETE FROM calendar_edits WHERE game_id = ?1", id);
    write(db, vec![stmt], None).await
}

pub async fn set_teams(db: &Db, id: &str, teams: &[String]) -> Result<(), String> {
    let stmt = sql!(
        "UPDATE calendar_leagues SET teams = ?2 WHERE id = ?1 RETURNING id",
        id,
        json!(clean_teams(teams)?)
    );
    write(db, vec![stmt], Some(NO_LEAGUE)).await
}

pub async fn delete_league(db: &Db, id: &str) -> Result<(), String> {
    let stmts = vec![
        sql!(
            "DELETE FROM calendar_leagues WHERE id = ?1 RETURNING id",
            id
        ),
        sql!("DELETE FROM calendar_games WHERE league_id = ?1", id),
        sql!("DELETE FROM calendar_teams WHERE league_id = ?1", id),
    ];
    write(db, stmts, Some(NO_LEAGUE)).await
}

/// Phil's own TheSportsDB key (empty: the public one again). Written at once,
/// never queued: the queue is a file.
pub async fn set_key(db: &Db, key: &str) -> Result<(), String> {
    if !db.is_hosted() {
        return Err(NEEDS_HOSTING.into());
    }
    let key = key.trim();
    if key.is_empty() {
        let stmt = sql!("DELETE FROM site WHERE key = ?1", KEY_SETTING);
        return write(db, vec![stmt], None).await;
    }
    let ok = key.len() <= 64
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !ok {
        return Err("That doesn't look like an API key.".into());
    }
    write(db, vec![crate::db::set_site(KEY_SETTING, key)], None).await
}

/// Adds a league, or changes it.
pub async fn save_league(
    db: &Db,
    id: &str,
    name: &str,
    sport: &str,
    teams: &[String],
) -> Result<(), String> {
    write(
        db,
        vec![sql!(
            "INSERT INTO calendar_leagues (id, name, sport, teams, added) \
             SELECT ?1, ?2, ?3, ?4, CAST(?5 AS INTEGER) \
             WHERE (SELECT COUNT(*) FROM calendar_leagues WHERE id <> ?1) < CAST(?6 AS INTEGER) \
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, sport = excluded.sport, \
             teams = excluded.teams RETURNING id",
            id,
            name,
            sport,
            json!(teams),
            unix_now(),
            MAX_LEAGUES
        )],
        Some(LEAGUES_FULL),
    )
    .await
}

// ---------- Through the Worker ----------

#[cfg(not(target_arch = "wasm32"))]
pub use through_worker::*;

#[cfg(not(target_arch = "wasm32"))]
mod through_worker {
    use super::*;

    /// What a request to the Worker came back with: its status and JSON.
    pub type Answer = (u16, Value);

    fn problem(status: u16, message: impl Into<String>) -> Answer {
        (status, json!({ "error": message.into() }))
    }

    /// How long a ticket counts (the clocks may differ a little).
    const TICKET_SECS: u64 = 300;

    /// Asks the site's Worker to do `body` at TheSportsDB. The Worker knows it's
    /// the PC by a one-time ticket: its hash is put into D1, which only the PC
    /// and the Worker can write to.
    async fn ask_worker(db: &Db, site: &str, body: Value) -> Answer {
        if !db.is_hosted() {
            return problem(400, NEEDS_HOSTING);
        }
        let ticket = crate::auth::random_token();
        let stored = db
        .query(vec![
            sql!(
                "DELETE FROM calendar_tickets WHERE expires < CAST(?1 AS INTEGER)",
                unix_now()
            ),
            sql!(
                "INSERT INTO calendar_tickets (token_hash, expires) VALUES (?1, CAST(?2 AS INTEGER))",
                crate::auth::token_hash(&ticket),
                unix_now() + TICKET_SECS
            ),
        ])
        .await;
        if let Err(e) = stored {
            return problem(503, e.to_string());
        }
        let response = crate::net::http_client()
            .post(format!("{site}/api/calendar/run"))
            .header("x-only-phil-ticket", ticket)
            .timeout(Duration::from_secs(180))
            .json(&body)
            .send()
            .await;
        changed(db);
        let response = match response {
            Ok(r) => r,
            Err(e) => {
                return problem(502, format!("Can't reach the site: {}", e.without_url()));
            }
        };
        let status = response.status().as_u16();
        match response.json::<Value>().await {
            Ok(answer) if answer.is_object() => (status, answer),
            // An older Worker passes this on to the PC, which doesn't know it.
            _ if matches!(status, 404 | 405) => problem(
                502,
                "The site's Worker is from an older only-phil. Click \"Update the site Worker\" under Hosting.",
            ),
            _ => problem(
                502,
                format!("The site's Worker didn't answer properly (HTTP {status}). Try again."),
            ),
        }
    }

    /// A league's name and next game.
    pub async fn look_up(db: &Db, site: &str, link: &str) -> Answer {
        match league_id(link) {
            Ok(id) => ask_worker(db, site, json!({ "do": "lookup", "league": id })).await,
            Err(e) => problem(400, e),
        }
    }

    /// Gets a league's games again.
    pub async fn sync(db: &Db, site: &str, id: &str) -> Answer {
        if !is_id(id) {
            return problem(400, NO_LEAGUE);
        }
        ask_worker(db, site, json!({ "do": "sync", "league": id })).await
    }

    /// Names all teams of a league; the Worker saves them.
    pub async fn league_teams(db: &Db, site: &str, id: &str) -> Answer {
        if !is_id(id) {
            return problem(400, NO_LEAGUE);
        }
        ask_worker(db, site, json!({ "do": "teams", "league": id })).await
    }

    pub async fn add_league(db: &Db, site: &str, link: &str, teams: &[String]) -> Answer {
        let teams = match clean_teams(teams) {
            Ok(teams) => teams,
            Err(e) => return problem(400, e),
        };
        let id = match league_id(link) {
            Ok(id) => id,
            Err(e) => return problem(400, e),
        };
        let (status, found) = ask_worker(db, site, json!({ "do": "name", "league": id })).await;
        if status != 200 {
            return (status, found);
        }
        let field = |name: &str| clean(found[name].as_str().unwrap_or_default(), MAX_TITLE);
        let added = save_league(db, &field("id"), &field("name"), &field("sport"), &teams).await;
        match added {
            Ok(()) => (200, json!({ "id": field("id") })),
            Err(e) => problem(400, e),
        }
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use crate::db::d1::{D1Config, fake};
    use crate::db::{schema, store};
    use std::sync::Arc;

    async fn db() -> Arc<Db> {
        let db = Db::memory();
        schema::migrate(&db).await.unwrap();
        db
    }

    fn vectors() -> Value {
        let all: Value =
            serde_json::from_str(include_str!("../cloudflare/hosted/test-vectors.json")).unwrap();
        all["calendar"].clone()
    }

    fn entry(json: Value) -> Entry {
        serde_json::from_value(json).unwrap()
    }

    async fn league(db: &Db, id: &str, teams: &[&str]) {
        let stmt = sql!(
            "INSERT INTO calendar_leagues (id, name, teams) VALUES (?1, 'League ' || ?1, ?2)",
            id,
            json!(teams)
        );
        db.query(vec![stmt]).await.unwrap();
    }

    async fn game(db: &Db, id: &str, league: &str, home: &str, away: &str, start: u64) {
        let stmt = sql!(
            "INSERT INTO calendar_games (id, league_id, title, home, away, start) \
             VALUES (?1, ?2, ?3 || ' vs ' || ?4, ?3, ?4, CAST(?5 AS INTEGER))",
            id,
            league,
            home,
            away,
            start
        );
        db.query(vec![stmt]).await.unwrap();
    }

    fn ids(calendar: &Value) -> Vec<String> {
        let games = calendar["games"].as_array().unwrap();
        games
            .iter()
            .map(|g| g["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The rules the Worker has too.
    #[tokio::test]
    async fn rules_match_the_workers() {
        let v = vectors();
        for case in v["league_links"].as_array().unwrap() {
            let got = league_id(case["in"].as_str().unwrap());
            match case["ok"].as_str() {
                Some(ok) => assert_eq!(got.as_deref(), Ok(ok), "{case}"),
                None => assert_eq!(got.unwrap_err(), v["bad_league"], "{case}"),
            }
        }
        for case in v["entries"].as_array().unwrap() {
            match (entry(case["in"].clone()).cleaned(), &case["ok"]) {
                (Err(e), Value::Null) => assert_eq!(e, case["error"], "{case}"),
                (Ok(e), ok) => {
                    let got = json!({
                        "title": e.title, "category": e.category, "day": e.day, "time": e.time,
                        "zone": e.zone, "repeat": e.repeat, "until": e.until,
                    });
                    assert_eq!(&got, ok, "{case}");
                }
                (Err(e), _) => panic!("{case}: {e}"),
            }
        }
        for case in v["teams"].as_array().unwrap() {
            let teams: Vec<String> = serde_json::from_value(case["in"].clone()).unwrap();
            assert_eq!(json!(clean_teams(&teams).unwrap()), case["ok"]);
        }
        for case in v["picks"].as_array().unwrap() {
            let picks: Picks = serde_json::from_value(case["in"].clone()).unwrap();
            assert_eq!(json!(clean_picks(&picks).unwrap()), case["ok"], "{case}");
        }
        let m = &v["matching"];
        for case in m["cases"].as_array().unwrap() {
            let db = db().await;
            let teams: Vec<String> = serde_json::from_value(case["teams"].clone()).unwrap();
            let teams: Vec<&str> = teams.iter().map(String::as_str).collect();
            league(&db, "1", &teams).await;
            for (i, g) in m["games"].as_array().unwrap().iter().enumerate() {
                let (home, away) = (g[0].as_str().unwrap(), g[1].as_str().unwrap());
                let start = unix_now() + i as u64;
                game(&db, &i.to_string(), "1", home, away, start).await;
            }
            let got: Vec<u64> = ids(&for_friends(&db).await.unwrap())
                .iter()
                .map(|id| id.parse().unwrap())
                .collect();
            assert_eq!(json!(got), case["ok"], "{case}");
            let friends = for_friends(&db).await.unwrap();
            let conference = friends["games"].as_array().unwrap().iter();
            let conference: Vec<u64> = conference
                .filter(|g| g["conference"] == 1)
                .map(|g| g["id"].as_str().unwrap().parse().unwrap())
                .collect();
            assert_eq!(json!(conference), case["conference"], "{case}");
        }
    }

    async fn listed(db: &Db) -> Vec<(String, bool)> {
        let list = for_phil(db).await.unwrap()["categories"].clone();
        let list = list.as_array().unwrap().iter();
        list.map(|c| (c["name"].as_str().unwrap().into(), c["own"] == true))
            .collect()
    }

    #[tokio::test]
    async fn categories_are_leagues_and_own_names() {
        let db = db().await;
        league(&db, "1", &[]).await;
        let name = text(&db.rows(sql!(LEAGUE_NAMES)).await.unwrap()[0], "name");
        let league = (name.clone(), false);
        assert_eq!(listed(&db).await, std::slice::from_ref(&league));

        // The spelling from before wins, a league's first.
        assert_eq!(category(&db, "").await.unwrap(), "");
        assert_eq!(category(&db, &name.to_uppercase()).await.unwrap(), name);
        assert_eq!(
            category(&db, " Movie  night ").await.unwrap(),
            "Movie night"
        );
        assert_eq!(category(&db, "MOVIE NIGHT").await.unwrap(), "Movie night");
        let movie = ("Movie night".to_owned(), true);
        assert_eq!(listed(&db).await, [league.clone(), movie.clone()]);

        // An entry's new category is on the list, first while it is on.
        let now = unix_now();
        let time = format!("{:02}:{:02}", now / 3600 % 24, now / 60 % 60);
        let quiz = json!({
            "title": "Q", "category": "Quiz", "day": day_before(now, 1), "time": time,
            "zone": "UTC", "repeat": "daily",
        });
        add_entry(&db, entry(quiz)).await.unwrap();
        let quiz = |own| ("Quiz".to_owned(), own);
        let all = [quiz(true), league.clone(), movie];
        assert_eq!(listed(&db).await, all);

        // Off the list; the entry keeps it, and shows it while it is on.
        forget_category(&db, "Movie night").await.unwrap();
        forget_category(&db, "Quiz").await.unwrap();
        assert_eq!(listed(&db).await, [quiz(false), league]);
        assert_eq!(
            for_friends(&db).await.unwrap()["entries"][0]["category"],
            "Quiz"
        );
        for i in 0..MAX_CATEGORIES + 5 {
            category(&db, &format!("c{i}")).await.unwrap();
        }
        let own = db.rows(sql!(OWN_CATEGORIES)).await.unwrap();
        assert_eq!(own.len(), MAX_CATEGORIES);
    }

    #[tokio::test]
    async fn entries_and_free_days() {
        let db = db().await;
        let today = day_before(unix_now(), 0);
        let new = |title: &str, day: &str| {
            entry(json!({ "title": title, "day": day, "time": "20:00", "zone": "UTC" }))
        };
        add_entry(&db, new("Long ago", "2020-01-01")).await.unwrap();
        add_entry(&db, new("Movie", &today)).await.unwrap();
        let entries = for_phil(&db).await.unwrap()["entries"].clone();
        assert_eq!(entries.as_array().unwrap().len(), 1, "old ones go");
        let id = entries[0]["id"].as_str().unwrap();
        change_entry(&db, id, new("Quiz", &today)).await.unwrap();
        assert_eq!(
            for_friends(&db).await.unwrap()["entries"][0]["title"],
            "Quiz"
        );
        assert_eq!(
            change_entry(&db, "nope", new("x", &today))
                .await
                .unwrap_err(),
            NO_ENTRY
        );

        // Hidden: only Phil still has it.
        for hidden in [true, true, false, true] {
            let hide = Entry {
                hidden,
                ..new("Quiz", &today)
            };
            change_entry(&db, id, hide).await.unwrap();
            let phils = for_phil(&db).await.unwrap()["entries"].clone();
            assert_eq!(phils[0]["hidden"], u8::from(hidden));
            let friends = for_friends(&db).await.unwrap()["entries"].clone();
            assert_eq!(friends.as_array().unwrap().is_empty(), hidden);
            let soon = db.query(starting(0, 1)).await.unwrap();
            assert_eq!(soon[0].is_empty(), hidden, "no reminder either");
        }
        delete_entry(&db, id).await.unwrap();
        let left = db
            .rows(sql!("SELECT * FROM calendar_hidden"))
            .await
            .unwrap();
        assert!(left.is_empty());
        let secret = Entry {
            hidden: true,
            ..new("Secret", &today)
        };
        add_entry(&db, secret).await.unwrap();
        let friends = for_friends(&db).await.unwrap()["entries"].clone();
        assert_eq!(friends, json!([]), "hidden from the start");
        assert_eq!(delete_entry(&db, id).await.unwrap_err(), NO_ENTRY);

        let days = [today.clone(), "2099-12-31".to_owned()];
        set_free_days(&db, &days, true).await.unwrap();
        set_free_days(&db, &days[..1], true).await.unwrap();
        assert_eq!(for_friends(&db).await.unwrap()["free_days"], json!(days));
        set_free_days(&db, &days[1..], false).await.unwrap();
        assert_eq!(for_friends(&db).await.unwrap()["free_days"], json!([today]));
        for bad in [vec![], vec!["2027-02-30".to_owned()]] {
            assert_eq!(set_free_days(&db, &bad, true).await.unwrap_err(), BAD_DAYS);
        }
    }

    #[tokio::test]
    async fn the_calendar_has_limits() {
        let db = db().await;
        let fill = sql!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200) \
             INSERT INTO calendar_entries (id, title, day, time, zone) SELECT 'e' || i, 'x', '2098-01-01', '10:00', 'UTC' FROM n"
        );
        db.query(vec![fill]).await.unwrap();
        let one =
            entry(json!({ "title": "x", "day": "2098-01-01", "time": "20:00", "zone": "UTC" }));
        assert_eq!(add_entry(&db, one).await.unwrap_err(), ENTRIES_FULL);
        assert!(clean_teams(&vec!["x".to_owned(); 41]).is_ok(), "doubles");
        let many: Vec<String> = (0..41).map(|i| format!("Team {i}")).collect();
        assert!(clean_teams(&many).is_err());
    }

    #[tokio::test]
    async fn game_edits_stay_apart_and_can_be_undone() {
        let db = db().await;
        let start = unix_now() + 3600;
        league(&db, "1", &[]).await;
        game(&db, "10", "1", "Red", "Blue", start).await;
        let edit = |json: Value| serde_json::from_value::<Edit>(json).unwrap();
        edit_game(
            &db,
            "10",
            edit(json!({ "title": "Final", "start": start + 60 })),
        )
        .await
        .unwrap();
        let all = for_phil(&db).await.unwrap();
        assert_eq!(all["games"][0]["title"], "Final");
        assert_eq!(all["games"][0]["start"], start + 60);
        assert_eq!(all["games"][0]["found_title"], "Red vs Blue");
        assert_eq!(all["leagues"][0]["known_teams"], json!(["Blue", "Red"]));
        edit_game(&db, "10", edit(json!({ "hidden": true })))
            .await
            .unwrap();
        assert!(ids(&for_friends(&db).await.unwrap()).is_empty());
        assert_eq!(ids(&for_phil(&db).await.unwrap()), ["10"], "Phil sees it");
        undo_edit(&db, "10").await.unwrap();
        assert_eq!(
            for_friends(&db).await.unwrap()["games"][0]["title"],
            "Red vs Blue"
        );
        assert_eq!(
            edit_game(&db, "11", edit(json!({ "hidden": true })))
                .await
                .unwrap_err(),
            NO_GAME
        );
        assert!(
            edit_game(&db, "10", edit(json!({ "start": 5 })))
                .await
                .is_err()
        );

        delete_league(&db, "1").await.unwrap();
        assert!(ids(&for_phil(&db).await.unwrap()).is_empty());
        assert_eq!(delete_league(&db, "1").await.unwrap_err(), NO_LEAGUE);
    }

    #[tokio::test]
    async fn an_own_calendar() {
        let db = db().await;
        let start = unix_now() + 3600;
        league(&db, "1", &["Red"]).await;
        league(&db, "2", &[]).await;
        game(&db, "10", "1", "Red", "Blue", start).await;
        game(&db, "11", "1", "Green", "Pink", start + 1).await;
        game(&db, "12", "1", "Grey", "Black", start + 2).await;
        game(&db, "20", "2", "X", "Y", start + 3).await;
        db.rows(sql!(
            "INSERT INTO calendar_teams (league_id, teams) VALUES ('1', '[\"Blue\",\"White\"]')"
        ))
        .await
        .unwrap();
        db.rows(sql!(
            "INSERT INTO accounts (name_key, username, hash) VALUES ('max', 'Max', 'x')"
        ))
        .await
        .unwrap();
        let before = mine(&db, "max").await.unwrap();
        assert_eq!(before["streams"], true);
        assert_eq!(
            (&before["picks"], &before["games"]),
            (&json!({}), &json!([]))
        );
        assert_eq!(
            before["leagues"][0]["known_teams"],
            json!(["Black", "Blue", "Green", "Grey", "Pink", "Red", "White"])
        );
        let set = |streams: bool, picks: Value| Mine {
            streams,
            picks: serde_json::from_value(picks).unwrap(),
        };
        let picks = json!({ "1": ["Blue", "Pink"], "2": [] });
        set_mine(&db, "max", &set(false, picks.clone()))
            .await
            .unwrap();
        // Phil's hidden game is still played.
        edit_game(
            &db,
            "10",
            serde_json::from_value(json!({ "hidden": true })).unwrap(),
        )
        .await
        .unwrap();
        let after = mine(&db, "max").await.unwrap();
        assert_eq!(ids(&after), ["10", "11", "20"]);
        assert_eq!(
            (&after["streams"], &after["picks"]),
            (&json!(false), &picks)
        );
        let conference = |i: usize| after["games"][i]["conference"].clone();
        assert_eq!((conference(0), conference(2)), (json!(0), json!(1)));
        assert_eq!(ids(&for_friends(&db).await.unwrap()), ["20"], "only theirs");
        assert_eq!(mine(&db, "anna").await.unwrap()["picks"], json!({}));
        let many: serde_json::Map<_, _> = (0..13).map(|i| (i.to_string(), json!([]))).collect();
        assert!(set_mine(&db, "max", &set(true, many.into())).await.is_err());
        delete_league(&db, "1").await.unwrap();
        assert_eq!(ids(&mine(&db, "max").await.unwrap()), ["20"]);
    }

    /// Leagues go through the Worker, with a one-time ticket.
    #[tokio::test]
    async fn leagues_through_the_worker() {
        use axum::Json;
        use axum::http::HeaderMap;
        let local = db().await;
        let (status, body) = look_up(&local, "http://unused", "1").await;
        assert_eq!((status, &body["error"]), (400, &json!(NEEDS_HOSTING)));

        let (base, d1) = fake::start().await;
        let dir = std::env::temp_dir().join(format!(
            "only-phil-calendar-{}",
            crate::auth::random_token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let config = D1Config {
            account_id: "acc".into(),
            database_id: "db".into(),
            api_token: "t".into(),
            api_base: base,
        };
        let db = Db::open_d1(config, dir.join("pending.json"));
        schema::migrate(&db).await.unwrap();

        // A Worker that checks the ticket as the real one does.
        let conn = d1.conn.clone();
        let app = axum::Router::new().route(
            "/api/calendar/run",
            axum::routing::post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                let ticket = headers["x-only-phil-ticket"].to_str().unwrap();
                let used = conn
                    .lock()
                    .unwrap()
                    .execute(
                        "DELETE FROM calendar_tickets WHERE token_hash = ?1 AND expires > 0",
                        [crate::auth::token_hash(ticket)],
                    )
                    .unwrap();
                assert_eq!(used, 1, "the hash is in D1");
                match body["do"].as_str().unwrap() {
                    "name" => Json(json!({ "id": body["league"], "name": "Some League", "sport": "Chess", "games": [] })).into_response(),
                    _ => (
                        axum::http::StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({ "error": "busy", "retry_after": 70 })),
                    )
                        .into_response(),
                }
            }),
        );
        use axum::response::IntoResponse as _;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let added = add_league(&db, &site, "thesportsdb.com/league/77-x", &["Red".into()]).await;
        assert_eq!(added, (200, json!({ "id": "77" })));
        let all = for_phil(&db).await.unwrap();
        assert_eq!(all["leagues"][0]["name"], "Some League");
        assert_eq!(all["leagues"][0]["teams"], json!(["Red"]));
        let busy = sync(&db, &site, "77").await;
        assert_eq!(busy, (429, json!({ "error": "busy", "retry_after": 70 })));
        for i in 1..MAX_LEAGUES {
            league(&db, &i.to_string(), &[]).await;
        }
        let (status, body) = add_league(&db, &site, "78", &[]).await;
        assert_eq!((status, &body["error"]), (400, &json!(LEAGUES_FULL)));
        // An old Worker passes the request on to the PC: 404.
        let (status, body) = look_up(&db, &format!("{site}/old"), "77").await;
        assert_eq!(status, 502);
        assert!(body["error"].as_str().unwrap().contains("Hosting"));

        // The API key only ever is in D1.
        set_key(&db, "secret-key").await.unwrap();
        assert!(set_key(&db, "a/../b").await.is_err());
        assert_eq!(for_phil(&db).await.unwrap()["own_key"], true);
        let snapshot = serde_json::to_string(&store::load(&db).await.unwrap()).unwrap();
        assert!(!snapshot.contains("secret-key"));
        store::copy_all(&db, &local).await.unwrap();
        let rows = local
            .query(vec![
                sql!("SELECT COUNT(*) AS n FROM site WHERE value = 'secret-key'"),
                sql!("SELECT COUNT(*) AS n FROM calendar_leagues"),
            ])
            .await
            .unwrap();
        assert_eq!((int(&rows[0][0], "n"), int(&rows[1][0], "n")), (0, 12));
        store::copy_all(&local, &db).await.unwrap();
        assert_eq!(for_phil(&db).await.unwrap()["own_key"], true, "D1 keeps it");
        set_key(&db, "").await.unwrap();
        assert_eq!(for_phil(&db).await.unwrap()["own_key"], false);

        // D1 is gone: friends get the last calendar.
        for_friends(&db).await.unwrap();
        d1.down.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some((at, _)) = &mut *db.calendar_copy().lock().unwrap() {
            *at -= COPY_FRESH;
        }
        assert!(for_friends(&db).await.is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }
}
