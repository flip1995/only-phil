//! Links for calendar apps (`/calendar/<token>.ics`), from the PC and the
//! Worker. They work without a login: the token is the secret. Every account
//! has its own link, which follows My calendar; everybody else shares one.
//!
//! What's in it is what reminders would be sent for
//! ([`crate::push::reminders`]), in this week and the next.

use jiff::{Timestamp, tz::TimeZone};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::auth::{random_token, token_hash};
use crate::calendar;
use crate::db::{Db, DbError, Row, int, text};
use crate::net::date::unix_now;
use crate::push::phils_zone;
use crate::push::reminders::{Item, Wants, soon};
use crate::sql;

/// What calendar apps call it; with the friend's name if it is their own.
const NAME: &str = "Phil's streams";
/// Nobody knows when streams end. The pages, too, count them as over then.
const LENGTH: &str = "PT3H";
/// Longest line, in bytes without its end (RFC 5545).
const LINE: usize = 75;

/// The path of the link for the account `name_key` ("": without an account),
/// made when it is first asked for.
pub async fn link(db: &Db, name_key: &str) -> Result<Value, DbError> {
    let find = || {
        sql!(
            "SELECT token FROM calendar_links WHERE name_key = ?1",
            name_key
        )
    };
    let mut found = db.rows(find()).await?;
    if found.is_empty() {
        let add = sql!(
            "INSERT INTO calendar_links (name_key, token) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            name_key,
            random_token()
        );
        found = db.query(vec![add, find()]).await?.remove(1);
    }
    let token = found.first().map(|r| text(r, "token"));
    Ok(json!({
        "path": format!("/calendar/{}.ics", token.unwrap_or_default()),
        "own": !name_key.is_empty(),
    }))
}

/// The file at `/calendar/{name}`; None: no such link. `zone`: Phil's; None:
/// this is the Worker, the site knows it.
pub async fn file(db: &Db, name: &str, zone: Option<TimeZone>) -> Result<Option<String>, DbError> {
    let Some(token) = name.strip_suffix(".ics") else {
        return Ok(None);
    };
    let now = unix_now();
    let (from, to) = calendar::window(now);
    let mut stmts = vec![
        sql!(
            "SELECT COALESCE(c.streams, 1) AS streams, COALESCE(c.games, '{}') AS games, \
               a.username FROM calendar_links l \
             LEFT JOIN calendar_choices c ON c.name_key = l.name_key \
             LEFT JOIN accounts a ON a.name_key = l.name_key \
             WHERE l.token = ?1",
            token
        ),
        sql!("SELECT key, value FROM site WHERE key IN ('tz', 'zone')"),
    ];
    stmts.extend(calendar::starting(from, to));
    let rows = db.query(stmts).await?;
    let [choices, site, entries, games, free] = &rows[..] else {
        return Ok(None);
    };
    let Some(choices) = choices.first() else {
        return Ok(None);
    };
    let site = |key: &str| {
        let row = site.iter().find(|r| text(r, "key") == key);
        row.map(|r| text(r, "value")).unwrap_or_default()
    };
    let zone = zone.unwrap_or_else(|| phils_zone(&site("zone"), &site("tz")));
    let wants = Wants {
        reminders: int(choices, "streams") != 0,
        muted: Vec::new(),
        mine: true,
        mine_muted: Vec::new(),
        games: serde_json::from_str(&text(choices, "games")).unwrap_or_default(),
    };
    fn read<T: DeserializeOwned>(rows: &[Row]) -> Vec<T> {
        rows.iter().filter_map(|r| T::deserialize(r).ok()).collect()
    }
    let free = calendar::days(free);
    let items = soon(&read(entries), &read(games), &free, from, to, &zone, &wants);
    let name = match text(choices, "username") {
        user if user.is_empty() => NAME.to_owned(),
        user => format!("{NAME} ({user})"),
    };
    Ok(Some(write(&name, &items, now)))
}

fn write(name: &str, items: &[Item], now: u64) -> String {
    let time = |unix: u64| {
        let time = Timestamp::from_second(unix as i64).unwrap_or_default();
        time.strftime("%Y%m%dT%H%M%SZ").to_string()
    };
    let mut file = String::new();
    let mut line = |text: &str| {
        let mut length = 0;
        for c in text.chars() {
            // A long line goes on after a line break and a space.
            if length + c.len_utf8() > LINE {
                file.push_str("\r\n ");
                length = 1;
            }
            file.push(c);
            length += c.len_utf8();
        }
        file.push_str("\r\n");
    };
    for text in [
        "BEGIN:VCALENDAR",
        "VERSION:2.0",
        "PRODID:-//only-phil//calendar//EN",
        &format!("X-WR-CALNAME:{}", escaped(name)),
        "REFRESH-INTERVAL;VALUE=DURATION:PT1H",
        "X-PUBLISHED-TTL:PT1H",
    ] {
        line(text);
    }
    for item in items {
        let id = token_hash(&format!("{} {}", item.title, item.detail));
        line("BEGIN:VEVENT");
        line(&format!("UID:{}-{}@only-phil", item.start, &id[..16]));
        line(&format!("DTSTAMP:{}", time(now)));
        line(&format!("DTSTART:{}", time(item.start)));
        line(&format!("DURATION:{LENGTH}"));
        line(&format!("SUMMARY:{}", escaped(&item.title)));
        if !item.detail.is_empty() {
            let texts = std::iter::once(&item.detail).chain(&item.games);
            let texts: Vec<String> = texts.map(|t| escaped(t)).collect();
            line(&format!("DESCRIPTION:{}", texts.join("\\n")));
        }
        line("END:VEVENT");
    }
    line("END:VCALENDAR");
    file
}

fn escaped(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_control()) {
        if matches!(c, '\\' | ';' | ',') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;

    #[test]
    fn files_follow_the_format() {
        let item = Item {
            start: 1_798_759_800,
            title: "Ä, B; C\\D\nX".into(),
            detail: "ü".repeat(60),
            games: vec!["A vs B".into(), "C, D vs E".into()],
        };
        let file = write(NAME, &[item], 1_798_700_000);
        assert!(file.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"));
        assert!(file.ends_with("END:VEVENT\r\nEND:VCALENDAR\r\n"));
        assert!(file.contains("\r\nDTSTART:20261231T233000Z\r\nDURATION:PT3H\r\n"));
        assert!(file.contains("\r\nSUMMARY:Ä\\, B\\; C\\\\DX\r\n"));
        assert!(file.split("\r\n").all(|l| l.len() <= LINE), "{file}");
        let unfolded = file.replace("\r\n ", "");
        let description = format!("DESCRIPTION:{}\\nA vs B\\nC\\, D vs E\r\n", "ü".repeat(60));
        assert!(unfolded.contains(&description), "{unfolded}");
    }

    #[tokio::test]
    async fn accounts_have_their_own_link() {
        let db = Db::memory();
        crate::db::schema::migrate(&db).await.unwrap();
        let path = async |name: &str| {
            let link = link(&db, name).await.unwrap();
            link["path"].as_str().unwrap().to_owned()
        };
        let read = async |path: &str| {
            let name = path.strip_prefix("/calendar/").unwrap();
            file(&db, name, Some(TimeZone::UTC)).await.unwrap()
        };
        db.query(vec![
            sql!("INSERT INTO accounts (username, name_key, hash, created) VALUES ('Max', 'max', '', 0)"),
            sql!("INSERT INTO calendar_leagues (id, name) VALUES ('1', 'League')"),
            sql!(
                "INSERT INTO calendar_games (id, league_id, title, home, away, start) \
                 VALUES ('7', '1', 'Red vs Blue', 'Red', 'Blue', CAST(?1 AS INTEGER))",
                unix_now() + 3600
            ),
            sql!("UPDATE calendar_leagues SET teams = '[\"Green\"]'"),
        ])
        .await
        .unwrap();
        // Every day, also those behind us in the window; not on free days.
        let entry = json!({
            "title": "Movie", "category": "Fun", "day": "2020-01-01", "time": "12:00",
            "zone": "UTC", "repeat": "daily",
        });
        let entry = serde_json::from_value(entry).unwrap();
        calendar::add_entry(&db, entry).await.unwrap();

        let shared = path("").await;
        assert_eq!(path("").await, shared);
        let own = path("max").await;
        assert_ne!(own, shared);
        let everybody = read(&shared).await.unwrap();
        let named = everybody.replace(
            "X-WR-CALNAME:Phil's streams\r\n",
            "X-WR-CALNAME:Phil's streams (Max)\r\n",
        );
        assert_ne!(named, everybody);
        assert_eq!(read(&own).await.unwrap(), named, "nothing else differs yet");
        assert_eq!(everybody.matches("SUMMARY:Movie\r\n").count(), 25);
        assert!(everybody.contains("DESCRIPTION:Fun\r\n"));
        assert!(!everybody.contains("Red vs Blue"), "not streamed");
        let today = calendar::day_before(unix_now(), 0);
        calendar::set_free_days(&db, &[today], true).await.unwrap();
        let everybody = read(&shared).await.unwrap();
        assert_eq!(everybody.matches("SUMMARY:Movie\r\n").count(), 24);

        let mine = json!({ "streams": false, "picks": { "1": ["Blue"] } });
        let mine = serde_json::from_value(mine).unwrap();
        calendar::set_mine(&db, "max", &mine).await.unwrap();
        assert_eq!(path("max").await, own);
        let max = read(&own).await.unwrap();
        assert!(
            max.contains("SUMMARY:Red vs Blue\r\nDESCRIPTION:League\\, not streamed by Phil\r\n")
        );
        assert!(!max.contains("Movie"));
        assert_eq!(path("").await, shared);

        // Changes show at the same address, also going back to Phil's.
        let reset = serde_json::from_value(json!({ "streams": true, "picks": {} })).unwrap();
        calendar::set_mine(&db, "max", &reset).await.unwrap();
        assert_eq!(path("max").await, own);
        let events = |file: &str| file.matches("SUMMARY:Movie\r\n").count();
        assert_eq!(events(&read(&own).await.unwrap()), 24);

        assert_eq!(read("/calendar/.ics").await, None);
        assert_eq!(read("/calendar/nope.ics").await, None);
        assert_eq!(read(shared.trim_end_matches(".ics")).await, None);
    }
}
