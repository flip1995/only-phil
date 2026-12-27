//! The streamer's control panel. Bound to localhost only and has no password,
//! so it must defend against other websites talking to it through the browser
//! (DNS rebinding and cross-site requests).

use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use super::AppState;
use super::assets;
use crate::auth;
use crate::config::{BrowserProxy, ProxyScope, SettingsUpdate};
use crate::media::registry::Monitor;
use crate::media::{StreamId, StreamQuality};
use crate::platform::{self, AudioChoice, SourceSpec};

pub fn router(state: AppState, port: u16) -> Router {
    Router::new()
        .route("/api/sources", get(sources))
        .route("/api/streams", get(streams).post(add_stream))
        .route("/api/streams/{id}", delete(remove_stream))
        .route("/api/streams/{id}/monitor", post(set_monitor))
        .route("/api/streams/{id}/audio-source", post(set_audio_source))
        .route("/api/streams/{id}/quality", post(set_quality))
        .route("/api/streams/{id}/name", post(rename_stream))
        .route("/api/wrapped", get(wrapped_years))
        .route("/api/wrapped/{year}", delete(delete_wrapped_year))
        .route("/api/users", get(users))
        .route("/api/users/{name}", delete(delete_user))
        .route("/api/users/{name}/blocked", post(set_user_blocked))
        .route("/api/users/{name}/password-link", post(password_link))
        .route("/api/users/{name}/points", post(give_user_points))
        .route("/api/gifts", get(gifts))
        .route("/api/notifications", get(notifications))
        .route("/api/predictions", get(predictions).post(create_prediction))
        .route("/api/predictions/{id}/lock", post(lock_prediction))
        .route("/api/predictions/{id}/resolve", post(resolve_prediction))
        .route("/api/predictions/{id}/cancel", post(cancel_prediction))
        .route("/api/predictions/{id}/refund", post(refund_prediction))
        .route("/api/audio-sessions", get(audio_sessions))
        .route("/api/password", post(set_password))
        .route("/api/settings", get(settings).post(update_settings))
        .route("/api/status", get(status))
        .route("/api/quit", post(quit))
        .route("/api/audio", get(audio))
        .route("/api/autostart", get(autostart).post(set_autostart))
        .route("/api/stream-profile", get(stream_profile))
        .route("/api/stream-profile/setup", post(setup_stream_profile))
        .route("/api/stream-profile/reset", post(reset_stream_profile))
        .route("/api/stream-profile/proxy", post(set_browser_proxy))
        .route("/api/network", get(network))
        .route("/api/connection-test", get(connection_test))
        .route("/api/tunnel/reinstall", post(reinstall_cloudflared))
        .route("/api/dyndns/test", post(test_dyndns))
        .route("/api/cloudflare/check-usage", post(check_usage))
        .route("/api/hosting", get(hosting))
        .route("/api/hosting/setup", post(setup_hosting))
        .route("/api/hosting/local", post(hosting_to_local))
        .route("/api/hosting/deploy", post(redeploy_hosting))
        .merge(super::calendar::routes())
        .fallback(static_file)
        .layer(middleware::from_fn(move |req: Request, next: Next| {
            guard(port, req, next)
        }))
        .with_state(state)
}

async fn guard(port: u16, req: Request, next: Next) -> Response {
    if let Err(reason) = check_request(port, req.method(), req.headers()) {
        tracing::warn!("rejected control panel request: {reason}");
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    next.run(req).await
}

/// The rules that keep other websites out of the control panel.
fn check_request(port: u16, method: &Method, headers: &HeaderMap) -> Result<(), &'static str> {
    let allowed_hosts = [
        format!("localhost:{port}"),
        format!("127.0.0.1:{port}"),
        format!("[::1]:{port}"),
    ];
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    if !host.is_some_and(|h| allowed_hosts.iter().any(|a| a == h)) {
        return Err("wrong Host header");
    }
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return Ok(());
    }
    // Requests that change something must be JSON: a foreign website can only
    // send those after a CORS preflight, which we never approve.
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok());
    if !content_type.is_some_and(|c| c.starts_with("application/json")) {
        return Err("expected a JSON request");
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let origin = origin.to_str().unwrap_or_default();
        if !allowed_hosts
            .iter()
            .any(|a| origin == format!("http://{a}"))
        {
            return Err("wrong Origin header");
        }
    }
    Ok(())
}

async fn static_file(uri: Uri) -> Response {
    match uri.path().trim_start_matches('/') {
        "" | "index.html" => assets::serve("control.html"),
        path => assets::serve(path),
    }
}

async fn sources() -> Json<serde_json::Value> {
    let sources = tokio::task::spawn_blocking(platform::list_sources)
        .await
        .unwrap_or_default();
    Json(json!({ "sources": sources }))
}

/// How many browsers get notifications.
async fn notifications(State(state): State<AppState>) -> Response {
    match crate::push::devices(&state.game.db()).await {
        Ok(devices) => Json(json!({ "devices": devices })).into_response(),
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn streams(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({
        "streams": state.registry.details(),
        "online": state.registry.online(),
        "names": state.settings.get().stream_names,
    }))
}

#[derive(Deserialize)]
struct AddStream {
    source: SourceSpec,
    /// What viewers (and Wrapped) call it; empty or missing: the source's title.
    #[serde(default)]
    name: String,
}

/// Remembers a stream name for the dashboard's list and returns the spelling
/// to use (an earlier name wins over a different case).
fn remembered_name(state: &AppState, name: &str) -> String {
    match state.settings.update(|s| s.remember_stream_name(name)) {
        Ok(name) => name,
        Err(e) => {
            tracing::warn!("couldn't remember the stream name: {e:#}");
            name.trim().to_owned()
        }
    }
}

async fn add_stream(State(state): State<AppState>, Json(req): Json<AddStream>) -> Response {
    let result = tokio::task::spawn_blocking(move || {
        let title = platform::title_of(&req.source)
            .ok_or_else(|| anyhow::anyhow!("this source is no longer available"))?;
        let quality = state.settings.get().stream_quality;
        let mut info = state.registry.add(req.source, title, quality)?;
        let name = remembered_name(&state, &req.name);
        if !name.is_empty()
            && let Some(title) = state.registry.rename(info.id, &name)
        {
            info.title = title;
        }
        Ok::<_, anyhow::Error>(info)
    })
    .await;
    match result {
        Ok(Ok(info)) => Json(json!({ "stream": info })).into_response(),
        Ok(Err(e)) => error(StatusCode::BAD_REQUEST, &format!("{e:#}")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Changes how a stream is sent, live. The choice also becomes the default
/// for streams added later.
async fn set_quality(
    State(state): State<AppState>,
    Path(id): Path<StreamId>,
    Json(quality): Json<StreamQuality>,
) -> Response {
    let Some(quality) = state.registry.set_quality(id, quality) else {
        return error(StatusCode::NOT_FOUND, "no such stream");
    };
    if let Err(e) = state.settings.update(|s| s.stream_quality = quality) {
        tracing::warn!("couldn't remember the stream quality: {e:#}");
    }
    Json(json!({ "quality": quality })).into_response()
}

/// Years with Wrapped data, and their sizes.
async fn wrapped_years(State(state): State<AppState>) -> Response {
    let db = state.game.db();
    match crate::wrapped::year_sizes(&db).await {
        Ok(sizes) => {
            let years: Vec<_> = sizes
                .into_iter()
                .map(|(year, lines, bytes)| json!({ "year": year, "lines": lines, "bytes": bytes }))
                .collect();
            let place = if db.is_hosted() {
                "Cloudflare D1 (hosted mode)".to_owned()
            } else {
                state
                    .settings
                    .data_dir()
                    .join(crate::db::LOCAL_FILE)
                    .display()
                    .to_string()
            };
            Json(json!({ "years": years, "folder": place })).into_response()
        }
        Err(e) => error(StatusCode::SERVICE_UNAVAILABLE, &e.to_string()),
    }
}

async fn delete_wrapped_year(State(state): State<AppState>, Path(year): Path<i32>) -> Response {
    match crate::wrapped::delete_year(&state.game.db(), year).await {
        Ok(_) => Json(json!({ "ok": true })).into_response(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Couldn't delete it: {e}"),
        ),
    }
}

// ---------- Accounts and predictions ----------

fn respond(result: Result<(), String>) -> Response {
    match result {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(message) => error(StatusCode::BAD_REQUEST, &message),
    }
}

/// Friends with accounts: points, blocked, online now.
/// Every gift between friends, newest first.
async fn gifts(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({ "gifts": state.game.gifts() }))
}

async fn users(State(state): State<AppState>) -> Json<serde_json::Value> {
    let online = state.registry.online().into_iter().flatten().collect();
    Json(json!({ "users": state.game.users(&online) }))
}

#[derive(Deserialize)]
struct SetBlocked {
    blocked: bool,
}

/// Takes away (or gives back) buying predictions.
async fn set_user_blocked(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(req): Json<SetBlocked>,
) -> Response {
    respond(state.game.set_blocked(&name, req.blocked))
}

/// A one-time link with which the friend sets their own password (Phil
/// never sees it). Replaces an earlier link for the account.
async fn password_link(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    match state.game.password_link(&name) {
        Ok(token) => {
            let path = format!("/password#{token}");
            let site = super::site_address(&state.settings);
            Json(json!({
                "link": site.map(|s| format!("{s}{path}")),
                "path": path,
            }))
            .into_response()
        }
        Err(e) => error(StatusCode::BAD_REQUEST, &e),
    }
}

#[derive(Deserialize)]
struct GivePoints {
    /// Negative: take points away.
    amount: i64,
}

/// Phil gives a friend points (or takes some).
async fn give_user_points(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(req): Json<GivePoints>,
) -> Response {
    match state.game.give_points(&name, req.amount) {
        Ok(points) => Json(json!({ "points": points })).into_response(),
        Err(e) => error(StatusCode::BAD_REQUEST, &e),
    }
}

async fn delete_user(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    respond(state.game.delete(&name))
}

/// Every prediction, newest first (running ones included).
async fn predictions(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({
        "predictions": state.game.history(),
        // Predictions run during streams only.
        "streaming": state.game.streaming(),
    }))
}

#[derive(Deserialize)]
struct NewPrediction {
    question: String,
    answers: Vec<String>,
}

async fn create_prediction(
    State(state): State<AppState>,
    Json(req): Json<NewPrediction>,
) -> Response {
    match state
        .game
        .create(&crate::game::Actor::Phil, &req.question, &req.answers, None)
    {
        Ok(id) => Json(json!({ "id": id })).into_response(),
        Err(message) => error(StatusCode::BAD_REQUEST, &message),
    }
}

async fn lock_prediction(State(state): State<AppState>, Path(id): Path<u64>) -> Response {
    respond(state.game.lock(&crate::game::Actor::Phil, id))
}

#[derive(Deserialize)]
struct ResolvePrediction {
    winner: usize,
}

async fn resolve_prediction(
    State(state): State<AppState>,
    Path(id): Path<u64>,
    Json(req): Json<ResolvePrediction>,
) -> Response {
    respond(
        state
            .game
            .resolve(&crate::game::Actor::Phil, id, req.winner),
    )
}

async fn cancel_prediction(State(state): State<AppState>, Path(id): Path<u64>) -> Response {
    respond(state.game.cancel(&crate::game::Actor::Phil, id))
}

/// Undoes a resolved prediction (e.g. a friend resolved their own prediction
/// unfairly).
async fn refund_prediction(State(state): State<AppState>, Path(id): Path<u64>) -> Response {
    respond(state.game.refund(id))
}

#[derive(Deserialize)]
struct RenameStream {
    name: String,
}

/// Names a stream for the viewers (their tab title); empty = the window title.
async fn rename_stream(
    State(state): State<AppState>,
    Path(id): Path<StreamId>,
    Json(req): Json<RenameStream>,
) -> Response {
    let name = remembered_name(&state, &req.name);
    match state.registry.rename(id, &name) {
        Some(title) => Json(json!({ "title": title })).into_response(),
        None => error(StatusCode::NOT_FOUND, "no such stream"),
    }
}

async fn remove_stream(State(state): State<AppState>, Path(id): Path<StreamId>) -> Response {
    let removed = tokio::task::spawn_blocking(move || state.registry.remove(id))
        .await
        .unwrap_or(false);
    if removed {
        Json(json!({ "ok": true })).into_response()
    } else {
        error(StatusCode::NOT_FOUND, "no such stream")
    }
}

async fn set_monitor(
    State(state): State<AppState>,
    Path(id): Path<StreamId>,
    Json(monitor): Json<MonitorUpdate>,
) -> Response {
    let monitor = Monitor {
        muted: monitor.muted,
        volume: monitor.volume,
    };
    if state.registry.set_monitor(id, monitor) {
        Json(json!({ "ok": true })).into_response()
    } else {
        error(StatusCode::NOT_FOUND, "no such stream")
    }
}

/// Apps that currently have sound, for the "Sound from" picker.
async fn audio_sessions() -> Json<serde_json::Value> {
    let sessions = tokio::task::spawn_blocking(platform::audio_sessions)
        .await
        .unwrap_or_default();
    Json(json!({ "sessions": sessions }))
}

#[derive(Deserialize)]
struct SetAudioSource {
    source: AudioChoice,
}

async fn set_audio_source(
    State(state): State<AppState>,
    Path(id): Path<StreamId>,
    Json(req): Json<SetAudioSource>,
) -> Response {
    // Restarting the capture can take a few seconds.
    let result =
        tokio::task::spawn_blocking(move || state.registry.set_audio_source(id, req.source)).await;
    match result {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(e)) => error(StatusCode::BAD_REQUEST, &format!("{e:#}")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

#[derive(Deserialize)]
struct MonitorUpdate {
    muted: bool,
    volume: f32,
}

#[derive(Deserialize)]
struct SetPassword {
    password: String,
}

async fn set_password(State(state): State<AppState>, Json(req): Json<SetPassword>) -> Response {
    if req.password.chars().count() < auth::MIN_PASSWORD_CHARS {
        return error(StatusCode::BAD_REQUEST, &auth::short_viewer_password());
    }
    let hash = match tokio::task::spawn_blocking(move || auth::hash_password(&req.password)).await {
        Ok(hash) => hash,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let db = state.game.db();
    if let Err(e) = crate::hosted::set_viewer_password(&state.settings, &db, hash) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}"));
    }
    // Everybody has to log in with the new password.
    state.sessions.clear();
    Json(json!({ "ok": true })).into_response()
}

async fn settings(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({ "settings": state.settings.get().view() }))
}

async fn update_settings(
    State(state): State<AppState>,
    Json(update): Json<SettingsUpdate>,
) -> Response {
    match state
        .settings
        .update(|s| s.apply(update).map(|()| s.view()))
    {
        Ok(Ok(view)) => Json(json!({ "settings": view })).into_response(),
        Ok(Err(message)) => error(StatusCode::BAD_REQUEST, &message),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    }
}

async fn status(State(state): State<AppState>) -> Json<serde_json::Value> {
    let settings = state.settings.get();
    let host = settings.dyndns.hostname.trim();
    let viewer_url = match settings.web_access {
        crate::config::WebAccess::DynDns if !host.is_empty() => format!("https://{host}"),
        _ => format!("http://127.0.0.1:{}", settings.viewer_port),
    };
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "viewer_url": viewer_url,
        "media_addresses": state.transport.local_addrs(),
    }))
}

/// Whether streams can be muted for the streamer only (VB-CABLE installed).
async fn audio() -> Json<serde_json::Value> {
    let support = tokio::task::spawn_blocking(platform::audio_support)
        .await
        .unwrap_or(platform::AudioSupport {
            monitor_supported: false,
            vb_cable: false,
        });
    Json(json!({ "audio": support, "windows": cfg!(windows) }))
}

/// "Start with Windows": whether it exists here and whether it's on.
async fn autostart() -> Response {
    match tokio::task::spawn_blocking(platform::autostart_enabled).await {
        Ok(Ok(enabled)) => Json(json!({
            "supported": platform::AUTOSTART_SUPPORTED,
            "enabled": enabled,
        }))
        .into_response(),
        Ok(Err(e)) => error(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

#[derive(Deserialize)]
struct SetAutostart {
    enabled: bool,
}

async fn set_autostart(Json(body): Json<SetAutostart>) -> Response {
    let result = tokio::task::spawn_blocking(move || platform::set_autostart(body.enabled)).await;
    match result {
        Ok(Ok(())) => Json(json!({ "enabled": body.enabled })).into_response(),
        Ok(Err(e)) => error(StatusCode::BAD_REQUEST, &format!("{e:#}")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Ends only-phil, like "Quit" in the tray: streams stop, browsers we started
/// close and apps get their speakers back. Answers before shutting down.
async fn quit() -> Json<serde_json::Value> {
    tracing::info!("quit requested from the control panel");
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        platform::request_quit();
    });
    Json(json!({ "ok": true }))
}

/// Status of the tunnel, DynDNS, the Cloudflare relay and the traffic limit.
async fn network(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({
        "tunnel": state.tunnel.status(),
        "dyndns": state.dyndns.status(),
        "relay": state.relay.status(),
        "usage": state.relay.usage.status(),
    }))
}

async fn connection_test(State(state): State<AppState>) -> Json<serde_json::Value> {
    let checks = crate::net::reachability::report(
        &state.settings.get(),
        state.transport.local_addrs(),
        &state.tunnel.status(),
        &state.dyndns.status(),
    )
    .await;
    Json(json!({ "checks": checks }))
}

async fn reinstall_cloudflared(State(state): State<AppState>) -> Json<serde_json::Value> {
    state.tunnel.reinstall();
    Json(json!({ "ok": true }))
}

async fn test_dyndns(State(state): State<AppState>) -> Response {
    match state.dyndns.update(true).await {
        Some(result) => Json(json!({ "result": result })).into_response(),
        None => error(
            StatusCode::BAD_REQUEST,
            "Choose DynDNS under Web access and enter an update URL first.",
        ),
    }
}

async fn check_usage(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({ "usage": state.relay.usage.check().await }))
}

/// The Chrome profile copied into every browser stream (extensions, logins).
async fn stream_profile(State(state): State<AppState>) -> Json<serde_json::Value> {
    // Measuring walks the whole profile folder; keep it off the async threads.
    let status = tokio::task::spawn_blocking(platform::stream_profile_status)
        .await
        .ok();
    Json(json!({ "profile": status, "proxy": state.settings.get().browser_proxy }))
}

#[derive(Deserialize)]
struct SetBrowserProxy {
    server: String,
    #[serde(default)]
    scope: ProxyScope,
    #[serde(default)]
    bypass: String,
    #[serde(default)]
    only: String,
}

/// Proxy for new browser streams and the setup window (running ones keep theirs).
async fn set_browser_proxy(
    State(state): State<AppState>,
    Json(body): Json<SetBrowserProxy>,
) -> Response {
    let proxy = match BrowserProxy::validated(&body.server, body.scope, &body.bypass, &body.only) {
        Ok(proxy) => proxy,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    if let Err(e) = state.settings.update(|s| s.browser_proxy = proxy.clone()) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}"));
    }
    platform::set_browser_proxy(&proxy);
    Json(json!({ "proxy": proxy })).into_response()
}

async fn setup_stream_profile() -> Response {
    blocking_action(platform::open_stream_profile_setup).await
}

async fn reset_stream_profile() -> Response {
    blocking_action(platform::reset_stream_profile).await
}

async fn blocking_action(action: fn() -> anyhow::Result<()>) -> Response {
    match tokio::task::spawn_blocking(action).await {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(e)) => error(StatusCode::BAD_REQUEST, &format!("{e:#}")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

// ---------- Hosting ----------

/// Hosted mode's state for the control panel (never the API token).
async fn hosting(State(state): State<AppState>) -> Json<serde_json::Value> {
    let settings = state.settings.get();
    let h = &settings.hosting;
    let db = state.game.db();
    Json(json!({
        "enabled": h.enabled && db.is_hosted(),
        "account_id": if h.account_id.is_empty() { settings.cloudflare.account_id.clone() } else { h.account_id.clone() },
        "database_id": h.database_id,
        "hostname": if h.hostname.is_empty() {
            super::site_address(&state.settings)
                .map(|s| s.trim_start_matches("https://").to_owned())
                .unwrap_or_default()
        } else {
            h.hostname.clone()
        },
        "token_set": h.api_token.is_some(),
        "worker_version": h.worker_version,
        "version": env!("CARGO_PKG_VERSION"),
        "sync": db.is_hosted().then(|| db.status()),
        "local_file": state.settings.data_dir().join(crate::db::LOCAL_FILE).display().to_string(),
    }))
}

fn hosting_result(result: Result<Vec<String>, (Vec<String>, String)>) -> Response {
    match result {
        Ok(log) => Json(json!({ "ok": true, "log": log })).into_response(),
        Err((log, message)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": message, "log": log })),
        )
            .into_response(),
    }
}

async fn setup_hosting(
    State(state): State<AppState>,
    Json(req): Json<crate::hosted::SetupRequest>,
) -> Response {
    hosting_result(crate::hosted::setup(&state.settings, &state.game, &state.sessions, req).await)
}

async fn hosting_to_local(State(state): State<AppState>) -> Response {
    hosting_result(
        crate::hosted::to_local(&state.settings, &state.game, &state.sessions)
            .await
            .map_err(|e| (Vec::new(), e)),
    )
}

async fn redeploy_hosting(State(state): State<AppState>) -> Response {
    hosting_result(
        crate::hosted::redeploy(&state.settings)
            .await
            .map_err(|e| (Vec::new(), e)),
    )
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.insert(k.clone(), HeaderValue::from_str(v).unwrap());
        }
        map
    }

    #[test]
    fn host_must_be_local() {
        let ok = headers(&[(header::HOST, "127.0.0.1:8090")]);
        assert!(check_request(8090, &Method::GET, &ok).is_ok());
        let localhost = headers(&[(header::HOST, "localhost:8090")]);
        assert!(check_request(8090, &Method::GET, &localhost).is_ok());
        let rebinding = headers(&[(header::HOST, "evil.example:8090")]);
        assert!(check_request(8090, &Method::GET, &rebinding).is_err());
        let wrong_port = headers(&[(header::HOST, "127.0.0.1:8080")]);
        assert!(check_request(8090, &Method::GET, &wrong_port).is_err());
        assert!(check_request(8090, &Method::GET, &HeaderMap::new()).is_err());
    }

    #[test]
    fn mutations_need_json_and_matching_origin() {
        let host = (header::HOST, "127.0.0.1:8090");
        let json = (header::CONTENT_TYPE, "application/json");
        let form = headers(&[host.clone(), (header::CONTENT_TYPE, "text/plain")]);
        assert!(check_request(8090, &Method::POST, &form).is_err());
        let no_origin = headers(&[host.clone(), json.clone()]);
        assert!(check_request(8090, &Method::POST, &no_origin).is_ok());
        let same = headers(&[
            host.clone(),
            json.clone(),
            (header::ORIGIN, "http://127.0.0.1:8090"),
        ]);
        assert!(check_request(8090, &Method::DELETE, &same).is_ok());
        let foreign = headers(&[host, json, (header::ORIGIN, "https://evil.example")]);
        assert!(check_request(8090, &Method::POST, &foreign).is_err());
    }
}
