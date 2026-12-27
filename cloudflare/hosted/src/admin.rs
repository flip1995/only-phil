//! `/admin`: Phil's page for accounts, points, the calendar and the viewer
//! password, with the PC on or off. Its login is Cloudflare Access
//! ([`access`](crate::access)).

use serde_json::{Value, json};

use crate::access::{Access, Login};
use crate::accounts::{fold, forget};
use crate::date::unix_now;
use crate::db::{Db, DbError, Row, Site, int, text, uint};
use crate::http::{self, Answer, Body, Request, problem};
use crate::predictions::{AdminPrediction, Prediction};
use crate::rules::{self, LINK_VALID_SECS, MAX_GIVEN, NO_ACCOUNT};
use crate::tokens::{random_token, token_hash};
use crate::{NO_DATABASE, calendar_api, host, logins, pages, sql};

/// The page lists this many gifts (the newest).
const GIFTS: usize = 50;

pub async fn answer(db: &Db, request: &Request) -> Answer {
    let is_page = ["/admin", "/admin/"].contains(&request.path.as_str());
    let refuse = |status: u16, text: &str| match is_page {
        true => pages::admin_note(status, text),
        false => problem(status, text),
    };
    let site = match db.site().await {
        Ok(site) => site,
        Err(e) => {
            tracing::error!("{e}");
            return refuse(503, NO_DATABASE);
        }
    };
    let Some(access) = Access::from_site(&site) else {
        return refuse(
            503,
            "The admin page isn't set up yet. The documentation explains how (Admin page on the web).",
        );
    };
    let login = match access
        .check(request.header("cf-access-jwt-assertion"))
        .await
    {
        Ok(Some(login)) => login,
        Ok(None) => return refuse(403, "Not logged in with Cloudflare Access."),
        Err(e) => {
            tracing::error!("{e}");
            return refuse(
                503,
                "Couldn't check your login with Cloudflare Access. Try again in a moment.",
            );
        }
    };
    if !site.is("active") {
        return refuse(503, "Hosting is off: use the control panel on the PC.");
    }
    let reads = request.method == "GET";
    if is_page {
        if !reads && request.method != "HEAD" {
            return refuse(405, "Not allowed.");
        }
        return match host::file_type(pages::ADMIN_PAGE) {
            Some(_) => pages::admin(200, Body::File(pages::ADMIN_PAGE.into())),
            None => refuse(503, "This Worker was built without the admin page."),
        };
    }
    if !reads {
        // Access's cookie comes along with requests from other websites too:
        // only this page may change anything.
        if request.header("origin") != request.origin {
            return refuse(403, "Wrong Origin header.");
        }
        let kind = request.header("content-type").to_ascii_lowercase();
        if kind.split(';').next().map(str::trim) != Some("application/json") {
            return refuse(415, "Expected a JSON request.");
        }
    }
    api(db, &site, request, login).await.unwrap_or_else(|e| {
        tracing::error!("{e}");
        problem(500, &format!("Something went wrong: {e}"))
    })
}

async fn api(db: &Db, site: &Site, request: &Request, login: Login) -> Result<Answer, DbError> {
    let path = request.path.strip_prefix("/admin/api/").unwrap_or_default();
    let parts: Vec<&str> = path.split('/').collect();
    let body = request.json();
    match (request.method.as_str(), parts.as_slice()) {
        ("GET", ["data"]) => everything(db, site, login).await,
        ("POST", ["viewer-password"]) => logins::set_viewer_password(db, &body).await,
        (_, ["calendar", rest @ ..]) => calendar_api::for_phil(db, site, request, rest).await,
        (method @ ("POST" | "DELETE"), ["users", name, action @ ..]) => {
            let Some(name) = decoded(name) else {
                return Ok(problem(400, NO_ACCOUNT));
            };
            let key = fold(&name);
            match (method, action) {
                ("DELETE", []) => delete_account(db, &key).await,
                ("POST", ["blocked"]) => set_blocked(db, &key, &body).await,
                ("POST", ["points"]) => give_points(db, &key, &body).await,
                ("POST", ["password-link"]) => make_link(db, &key, request).await,
                _ => Ok(problem(404, "Not found.")),
            }
        }
        _ => Ok(problem(404, "Not found.")),
    }
}

/// Decodes `%C3%BC`; None: that's no text.
fn decoded(part: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(part.len());
    let mut rest = part.bytes();
    while let Some(b) = rest.next() {
        bytes.push(match b {
            b'%' => {
                let digit = |b: Option<u8>| char::from(b?).to_digit(16);
                (digit(rest.next())? * 16 + digit(rest.next())?) as u8
            }
            b => b,
        });
    }
    String::from_utf8(bytes).ok()
}

/// Everything the page shows.
async fn everything(db: &Db, site: &Site, login: Login) -> Result<Answer, DbError> {
    let rows = db
        .query(vec![
            sql!(
                "SELECT username, points, blocked, opted_out, created, hash <> '' AS has_password \
                 FROM accounts ORDER BY points DESC, name_key"
            ),
            sql!(
                "SELECT data FROM gifts ORDER BY id DESC LIMIT CAST(?1 AS INTEGER)",
                GIFTS
            ),
            sql!("SELECT COUNT(*) AS n FROM gifts"),
            sql!("SELECT data FROM predictions ORDER BY id DESC"),
        ])
        .await?;
    let users: Vec<Value> = rows[0]
        .iter()
        .map(|r| {
            json!({
                "username": text(r, "username"),
                "points": uint(r, "points"),
                "blocked": int(r, "blocked") != 0,
                "opted_out": int(r, "opted_out") != 0,
                "created": uint(r, "created"),
                "has_password": int(r, "has_password") != 0,
            })
        })
        .collect();
    let gifts: Vec<Value> = rows[1]
        .iter()
        .filter_map(|r| serde_json::from_str(&text(r, "data")).ok())
        .collect();
    let predictions: Vec<AdminPrediction> = rows[3]
        .iter()
        .filter_map(|r| serde_json::from_str::<Prediction>(&text(r, "data")).ok())
        .map(AdminPrediction::from)
        .collect();
    Ok(http::json(json!({
        "email": login.email,
        "viewer_password": !site.get("viewer_hash").is_empty(),
        "users": users,
        "gifts": gifts,
        "gift_count": rows[2].first().map_or(0, |r| int(r, "n")),
        "predictions": predictions,
    })))
}

/// The answer to a change of one account, from what its statement returned.
fn changed(rows: &[Row], answer: impl Fn(&Row) -> Value) -> Answer {
    match rows.first() {
        Some(row) => http::json(answer(row)),
        None => problem(400, NO_ACCOUNT),
    }
}

async fn set_blocked(db: &Db, key: &str, body: &Value) -> Result<Answer, DbError> {
    let Some(blocked) = body["blocked"].as_bool() else {
        return Ok(problem(400, "Expected blocked: true or false."));
    };
    let rows = db
        .change(vec![sql!(
            "UPDATE accounts SET blocked = CAST(?1 AS INTEGER) WHERE name_key = ?2 RETURNING name_key",
            u8::from(blocked),
            key
        )])
        .await?;
    Ok(changed(&rows[0], |_| json!({ "ok": true })))
}

/// The points are gone; bets stay in their pots.
async fn delete_account(db: &Db, key: &str) -> Result<Answer, DbError> {
    let mut stmts = vec![sql!(
        "DELETE FROM accounts WHERE name_key = ?1 RETURNING name_key",
        key
    )];
    stmts.extend(forget(key));
    let rows = db.change(stmts).await?;
    Ok(changed(&rows[0], |_| json!({ "ok": true })))
}

/// Gives points, or takes them (never below 0); the gift list shows what
/// really moved.
async fn give_points(db: &Db, key: &str, body: &Value) -> Result<Answer, DbError> {
    let amount = body["amount"].as_i64().unwrap_or(0);
    if amount == 0 || amount.unsigned_abs() > MAX_GIVEN.unsigned_abs() {
        return Ok(problem(400, &rules::bad_given()));
    }
    let now = unix_now();
    // In one transaction, the gift and the notice first: they need the old
    // balance.
    let n = "CAST(?1 AS INTEGER)";
    let moved = format!("CASE WHEN {n} > 0 THEN {n} ELSE MIN(points, -{n}) END");
    let taken = format!("({n} < 0 AND points > 0)");
    let rows = db
        .change(vec![
            sql!(
                format!(
                    "INSERT INTO gifts (at, data) SELECT CAST(?2 AS INTEGER), json_object( \
                       'from', '', 'to', username, 'amount', {moved}, 'at', CAST(?2 AS INTEGER), \
                       'dashboard', json('true'), 'taken', json(CASE WHEN {taken} THEN 'true' ELSE 'false' END)) \
                     FROM accounts WHERE name_key = ?3"
                ),
                amount,
                now,
                key
            ),
            sql!(
                format!(
                    "INSERT INTO notices (name_key, text, at) SELECT name_key, \
                       CASE WHEN {taken} THEN 'Phil took ' ELSE 'Phil gave you ' END || ({moved}) || ' ★.', \
                       CAST(?2 AS INTEGER) \
                     FROM accounts WHERE name_key = ?3"
                ),
                amount,
                now,
                key
            ),
            sql!(
                format!(
                    "UPDATE accounts SET points = MAX(0, points + {n}) WHERE name_key = ?2 RETURNING points"
                ),
                amount,
                key
            ),
        ])
        .await?;
    Ok(changed(
        &rows[2],
        |r| json!({ "points": uint(r, "points") }),
    ))
}

/// A one-time link for setting this account's password; replaces an earlier
/// one.
async fn make_link(db: &Db, key: &str, request: &Request) -> Result<Answer, DbError> {
    let token = random_token();
    let rows = db
        .query(vec![
            sql!(
                "DELETE FROM password_links WHERE name_key = ?1 OR expires < CAST(?2 AS INTEGER)",
                key,
                unix_now()
            ),
            sql!(
                "INSERT INTO password_links (token_hash, name_key, expires) \
                 SELECT ?1, name_key, CAST(?2 AS INTEGER) FROM accounts WHERE name_key = ?3 RETURNING name_key",
                token_hash(&token),
                unix_now() + LINK_VALID_SECS,
                key
            ),
        ])
        .await?;
    let path = format!("/password#{token}");
    let link = format!("{}{path}", request.origin);
    Ok(changed(&rows[1], |_| json!({ "link": link, "path": path })))
}
