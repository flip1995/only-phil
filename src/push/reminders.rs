//! Which calendar entries get a reminder, and what it says. The Worker has
//! the same rules (`cloudflare/hosted/src/reminders.js`); both test suites
//! check `test-vectors.json`.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

/// Reminders go out this long before the start.
pub const LEAD: u64 = 30 * 60;
/// Titles (and details) in one notification.
const MAX_NAMED: usize = 3;

/// One of Phil's own entries.
#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    pub title: String,
    pub note: String,
    pub day: String,
    pub time: String,
    pub zone: String,
    pub repeat: String,
    pub until: String,
}

/// A game friends see, with a set time.
#[derive(Debug, Clone, Deserialize)]
pub struct Game {
    pub league_id: String,
    pub league: String,
    pub title: String,
    pub start: u64,
    /// 1: shown because of "All teams" (see [`crate::calendar`]).
    #[serde(default)]
    pub conference: i64,
}

/// Something that starts soon.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Item {
    pub start: u64,
    pub title: String,
    pub detail: String,
    /// What friends can switch off: a league's number, or `own`.
    pub source: String,
}

pub const OWN: &str = "own";

/// When an entry starts between `from` (not included) and `to`, if it does.
fn starts(entry: &Entry, from: u64, to: u64, phils: &TimeZone) -> Option<u64> {
    let zone = TimeZone::get(&entry.zone).unwrap_or_else(|_| phils.clone());
    let first: Date = entry.day.parse().ok()?;
    let time: Time = entry.time.parse().ok()?;
    let until: Option<Date> = entry.until.parse().ok();
    let today = zone.to_datetime(Timestamp::from_second(from as i64).ok()?);
    // The next half hour can reach into tomorrow; a skipped hour can move a
    // time of yesterday into today.
    let day = today.date().yesterday().ok()?;
    day.series(jiff::Span::new().days(1))
        .take(3)
        .find_map(|day| {
            let happens = match entry.repeat.as_str() {
                "" => day == first,
                repeat => {
                    day >= first
                        && until.is_none_or(|u| day <= u)
                        && (repeat == "daily" || day.weekday() == first.weekday())
                }
            };
            let at = zone.to_timestamp(day.to_datetime(time)).ok()?.as_second() as u64;
            (happens && at > from && at <= to).then_some(at)
        })
}

/// What starts in the next [`LEAD`] seconds, in order. `zone`: Phil's, for
/// the stream-free days.
pub fn soon(
    entries: &[Entry],
    games: &[Game],
    free_days: &[String],
    now: u64,
    zone: &TimeZone,
) -> Vec<Item> {
    let to = now + LEAD;
    let mut conferences: BTreeMap<(u64, &str), Vec<&Game>> = BTreeMap::new();
    let mut items = Vec::new();
    let game_item = |g: &Game| Item {
        start: g.start,
        title: g.title.clone(),
        detail: g.league.clone(),
        source: g.league_id.clone(),
    };
    for game in games.iter().filter(|g| g.start > now && g.start <= to) {
        if game.conference == 0 {
            items.push(game_item(game));
        } else {
            let key = (game.start, game.league_id.as_str());
            conferences.entry(key).or_default().push(game);
        }
    }
    for games in conferences.values() {
        items.push(match games.as_slice() {
            [game] => game_item(game),
            games => Item {
                title: format!("{} conference", games[0].league),
                detail: format!("{} games", games.len()),
                ..game_item(games[0])
            },
        });
    }
    items.extend(entries.iter().filter_map(|e| {
        Some(Item {
            start: starts(e, now, to, zone)?,
            title: e.title.clone(),
            detail: e.note.clone(),
            source: OWN.into(),
        })
    }));
    items.retain(|i| {
        let day = Timestamp::from_second(i.start as i64)
            .map(|t| zone.to_datetime(t).date().to_string())
            .unwrap_or_default();
        !free_days.contains(&day)
    });
    items.sort();
    items
}

/// The notification for things that start at the same time (at least one).
/// The browser adds the time, in its own time zone.
pub fn message(items: &[&Item]) -> serde_json::Value {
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
            let items = soon(&entries, &games, &free, unix(&case["now"]), &zone);
            let got: Vec<Value> = items
                .iter()
                .map(|i| {
                    let at = Timestamp::from_second(i.start as i64).unwrap();
                    serde_json::json!([at.to_string(), i.title, i.detail, i.source])
                })
                .collect();
            assert_eq!(Value::from(got), case["out"], "{}", case["about"]);
        }
        for case in all["push"]["messages"].as_array().unwrap() {
            let items: Vec<Item> = get(case, "items");
            let items: Vec<&Item> = items.iter().collect();
            assert_eq!(message(&items), case["out"], "{case}");
        }
    }
}
