//! Gifts, notices, predictions (read-only) and Wrapped.

use serde_json::{Value, json};

use crate::accounts::fold;
use crate::date::{Date, unix_now};
use crate::db::{Db, DbError, Site, int, text, uint};
use crate::http::{self, Answer, Request, problem};
use crate::logins::Account;
use crate::predictions::Prediction;
use crate::{rules, sql, typed};

/// The largest whole number a page can send exactly.
pub const MAX_SAFE: u64 = (1 << 53) - 1;

pub async fn gift(db: &Db, site: &Site, giver: &Account, body: &Value) -> Result<Answer, DbError> {
    let amount = match body["amount"].as_u64().filter(|a| *a <= MAX_SAFE) {
        None => {
            return Ok(problem(400, rules::GIFT_NOT_WHOLE));
        }
        Some(0) => return Ok(problem(400, rules::GIFT_NOTHING)),
        Some(amount) => amount,
    };
    let receiver = db
        .first(sql!(
            "SELECT username, name_key FROM accounts WHERE name_key = ?1",
            fold(&typed(body, "to"))
        ))
        .await?;
    let Some(receiver) = receiver else {
        return Ok(problem(400, rules::NO_FRIEND));
    };
    let (to, to_key) = (text(&receiver, "username"), text(&receiver, "name_key"));
    if to_key == giver.name_key {
        return Ok(problem(400, rules::GIFT_SELF));
    }
    // Taken only if there is enough: never below 0, even with the PC writing
    // too.
    let taken = db
        .first(sql!(
            "UPDATE accounts SET points = points - CAST(?1 AS INTEGER) \
             WHERE name_key = ?2 AND points >= CAST(?1 AS INTEGER) RETURNING points",
            amount,
            giver.name_key
        ))
        .await?;
    let Some(taken) = taken else {
        let row = db
            .first(sql!(
                "SELECT points FROM accounts WHERE name_key = ?1",
                giver.name_key
            ))
            .await?;
        let balance = row.map_or(0, |r| uint(&r, "points"));
        return Ok(problem(400, &rules::gift_too_much(balance)));
    };
    let message = rules::clean_message(&typed(body, "message"));
    let now = unix_now();
    let from = &giver.username;
    let mut record = json!({ "from": from, "to": to, "amount": amount, "at": now });
    if let Some(message) = &message {
        record["message"] = message.as_str().into();
    }
    let give = |key: &str| {
        sql!(
            "UPDATE accounts SET points = points + CAST(?1 AS INTEGER) WHERE name_key = ?2",
            amount,
            key
        )
    };
    let mut stmts = vec![
        give(&to_key),
        sql!(
            "INSERT INTO gifts (at, data) VALUES (CAST(?1 AS INTEGER), ?2)",
            now,
            record
        ),
        sql!(
            "INSERT INTO notices (name_key, text, at) VALUES (?1, ?2, CAST(?3 AS INTEGER))",
            to_key,
            rules::gift_notice(from, amount, message.as_deref()),
            now
        ),
    ];
    if site.get("wrapped_collect") != "0" {
        let tz = site.minutes_from_utc();
        let line = json!({ "k": "gift", "ts": now, "tz": tz, "f": from, "t": to, "n": amount });
        stmts.push(sql!(
            "INSERT INTO wrapped_lines (year, line, src) VALUES (CAST(?1 AS INTEGER), ?2, 'worker')",
            local_year(now, tz),
            line
        ));
    }
    if let Err(e) = db.change(stmts).await {
        // That was one transaction, so none of it happened: give the points
        // back instead of losing them.
        db.rows(give(&giver.name_key)).await?;
        return Err(e);
    }
    Ok(http::json(json!({ "points": uint(&taken, "points") })))
}

fn local_year(now: u64, minutes_from_utc: i64) -> i32 {
    Date::from_days((now as i64 + minutes_from_utc * 60).div_euclid(24 * 3600)).year
}

/// The other friends, to gift something to.
pub async fn names(db: &Db, me: &Account) -> Result<Answer, DbError> {
    let rows = db
        .rows(sql!(
            "SELECT username FROM accounts WHERE name_key <> ?1 ORDER BY name_key",
            me.name_key
        ))
        .await?;
    let names: Vec<_> = rows.iter().map(|r| text(r, "username")).collect();
    Ok(http::json(json!({ "names": names })))
}

pub async fn take_notices(db: &Db, me: &Account) -> Result<Answer, DbError> {
    let rows = db
        .rows(sql!(
            "SELECT id, text FROM notices WHERE name_key = ?1 ORDER BY id",
            me.name_key
        ))
        .await?;
    if let Some(last) = rows.last() {
        db.change(vec![sql!(
            "DELETE FROM notices WHERE name_key = ?1 AND id <= CAST(?2 AS INTEGER)",
            me.name_key,
            int(last, "id")
        )])
        .await?;
    }
    let notices: Vec<_> = rows.iter().map(|r| text(r, "text")).collect();
    Ok(http::json(json!({ "notices": notices })))
}

/// The running predictions, as the PC shows them (read-only here).
pub async fn predictions(db: &Db, me: &Account) -> Result<Answer, DbError> {
    let mut views = Vec::new();
    if !me.opted_out {
        let rows = db
            .rows(sql!("SELECT data FROM predictions ORDER BY id"))
            .await?;
        views = rows
            .iter()
            .filter_map(|r| serde_json::from_str::<Prediction>(&text(r, "data")).ok())
            .filter(|p| p.state.unresolved())
            .map(|p| p.view_for(&me.username))
            .collect();
    }
    Ok(http::json(json!({ "predictions": views })))
}

/// Wrapped, as the PC last worked it out.
pub async fn wrapped(
    db: &Db,
    site: &Site,
    request: &Request,
    account: Option<&Account>,
) -> Result<Answer, DbError> {
    let current = i64::from(local_year(unix_now(), site.minutes_from_utc()));
    let rows = db
        .rows(sql!(
            "SELECT DISTINCT year FROM wrapped_cache WHERE who = '' ORDER BY year DESC"
        ))
        .await?;
    let ready: Vec<i64> = rows.iter().map(|r| int(r, "year")).collect();
    let mut years = ready.clone();
    if !years.contains(&current) {
        years.insert(0, current);
    }
    let button = site.is("wrapped_button");
    let cached = async |year: i64, who: &str| -> Result<Option<Value>, DbError> {
        let row = db
            .first(sql!(
                "SELECT data FROM wrapped_cache WHERE year = CAST(?1 AS INTEGER) AND who = ?2",
                year,
                who
            ))
            .await?;
        Ok(row.and_then(|r| serde_json::from_str(&text(&r, "data")).ok()))
    };
    if !["", "0"].contains(&request.parameter("sample"))
        && let Some(sample) = cached(current, "#sample").await?
    {
        return Ok(http::json(json!({
            "summary": sample["summary"], "you": sample["you"], "years": years, "button": button,
        })));
    }
    let asked = request.parameter("year").parse().ok().filter(|y| *y != 0);
    let mut year = asked.unwrap_or(current);
    let mut summary = cached(year, "").await?;
    if summary.is_none()
        && let Some(&newest) = ready.first()
    {
        year = newest;
        summary = cached(year, "").await?;
    }
    let Some(summary) = summary else {
        return Ok(problem(
            404,
            "Wrapped isn't ready yet. It is, once Phil's PC was on for a while.",
        ));
    };
    let you = match account {
        Some(account) => cached(year, &account.name_key).await?,
        None => None,
    };
    Ok(http::json(json!({
        "summary": summary, "you": you, "years": years, "button": button,
    })))
}
