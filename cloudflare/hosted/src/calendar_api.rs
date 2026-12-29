//! The calendar's requests. What they do is the app's own code
//! ([`calendar`](crate::calendar)), except what asks TheSportsDB
//! ([`sportsdb`](crate::sportsdb)).

use serde::Deserialize;
use serde_json::{Value, json};

use crate::calendar::{self, NO_LEAGUE, is_id};
use crate::date::unix_now;
use crate::db::{Db, DbError, Site};
use crate::http::{self, Answer, Request, done, problem, shown};
use crate::sportsdb::{self, SportsDb};
use crate::tokens::token_hash;
use crate::{sql, typed};

/// The PC's requests. The control panel can't pass Access, so it proves
/// itself with a one-time ticket whose hash it put into D1.
pub const FOR_PC: &str = "/api/calendar/run";

/// What friends see; empty before the new only-phil ran once.
pub async fn for_friends(db: &Db) -> Result<Answer, DbError> {
    match calendar::for_friends(db).await {
        Err(e) if e.tables_missing() => Ok(http::json(
            json!({ "entries": [], "games": [], "free_days": [] }),
        )),
        result => result.map(http::json),
    }
}

#[derive(Deserialize)]
struct FreeDays {
    days: Vec<String>,
    free: bool,
}

#[derive(Deserialize)]
struct Teams {
    teams: Vec<String>,
}

/// `/admin/api/calendar…`: the same requests as the control panel's
/// `/api/calendar…`. `path`: the parts after that.
pub async fn for_phil(
    db: &Db,
    site: &Site,
    request: &Request,
    path: &[&str],
) -> Result<Answer, DbError> {
    /// The request's JSON, or the refusal as the answer.
    macro_rules! sent {
        () => {
            match http::read(&request.body) {
                Ok(value) => value,
                Err(answer) => return Ok(answer),
            }
        };
    }
    let body = request.json();
    let answer = match (request.method.as_str(), path) {
        ("GET", []) => shown(calendar::for_phil(db).await),
        ("POST", ["categories", "forget"]) => {
            done(calendar::forget_category(db, &typed(&body, "name")).await)
        }
        ("POST", ["entries"]) => done(calendar::add_entry(db, sent!()).await),
        ("POST", ["entries", id]) => done(calendar::change_entry(db, id, sent!()).await),
        ("DELETE", ["entries", id]) => done(calendar::delete_entry(db, id).await),
        ("POST", ["free-days"]) => {
            let FreeDays { days, free } = sent!();
            done(calendar::set_free_days(db, &days, free).await)
        }
        ("POST", ["key"]) => done(calendar::set_key(db, &typed(&body, "key")).await),
        ("POST", ["games", id]) => done(calendar::edit_game(db, id, sent!()).await),
        ("DELETE", ["games", id]) => done(calendar::undo_edit(db, id).await),
        ("POST", ["leagues", "look-up"]) => match calendar::league_id(&typed(&body, "link")) {
            Ok(id) => look_up(site, &id).await,
            Err(e) => problem(400, &e),
        },
        ("POST", ["leagues"]) => add_league(db, site, &body).await,
        ("POST", ["leagues", id, "sync"]) if is_id(id) => sportsdb::sync_now(db, site, id).await?,
        ("POST", ["leagues", id, "teams"]) if is_id(id) => update_teams(db, site, id).await?,
        ("POST", ["leagues", id]) => {
            let Teams { teams } = sent!();
            done(calendar::set_teams(db, id, &teams).await)
        }
        ("DELETE", ["leagues", id]) => done(calendar::delete_league(db, id).await),
        _ => problem(404, "Not found."),
    };
    Ok(answer)
}

async fn look_up(site: &Site, id: &str) -> Answer {
    match sportsdb::look_up(&mut SportsDb::new(site), id).await {
        Ok(league) => http::json(league),
        Err(e) => e.answer(),
    }
}

async fn add_league(db: &Db, site: &Site, body: &Value) -> Answer {
    let id = match calendar::league_id(&typed(body, "link")) {
        Ok(id) => id,
        Err(e) => return problem(400, &e),
    };
    let teams = match &body["teams"] {
        Value::Null => Ok(Vec::new()),
        teams => serde_json::from_value(teams.clone()),
    };
    let teams = match teams.map(|t: Vec<String>| calendar::clean_teams(&t)) {
        Ok(Ok(teams)) => teams,
        Ok(Err(e)) => return problem(400, &e),
        Err(_) => return problem(400, "That request isn't valid."),
    };
    let league = match sportsdb::name(&mut SportsDb::new(site), &id).await {
        Ok(league) => league,
        Err(e) => return e.answer(),
    };
    match calendar::save_league(db, &id, &league.name, &league.sport, &teams).await {
        Ok(()) => http::json(json!({ "id": id })),
        e => done(e),
    }
}

/// Asks TheSportsDB for a league's teams and saves them: only when Phil
/// wants it.
async fn update_teams(db: &Db, site: &Site, id: &str) -> Result<Answer, DbError> {
    let teams = match sportsdb::teams(&mut SportsDb::new(site), id).await {
        Ok(teams) => teams,
        Err(e) => return Ok(e.answer()),
    };
    // No answer worth keeping otherwise: the list from before stays.
    if !teams.is_empty() {
        db.change(vec![sql!(
            "INSERT INTO calendar_teams (league_id, teams, at) \
             SELECT id, ?2, CAST(?3 AS INTEGER) FROM calendar_leagues WHERE id = ?1 \
             ON CONFLICT (league_id) DO UPDATE SET teams = excluded.teams, at = excluded.at",
            id,
            json!(teams),
            unix_now()
        )])
        .await?;
    }
    Ok(http::json(json!({ "teams": teams })))
}

/// [`FOR_PC`]: only these things can be done with a ticket.
pub async fn for_pc(db: &Db, request: &Request) -> Answer {
    let ticket = request.header("x-only-phil-ticket");
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if request.method != "POST" || ticket.len() != 64 || !ticket.bytes().all(hex) {
        return problem(403, "Not allowed.");
    }
    run_ticket(db, ticket, &request.json())
        .await
        .unwrap_or_else(|e| http::failed(&e))
}

async fn run_ticket(db: &Db, ticket: &str, body: &Value) -> Result<Answer, DbError> {
    let known = db
        .first(sql!(
            "DELETE FROM calendar_tickets WHERE token_hash = ?1 AND expires >= CAST(?2 AS INTEGER) \
             RETURNING token_hash",
            token_hash(ticket),
            unix_now()
        ))
        .await?;
    if known.is_none() {
        return Ok(problem(403, "Not allowed."));
    }
    let league = body["league"].as_str().unwrap_or_default();
    if !is_id(league) {
        return Ok(problem(400, NO_LEAGUE));
    }
    let site = db.site().await?;
    match body["do"].as_str().unwrap_or_default() {
        "name" => Ok(
            match sportsdb::name(&mut SportsDb::new(&site), league).await {
                Ok(league) => http::json(json!(league)),
                Err(e) => e.answer(),
            },
        ),
        "lookup" => Ok(look_up(&site, league).await),
        "teams" => update_teams(db, &site, league).await,
        "sync" => sportsdb::sync_now(db, &site, league).await,
        _ => Ok(problem(404, "Not found.")),
    }
}

/// The file for calendar apps; they can't log in.
pub async fn file(db: &Db, name: &str) -> Answer {
    match crate::ics::file(db, name, None).await {
        Ok(Some(calendar)) => {
            let kind = "text/calendar; charset=utf-8";
            Answer::new(200, kind, http::Body::Text(calendar)).header("cache-control", "no-cache")
        }
        Ok(None) => http::empty(404),
        Err(e) => http::failed(&e),
    }
}
