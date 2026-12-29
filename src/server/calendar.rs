//! The control panel's calendar API. The Worker has the same one under
//! `/admin/api/calendar`, for the admin page.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use super::AppState;
use crate::calendar::{self, Answer, Edit, Entry};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/calendar", get(all))
        .route("/api/calendar/categories/forget", post(forget_category))
        .route("/api/calendar/entries", post(add_entry))
        .route(
            "/api/calendar/entries/{id}",
            post(change_entry).delete(delete_entry),
        )
        .route("/api/calendar/free-days", post(set_free_days))
        .route(
            "/api/calendar/games/{id}",
            post(edit_game).delete(undo_edit),
        )
        .route("/api/calendar/leagues", post(add_league))
        .route("/api/calendar/leagues/look-up", post(look_up))
        .route(
            "/api/calendar/leagues/{id}",
            post(set_teams).delete(delete_league),
        )
        .route("/api/calendar/leagues/{id}/sync", post(sync))
        .route("/api/calendar/leagues/{id}/teams", post(league_teams))
        .route("/api/calendar/key", post(set_key))
}

fn done(result: Result<(), String>) -> Response {
    match result {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(message) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "error": message }))).into_response()
        }
    }
}

fn passed_on((status, body): Answer) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    (status, Json(body)).into_response()
}

/// Where the Worker answers.
fn site(state: &AppState) -> String {
    super::site_address(&state.settings).unwrap_or_default()
}

async fn all(State(state): State<AppState>) -> Response {
    shown(calendar::for_phil(&state.game.db()).await)
}

#[derive(Deserialize)]
struct Category {
    name: String,
}

async fn forget_category(State(state): State<AppState>, Json(req): Json<Category>) -> Response {
    done(calendar::forget_category(&state.game.db(), &req.name).await)
}

fn shown(result: Result<serde_json::Value, crate::db::DbError>) -> Response {
    match result {
        Ok(body) => Json(body).into_response(),
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn add_entry(State(state): State<AppState>, Json(entry): Json<Entry>) -> Response {
    done(calendar::add_entry(&state.game.db(), entry).await)
}

async fn change_entry(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(entry): Json<Entry>,
) -> Response {
    done(calendar::change_entry(&state.game.db(), &id, entry).await)
}

async fn delete_entry(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    done(calendar::delete_entry(&state.game.db(), &id).await)
}

#[derive(Deserialize)]
struct FreeDays {
    days: Vec<String>,
    free: bool,
}

async fn set_free_days(State(state): State<AppState>, Json(req): Json<FreeDays>) -> Response {
    done(calendar::set_free_days(&state.game.db(), &req.days, req.free).await)
}

async fn edit_game(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(edit): Json<Edit>,
) -> Response {
    done(calendar::edit_game(&state.game.db(), &id, edit).await)
}

async fn undo_edit(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    done(calendar::undo_edit(&state.game.db(), &id).await)
}

#[derive(Deserialize)]
struct League {
    link: String,
    #[serde(default)]
    teams: Vec<String>,
}

async fn look_up(State(state): State<AppState>, Json(req): Json<League>) -> Response {
    passed_on(calendar::look_up(&state.game.db(), &site(&state), &req.link).await)
}

async fn add_league(State(state): State<AppState>, Json(req): Json<League>) -> Response {
    passed_on(calendar::add_league(&state.game.db(), &site(&state), &req.link, &req.teams).await)
}

#[derive(Deserialize)]
struct Teams {
    teams: Vec<String>,
}

async fn set_teams(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<Teams>,
) -> Response {
    done(calendar::set_teams(&state.game.db(), &id, &req.teams).await)
}

async fn delete_league(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    done(calendar::delete_league(&state.game.db(), &id).await)
}

async fn sync(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    passed_on(calendar::sync(&state.game.db(), &site(&state), &id).await)
}

async fn league_teams(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    passed_on(calendar::league_teams(&state.game.db(), &site(&state), &id).await)
}

#[derive(Deserialize)]
struct Key {
    key: String,
}

async fn set_key(State(state): State<AppState>, Json(req): Json<Key>) -> Response {
    done(calendar::set_key(&state.game.db(), &req.key).await)
}
