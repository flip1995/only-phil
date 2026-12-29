//! only-phil's site while the PC is off (hosted mode), as a Cloudflare
//! Worker.
//!
//! The app builds this as WebAssembly (`build.rs`) and uploads it ("Set up
//! hosting" in the control panel) with the web pages and the D1 database
//! bound as `DB`. While the PC answers, `js/worker.js` passes every request
//! on unchanged. While it doesn't, this answers from D1: logging in,
//! accounts, gifts, notices, predictions (read-only), the calendar,
//! notifications and Wrapped. No streams.
//!
//! What the PC does too is not written twice: the files below with a path
//! are the app's own. `host.js` is the connection to Cloudflare.
//!
//! Two schedules run it by itself: the nightly calendar update
//! ([`sportsdb`]) and the reminders before calendar entries ([`push`]).
//! `/admin` is always answered here, with the PC on or off ([`admin`]), and
//! so are the calendar's questions to TheSportsDB.

mod access;
mod admin;
mod calendar_api;
mod db;
mod host;
mod http;
mod logins;
mod pages;
mod points;
mod sportsdb;

// ---------- Shared with the app ----------
// It uses more of them than the Worker.

#[allow(dead_code)]
#[path = "../../../src/game/accounts.rs"]
mod accounts;
#[allow(dead_code)]
#[path = "../../../src/calendar.rs"]
mod calendar;
#[allow(dead_code)]
#[path = "../../../src/net/date.rs"]
pub mod date;
#[allow(dead_code)]
#[path = "../../../src/ics.rs"]
mod ics;
#[allow(dead_code)]
#[path = "../../../src/auth/passwords.rs"]
mod passwords;
#[allow(dead_code)]
#[path = "../../../src/game/predictions.rs"]
mod predictions;
#[allow(dead_code)]
#[path = "../../../src/push/mod.rs"]
mod push;
#[allow(dead_code)]
#[path = "../../../src/game/ranking.rs"]
mod ranking;
#[allow(dead_code)]
#[path = "../../../src/game/rules.rs"]
mod rules;
#[path = "../../../src/auth/tokens.rs"]
mod tokens;

/// Where the shared files expect each other.
mod auth {
    pub use crate::passwords::*;
    pub use crate::tokens::*;
}
mod net {
    pub use crate::date;
}

use db::{Db, DbError, Site};
use http::{Answer, Request};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

/// Reminders per run: each takes CPU time, and the free plan gives a run 10 ms.
const REMINDERS_PER_RUN: usize = 5;

const OFFLINE: &str = "Phil's PC is off. This works again when it's on.";
const NO_DATABASE: &str = "The database doesn't answer. Try again in a moment.";

#[wasm_bindgen(start)]
fn start() {
    host::log_problems();
}

/// Whether the Worker answers this itself, also while the PC is on.
#[wasm_bindgen]
pub fn always_ours(path: &str) -> bool {
    path == "/admin" || path.starts_with("/admin/") || path == calendar_api::FOR_PC
}

/// Answers a request. `request`: see [`Request`]; for the result see
/// [`Answer::into_js`].
#[wasm_bindgen]
pub async fn handle(d1: JsValue, request: String) -> Result<js_sys::Array, JsValue> {
    let request: Request = serde_json::from_str(&request).map_err(|e| e.to_string())?;
    let db = Db::new(d1);
    let answer = if request.path == calendar_api::FOR_PC {
        calendar_api::for_pc(&db, &request).await
    } else if always_ours(&request.path) {
        admin::answer(&db, &request).await
    } else {
        site(&db, &request).await
    };
    Ok(answer.into_js())
}

/// A scheduled run. `time`: Unix milliseconds.
#[wasm_bindgen]
pub async fn scheduled(d1: JsValue, cron: String, time: f64) -> Result<(), JsValue> {
    let db = Db::new(d1);
    // Every minute: reminders. The other schedule is the nightly update.
    let result = match cron.as_str() {
        "* * * * *" => push::remind(&db, None, REMINDERS_PER_RUN).await,
        _ => sportsdb::nightly(&db, (time / 1000.0) as u64).await,
    };
    match result {
        // Before the new only-phil ran once.
        Err(e) if !e.tables_missing() => Err(e.to_string().into()),
        _ => Ok(()),
    }
}

/// Answers as the PC would, from D1.
async fn site(db: &Db, request: &Request) -> Answer {
    let site = db.site().await.unwrap_or_default();
    if !site.is("active") {
        return pages::offline(request);
    }
    match request.path.as_str() {
        path if path.starts_with("/api/") => match api(db, &site, request).await {
            Ok(answer) => answer,
            Err(e) => {
                tracing::error!("{e}");
                http::problem(500, &format!("Something went wrong: {e}"))
            }
        },
        path if path.starts_with("/calendar/") => {
            calendar_api::file(db, &path["/calendar/".len()..]).await
        }
        "/" | "/index.html" | "/password" => pages::page("/index.html", request),
        "/wrapped" | "/wrapped/" => pages::page("/wrapped.html", request),
        path => pages::asset(path),
    }
}

async fn api(db: &Db, site: &Site, request: &Request) -> Result<Answer, DbError> {
    let path = request.path.as_str();
    let route = (request.method.as_str(), path);
    let session = request.cookie(logins::SESSION_COOKIE);
    let login = request.cookie(logins::ACCOUNT_COOKIE);
    let viewer = logins::valid_viewer(db, session).await?;
    let account = match viewer {
        true => logins::account_of(db, login).await?,
        false => None,
    };
    let body = request.json();

    match route {
        ("GET", "/api/session") => {
            let mut answer = http::json(json!({
                "authenticated": viewer,
                "wrapped_button": site.is("wrapped_button"),
                "offline": true,
            }));
            if viewer {
                answer = answer.cookie(logins::SESSION_COOKIE, session, logins::IDLE_SECS);
            }
            if account.is_some() {
                answer = answer.cookie(logins::ACCOUNT_COOKIE, login, logins::IDLE_SECS);
            }
            return Ok(answer);
        }
        ("POST", "/api/login") => return logins::viewer_login(db, site, request, &body).await,
        ("POST", "/api/password-link") => return logins::show_link(db, &body).await,
        ("POST", "/api/password-link/use") => return logins::use_link(db, &body).await,
        ("POST", "/api/account/logout") => return logins::log_out(db, login).await,
        _ => {}
    }
    if !viewer {
        return Ok(http::empty(401));
    }
    match route {
        ("GET", "/api/calendar") => return calendar_api::for_friends(db).await,
        ("GET", "/api/calendar/link") => {
            let name_key = account.map(|a| a.name_key).unwrap_or_default();
            return Ok(http::shown(ics::link(db, &name_key).await));
        }
        ("GET", "/api/account") => {
            return Ok(http::json(json!({ "account": account.map(|a| a.view()) })));
        }
        ("POST", "/api/account/create") => return logins::create_account(db, request, &body).await,
        ("POST", "/api/account/login") => return logins::account_login(db, request, &body).await,
        ("GET", "/api/wrapped") => {
            return points::wrapped(db, site, request, account.as_ref()).await;
        }
        _ => {}
    }

    let Some(account) = account else {
        return Ok(http::problem(401, rules::LOG_IN_FIRST));
    };
    match route {
        ("GET", "/api/calendar/mine") => {
            return Ok(http::shown(calendar::mine(db, &account.name_key).await));
        }
        ("POST", "/api/calendar/mine") => {
            return Ok(match http::read(&request.body) {
                Ok(mine) => http::done(calendar::set_mine(db, &account.name_key, &mine).await),
                Err(answer) => answer,
            });
        }
        ("POST", "/api/account/gift") => return points::gift(db, site, &account, &body).await,
        ("GET", "/api/accounts/names") => return points::names(db, &account).await,
        ("POST", "/api/account/notices") => return points::take_notices(db, &account).await,
        ("GET", "/api/ranking") => {
            let (now, minutes) = (date::unix_now(), site.minutes_from_utc());
            let ranking = ranking::show(db, &account.name_key, now, minutes).await;
            return Ok(http::shown(ranking));
        }
        ("POST", "/api/ranking") => {
            return Ok(match body["hidden"].as_bool() {
                Some(hidden) => http::done(ranking::hide(db, &account.name_key, hidden).await),
                None => http::problem(400, "That request isn't valid."),
            });
        }
        ("GET", "/api/predictions") => return points::predictions(db, &account).await,
        _ => {}
    }
    if let Some(action) = path.strip_prefix("/api/push")
        && let Some(answer) = notifications(db, request, action, session, account).await
    {
        return Ok(answer);
    }
    Ok(http::problem(503, OFFLINE))
}

/// `/api/push…`; None: no such request.
async fn notifications(
    db: &Db,
    request: &Request,
    action: &str,
    session: &str,
    account: logins::Account,
) -> Option<Answer> {
    let browser = push::Browser {
        session: tokens::token_hash(session),
        login: account.login,
        name_key: account.name_key,
    };
    Some(match (request.method.as_str(), action) {
        ("GET", "") => http::shown(push::info(db, &browser).await),
        ("POST", "") => match http::read(&request.body) {
            Ok(address) => http::done(push::subscribe(db, address, &browser).await),
            Err(answer) => answer,
        },
        ("POST", "/choices") => match http::read(&request.body) {
            Ok(choices) => http::done(push::choose(db, choices, &browser).await),
            Err(answer) => answer,
        },
        ("POST", "/off") => http::done(push::unsubscribe(db, &browser).await),
        ("POST", "/test") => http::done(push::test(db, &browser).await),
        _ => return None,
    })
}

/// A text the page sent; "" if there's none.
fn typed(body: &Value, name: &str) -> String {
    match &body[name] {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
