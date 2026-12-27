//! The game's and the logins' data in the database: reading everything at
//! start (and after the Worker changed something), and turning in-memory
//! changes into SQL.
//!
//! The app keeps its data in memory and remembers what the database has (a
//! "shadow"). After a change, the difference becomes SQL: points as deltas
//! (`points = MAX(0, points + Δ)`), so writes from the PC and from the Worker
//! (gifts while the PC is off) add up instead of overwriting each other.

use std::collections::HashMap;

use super::{Db, DbError, Row, Stmt, int, text, uint};
use crate::game::accounts::{Account, Accounts, Login, fold};
use crate::game::predictions::Prediction;
use crate::game::{Gift, Gifts, Predictions};
use crate::sql;

/// A notice waiting for a friend who wasn't online (written by the Worker).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredNotice {
    pub id: i64,
    pub name_key: String,
    pub text: String,
}

/// Everything the app keeps in memory.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub accounts: Accounts,
    pub predictions: Predictions,
    pub gifts: Gifts,
    pub notices: Vec<StoredNotice>,
    /// Viewer logins: token hash → last use (Unix seconds).
    pub sessions: HashMap<String, u64>,
    pub site: HashMap<String, String>,
}

pub async fn load(db: &Db) -> Result<Snapshot, DbError> {
    let mut results = db
        .query(vec![
            sql!(
                "SELECT name_key, username, hash, points, blocked, opted_out, created \
                 FROM accounts ORDER BY rowid"
            ),
            sql!("SELECT token_hash, name_key, last_used FROM logins ORDER BY rowid"),
            sql!("SELECT token_hash, last_used FROM viewer_sessions"),
            sql!("SELECT id, data FROM predictions ORDER BY id"),
            sql!("SELECT data FROM gifts ORDER BY id"),
            sql!("SELECT id, name_key, text FROM notices ORDER BY id"),
            // Not the secrets: the PC keeps a copy of this in a file.
            sql!(
                "SELECT key, value FROM site WHERE key NOT IN (?1, ?2)",
                crate::calendar::KEY_SETTING,
                crate::push::KEYS_SETTING
            ),
        ])
        .await?
        .into_iter();
    let mut next = || results.next().unwrap_or_default();
    let accounts = next().iter().map(account_of).collect();
    let logins = next()
        .iter()
        .map(|r| Login {
            token: text(r, "token_hash"),
            username: text(r, "name_key"),
            last_used: uint(r, "last_used"),
        })
        .collect();
    let sessions = next()
        .iter()
        .map(|r| (text(r, "token_hash"), uint(r, "last_used")))
        .collect();
    let predictions: Vec<Prediction> = next()
        .iter()
        .filter_map(|r| match serde_json::from_str(&text(r, "data")) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::error!(id = int(r, "id"), "unreadable prediction skipped: {e}");
                None
            }
        })
        .collect();
    let gifts = next()
        .iter()
        .filter_map(|r| serde_json::from_str(&text(r, "data")).ok())
        .collect();
    let notices = next()
        .iter()
        .map(|r| StoredNotice {
            id: int(r, "id"),
            name_key: text(r, "name_key"),
            text: text(r, "text"),
        })
        .collect();
    let site: HashMap<String, String> = next()
        .iter()
        .map(|r| (text(r, "key"), text(r, "value")))
        .collect();
    let next_id = site
        .get("next_prediction_id")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
        .max(predictions.iter().map(|p| p.id + 1).max().unwrap_or(1));
    Ok(Snapshot {
        accounts: Accounts { accounts, logins },
        predictions: Predictions {
            next_id,
            predictions,
        },
        gifts: Gifts { gifts },
        notices,
        sessions,
        site,
    })
}

fn account_of(r: &Row) -> Account {
    Account {
        username: text(r, "username"),
        hash: text(r, "hash"),
        points: uint(r, "points"),
        blocked_from_creating: int(r, "blocked") != 0,
        opted_out: int(r, "opted_out") != 0,
        created: uint(r, "created"),
    }
}

fn flag(b: bool) -> u8 {
    u8::from(b)
}

/// SQL that turns `old` into `new` (accounts and their logins).
pub fn diff_accounts(old: &Accounts, new: &Accounts) -> Vec<Stmt> {
    let mut out = Vec::new();
    for a in &new.accounts {
        let key = fold(&a.username);
        match old.find(&a.username) {
            None => out.push(sql!(
                "INSERT INTO accounts (name_key, username, hash, points, blocked, opted_out, created) \
                 VALUES (?1, ?2, ?3, CAST(?4 AS INTEGER), CAST(?5 AS INTEGER), CAST(?6 AS INTEGER), CAST(?7 AS INTEGER)) \
                 ON CONFLICT (name_key) DO NOTHING",
                key,
                a.username,
                a.hash,
                a.points,
                flag(a.blocked_from_creating),
                flag(a.opted_out),
                a.created
            )),
            Some(o) => {
                if o.points != a.points {
                    let delta = a.points as i128 - o.points as i128;
                    out.push(sql!(
                        "UPDATE accounts SET points = MAX(0, points + CAST(?1 AS INTEGER)) WHERE name_key = ?2",
                        delta,
                        key
                    ));
                }
                // Column by column: the admin page may have changed another
                // one since this side last read the row.
                if o.hash != a.hash {
                    out.push(sql!(
                        "UPDATE accounts SET hash = ?1 WHERE name_key = ?2",
                        a.hash,
                        key
                    ));
                }
                if o.blocked_from_creating != a.blocked_from_creating {
                    out.push(sql!(
                        "UPDATE accounts SET blocked = CAST(?1 AS INTEGER) WHERE name_key = ?2",
                        flag(a.blocked_from_creating),
                        key
                    ));
                }
                if o.opted_out != a.opted_out {
                    out.push(sql!(
                        "UPDATE accounts SET opted_out = CAST(?1 AS INTEGER) WHERE name_key = ?2",
                        flag(a.opted_out),
                        key
                    ));
                }
            }
        }
    }
    for o in &old.accounts {
        if new.find(&o.username).is_none() {
            out.push(sql!(
                "DELETE FROM accounts WHERE name_key = ?1",
                fold(&o.username)
            ));
        }
    }
    let before: HashMap<&str, &Login> = old.logins.iter().map(|l| (l.token.as_str(), l)).collect();
    let after: HashMap<&str, &Login> = new.logins.iter().map(|l| (l.token.as_str(), l)).collect();
    for l in &new.logins {
        match before.get(l.token.as_str()) {
            // Only while the account exists: the admin page may have deleted
            // it, and a new account with that name must not get this login.
            None => out.push(sql!(
                "INSERT INTO logins (token_hash, name_key, last_used) \
                 SELECT ?1, ?2, CAST(?3 AS INTEGER) \
                 WHERE EXISTS (SELECT 1 FROM accounts WHERE name_key = ?2) \
                 ON CONFLICT (token_hash) DO UPDATE SET last_used = MAX(last_used, excluded.last_used)",
                l.token,
                fold(&l.username),
                l.last_used
            )),
            Some(o) if o.last_used < l.last_used => out.push(sql!(
                "UPDATE logins SET last_used = MAX(last_used, CAST(?1 AS INTEGER)) WHERE token_hash = ?2",
                l.last_used,
                l.token
            )),
            Some(_) => {}
        }
    }
    for o in &old.logins {
        if !after.contains_key(o.token.as_str()) {
            out.push(sql!("DELETE FROM logins WHERE token_hash = ?1", o.token));
        }
    }
    out
}

/// Sets a `site` value.
pub fn set_site(key: &str, value: impl ToString) -> Stmt {
    sql!(
        "INSERT INTO site (key, value) VALUES (?1, ?2) \
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        key,
        value.to_string()
    )
}

pub fn diff_predictions(old: &Predictions, new: &Predictions) -> Vec<Stmt> {
    let before: HashMap<u64, &Prediction> = old.predictions.iter().map(|p| (p.id, p)).collect();
    let mut out: Vec<Stmt> = new
        .predictions
        .iter()
        .filter(|p| before.get(&p.id) != Some(p))
        .map(|p| {
            sql!(
                "INSERT INTO predictions (id, data) VALUES (CAST(?1 AS INTEGER), ?2) \
                 ON CONFLICT (id) DO UPDATE SET data = excluded.data",
                p.id,
                serde_json::to_string(p).unwrap_or_default()
            )
        })
        .collect();
    if old.next_id != new.next_id {
        out.push(set_site("next_prediction_id", new.next_id));
    }
    out
}

/// Gifts are only ever added.
pub fn diff_gifts(old: &Gifts, new: &Gifts) -> Vec<Stmt> {
    new.gifts
        .iter()
        .skip(old.gifts.len())
        .map(gift_insert)
        .collect()
}

pub fn gift_insert(g: &Gift) -> Stmt {
    sql!(
        "INSERT INTO gifts (at, data) VALUES (CAST(?1 AS INTEGER), ?2)",
        g.at,
        serde_json::to_string(g).unwrap_or_default()
    )
}

pub fn diff_sessions(old: &HashMap<String, u64>, new: &HashMap<String, u64>) -> Vec<Stmt> {
    if new.is_empty() && !old.is_empty() {
        return vec![sql!("DELETE FROM viewer_sessions")];
    }
    let mut out = Vec::new();
    for (token, &last) in new {
        match old.get(token) {
            None => out.push(sql!(
                "INSERT INTO viewer_sessions (token_hash, last_used) VALUES (?1, CAST(?2 AS INTEGER)) \
                 ON CONFLICT (token_hash) DO UPDATE SET last_used = MAX(last_used, excluded.last_used)",
                token,
                last
            )),
            Some(&before) if before < last => out.push(sql!(
                "UPDATE viewer_sessions SET last_used = MAX(last_used, CAST(?1 AS INTEGER)) WHERE token_hash = ?2",
                last,
                token
            )),
            Some(_) => {}
        }
    }
    for token in old.keys() {
        if !new.contains_key(token) {
            out.push(sql!(
                "DELETE FROM viewer_sessions WHERE token_hash = ?1",
                token
            ));
        }
    }
    out
}

// ---------- Copying between databases (switching modes) ----------

/// Tables copied when switching between local and hosted, with their columns.
const TABLES: &[(&str, &[&str])] = &[
    ("site", &["key", "value"]),
    (
        "accounts",
        &[
            "name_key",
            "username",
            "hash",
            "points",
            "blocked",
            "opted_out",
            "created",
        ],
    ),
    ("logins", &["token_hash", "name_key", "last_used"]),
    ("viewer_sessions", &["token_hash", "last_used"]),
    ("password_links", &["token_hash", "name_key", "expires"]),
    ("predictions", &["id", "data"]),
    ("gifts", &["id", "at", "data"]),
    ("notices", &["id", "name_key", "text", "at"]),
    ("wrapped_lines", &["id", "year", "line", "src"]),
    ("wrapped_cache", &["year", "who", "data", "updated"]),
    (
        "calendar_leagues",
        &[
            "id", "name", "sport", "teams", "added", "tried", "synced", "error",
        ],
    ),
    (
        "calendar_games",
        &[
            "id",
            "league_id",
            "title",
            "home",
            "away",
            "start",
            "day",
            "status",
        ],
    ),
    (
        "calendar_edits",
        &["game_id", "hidden", "title", "start", "at"],
    ),
    (
        "calendar_entries",
        &[
            "id", "title", "note", "day", "time", "zone", "repeat", "until",
        ],
    ),
    ("calendar_free_days", &["day"]),
    ("calendar_teams", &["league_id", "teams", "at"]),
    (
        "calendar_choices",
        &["name_key", "streams", "games", "remind", "muted"],
    ),
    ("push_choices", &["name_key", "live", "reminders", "muted"]),
    (
        "push_subscriptions",
        &[
            "endpoint", "p256dh", "auth", "session", "login", "reminded", "tested", "at",
        ],
    ),
];

/// Site keys that belong to one database and are never copied (`access_*`:
/// who may open the Worker's admin page; `sportsdb_key`: only the Worker
/// uses it).
const OWN_KEYS: &[&str] = &[
    "schema_version",
    "worker_changes",
    "active",
    "access_team",
    "access_aud",
    crate::calendar::KEY_SETTING,
];

/// Rows read per request.
const PAGE: usize = 2000;
/// About this many bytes of JSON per INSERT statement.
const CHUNK_BYTES: usize = 60_000;

/// Whether a database holds anything worth keeping (accounts or Wrapped).
pub async fn has_data(db: &Db) -> Result<bool, DbError> {
    let rows = db
        .rows(sql!(
            "SELECT (SELECT COUNT(*) FROM (SELECT 1 FROM accounts LIMIT 1)) \
             + (SELECT COUNT(*) FROM (SELECT 1 FROM wrapped_lines LIMIT 1)) AS n"
        ))
        .await?;
    Ok(rows.first().is_some_and(|r| int(r, "n") > 0))
}

/// Replaces everything in `to` with `from`'s data (both migrated to the
/// same schema). Returns the rows copied per table.
pub async fn copy_all(from: &Db, to: &Db) -> Result<Vec<(String, usize)>, DbError> {
    let mut counts = Vec::new();
    for (table, columns) in TABLES {
        let cols = columns.join(", ");
        let mut rows: Vec<Row> = Vec::new();
        let mut offset = 0;
        loop {
            let page = from
                .rows(sql!(
                    format!(
                        "SELECT {cols} FROM {table} ORDER BY rowid \
                         LIMIT CAST(?1 AS INTEGER) OFFSET CAST(?2 AS INTEGER)"
                    ),
                    PAGE,
                    offset
                ))
                .await?;
            let n = page.len();
            rows.extend(page);
            offset += n;
            if n < PAGE {
                break;
            }
        }
        let clear = if *table == "site" {
            rows.retain(|r| !OWN_KEYS.contains(&text(r, "key").as_str()));
            let keep = OWN_KEYS
                .iter()
                .map(|k| format!("'{k}'"))
                .collect::<Vec<_>>()
                .join(", ");
            sql!(format!("DELETE FROM site WHERE key NOT IN ({keep})"))
        } else {
            sql!(format!("DELETE FROM {table}"))
        };
        let mut stmts = vec![clear];
        stmts.extend(inserts(table, columns, &rows));
        for chunk in stmts.chunks(20) {
            to.query(chunk.to_vec()).await?;
        }
        counts.push(((*table).to_owned(), rows.len()));
    }
    Ok(counts)
}

/// INSERTs of many rows at once: each statement gets one JSON array of rows
/// (one bound parameter) and unpacks it with `json_each`.
pub fn inserts(table: &str, columns: &[&str], rows: &[Row]) -> Vec<Stmt> {
    let picks = (0..columns.len())
        .map(|i| format!("json_extract(value, '$[{i}]')"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "INSERT INTO {table} ({}) SELECT {picks} FROM json_each(?1) ORDER BY key",
        columns.join(", ")
    );
    let mut out = Vec::new();
    let mut chunk: Vec<serde_json::Value> = Vec::new();
    let mut size = 0;
    for row in rows {
        let values: Vec<serde_json::Value> = columns
            .iter()
            .map(|c| row.get(*c).cloned().unwrap_or(serde_json::Value::Null))
            .collect();
        let value = serde_json::Value::Array(values);
        size += value.to_string().len();
        chunk.push(value);
        if size >= CHUNK_BYTES {
            let rows = serde_json::Value::Array(std::mem::take(&mut chunk));
            out.push(sql!(sql, rows));
            size = 0;
        }
    }
    if !chunk.is_empty() {
        out.push(sql!(sql, serde_json::Value::Array(chunk)));
    }
    out
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use crate::db::schema::migrate;

    fn account(name: &str, points: u64) -> Account {
        Account {
            username: name.into(),
            hash: "h".into(),
            points,
            blocked_from_creating: false,
            opted_out: false,
            created: 5,
        }
    }

    async fn db() -> std::sync::Arc<Db> {
        let db = Db::memory();
        migrate(&db).await.unwrap();
        db
    }

    #[tokio::test]
    async fn diffs_round_trip_through_sql() {
        let db = db().await;
        let empty = Accounts::default();
        let mut next = Accounts {
            accounts: vec![account("Max", 100), account("Anna", 0)],
            logins: vec![Login {
                token: "t1".into(),
                username: "Max".into(),
                last_used: 10,
            }],
        };
        db.push(diff_accounts(&empty, &next));
        let snap = load(&db).await.unwrap();
        assert_eq!(snap.accounts.accounts, next.accounts);
        assert_eq!(snap.accounts.logins[0].username, "max");

        let before = next.clone();
        next.accounts[0].points = 40;
        next.accounts[1].opted_out = true;
        next.logins[0].last_used = 20;
        db.push(diff_accounts(&before, &next));
        let snap = load(&db).await.unwrap();
        assert_eq!(snap.accounts.accounts, next.accounts);
        assert_eq!(snap.accounts.logins[0].last_used, 20);

        let before = next.clone();
        next.accounts.retain(|a| a.username != "Anna");
        next.logins.clear();
        db.push(diff_accounts(&before, &next));
        let snap = load(&db).await.unwrap();
        assert_eq!(snap.accounts, next);
    }

    #[tokio::test]
    async fn point_deltas_add_up_and_never_go_negative() {
        let db = db().await;
        let one = Accounts {
            accounts: vec![account("Max", 100)],
            logins: vec![],
        };
        db.push(diff_accounts(&Accounts::default(), &one));
        // Meanwhile somebody else (the Worker) took 80.
        db.push(vec![sql!(
            "UPDATE accounts SET points = points - 80 WHERE name_key = 'max'"
        )]);
        // This side spends 50 of the 100 it knows about: 20 - 50 → 0, not -30.
        let mut two = one.clone();
        two.accounts[0].points = 50;
        db.push(diff_accounts(&one, &two));
        assert_eq!(load(&db).await.unwrap().accounts.accounts[0].points, 0);
        // A gain on top of a change elsewhere adds up.
        db.push(vec![sql!(
            "UPDATE accounts SET points = 500 WHERE name_key = 'max'"
        )]);
        let mut three = two.clone();
        three.accounts[0].points = 150;
        db.push(diff_accounts(&two, &three));
        assert_eq!(load(&db).await.unwrap().accounts.accounts[0].points, 600);
    }

    /// The admin page (Worker) and the PC change the same account at about
    /// the same time.
    #[tokio::test]
    async fn changes_to_other_columns_and_deletions_survive() {
        let db = db().await;
        let one = Accounts {
            accounts: vec![account("Max", 100), account("Anna", 100)],
            logins: vec![],
        };
        db.push(diff_accounts(&Accounts::default(), &one));
        db.push(vec![
            sql!("UPDATE accounts SET blocked = 1 WHERE name_key = 'max'"),
            sql!("DELETE FROM accounts WHERE name_key = 'anna'"),
        ]);
        // The PC doesn't know yet: Max hides predictions, Anna logs in and
        // gets points for watching.
        let mut two = one.clone();
        two.accounts[0].opted_out = true;
        two.accounts[1].points = 200;
        two.logins.push(Login {
            token: "t".into(),
            username: "Anna".into(),
            last_used: 10,
        });
        db.push(diff_accounts(&one, &two));
        let snap = load(&db).await.unwrap().accounts;
        assert_eq!(snap.accounts.len(), 1, "Anna stays deleted");
        assert!(snap.accounts[0].blocked_from_creating && snap.accounts[0].opted_out);
        assert!(snap.logins.is_empty(), "no login for the next \"Anna\"");
    }

    #[tokio::test]
    async fn sessions_predictions_and_gifts() {
        let db = db().await;
        let a = HashMap::from([("x".to_owned(), 1), ("y".to_owned(), 2)]);
        db.push(diff_sessions(&HashMap::new(), &a));
        let b = HashMap::from([("x".to_owned(), 5)]);
        db.push(diff_sessions(&a, &b));
        assert_eq!(load(&db).await.unwrap().sessions, b);
        db.push(diff_sessions(&b, &HashMap::new()));
        assert!(load(&db).await.unwrap().sessions.is_empty());

        let p = Predictions {
            next_id: 8,
            predictions: vec![Prediction {
                id: 7,
                question: "Q?".into(),
                answers: vec!["a".into(), "b".into()],
                creator: None,
                state: crate::game::predictions::State::Open,
                winner: None,
                bets: vec![],
                payouts: vec![],
                shortfalls: vec![],
                created: 1,
                ended: None,
            }],
        };
        db.push(diff_predictions(&Predictions::default(), &p));
        let g = Gifts {
            gifts: vec![Gift {
                from: "Max".into(),
                to: "Anna".into(),
                amount: 5,
                message: Some("hi".into()),
                at: 3,
                dashboard: false,
                taken: false,
            }],
        };
        db.push(diff_gifts(&Gifts::default(), &g));
        let snap = load(&db).await.unwrap();
        assert_eq!(snap.predictions, p);
        assert_eq!(snap.gifts, g);
    }

    #[tokio::test]
    async fn copy_all_replaces_the_target() {
        let a = db().await;
        let b = db().await;
        let accounts = Accounts {
            accounts: vec![account("Max", 7)],
            logins: vec![],
        };
        a.push(diff_accounts(&Accounts::default(), &accounts));
        a.push(vec![set_site("tz", 60), set_site("active", 1)]);
        b.push(vec![set_site("access_team", "team"), set_site("old", 1)]);
        let lines: Vec<Stmt> = (0..3000)
            .map(|i| {
                sql!(
                    "INSERT INTO wrapped_lines (year, line) VALUES (2026, ?1)",
                    format!("{{\"k\":\"exit\",\"ts\":{i},\"tz\":0,\"code\":1}}")
                )
            })
            .collect();
        a.push(lines);
        b.push(vec![sql!(
            "INSERT INTO accounts (name_key, username, hash) VALUES ('old', 'Old', 'h')"
        )]);
        assert!(has_data(&a).await.unwrap());
        let counts = copy_all(&a, &b).await.unwrap();
        assert!(counts.contains(&("wrapped_lines".to_owned(), 3000)));
        let snap = load(&b).await.unwrap();
        assert_eq!(snap.accounts.accounts, accounts.accounts);
        assert_eq!(snap.site.get("tz").map(String::as_str), Some("60"));
        assert_eq!(snap.site.get("active"), None, "each database keeps its own");
        assert_eq!(
            snap.site.get("access_team").map(String::as_str),
            Some("team"),
            "the admin page's login survives setting up again"
        );
        assert_eq!(snap.site.get("old"), None);
        let last = b
            .rows(sql!(
                "SELECT id, line FROM wrapped_lines ORDER BY id DESC LIMIT 1"
            ))
            .await
            .unwrap();
        assert_eq!(int(&last[0], "id"), 3000);
        assert!(text(&last[0], "line").contains("\"ts\":2999"));
        let empty = db().await;
        assert!(!has_data(&empty).await.unwrap());
    }
}
