//! The page friends open: login, then streams over WebRTC.

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use axum::Extension;
use axum::extract::Path;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt as _, StreamExt as _};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;

use super::AppState;
use super::assets;
use crate::auth::{self, SESSION_COOKIE};
use crate::config::{Transport, WebAccess};
use crate::game::{ACCOUNT_COOKIE, Actor, LOGIN_IDLE_SECS, WRONG_LOGIN};
use crate::media::PausedStreams;
use crate::transport::cloudflare::RelayHandle;
use crate::transport::direct::ViewerId;
use crate::transport::{ClientMsg, ServerMsg, TransportKind};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/login", post(login))
        .route("/api/session", get(session))
        .route("/api/ws", get(ws))
        .route("/api/wrapped", get(wrapped))
        .route("/api/calendar", get(calendar))
        .route("/api/calendar/mine", get(my_calendar).post(set_my_calendar))
        .route("/api/calendar/link", get(calendar_link))
        .route("/calendar/{file}", get(calendar_file))
        .route("/api/push", get(push_info).post(push_subscribe))
        .route("/api/push/choices", post(push_choose))
        .route("/api/push/off", post(push_off))
        .route("/api/push/test", post(push_test))
        .route("/api/account", get(account))
        .route("/api/account/create", post(create_account))
        .route("/api/account/login", post(account_login))
        .route("/api/account/logout", post(account_logout))
        .route("/api/account/opt-out", post(set_opt_out))
        .route("/api/account/gift", post(gift))
        .route("/api/ranking", get(ranking).post(hide_from_ranking))
        .route("/api/accounts/names", get(account_names))
        .route("/api/account/notices", post(take_notices))
        .route("/api/password-link", post(password_link))
        .route("/api/password-link/use", post(use_password_link))
        .route(
            "/api/predictions",
            get(running_predictions).post(buy_prediction),
        )
        .route("/api/predictions/{id}/bet", post(bet))
        .route("/api/predictions/{id}/lock", post(lock_prediction))
        .route("/api/predictions/{id}/resolve", post(resolve_prediction))
        .route("/api/predictions/{id}/cancel", post(cancel_prediction))
        .fallback(static_file)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            via_tunnel,
        ))
        .with_state(state)
}

/// Requests through Cloudflare carry a `cf-ray` header: if one arrives, the
/// tunnel reaches only-phil, so an earlier "502 Bad Gateway" warning is over.
/// Its Host is the site's address (for password links), but only in Tunnel
/// mode and from cloudflared on this PC: with DynDNS the page is public and
/// anyone could send `cf-ray` with a Host of their choice.
async fn via_tunnel(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if request.headers().contains_key("cf-ray") {
        state.tunnel.origin_ok();
        let peer = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| *addr);
        let trusted = state.settings.get().web_access == WebAccess::Tunnel
            && peer.is_none_or(|p| p.ip().is_loopback());
        let host = trusted
            .then(|| request.headers().get(header::HOST))
            .flatten()
            .and_then(|h| h.to_str().ok())
            .filter(|h| {
                !h.is_empty()
                    && h.chars()
                        .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
            });
        if let Some(host) = host {
            *super::TUNNEL_HOST.lock().unwrap() = Some(host.to_ascii_lowercase());
        }
    }
    next.run(request).await
}

async fn static_file(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    match uri.path().trim_start_matches('/') {
        // The password-link page is part of the viewer page.
        "" | "index.html" | "password" => index_page(&state, &headers),
        "wrapped" | "wrapped/" => assets::serve("wrapped.html"),
        // The control panel is only served on the control port.
        // The admin page only comes from the Worker, after its login.
        "control.html" | "admin.html" => StatusCode::NOT_FOUND.into_response(),
        path => assets::serve(path),
    }
}

/// The viewer page, with the full address of the link-preview image: chat
/// apps (Discord, WhatsApp, …) only show previews with absolute URLs.
fn index_page(state: &AppState, headers: &HeaderMap) -> Response {
    let Some(page) = assets::get("index.html") else {
        return assets::serve("index.html");
    };
    let site = site_origin(headers, &state.settings.get().dyndns.hostname).unwrap_or_default();
    let page = String::from_utf8_lossy(&page).replace("__SITE__", &site);
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        page,
    )
        .into_response()
}

/// `https://host` as the visitor opened the page. Behind the Cloudflare
/// Tunnel the scheme comes from `X-Forwarded-Proto`; DynDNS serves HTTPS
/// under its hostname. Only plain host characters pass, so the header can't
/// inject anything into the page.
fn site_origin(headers: &HeaderMap, dyndns_host: &str) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
    if host.is_empty() || !host.chars().all(plain) {
        return None;
    }
    let forwarded = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    let bare = host.split(':').next().unwrap_or(host);
    let scheme = match forwarded {
        Some("https") => "https",
        Some(_) => "http",
        None if !dyndns_host.is_empty() && bare.eq_ignore_ascii_case(dyndns_host) => "https",
        None => "http",
    };
    Some(format!("{scheme}://{host}"))
}

fn session_token(headers: &HeaderMap) -> Option<&str> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    auth::cookie_value(cookie, SESSION_COOKIE)
}

fn is_logged_in(state: &AppState, headers: &HeaderMap) -> bool {
    session_token(headers).is_some_and(|t| state.sessions.validate(t))
}

async fn session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let body = Json(json!({
        "authenticated": is_logged_in(&state, &headers),
        "wrapped_button": state.settings.get().wrapped_button,
        // The Worker answers `true` while the PC is off (hosted mode).
        "offline": false,
    }));
    // Every page load renews valid logins in the browser, too.
    let mut cookies = Vec::new();
    if let Some(token) = session_token(&headers).filter(|t| state.sessions.validate(t)) {
        cookies.push((header::SET_COOKIE, session_cookie(token)));
    }
    if let Some(token) =
        cookie(&headers, ACCOUNT_COOKIE).filter(|t| state.game.user_of_token(t).is_some())
    {
        cookies.push((header::SET_COOKIE, account_cookie(token)));
    }
    let mut response = body.into_response();
    for (name, value) in cookies {
        if let Ok(value) = value.parse() {
            response.headers_mut().append(name, value);
        }
    }
    response
}

/// The viewer login cookie, valid as long as the login.
fn session_cookie(token: &str) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        auth::SESSION_IDLE_TIMEOUT.as_secs()
    )
}

/// The account login cookie, valid for [`LOGIN_IDLE_SECS`].
fn account_cookie(token: &str) -> String {
    format!(
        "{ACCOUNT_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={LOGIN_IDLE_SECS}"
    )
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    auth::cookie_value(cookie, name)
}

/// The friend's account, from the account login cookie.
fn account_of(state: &AppState, headers: &HeaderMap) -> Option<String> {
    state.game.user_of_token(cookie(headers, ACCOUNT_COOKIE)?)
}

/// Viewer login plus an account: what the account endpoints need.
fn require_account(state: &AppState, headers: &HeaderMap) -> Result<String, Response> {
    if !is_logged_in(state, headers) {
        return Err(StatusCode::UNAUTHORIZED.into_response());
    }
    account_of(state, headers)
        .ok_or_else(|| fail(StatusCode::UNAUTHORIZED, crate::game::LOG_IN_FIRST))
}

fn fail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// What Phil streams this week and next week, for logged-in friends.
async fn calendar(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_logged_in(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match crate::calendar::for_friends(&state.game.db()).await {
        Ok(calendar) => Json(calendar).into_response(),
        Err(e) => {
            tracing::warn!("calendar: {e}");
            fail(
                StatusCode::SERVICE_UNAVAILABLE,
                "The calendar isn't available right now.",
            )
        }
    }
}

/// The friend's own calendar (needs an account).
async fn my_calendar(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_account(&state, &headers) {
        Ok(user) => crate::game::accounts::fold(&user),
        Err(response) => return response,
    };
    match crate::calendar::mine(&state.game.db(), &user).await {
        Ok(mine) => Json(mine).into_response(),
        Err(e) => fail(StatusCode::SERVICE_UNAVAILABLE, &e.to_string()),
    }
}

async fn set_my_calendar(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<crate::calendar::Mine>,
) -> Response {
    match require_account(&state, &headers) {
        Ok(user) => {
            let user = crate::game::accounts::fold(&user);
            done(crate::calendar::set_mine(&state.game.db(), &user, &req).await)
        }
        Err(response) => response,
    }
}

/// The address for calendar apps: the friend's own, or everybody's.
async fn calendar_link(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_logged_in(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let user = account_of(&state, &headers).unwrap_or_default();
    let user = crate::game::accounts::fold(&user);
    match crate::ics::link(&state.game.db(), &user).await {
        Ok(link) => Json(link).into_response(),
        Err(e) => fail(StatusCode::SERVICE_UNAVAILABLE, &e.to_string()),
    }
}

/// For calendar apps: they can't log in.
async fn calendar_file(State(state): State<AppState>, Path(file): Path<String>) -> Response {
    let zone = jiff::tz::TimeZone::system();
    match crate::ics::file(&state.game.db(), &file, Some(zone)).await {
        Ok(Some(calendar)) => {
            let kind = (header::CONTENT_TYPE, "text/calendar; charset=utf-8");
            ([kind, (header::CACHE_CONTROL, "no-cache")], calendar).into_response()
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::warn!("calendar link: {e}");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

// ---------- Notifications ----------

fn done(result: Result<(), String>) -> Response {
    match result {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, &e),
    }
}

/// The asking browser, by its two logins: only friends with an account get
/// notifications.
fn push_browser(state: &AppState, headers: &HeaderMap) -> Result<crate::push::Browser, Response> {
    let user = require_account(state, headers)?;
    let hash = |token: Option<&str>| auth::token_hash(token.unwrap_or_default());
    Ok(crate::push::Browser {
        session: hash(session_token(headers)),
        login: hash(cookie(headers, ACCOUNT_COOKIE)),
        name_key: crate::game::accounts::fold(&user),
    })
}

async fn push_info(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let browser = match push_browser(&state, &headers) {
        Ok(browser) => browser,
        Err(response) => return response,
    };
    match crate::push::info(&state.game.db(), &browser).await {
        Ok(info) => Json(info).into_response(),
        Err(e) => fail(StatusCode::SERVICE_UNAVAILABLE, &e.to_string()),
    }
}

async fn push_subscribe(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<crate::push::Subscription>,
) -> Response {
    match push_browser(&state, &headers) {
        Ok(browser) => done(crate::push::subscribe(&state.game.db(), req, &browser).await),
        Err(response) => response,
    }
}

async fn push_choose(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<crate::push::Choices>,
) -> Response {
    match push_browser(&state, &headers) {
        Ok(browser) => done(crate::push::choose(&state.game.db(), req, &browser).await),
        Err(response) => response,
    }
}

async fn push_off(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match push_browser(&state, &headers) {
        Ok(browser) => done(crate::push::unsubscribe(&state.game.db(), &browser).await),
        Err(response) => response,
    }
}

async fn push_test(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match push_browser(&state, &headers) {
        Ok(browser) => done(crate::push::test(&state.game.db(), &browser).await),
        Err(response) => response,
    }
}

#[derive(Deserialize)]
struct WrappedQuery {
    year: Option<i32>,
    #[serde(default)]
    sample: Option<String>,
}

/// The yearly look back for logged-in friends (and Phil).
async fn wrapped(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<WrappedQuery>,
) -> Response {
    if !is_logged_in(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    use crate::wrapped::summary::summarize_for;
    let db = state.game.db();
    let button = state.settings.get().wrapped_button;
    // Only the asking friend's own numbers.
    let me = account_of(&state, &headers);
    let sample = query.sample.is_some_and(|s| s != "0");
    let current = crate::wrapped::current_year();
    let year = query.year.unwrap_or(current);
    let (mut years, lines) = match (
        crate::wrapped::years(&db).await,
        if sample {
            Ok(Vec::new())
        } else {
            crate::wrapped::read_year(&db, year).await
        },
    ) {
        (Ok(years), Ok(lines)) => (years, lines),
        (Err(e), _) | (_, Err(e)) => {
            return (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response();
        }
    };
    if !years.contains(&current) {
        years.insert(0, current);
    }
    let result = tokio::task::spawn_blocking(move || {
        let (mut summary, you) = if sample {
            let me = crate::wrapped::sample::SAMPLE_YOU;
            summarize_for(year, crate::wrapped::sample::lines(year), Some(me))
        } else {
            summarize_for(year, lines, me.as_deref())
        };
        summary.sample = sample;
        json!({ "summary": summary, "you": you, "years": years, "button": button })
    })
    .await;
    match result {
        Ok(body) => Json(body).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct Login {
    password: String,
}

/// Who is logging in, for the guessing limit: behind the Cloudflare Tunnel
/// every request comes from cloudflared on this PC, and Cloudflare names the
/// real visitor in `CF-Connecting-IP`. The header is only trusted then.
fn client_ip(peer: Option<SocketAddr>, headers: &HeaderMap) -> IpAddr {
    let peer = peer.map_or(IpAddr::from([127, 0, 0, 1]), |p| p.ip());
    if peer.is_loopback()
        && let Some(ip) = headers
            .get("cf-connecting-ip")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok())
    {
        return ip;
    }
    peer
}

async fn login(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(login): Json<Login>,
) -> Response {
    let client = client_ip(peer.map(|Extension(ConnectInfo(addr))| addr), &headers);
    if let Err(wait) = state.sessions.limiter.check(client, Instant::now()) {
        return too_many(wait);
    }
    let Some(hash) = state
        .settings
        .get()
        .password_hash
        .filter(|h| auth::is_password_hash(h))
    else {
        return fail(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::game::NO_PASSWORD_YET,
        );
    };
    let ok = tokio::task::spawn_blocking(move || auth::verify_password(&login.password, &hash))
        .await
        .unwrap_or(false);
    if !ok {
        state.sessions.limiter.failed(client, Instant::now());
        tracing::info!(%client, "wrong viewer password");
        // Slow down password guessing.
        tokio::time::sleep(Duration::from_millis(500)).await;
        return fail(StatusCode::UNAUTHORIZED, crate::game::WRONG_PASSWORD);
    }
    state.sessions.limiter.succeeded(client);
    let token = state.sessions.create();
    (
        [(header::SET_COOKIE, session_cookie(&token))],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct WsParams {
    /// `relay=1`: this page's direct connection failed before; use the
    /// relay right away instead of trying direct for 10 s again.
    #[serde(default)]
    relay: Option<u8>,
}

async fn ws(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<WsParams>,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !is_logged_in(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let prefer_relay = params.relay == Some(1);
    let viewer = session_token(&headers).unwrap_or_default().to_owned();
    // The account cookie may be older than this viewer login.
    if let Some(user) = account_of(&state, &headers) {
        state.game.link_viewer(&viewer, Some(user));
    }
    upgrade.on_upgrade(move |socket| handle_socket(state, socket, prefer_relay, viewer))
}

/// How often the server sends [`ServerMsg::Keepalive`].
const KEEPALIVE_EVERY: Duration = Duration::from_secs(25);

/// Where a viewer's media comes from.
enum Media {
    Direct(ViewerId),
    Relay(RelayHandle),
    /// Nothing can be delivered; the viewer was told why.
    None,
}

const IPV4_UNSUPPORTED: &str = "Your connection can't reach Phil's PC directly (an IPv4-only network, or Phil's router blocks it). Ask Phil to enable the relay.";

async fn handle_socket(state: AppState, socket: WebSocket, prefer_relay: bool, viewer: String) {
    let (mut sender, mut receiver) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let state_task = tokio::spawn(forward_paused(
        state.registry.subscribe_paused(),
        out_tx.clone(),
    ));

    let send_task = tokio::spawn(async move {
        let mut keepalive = tokio::time::interval(KEEPALIVE_EVERY);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let msg = tokio::select! {
                msg = out_rx.recv() => match msg {
                    Some(msg) => msg,
                    None => break,
                },
                _ = keepalive.tick() => ServerMsg::Keepalive,
            };
            let Ok(text) = serde_json::to_string(&msg) else {
                continue;
            };
            if sender.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });

    let error = |code: &str, message: String| ServerMsg::Error {
        code: code.into(),
        message,
    };
    let settings = state.settings.get();
    let relay_first = prefer_relay && settings.relay_ipv4;
    let relayed = match (settings.transport, relay_first) {
        (Transport::Direct, true) => match state.relay.connect(out_tx.clone()).await {
            Ok(handle) => {
                tracing::info!("viewer's direct connection failed before; using the relay");
                Some(handle)
            }
            Err(e) => {
                tracing::info!("relay unavailable, trying direct: {e}");
                None
            }
        },
        _ => None,
    };
    let mut media = match (settings.transport, relayed) {
        (_, Some(handle)) => Media::Relay(handle),
        (Transport::Direct, None) => {
            let _ = out_tx.send(ServerMsg::Transport {
                kind: TransportKind::Direct,
                ice_servers: Vec::new(),
            });
            Media::Direct(state.transport.connect(out_tx.clone()))
        }
        (Transport::Cloudflare, None) => match state.relay.connect(out_tx.clone()).await {
            Ok(handle) => Media::Relay(handle),
            Err(message) => {
                let _ = out_tx.send(ServerMsg::Streams {
                    streams: state.registry.streams(),
                });
                let _ = out_tx.send(error("relay_unavailable", message));
                Media::None
            }
        },
    };

    // Counted as online until this function returns (any way it ends).
    let mut account = state.game.viewer_account(&viewer);
    let seat = state.registry.join_audience(account.clone());
    seat.set_relay(matches!(media, Media::Relay(_)));
    let mut sent = GameSent::default();
    sent.update(&state, account.as_deref(), &out_tx);
    let mut game_changed = state.game.subscribe();
    game_changed.mark_unchanged();
    let mut notices = state.game.notices();
    let mut logged_out = state.sessions.logged_out();
    logged_out.mark_unchanged();
    loop {
        let message = tokio::select! {
            message = receiver.next() => match message {
                Some(Ok(message)) => message,
                _ => break,
            },
            Ok(()) = game_changed.changed() => {
                // Points, predictions, or a log in/out in another tab.
                let now = state.game.viewer_account(&viewer);
                if now != account {
                    seat.set_name(now.clone());
                    account = now;
                }
                sent.update(&state, account.as_deref(), &out_tx);
                // Left by the Worker while this page is open (points from
                // the admin page).
                if let Some(me) = account.as_deref() {
                    for text in state.game.take_notices(me) {
                        let _ = out_tx.send(ServerMsg::Notice { text });
                    }
                }
                continue;
            }
            notice = notices.recv() => {
                if let (Ok(notice), Some(me)) = (notice, account.as_deref()) {
                    let for_me = notice.user.as_deref().is_none_or(|u| u.eq_ignore_ascii_case(me));
                    if for_me && (notice.always || state.game.takes_part(me)) {
                        let _ = out_tx.send(ServerMsg::Notice { text: notice.text });
                    }
                }
                continue;
            }
            changed = logged_out.changed() => {
                if changed.is_ok() {
                    // The password changed: this viewer has to log in again.
                    let _ = out_tx.send(ServerMsg::Closed {
                        reason: "Phil changed the password. Log in again.".into(),
                    });
                    // Let the send task deliver it before the socket closes.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                break;
            }
        };
        let msg = match message {
            Message::Text(text) => match serde_json::from_str::<ClientMsg>(&text) {
                Ok(msg) => msg,
                Err(e) => {
                    tracing::debug!("invalid message from viewer: {e}");
                    continue;
                }
            },
            Message::Close(_) => break,
            _ => continue,
        };
        if let (false, ClientMsg::Subscribe { streams }) = (matches!(media, Media::None), &msg) {
            seat.watch(streams);
        }
        match (&media, msg) {
            (Media::Direct(viewer), ClientMsg::DirectFailed) => {
                let viewer = *viewer;
                if !state.settings.get().relay_ipv4 {
                    tracing::info!(viewer, "direct connection failed; IPv4 relay is off");
                    let _ = out_tx.send(error("ipv4_unsupported", IPV4_UNSUPPORTED.into()));
                    continue;
                }
                tracing::info!(
                    viewer,
                    "direct connection failed; switching to the Cloudflare relay"
                );
                match state.relay.connect(out_tx.clone()).await {
                    Ok(handle) => {
                        state.transport.disconnect(viewer);
                        media = Media::Relay(handle);
                        seat.set_relay(true);
                    }
                    Err(message) => {
                        let _ = out_tx.send(error(
                            "relay_unavailable",
                            format!("Your connection can't reach Phil's PC directly, and the relay isn't available: {message}"),
                        ));
                    }
                }
            }
            (Media::Direct(viewer), msg) => state.transport.client_msg(*viewer, msg),
            (Media::Relay(handle), msg) => handle.client_msg(msg),
            (Media::None, _) => {}
        }
    }

    if let Media::Direct(viewer) = media {
        state.transport.disconnect(viewer);
    }
    send_task.abort();
    state_task.abort();
}

/// What a page was last sent about its account and the predictions, so it
/// only gets messages when something changed.
#[derive(Default)]
struct GameSent {
    account: Option<String>,
    predictions: Option<String>,
}

impl GameSent {
    fn update(
        &mut self,
        state: &AppState,
        user: Option<&str>,
        out: &mpsc::UnboundedSender<ServerMsg>,
    ) {
        let account = user.and_then(|u| state.game.view(u));
        let text = serde_json::to_string(&account).unwrap_or_default();
        if self.account.as_ref() != Some(&text) {
            self.account = Some(text);
            let _ = out.send(ServerMsg::Account { account });
        }
        let predictions = user.map(|u| state.game.views_for(u)).unwrap_or_default();
        let text = serde_json::to_string(&predictions).unwrap_or_default();
        if self.predictions.as_ref() != Some(&text) {
            self.predictions = Some(text);
            let _ = out.send(ServerMsg::Predictions { predictions });
        }
    }
}

// ---------- Accounts ----------

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: String,
}

/// The logged-in account (`null`: none).
async fn account(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_logged_in(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let account = account_of(&state, &headers).and_then(|u| state.game.view(&u));
    Json(json!({ "account": account })).into_response()
}

/// Sets the account cookie and ties open pages of this browser to the account.
fn logged_in_to(
    state: &AppState,
    headers: &HeaderMap,
    token: String,
    user: Option<String>,
) -> Response {
    if let (Some(viewer), Some(user)) = (session_token(headers), user.clone()) {
        state.game.link_viewer(viewer, Some(user));
    }
    let cookie = account_cookie(&token);
    let account = user.and_then(|u| state.game.view(&u));
    (
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "account": account })),
    )
        .into_response()
}

async fn create_account(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(req): Json<Credentials>,
) -> Response {
    if !is_logged_in(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let client = client_ip(peer.map(|Extension(ConnectInfo(addr))| addr), &headers);
    if let Err(wait) = state.sessions.limiter.check(client, Instant::now()) {
        return too_many(wait);
    }
    let game = state.game.clone();
    let result =
        tokio::task::spawn_blocking(move || game.create_account(&req.username, &req.password))
            .await;
    match result {
        Ok(Ok(token)) => {
            let user = state.game.user_of_token(&token);
            logged_in_to(&state, &headers, token, user)
        }
        Ok(Err(message)) => fail(StatusCode::BAD_REQUEST, &message),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

fn too_many(wait: Duration) -> Response {
    fail(
        StatusCode::TOO_MANY_REQUESTS,
        &crate::game::too_many_attempts(wait.as_secs()),
    )
}

async fn account_login(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(req): Json<Credentials>,
) -> Response {
    if !is_logged_in(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let client = client_ip(peer.map(|Extension(ConnectInfo(addr))| addr), &headers);
    if let Err(wait) = state.sessions.limiter.check(client, Instant::now()) {
        return too_many(wait);
    }
    let game = state.game.clone();
    let token = tokio::task::spawn_blocking(move || game.login(&req.username, &req.password))
        .await
        .ok()
        .flatten();
    let Some(token) = token else {
        state.sessions.limiter.failed(client, Instant::now());
        tokio::time::sleep(Duration::from_millis(500)).await;
        return fail(StatusCode::UNAUTHORIZED, WRONG_LOGIN);
    };
    state.sessions.limiter.succeeded(client);
    let user = state.game.user_of_token(&token);
    logged_in_to(&state, &headers, token, user)
}

async fn account_logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = cookie(&headers, ACCOUNT_COOKIE) {
        state.game.logout(token);
    }
    if let Some(viewer) = session_token(&headers) {
        state.game.link_viewer(viewer, None);
    }
    let cookie = format!("{ACCOUNT_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0");
    ([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response()
}

#[derive(Deserialize)]
struct OptOut {
    opted_out: bool,
}

async fn set_opt_out(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<OptOut>,
) -> Response {
    let user = match require_account(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    respond(state.game.set_opt_out(&user, req.opted_out))
}

#[derive(Deserialize)]
struct GiftRequest {
    to: String,
    /// Unsigned on purpose: -500, 1.5, 1e9 or "500" fail to parse, so
    /// nobody can pull points from someone else. 0 is refused by the game.
    amount: u64,
    #[serde(default)]
    message: String,
}

/// A friend gifts points to another friend.
async fn gift(
    State(state): State<AppState>,
    headers: HeaderMap,
    req: Result<Json<GiftRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let user = match require_account(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let Ok(Json(req)) = req else {
        return fail(StatusCode::BAD_REQUEST, crate::game::GIFT_NOT_WHOLE);
    };
    match state.game.gift(&user, &req.to, req.amount, &req.message) {
        Ok(points) => Json(json!({ "points": points })).into_response(),
        Err(message) => fail(StatusCode::BAD_REQUEST, &message),
    }
}

/// Who got the most points this month (needs an account).
async fn ranking(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_account(&state, &headers) {
        Ok(user) => crate::game::accounts::fold(&user),
        Err(response) => return response,
    };
    let now = crate::net::date::unix_now();
    let minutes = crate::platform::utc_offset_minutes().into();
    match crate::game::ranking::show(&state.game.db(), &user, now, minutes).await {
        Ok(ranking) => Json(ranking).into_response(),
        Err(e) => fail(StatusCode::SERVICE_UNAVAILABLE, &e.to_string()),
    }
}

#[derive(Deserialize)]
struct Hide {
    hidden: bool,
}

async fn hide_from_ranking(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<Hide>,
) -> Response {
    match require_account(&state, &headers) {
        Ok(user) => {
            let user = crate::game::accounts::fold(&user);
            done(crate::game::ranking::hide(&state.game.db(), &user, req.hidden).await)
        }
        Err(response) => response,
    }
}

/// The other friends' account names, for the gift picker.
async fn account_names(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match require_account(&state, &headers) {
        Ok(user) => Json(json!({ "names": state.game.other_names(&user) })).into_response(),
        Err(response) => response,
    }
}

fn respond<T: serde::Serialize>(result: Result<T, String>) -> Response {
    match result {
        Ok(value) => Json(json!({ "ok": true, "result": value })).into_response(),
        Err(message) => fail(StatusCode::BAD_REQUEST, &message),
    }
}

/// Notices that waited for this friend (gifts made while the PC was off).
async fn take_notices(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match require_account(&state, &headers) {
        Ok(user) => Json(json!({ "notices": state.game.take_notices(&user) })).into_response(),
        Err(response) => response,
    }
}

#[derive(Deserialize)]
struct LinkRequest {
    #[serde(default)]
    token: String,
    #[serde(default)]
    password: String,
}

/// Which account a password link is for (the page shows the name).
async fn password_link(State(state): State<AppState>, Json(req): Json<LinkRequest>) -> Response {
    match state.game.link_account(&req.token).await {
        Some(username) => Json(json!({ "username": username })).into_response(),
        None => fail(StatusCode::BAD_REQUEST, crate::game::LINK_INVALID),
    }
}

/// Sets the password with a link and logs the account in. Works without
/// the viewer password: the link is the secret.
async fn use_password_link(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(req): Json<LinkRequest>,
) -> Response {
    let client = client_ip(peer.map(|Extension(ConnectInfo(addr))| addr), &headers);
    if let Err(wait) = state.sessions.limiter.check(client, Instant::now()) {
        return too_many(wait);
    }
    match state
        .game
        .use_password_link(&req.token, &req.password)
        .await
    {
        Ok((username, token)) => (
            [(header::SET_COOKIE, account_cookie(&token))],
            Json(json!({ "username": username })),
        )
            .into_response(),
        Err(message) => {
            if message == crate::game::LINK_INVALID {
                state.sessions.limiter.failed(client, Instant::now());
            }
            fail(StatusCode::BAD_REQUEST, &message)
        }
    }
}

// ---------- Predictions ----------

/// The running predictions (the page normally gets them over the WebSocket).
async fn running_predictions(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match require_account(&state, &headers) {
        Ok(user) => Json(json!({ "predictions": state.game.views_for(&user) })).into_response(),
        Err(response) => response,
    }
}

#[derive(Deserialize)]
struct BuyPrediction {
    question: String,
    answers: Vec<String>,
    /// The buyer's own answer (index), where the price goes as their stake.
    answer: usize,
}

/// A friend buys a prediction for [`crate::game::BUY_COST`] points.
async fn buy_prediction(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<BuyPrediction>,
) -> Response {
    let user = match require_account(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    respond(state.game.create(
        &Actor::User(user),
        &req.question,
        &req.answers,
        Some(req.answer),
    ))
}

#[derive(Deserialize)]
struct PlaceBet {
    answer: usize,
    amount: u64,
}

async fn bet(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    Json(req): Json<PlaceBet>,
) -> Response {
    let user = match require_account(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    respond(state.game.bet(&user, id, req.answer, req.amount))
}

/// The buyer ends betting on their prediction (Phil does it in the control panel).
async fn lock_prediction(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    let user = match require_account(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    respond(state.game.lock(&Actor::User(user), id))
}

#[derive(Deserialize)]
struct Resolve {
    winner: usize,
}

async fn resolve_prediction(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    Json(req): Json<Resolve>,
) -> Response {
    let user = match require_account(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    respond(state.game.resolve(&Actor::User(user), id, req.winner))
}

/// The buyer ends their prediction without a result: every stake goes back.
async fn cancel_prediction(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    let user = match require_account(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    respond(state.game.cancel(&Actor::User(user), id))
}

/// Tells the viewer which streams are paused (e.g. a minimized window), so the
/// page can explain the frozen picture.
async fn forward_paused(
    mut paused_rx: tokio::sync::watch::Receiver<PausedStreams>,
    out: mpsc::UnboundedSender<ServerMsg>,
) {
    let mut sent = PausedStreams::new();
    loop {
        let now = paused_rx.borrow_and_update().clone();
        for msg in paused_changes(&sent, &now) {
            if out.send(msg).is_err() {
                return;
            }
        }
        sent = now;
        if paused_rx.changed().await.is_err() {
            return;
        }
    }
}

fn paused_changes(before: &PausedStreams, now: &PausedStreams) -> Vec<ServerMsg> {
    let resumed = before
        .keys()
        .filter(|id| !now.contains_key(id))
        .map(|&stream| ServerMsg::StreamState {
            stream,
            paused: None,
        });
    let paused = now
        .iter()
        .filter(|(id, reason)| before.get(id) != Some(reason))
        .map(|(&stream, reason)| ServerMsg::StreamState {
            stream,
            paused: Some(reason.clone()),
        });
    resumed.chain(paused).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gift_amounts_must_be_whole_and_positive() {
        let parse = |json: &str| serde_json::from_str::<GiftRequest>(json).map(|r| r.amount);
        assert_eq!(parse(r#"{"to":"Anna","amount":500}"#).unwrap(), 500);
        // Taking points (or anything that isn't a whole number) can't even
        // be sent: it fails to parse, and the endpoint answers 400.
        for bad in ["-1", "-500", "1.5", "1e9", "\"500\"", "\"−500\"", "null"] {
            assert!(
                parse(&format!(r#"{{"to":"Anna","amount":{bad}}}"#)).is_err(),
                "{bad}"
            );
        }
        // 0 parses, but the game refuses it (see game tests).
        assert_eq!(parse(r#"{"to":"Anna","amount":0}"#).unwrap(), 0);
    }

    #[test]
    fn preview_image_gets_the_visitors_origin() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.insert(*k, v.parse().unwrap());
            }
            h
        };
        let tunnel = headers(&[
            ("host", "stream.example.com"),
            ("x-forwarded-proto", "https"),
        ]);
        assert_eq!(
            site_origin(&tunnel, "").as_deref(),
            Some("https://stream.example.com")
        );
        let dyndns = headers(&[("host", "Stream.example.com:443")]);
        assert_eq!(
            site_origin(&dyndns, "stream.example.com").as_deref(),
            Some("https://Stream.example.com:443")
        );
        let local = headers(&[("host", "127.0.0.1:8080")]);
        assert_eq!(
            site_origin(&local, "").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        let evil = headers(&[("host", "x\"><script>")]);
        assert_eq!(site_origin(&evil, ""), None);
        assert_eq!(site_origin(&HeaderMap::new(), ""), None);
    }

    #[test]
    fn paused_changes_are_diffs() {
        let none = PausedStreams::new();
        let one = PausedStreams::from([(1, "minimized".to_owned())]);
        let json = |msgs: Vec<ServerMsg>| serde_json::to_string(&msgs).unwrap();
        assert_eq!(json(paused_changes(&none, &none)), "[]");
        assert_eq!(
            json(paused_changes(&none, &one)),
            r#"[{"type":"stream_state","stream":1,"paused":"minimized"}]"#
        );
        assert_eq!(json(paused_changes(&one, &one)), "[]");
        assert_eq!(
            json(paused_changes(&one, &none)),
            r#"[{"type":"stream_state","stream":1,"paused":null}]"#
        );
    }
}
