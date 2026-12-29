//! Which calendar entries get a reminder, and what it says. The Worker is
//! built with this file too; both test suites check `test-vectors.json`.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::calendar::Picks;

/// Reminders go out this long before the start.
pub const LEAD: u64 = 30 * 60;
/// Titles (and details) in one notification.
const MAX_NAMED: usize = 3;

/// One of Phil's own entries.
#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    pub title: String,
    #[serde(default)]
    pub category: String,
    pub day: String,
    pub time: String,
    pub zone: String,
    pub repeat: String,
    pub until: String,
}

/// A game with a set time.
#[derive(Debug, Clone, Deserialize)]
pub struct Game {
    pub league_id: String,
    pub league: String,
    pub title: String,
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub away: String,
    pub start: u64,
    /// 1: in Phil's stream calendar.
    #[serde(default = "one")]
    pub streamed: i64,
    /// 1: shown because of "All teams" (see [`crate::calendar`]).
    #[serde(default)]
    pub conference: i64,
}

fn one() -> i64 {
    1
}

/// What an account wants reminders for.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
pub struct Wants {
    /// Phil's streams, but not these leagues (and [`OWN`]).
    pub reminders: bool,
    pub muted: Vec<String>,
    /// The games in the own calendar, but not these leagues.
    pub mine: bool,
    pub mine_muted: Vec<String>,
    pub games: Picks,
}

/// Something that starts soon.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Item {
    pub start: u64,
    pub title: String,
    pub detail: String,
    /// A conference's games; reminders only say how many.
    #[serde(default)]
    pub games: Vec<String>,
}

/// What stands for Phil's own entries in the list of leagues.
pub const OWN: &str = "own";
/// Follows the league of a game that is only in the friend's own calendar.
const NOT_STREAMED: &str = ", not streamed by Phil";

/// When an entry starts between `from` (not included) and `to`, in order.
pub fn starts(entry: &Entry, from: u64, to: u64, phils: &TimeZone) -> Vec<u64> {
    all_starts(entry, from, to, phils).unwrap_or_default()
}

/// None: a date or time that can't be read.
fn all_starts(entry: &Entry, from: u64, to: u64, phils: &TimeZone) -> Option<Vec<u64>> {
    let zone = TimeZone::get(&entry.zone).unwrap_or_else(|_| phils.clone());
    let first: Date = entry.day.parse().ok()?;
    let time: Time = entry.time.parse().ok()?;
    let until: Option<Date> = entry.until.parse().ok();
    let day_at = |unix: u64| {
        let at = Timestamp::from_second(unix as i64).ok()?;
        Some(zone.to_datetime(at).date())
    };
    // A skipped hour can move a time of the day before into the first day.
    let day = day_at(from)?.yesterday().ok()?;
    let last = day_at(to)?;
    let starts = day
        .series(jiff::Span::new().days(1))
        .take_while(|day| *day <= last)
        .filter(|day| match entry.repeat.as_str() {
            "" => *day == first,
            repeat => {
                *day >= first
                    && until.is_none_or(|u| *day <= u)
                    && (repeat == "daily" || day.weekday() == first.weekday())
            }
        })
        .filter_map(|day| {
            let at = zone.to_timestamp(day.to_datetime(time)).ok()?;
            Some(at.as_second() as u64)
        });
    Some(starts.filter(|&at| at > from && at <= to).collect())
}

/// What starts after `now` and until `to` and is wanted, in order. `zone`:
/// Phil's, for the stream-free days.
pub fn soon(
    entries: &[Entry],
    games: &[Game],
    free_days: &[String],
    now: u64,
    to: u64,
    zone: &TimeZone,
    wants: &Wants,
) -> Vec<Item> {
    let is_free = |start: u64| {
        let day = Timestamp::from_second(start as i64)
            .map(|t| zone.to_datetime(t).date().to_string())
            .unwrap_or_default();
        free_days.contains(&day)
    };
    let mut items = Vec::new();
    let mut conferences: BTreeMap<(u64, &str, bool), Vec<&Game>> = BTreeMap::new();
    let item = |g: &Game, title: String, detail: String, streamed: bool| Item {
        start: g.start,
        title,
        detail: detail + if streamed { "" } else { NOT_STREAMED },
        games: Vec::new(),
    };
    for game in games.iter().filter(|g| g.start > now && g.start <= to) {
        let id = &game.league_id;
        let streamed = game.streamed != 0 && !is_free(game.start);
        let picked = wants.games.get(id).filter(|teams| {
            let plays = teams.contains(&game.home) || teams.contains(&game.away);
            wants.mine && !wants.mine_muted.contains(id) && (teams.is_empty() || plays)
        });
        if !(streamed && wants.reminders && !wants.muted.contains(id)) && picked.is_none() {
            continue;
        }
        let alone = picked.is_some_and(|teams| !teams.is_empty());
        if alone || (streamed && game.conference == 0) {
            items.push(item(
                game,
                game.title.clone(),
                game.league.clone(),
                streamed,
            ));
        } else {
            let key = (game.start, id.as_str(), streamed);
            conferences.entry(key).or_default().push(game);
        }
    }
    for ((_, _, streamed), games) in &conferences {
        let g = games[0];
        let (title, detail) = match games.len() {
            1 => (g.title.clone(), g.league.clone()),
            n => (format!("{} conference", g.league), format!("{n} games")),
        };
        let mut conference = item(g, title, detail, *streamed);
        if games.len() > 1 {
            conference.games = games.iter().map(|g| g.title.clone()).collect();
            conference.games.sort();
        }
        items.push(conference);
    }
    if wants.reminders && !wants.muted.iter().any(|m| m == OWN) {
        for e in entries {
            let starts = starts(e, now, to, zone).into_iter();
            items.extend(starts.filter(|&at| !is_free(at)).map(|start| Item {
                start,
                title: e.title.clone(),
                detail: e.category.clone(),
                games: Vec::new(),
            }));
        }
    }
    items.sort();
    items
}

/// The notification for things that start at the same time (at least one).
/// The browser adds the time, in its own time zone.
pub fn message(items: &[Item]) -> serde_json::Value {
    let titles: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
    let mut title = titles[..titles.len().min(MAX_NAMED)].join(" + ");
    if titles.len() > MAX_NAMED {
        title += &format!(" + {} more", titles.len() - MAX_NAMED);
    }
    let mut details: Vec<&str> = Vec::new();
    for detail in items.iter().map(|i| i.detail.as_str()) {
        if !detail.is_empty() && !details.contains(&detail) && details.len() < MAX_NAMED {
            details.push(detail);
        }
    }
    let start = items[0].start;
    serde_json::json!({
        "title": title,
        "body": details.join(" · "),
        "at": start,
        "tag": format!("reminder-{start}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn rules_match_the_workers() {
        let all: Value =
            serde_json::from_str(include_str!("../../cloudflare/hosted/test-vectors.json"))
                .unwrap();
        fn get<T: serde::de::DeserializeOwned>(case: &Value, key: &str) -> T {
            serde_json::from_value(case[key].clone()).unwrap()
        }
        let unix = |v: &Value| {
            let at: Timestamp = v.as_str().unwrap().parse().unwrap();
            at.as_second() as u64
        };
        let cases = all["push"]["reminders"].as_array().unwrap();
        assert!(cases.len() > 5);
        for case in cases {
            let mut games = case["games"].clone();
            for g in games.as_array_mut().unwrap() {
                g["start"] = unix(&g["start"]).into();
            }
            let games: Vec<Game> = serde_json::from_value(games).unwrap();
            let entries: Vec<Entry> = get(case, "entries");
            let free: Vec<String> = get(case, "free_days");
            let zone = TimeZone::get(case["zone"].as_str().unwrap()).unwrap();
            let wants = match case.get("choices") {
                Some(_) => get(case, "choices"),
                None => Wants {
                    reminders: true,
                    muted: Vec::new(),
                    mine: false,
                    mine_muted: Vec::new(),
                    games: Picks::new(),
                },
            };
            let items = soon(
                &entries,
                &games,
                &free,
                unix(&case["now"]),
                unix(&case["now"]) + LEAD,
                &zone,
                &wants,
            );
            let got: Vec<Value> = items
                .iter()
                .map(|i| {
                    let at = Timestamp::from_second(i.start as i64).unwrap();
                    serde_json::json!([at.to_string(), i.title, i.detail])
                })
                .collect();
            assert_eq!(Value::from(got), case["out"], "{}", case["about"]);
        }
        for case in all["push"]["messages"].as_array().unwrap() {
            let items: Vec<Item> = get(case, "items");
            assert_eq!(message(&items), case["out"], "{case}");
        }
    }
}
