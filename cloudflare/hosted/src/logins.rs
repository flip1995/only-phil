//! The viewer password, accounts and their logins.

use serde_json::{Value, json};

use crate::accounts::{clean_username, fold};
use crate::date::unix_now;
use crate::db::{Db, DbError, Row, Site, Stmt, int, text, uint};
use crate::http::{self, Answer, Request, problem};
use crate::passwords::{self, MIN_PASSWORD_CHARS, PBKDF2_ROUNDS};
use crate::tokens::{SESSION_IDLE_TIMEOUT, random_token, token_hash};
use crate::{host, rules, sql, typed};

pub const SESSION_COOKIE: &str = "op_session";
pub const ACCOUNT_COOKIE: &str = "op_account";
/// Logins last this long after their last use.
pub const IDLE_SECS: u64 = SESSION_IDLE_TIMEOUT.as_secs();
/// The last use is written down once a day.
const RENEW_SECS: u64 = 24 * 3600;

/// A friend logged in to an account.
pub struct Account {
    pub name_key: String,
    pub username: String,
    pub opted_out: bool,
    points: u64,
    blocked: bool,
    /// The login's token hash.
    pub login: String,
}

impl Account {
    fn from_row(r: &Row, login: String) -> Self {
        Self {
            name_key: text(r, "name_key"),
            username: text(r, "username"),
            opted_out: int(r, "opted_out") != 0,
            points: uint(r, "points"),
            blocked: int(r, "blocked") != 0,
            login,
        }
    }

    pub fn view(&self) -> Value {
        json!({
            "username": self.username,
            "points": self.points,
            "opted_out": self.opted_out,
            "blocked": self.blocked,
            // Predictions only run during streams.
            "can_buy": false,
            "buy_hint": rules::NO_STREAM_ASK,
            "buy_cost": rules::BUY_COST,
        })
    }
}

/// Whether a login last used at `used` counts; if it was some time ago, its
/// use is written down.
async fn still_valid(db: &Db, table: &str, hash: &str, used: u64) -> Result<bool, DbError> {
    let idle = unix_now().saturating_sub(used);
    if idle >= IDLE_SECS {
        return Ok(false);
    }
    if idle > RENEW_SECS {
        let renew = format!(
            "UPDATE {table} SET last_used = MAX(last_used, CAST(?1 AS INTEGER)) WHERE token_hash = ?2"
        );
        db.rows(sql!(renew, unix_now(), hash)).await?;
    }
    Ok(true)
}

pub async fn valid_viewer(db: &Db, token: &str) -> Result<bool, DbError> {
    if token.is_empty() {
        return Ok(false);
    }
    let hash = token_hash(token);
    let row = db
        .first(sql!(
            "SELECT last_used FROM viewer_sessions WHERE token_hash = ?1",
            hash
        ))
        .await?;
    match row {
        Some(r) => still_valid(db, "viewer_sessions", &hash, uint(&r, "last_used")).await,
        None => Ok(false),
    }
}

pub async fn account_of(db: &Db, token: &str) -> Result<Option<Account>, DbError> {
    if token.is_empty() {
        return Ok(None);
    }
    let hash = token_hash(token);
    let row = db
        .first(sql!(
            "SELECT a.*, l.last_used AS login_used FROM logins l \
             JOIN accounts a ON a.name_key = l.name_key WHERE l.token_hash = ?1",
            hash
        ))
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let valid = still_valid(db, "logins", &hash, uint(&row, "login_used")).await?;
    Ok(valid.then(|| Account::from_row(&row, hash)))
}

// ---------- Passwords ----------

fn too_short(password: &str) -> bool {
    password.chars().count() < MIN_PASSWORD_CHARS
}

pub async fn hash_password(password: &str) -> Result<String, DbError> {
    let salt: [u8; 16] = rand::random();
    let hash = host::pbkdf2(password, &salt, PBKDF2_ROUNDS)
        .await
        .map_err(DbError::Sql)?;
    Ok(passwords::stored(&salt, PBKDF2_ROUNDS, &hash))
}

async fn verify_password(password: &str, stored: &str) -> bool {
    // Cloudflare allows no more rounds.
    let parts = passwords::parse(stored).filter(|(rounds, ..)| *rounds <= PBKDF2_ROUNDS);
    let Some((rounds, salt, expected)) = parts else {
        return false;
    };
    let actual = host::pbkdf2(password, &salt, rounds).await;
    actual.is_ok_and(|actual| passwords::same(&actual, &expected))
}

/// Refuses while there are too many failed logins from this address, or from
/// everywhere.
async fn must_wait(db: &Db, ip: &str) -> Result<Option<Answer>, DbError> {
    let now = unix_now();
    let rows = db
        .query(vec![
            sql!(
                "SELECT at FROM login_failures WHERE ip = ?1 AND at > CAST(?2 AS INTEGER) \
                 ORDER BY at DESC LIMIT 5",
                ip,
                now - 600
            ),
            sql!(
                "SELECT COUNT(*) AS n, MIN(at) AS oldest FROM login_failures WHERE at > CAST(?1 AS INTEGER)",
                now - 60
            ),
        ])
        .await?;
    let until = match (rows[0].get(4), rows[1].first()) {
        (Some(fifth), _) => uint(fifth, "at") + 600,
        (_, Some(all)) if int(all, "n") >= 30 => uint(all, "oldest") + 60,
        _ => return Ok(None),
    };
    let wait = until.saturating_sub(now);
    Ok(Some(problem(429, &rules::too_many_attempts(wait))))
}

async fn failed(db: &Db, ip: &str) -> Result<(), DbError> {
    let now = unix_now();
    db.query(vec![
        sql!(
            "INSERT INTO login_failures (ip, at) VALUES (?1, CAST(?2 AS INTEGER))",
            ip,
            now
        ),
        sql!(
            "DELETE FROM login_failures WHERE at < CAST(?1 AS INTEGER)",
            now - 3600
        ),
    ])
    .await
    .map(|_| ())
}

fn forget_failures(ip: &str) -> Stmt {
    sql!("DELETE FROM login_failures WHERE ip = ?1", ip)
}

// ---------- Logging in ----------

pub async fn viewer_login(
    db: &Db,
    site: &Site,
    request: &Request,
    body: &Value,
) -> Result<Answer, DbError> {
    let ip = request.ip();
    if let Some(refusal) = must_wait(db, ip).await? {
        return Ok(refusal);
    }
    let hash = site.get("viewer_hash");
    if hash.is_empty() {
        return Ok(problem(503, rules::NO_PASSWORD_YET));
    }
    if !verify_password(&typed(body, "password"), hash).await {
        failed(db, ip).await?;
        return Ok(problem(401, rules::WRONG_PASSWORD));
    }
    let token = random_token();
    db.change(vec![
        forget_failures(ip),
        sql!(
            "INSERT INTO viewer_sessions (token_hash, last_used) VALUES (?1, CAST(?2 AS INTEGER))",
            token_hash(&token),
            unix_now()
        ),
    ])
    .await?;
    Ok(http::json(json!({ "ok": true })).cookie(SESSION_COOKIE, &token, IDLE_SECS))
}

fn new_login(name_key: &str, token: &str) -> Stmt {
    sql!(
        "INSERT INTO logins (token_hash, name_key, last_used) VALUES (?1, ?2, CAST(?3 AS INTEGER))",
        token_hash(token),
        name_key,
        unix_now()
    )
}

fn find_account(name_key: &str) -> Stmt {
    sql!("SELECT * FROM accounts WHERE name_key = ?1", name_key)
}

fn logged_in(row: &Row, token: &str) -> Answer {
    let account = Account::from_row(row, String::new());
    http::json(json!({ "account": account.view() })).cookie(ACCOUNT_COOKIE, token, IDLE_SECS)
}

pub async fn create_account(db: &Db, request: &Request, body: &Value) -> Result<Answer, DbError> {
    if let Some(refusal) = must_wait(db, request.ip()).await? {
        return Ok(refusal);
    }
    let name = match clean_username(&typed(body, "username")) {
        Ok(name) => name,
        Err(e) => return Ok(problem(400, &e)),
    };
    let password = typed(body, "password");
    if too_short(&password) {
        return Ok(problem(400, &rules::short_password()));
    }
    let key = fold(&name);
    let taken = || problem(400, &rules::name_taken(&name));
    if db.first(find_account(&key)).await?.is_some() {
        return Ok(taken());
    }
    let hash = hash_password(&password).await?;
    let created = db
        .first(sql!(
            "INSERT INTO accounts (name_key, username, hash, points, blocked, opted_out, created) \
             VALUES (?1, ?2, ?3, 0, 0, 0, CAST(?4 AS INTEGER)) ON CONFLICT (name_key) DO NOTHING RETURNING *",
            key,
            name,
            hash,
            unix_now()
        ))
        .await?;
    let Some(row) = created else {
        return Ok(taken());
    };
    let token = random_token();
    db.change(vec![new_login(&key, &token)]).await?;
    Ok(logged_in(&row, &token))
}

pub async fn account_login(db: &Db, request: &Request, body: &Value) -> Result<Answer, DbError> {
    let ip = request.ip();
    if let Some(refusal) = must_wait(db, ip).await? {
        return Ok(refusal);
    }
    let row = db
        .first(find_account(&fold(&typed(body, "username"))))
        .await?;
    let password = typed(body, "password");
    let row = match row {
        Some(row) if verify_password(&password, &text(&row, "hash")).await => row,
        _ => {
            failed(db, ip).await?;
            return Ok(problem(401, rules::WRONG_LOGIN));
        }
    };
    let token = random_token();
    let stmts = vec![
        forget_failures(ip),
        new_login(&text(&row, "name_key"), &token),
    ];
    db.change(stmts).await?;
    Ok(logged_in(&row, &token))
}

pub async fn log_out(db: &Db, token: &str) -> Result<Answer, DbError> {
    if !token.is_empty() {
        db.change(vec![sql!(
            "DELETE FROM logins WHERE token_hash = ?1",
            token_hash(token)
        )])
        .await?;
    }
    Ok(http::json(json!({ "ok": true })).cookie(ACCOUNT_COOKIE, "", 0))
}

// ---------- Password links ----------

/// The account a link is for (name and key), if it still works.
async fn link_account(db: &Db, token: &str) -> Result<Option<(String, String)>, DbError> {
    let row = db
        .first(sql!(
            "SELECT a.username, a.name_key FROM password_links p JOIN accounts a ON a.name_key = p.name_key \
             WHERE p.token_hash = ?1 AND p.expires >= CAST(?2 AS INTEGER)",
            token_hash(token),
            unix_now()
        ))
        .await?;
    Ok(row.map(|r| (text(&r, "username"), text(&r, "name_key"))))
}

pub async fn show_link(db: &Db, body: &Value) -> Result<Answer, DbError> {
    Ok(match link_account(db, &typed(body, "token")).await? {
        Some((username, _)) => http::json(json!({ "username": username })),
        None => problem(400, rules::LINK_INVALID),
    })
}

/// Sets the password, ends the account's other logins and logs it in here.
pub async fn use_link(db: &Db, body: &Value) -> Result<Answer, DbError> {
    let link = typed(body, "token");
    let Some((username, key)) = link_account(db, &link).await? else {
        return Ok(problem(400, rules::LINK_INVALID));
    };
    let password = typed(body, "password");
    if too_short(&password) {
        return Ok(problem(400, &rules::short_password()));
    }
    let token = random_token();
    db.change(vec![
        sql!(
            "UPDATE accounts SET hash = ?1 WHERE name_key = ?2",
            hash_password(&password).await?,
            key
        ),
        sql!("DELETE FROM logins WHERE name_key = ?1", key),
        new_login(&key, &token),
        sql!(
            "DELETE FROM password_links WHERE token_hash = ?1",
            token_hash(&link)
        ),
    ])
    .await?;
    Ok(http::json(json!({ "username": username })).cookie(ACCOUNT_COOKIE, &token, IDLE_SECS))
}

/// The admin page sets a new viewer password: everybody has to log in again.
pub async fn set_viewer_password(db: &Db, body: &Value) -> Result<Answer, DbError> {
    let password = body["password"].as_str().unwrap_or_default();
    if too_short(password) {
        return Ok(problem(400, &passwords::short_viewer_password()));
    }
    db.change(vec![
        crate::db::set_site("viewer_hash", hash_password(password).await?),
        sql!("DELETE FROM viewer_sessions"),
    ])
    .await?;
    Ok(http::json(json!({ "ok": true })))
}
