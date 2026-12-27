//! Games from TheSportsDB (free v1 API). Only this Worker asks it: at night
//! ([`nightly`]), and when Phil clicks "Update" on the admin page or in the
//! control panel.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use crate::calendar::{
    DAY, KEPT_DAYS, KEY_SETTING, MAX_TEAM, MAX_TITLE, NO_LEAGUE, clean, day_before, is_day, is_id,
    is_time,
};
use crate::date::unix_now;
use crate::db::{Db, DbError, Row, Site, text};
use crate::http::{self, Answer, problem};
use crate::{host, sql};

const SPORTSDB: &str = "https://www.thesportsdb.com/api/v1/json";
const FREE_KEY: &str = "123";
/// Pause between requests.
const PACE: Duration = Duration::from_millis(500);
/// How long answers count for the next try (seconds).
const KEPT_SECS: u32 = 600;
const MAX_RESPONSE: u32 = 1_000_000;
/// After "too many requests", wait this long if the answer doesn't say
/// (seconds).
const BUSY_SECS: u64 = 60;
/// How often a nightly run waits; with two minutes each, it ends before
/// [`RUN_SECS`].
const NIGHT_WAITS: u32 = 5;
/// Cloudflare ends a scheduled run after this long.
const RUN_SECS: u64 = 15 * 60;

const MAX_LEAGUE_TEAMS: usize = 200;
const MAX_ROUNDS: usize = 6;
const MAX_LEAGUE_GAMES: usize = 300;

/// A problem at TheSportsDB, in words that never contain the key.
#[derive(Debug, Default)]
pub struct Problem {
    message: String,
    /// Seconds until the next try makes sense (0: any time).
    retry_after: u64,
    /// How many answers there are already, for the next try, of about how
    /// many (0: unknown).
    answers: usize,
    total: usize,
}

impl Problem {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }

    pub fn answer(&self) -> Answer {
        match self.retry_after {
            0 => problem(502, &self.message),
            retry_after => http::problem_with(
                429,
                &json!({
                    "error": self.message,
                    "retry_after": retry_after,
                    "answers": self.answers,
                    "total": self.total,
                }),
            ),
        }
    }
}

/// Asks TheSportsDB, one request at a time and not too quickly.
///
/// Its answers are kept for a few minutes: a try after "too many requests"
/// goes on where the last one stopped, and an update uses what the look-up
/// or the team list just got. In Cloudflare's cache, as a Worker's memory can
/// be gone by the next request. Without the API key. The nightly run goes
/// without: it waits by itself, and has little CPU time for many requests.
pub struct SportsDb {
    /// Phil's own key; "": the free one.
    key: String,
    /// How often it may still wait for the limit.
    waits: u32,
    keeps: bool,
    asked: bool,
    /// The paths that have an answer.
    answered: HashSet<String>,
}

impl SportsDb {
    pub fn new(site: &Site) -> Self {
        Self::waiting(site, 0)
    }

    fn waiting(site: &Site, waits: u32) -> Self {
        Self {
            key: site.get(KEY_SETTING).to_owned(),
            waits,
            keeps: waits == 0,
            asked: false,
            answered: HashSet::new(),
        }
    }

    async fn ask<T: DeserializeOwned>(&mut self, path: &str) -> Result<T, Problem> {
        let kept = format!("{SPORTSDB}/{path}");
        if self.keeps
            && let Some(before) = host::kept_answer(&kept).await
            && let Ok(data) = serde_json::from_slice(&before)
        {
            self.answered.insert(path.into());
            return Ok(data);
        }
        let hint = match self.key.is_empty() {
            true => "",
            false => "; check your API key",
        };
        let key = match self.key.as_str() {
            "" => FREE_KEY,
            own => own,
        };
        let url = format!("{SPORTSDB}/{key}/{path}");
        let page = loop {
            if std::mem::replace(&mut self.asked, true) {
                host::pause(PACE).await;
            }
            let page = host::get(&url, MAX_RESPONSE)
                .await
                .map_err(|_| Problem::new("TheSportsDB doesn't answer."))?;
            if page.status != 429 {
                break page;
            }
            let secs = match page.retry_after > 0.0 {
                true => (page.retry_after.ceil() as u64 + 1).min(600),
                false => BUSY_SECS,
            };
            if self.waits == 0 {
                return Err(Problem {
                    message: "TheSportsDB gets too many requests right now.".into(),
                    retry_after: secs,
                    answers: self.answered.len(),
                    total: 0,
                });
            }
            self.waits -= 1;
            host::pause(Duration::from_secs(secs)).await;
        };
        if page.status != 200 {
            let status = page.status;
            return Err(Problem::new(format!(
                "TheSportsDB answered with an error (HTTP {status}){hint}."
            )));
        }
        let Some(answer) = page.body else {
            return Err(Problem::new("TheSportsDB sent too much data."));
        };
        let data = serde_json::from_slice(&answer)
            .map_err(|_| Problem::new(format!("TheSportsDB sent something unreadable{hint}.")))?;
        if self.keeps {
            host::keep_answer(&kept, &answer, KEPT_SECS).await;
        }
        self.answered.insert(path.into());
        Ok(data)
    }

    /// The events of an answer that belong to the league and have an id.
    async fn events(&mut self, path: &str, league: &str) -> Result<Vec<Event>, Problem> {
        let Events { events } = self.ask(path).await?;
        let ours = |e: &Event| is_id(&e.id_event) && e.id_league == league;
        let events = events.into_iter().flatten().flatten();
        Ok(events.filter(ours).collect())
    }

    async fn round(&mut self, round: &str, league: &str) -> Result<Vec<Event>, Problem> {
        self.events(&format!("eventsround.php?id={league}&{round}"), league)
            .await
    }

    /// The next answers come from TheSportsDB again.
    async fn forget(&self) {
        if self.keeps {
            let urls = self.answered.iter().map(|p| format!("{SPORTSDB}/{p}"));
            host::forget_answers(urls.collect()).await;
        }
    }
}

/// An answer with events. Only the fields used are read: there are many more.
#[derive(Deserialize)]
struct Events {
    /// Null: none. Missing: not such an answer.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    events: Option<Vec<Option<Event>>>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Event {
    #[serde(deserialize_with = "word")]
    id_event: String,
    #[serde(deserialize_with = "word")]
    id_league: String,
    #[serde(deserialize_with = "word")]
    str_season: String,
    #[serde(deserialize_with = "word")]
    int_round: String,
    #[serde(deserialize_with = "word")]
    str_event: String,
    #[serde(deserialize_with = "word")]
    str_home_team: String,
    #[serde(deserialize_with = "word")]
    str_away_team: String,
    #[serde(deserialize_with = "word")]
    str_timestamp: String,
    #[serde(deserialize_with = "word")]
    date_event: String,
    #[serde(deserialize_with = "word")]
    str_time_local: String,
    #[serde(deserialize_with = "word")]
    str_status: String,
    #[serde(deserialize_with = "word")]
    str_postponed: String,
}

/// A text or number as text; "" for anything else.
fn word<'de, D: Deserializer<'de>>(value: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Word {
        Text(String),
        Number(i64),
        Other(IgnoredAny),
    }
    Ok(match Word::deserialize(value)? {
        Word::Text(text) => text,
        Word::Number(n) => n.to_string(),
        Word::Other(_) => String::new(),
    })
}

// ---------- Leagues ----------

#[derive(Serialize)]
pub struct League {
    id: String,
    pub name: String,
    pub sport: String,
}

pub async fn name(sports: &mut SportsDb, id: &str) -> Result<League, Problem> {
    let data: Row = sports.ask(&format!("lookupleague.php?id={id}")).await?;
    let league = data.get("leagues").and_then(|l| l[0].as_object());
    let named = league.map(|l| League {
        id: text(l, "idLeague"),
        name: clean(&text(l, "strLeague"), MAX_TITLE),
        sport: clean(&text(l, "strSport"), MAX_TEAM),
    });
    named
        .filter(|l| !l.name.is_empty() && l.id == id)
        .ok_or_else(|| Problem::new("TheSportsDB doesn't know this league."))
}

/// A league's name, and its next game (the free key gets only one) as a
/// check.
pub async fn look_up(sports: &mut SportsDb, id: &str) -> Result<Value, Problem> {
    let league = name(sports, id).await?;
    let next = sports
        .events(&format!("eventsnextleague.php?id={id}"), id)
        .await?;
    let mut games = games(&next);
    games.truncate(5);
    Ok(json!({ "id": league.id, "name": league.name, "sport": league.sport, "games": games }))
}

/// Names the league's teams: whoever plays in its last and its next round.
pub async fn teams(sports: &mut SportsDb, id: &str) -> Result<Vec<String>, Problem> {
    let mut teams = BTreeSet::new();
    let mut rounds = HashSet::new();
    for which in ["eventsnextleague", "eventspastleague"] {
        for e in sports.events(&format!("{which}.php?id={id}"), id).await? {
            let round = round_query(&e);
            if round.is_empty() || rounds.len() >= 2 || !rounds.insert(round.clone()) {
                continue;
            }
            for game in games(&sports.round(&round, id).await?) {
                teams.extend([game.home, game.away]);
            }
        }
    }
    teams.remove("");
    Ok(teams.into_iter().take(MAX_LEAGUE_TEAMS).collect())
}

// ---------- Games ----------

/// A row for the calendar.
#[derive(Serialize)]
struct Game {
    id: String,
    title: String,
    home: String,
    away: String,
    start: u64,
    /// While the time isn't known.
    day: String,
    status: &'static str,
}

/// Midnight UTC of a day that exists, in Unix seconds.
fn midnight_of(day: &str) -> Option<u64> {
    let date: jiff::civil::Date = day.parse().ok().filter(|_| is_day(day))?;
    let start = jiff::tz::TimeZone::UTC.to_timestamp(date.at(0, 0, 0, 0));
    u64::try_from(start.ok()?.as_second()).ok()
}

/// `YYYY-MM-DDTHH:MM:SS` (UTC, or with its own offset) in Unix seconds.
fn unix_of(timestamp: &str) -> Option<u64> {
    let (day, rest) = (timestamp.get(..10)?, timestamp.get(10..)?);
    let rest = rest.strip_prefix(['T', ' '])?;
    let (time, mut rest) = (rest.get(..5)?, rest.get(5..)?);
    if !is_time(time) {
        return None;
    }
    // Seconds don't matter.
    if let Some(seconds) = rest.strip_prefix(':') {
        rest = seconds.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    }
    let minutes = |t: &str| Some(t[..2].parse::<i64>().ok()? * 60 + t[3..].parse::<i64>().ok()?);
    let offset = match rest {
        "" | "Z" => 0,
        _ => {
            let sign = if rest.starts_with('-') { -1 } else { 1 };
            let mut digits = rest.strip_prefix(['+', '-'])?.replace(':', "");
            if digits.len() != 4 || !digits.is_ascii() {
                return None;
            }
            digits.insert(2, ':');
            if !is_time(&digits) {
                return None;
            }
            sign * minutes(&digits)?
        }
    };
    let start = midnight_of(day)? as i64 + (minutes(time)? - offset) * 60;
    u64::try_from(start).ok()
}

/// The event's round as part of a request, or "" if it has none.
fn round_query(e: &Event) -> String {
    let (season, round) = (&e.str_season, &e.int_round);
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let season_ok = (1..=20).contains(&season.len()) && season.chars().all(word);
    let round_ok = (1..=5).contains(&round.len()) && round.bytes().all(|b| b.is_ascii_digit());
    match season_ok && round_ok {
        true => format!("r={round}&s={season}"),
        false => String::new(),
    }
}

/// Events as rows for the calendar. While a time isn't known, TheSportsDB
/// says 00:00:00 UTC, which can also be a real start. It counts as open
/// without a local time next to it, or when the whole round "starts" then.
fn games(events: &[Event]) -> Vec<Game> {
    let start_of = |e: &Event| unix_of(&e.str_timestamp);
    let at_midnight = |e: &Event| start_of(e).is_none_or(|start| start % DAY == 0);
    fn round_of(e: &Event) -> (&str, &str) {
        (&e.str_season, &e.int_round)
    }
    // Per round: its games, and how many are at midnight.
    let mut rounds: HashMap<_, (usize, usize)> = HashMap::new();
    for e in events {
        let round = rounds.entry(round_of(e)).or_default();
        round.0 += 1;
        round.1 += usize::from(at_midnight(e));
    }
    let row = |e: &Event| {
        let start = start_of(e);
        let (n, open) = rounds[&round_of(e)];
        let local = &e.str_time_local;
        let local = local.get(..5).filter(|t| is_time(t)).unwrap_or("00:00");
        let is_open =
            start.is_none() || (at_midnight(e) && (local == "00:00" || (n > 1 && n == open)));
        let start = match is_open {
            true => midnight_of(&e.date_event).or(start),
            false => start,
        }?;
        let title = clean(&e.str_event, MAX_TITLE);
        let status = e.str_status.to_ascii_lowercase();
        (!title.is_empty()).then(|| Game {
            id: e.id_event.clone(),
            title,
            home: clean(&e.str_home_team, MAX_TEAM),
            away: clean(&e.str_away_team, MAX_TEAM),
            start,
            day: match is_open {
                true => day_before(start, 0),
                false => String::new(),
            },
            status: if status.starts_with("canc") {
                "cancelled"
            } else if status.starts_with("pst")
                || status.starts_with("postp")
                || e.str_postponed.eq_ignore_ascii_case("yes")
            {
                "postponed"
            } else {
                ""
            },
        })
    };
    events.iter().filter_map(row).collect()
}

/// A league's games from today to the end of next week. The free API lists
/// only 3 games per day but whole rounds, so: ask day by day, and for every
/// round once it is seen. Days with 3 known games or more need no question
/// then.
struct Search<'a> {
    sports: &'a mut SportsDb,
    id: &'a str,
    today: u64,
    /// Nothing happens between today (whose games may have begun) and this.
    from: u64,
    /// The Monday after next week.
    end: u64,
    /// The first day not asked for yet.
    left: u64,
    in_round: bool,
    rounds: HashSet<String>,
    found: Vec<Event>,
    /// Event id → its place in `found`.
    places: HashMap<String, usize>,
    /// Games known per day.
    per_day: HashMap<String, usize>,
}

impl<'a> Search<'a> {
    fn new(sports: &'a mut SportsDb, id: &'a str, today: u64) -> Self {
        // 1970-01-01 was a Thursday.
        let weekday = (today / DAY + 3) % 7;
        Self {
            sports,
            id,
            today,
            from: today,
            end: today + (14 - weekday) * DAY,
            left: today,
            in_round: false,
            rounds: HashSet::new(),
            found: Vec::new(),
            places: HashMap::new(),
            per_day: HashMap::new(),
        }
    }

    fn keep(&mut self, event: Event) {
        *self.per_day.entry(event.date_event.clone()).or_default() += 1;
        match self.places.get(&event.id_event) {
            Some(&place) => {
                let before = std::mem::replace(&mut self.found[place], event);
                if let Some(n) = self.per_day.get_mut(&before.date_event) {
                    *n -= 1;
                }
            }
            None => {
                self.places.insert(event.id_event.clone(), self.found.len());
                self.found.push(event);
            }
        }
    }

    async fn add(&mut self, events: Vec<Event>) -> Result<(), Problem> {
        for e in events {
            let round = round_query(&e);
            self.keep(e);
            if round.is_empty()
                || self.rounds.len() >= MAX_ROUNDS
                || !self.rounds.insert(round.clone())
            {
                continue;
            }
            self.in_round = true;
            for e in self.sports.round(&round, self.id).await? {
                self.keep(e);
            }
            self.in_round = false;
        }
        Ok(())
    }

    fn needs(&self, day: u64) -> bool {
        let empty = day > self.today && day < self.from;
        let known = self.per_day.get(&day_before(day, 0));
        !empty && known.is_none_or(|n| *n < 3)
    }

    async fn run(&mut self) -> Result<(), Problem> {
        let next = format!("eventsnextleague.php?id={}", self.id);
        let coming = self.sports.events(&next, self.id).await?;
        let next = games(&coming).first().map(|g| g.start);
        if let Some(start) = next.filter(|start| *start >= self.today) {
            self.from = start - start % DAY;
        }
        if next.is_some() && self.from < self.end {
            self.add(coming).await?;
        }
        while self.left < self.end {
            let mut events = Vec::new();
            if self.needs(self.left) {
                let day = day_before(self.left, 0);
                let path = format!("eventsday.php?d={day}&l={}", self.id);
                events = self.sports.events(&path, self.id).await?;
            }
            self.left += DAY;
            self.add(events).await?;
        }
        Ok(())
    }

    /// An estimate of the requests it takes: a day can bring another round,
    /// and a round can spare days.
    fn total(&self) -> usize {
        let days = (self.left..self.end).step_by(DAY as usize);
        self.sports.answered.len()
            + usize::from(self.in_round)
            + days.filter(|day| self.needs(*day)).count()
    }

    async fn games(mut self) -> Result<Vec<Game>, Problem> {
        if let Err(mut e) = self.run().await {
            e.total = self.total();
            return Err(e);
        }
        let mut games = games(&self.found);
        games.retain(|g| (self.today..self.end + DAY).contains(&g.start));
        games.truncate(MAX_LEAGUE_GAMES);
        Ok(games)
    }
}

// ---------- Updates ----------

/// Gets a league's games again; if that fails, it keeps the ones it has.
/// None: no such league. Else how many there are.
async fn sync(
    db: &Db,
    site: &Site,
    id: &str,
    waits: u32,
) -> Result<Option<Result<usize, Problem>>, DbError> {
    let now = unix_now();
    let today = now - now % DAY;
    let known = db
        .first(sql!(
            "UPDATE calendar_leagues SET tried = CAST(?2 AS INTEGER), error = '' WHERE id = ?1 RETURNING id",
            id,
            now
        ))
        .await?;
    if known.is_none() {
        return Ok(None);
    }
    let mut sports = SportsDb::waiting(site, waits);
    let games = match Search::new(&mut sports, id, today).games().await {
        Ok(games) => games,
        Err(e) => {
            if e.retry_after == 0 {
                sports.forget().await;
            }
            db.change(vec![sql!(
                "UPDATE calendar_leagues SET error = ?2 WHERE id = ?1",
                id,
                e.message
            )])
            .await?;
            return Ok(Some(Err(e)));
        }
    };
    sports.forget().await;
    let rows = serde_json::to_string(&games).unwrap_or_default();
    let old = now.saturating_sub(KEPT_DAYS * DAY);
    db.change(vec![
        // Games that moved out of these days, or are gone; earlier ones stay.
        sql!(
            "DELETE FROM calendar_games WHERE league_id = ?2 AND start >= CAST(?3 AS INTEGER) \
             AND id NOT IN (SELECT json_extract(value, '$.id') FROM json_each(?1))",
            rows,
            id,
            today
        ),
        sql!(
            "INSERT INTO calendar_games (id, league_id, title, home, away, start, day, status) \
             SELECT json_extract(value, '$.id'), ?2, json_extract(value, '$.title'), json_extract(value, '$.home'), \
               json_extract(value, '$.away'), json_extract(value, '$.start'), json_extract(value, '$.day'), \
               json_extract(value, '$.status') \
             FROM json_each(?1) WHERE EXISTS (SELECT 1 FROM calendar_leagues WHERE id = ?2) \
             ON CONFLICT (id) DO UPDATE SET league_id = excluded.league_id, title = excluded.title, \
               home = excluded.home, away = excluded.away, start = excluded.start, day = excluded.day, \
               status = excluded.status",
            rows,
            id
        ),
        sql!(
            "UPDATE calendar_leagues SET synced = CAST(?2 AS INTEGER), error = '' WHERE id = ?1",
            id,
            unix_now()
        ),
        sql!(
            "DELETE FROM calendar_games WHERE start < CAST(?1 AS INTEGER)",
            old
        ),
        sql!(
            "DELETE FROM calendar_edits WHERE at < CAST(?1 AS INTEGER) \
             AND game_id NOT IN (SELECT id FROM calendar_games)",
            old
        ),
    ])
    .await?;
    Ok(Some(Ok(games.len())))
}

/// "Update" for one league. After "too many requests" the page counts down
/// and asks again.
pub async fn sync_now(db: &Db, site: &Site, id: &str) -> Result<Answer, DbError> {
    Ok(match sync(db, site, id, 0).await? {
        None => problem(400, NO_LEAGUE),
        Some(Ok(games)) => http::json(json!({ "games": games })),
        Some(Err(e)) => e.answer(),
    })
}

/// The nightly update. Cloudflare starts it every 3 minutes from 3 to 4
/// (UTC); each run gets one league, which stays within the free plan's limits
/// per run and TheSportsDB's per minute. Failed leagues get another try after
/// the rest. `now`: when the run was due.
pub async fn nightly(db: &Db, now: u64) -> Result<(), DbError> {
    let site = db.site().await?;
    if !site.is("active") {
        return Ok(());
    }
    let night = now - now % 3600;
    // Tried, but neither done nor failed: still running, or cut off long ago.
    // Two at once would only take each other's requests.
    let next = db
        .first(sql!(
            "SELECT id FROM calendar_leagues \
             WHERE (tried < CAST(?1 AS INTEGER) OR (error <> '' AND tried < CAST(?2 AS INTEGER)) \
                 OR (error = '' AND synced < tried)) \
               AND NOT EXISTS (SELECT 1 FROM calendar_leagues \
                 WHERE error = '' AND synced < tried AND tried > CAST(?3 AS INTEGER)) \
             ORDER BY tried >= CAST(?1 AS INTEGER), tried, id LIMIT 1",
            night,
            now.saturating_sub(5 * 60),
            now.saturating_sub(RUN_SECS)
        ))
        .await?;
    if let Some(league) = next {
        sync(db, &site, &text(&league, "id"), NIGHT_WAITS).await?;
    }
    Ok(())
}
