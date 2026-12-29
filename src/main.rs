//! only-phil: stream windows of your PC to your friends' browsers.

// Release builds on Windows are a tray app without a console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

/// The commit this binary was built from (CI), to match crash reports with
/// the right debug symbols.
pub const BUILD: &str = match option_env!("GITHUB_SHA") {
    Some(sha) => sha,
    None => "local",
};

mod auth;
mod calendar;
mod config;
mod db;
mod game;
mod hosted;
mod ics;
mod media;
mod net;
mod platform;
mod push;
mod server;
mod transport;
mod wrapped;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context as _;
use tokio::sync::{broadcast, mpsc};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

use crate::auth::Sessions;
use crate::config::{SettingsStore, WebAccess};
use crate::media::Registry;
use crate::server::AppState;
use crate::transport::DirectTransport;
use crate::transport::cloudflare::Relay;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Before anything else, so crashes in subcommands (the self-test) are
    // reported too. They print to stderr as well as the log.
    install_crash_handler();
    platform::install_crash_logger();
    if let Some(code) = platform::run_subcommand(&args) {
        std::process::exit(code);
    }

    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,str0m=warn".into());
    // Without a console (Windows release builds) logs go to a file as well.
    let file_layer = platform::log_file().map(|file| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .with_filter(filter())
    });
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(filter()))
        .with(file_layer)
        .init();
    tracing::info!("only-phil {} (build {BUILD})", env!("CARGO_PKG_VERSION"));

    // Release builds on Windows have no console: a startup error must be
    // logged and shown, or only-phil would just silently not start.
    if let Err(e) = run(&args).await {
        let settings = SettingsStore::default_path()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        tracing::error!("only-phil couldn't start: {e:#}");
        platform::show_message(
            "only-phil couldn't start",
            &format!(
                "only-phil couldn't start:\n\n{e:#}\n\nSettings file: {settings}\n\
                 Details are in only-phil.log."
            ),
            true,
        );
        std::process::exit(1);
    }
    Ok(())
}

async fn run(args: &[String]) -> anyhow::Result<()> {
    let settings_path = SettingsStore::default_path()?;
    let (settings, broken) = SettingsStore::load_or_reset(&settings_path)?;
    let settings = Arc::new(settings);
    if let Some(backup) = broken {
        let message = format!(
            "Your settings file couldn't be read, so only-phil started with default settings.\n\n\
             The old file was kept as {}.",
            backup.display()
        );
        // Don't block the start on the message box.
        std::thread::spawn(move || platform::show_message("only-phil", &message, false));
    }
    tracing::info!("settings: {}", settings.path().display());
    // A settings file edited by hand can hold ports that can't work.
    settings
        .get()
        .check_ports()
        .map_err(|e| anyhow::anyhow!("{e} Fix it in the settings file."))?;
    let current = settings.get();
    platform::set_browser_proxy(&current.browser_proxy);

    let http = net::http_client();
    let (media_tx, media_rx) = mpsc::channel(1024);
    let registry = Registry::new(media_tx);
    // Encoded media goes to the direct transport and, while it runs, to the
    // Cloudflare relay's publisher.
    let (direct_tx, direct_rx) = mpsc::channel(1024);
    let relay_media = broadcast::Sender::new(2048);
    tokio::spawn(dispatch_media(media_rx, direct_tx, relay_media.clone()));
    let transport =
        DirectTransport::start(registry.clone(), direct_rx, settings.effective_udp_port()).await?;
    let relay = Relay::start(
        settings.clone(),
        registry.clone(),
        http.clone(),
        relay_media,
    );
    let tunnel = net::tunnel::Tunnel::start(settings.clone(), http.clone());
    let dyndns = net::dyndns::DynDns::start(settings.clone(), http.clone());

    let hosted::Opened {
        db,
        snapshot,
        from_cache,
    } = hosted::open(&settings).await?;
    tracing::info!(
        "data: {}",
        if db.is_hosted() {
            "Cloudflare D1 (hosted mode)".to_owned()
        } else {
            settings
                .data_dir()
                .join(db::LOCAL_FILE)
                .display()
                .to_string()
        }
    );
    db::set_current(db.clone());
    wrapped::take_exits(&db, &settings.data_dir());
    let sessions = Arc::new(Sessions::open(db.clone(), snapshot.sessions.clone()));
    let game = game::Game::open(db.clone(), snapshot, Some(settings.clone()));
    if from_cache {
        game.wait_for_database();
    }
    hosted::publish_site(settings.clone());
    hosted::start(db, game.clone(), sessions.clone(), settings.clone());
    {
        let settings = settings.clone();
        tokio::spawn(async move { hosted::redeploy_if_outdated(&settings).await });
    }
    let state = AppState {
        settings: settings.clone(),
        sessions,
        game: game.clone(),
        registry: registry.clone(),
        transport,
        relay,
        tunnel,
        dyndns,
    };

    wrapped::start_collector(settings.clone(), registry.clone());
    push::start(settings.clone(), registry.clone());
    start_points(game.clone(), registry.clone());
    watch_streams(game.clone(), registry.clone());

    if current.web_access == WebAccess::DynDns {
        start_https(&state, &settings);
    }

    let viewer_addr = SocketAddr::from(([127, 0, 0, 1], current.viewer_port));
    let control_addr = SocketAddr::from(([127, 0, 0, 1], current.control_port));
    let viewer_listener = tokio::net::TcpListener::bind(viewer_addr)
        .await
        .with_context(|| format!("failed to listen on {viewer_addr}"))?;
    // Also on IPv6 loopback: a Tunnel route to "localhost" may resolve to ::1
    // (cloudflared on Windows), which would give friends "502 Bad Gateway".
    let viewer_addr_v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, current.viewer_port));
    let viewer_listener_v6 = match tokio::net::TcpListener::bind(viewer_addr_v6).await {
        Ok(listener) => Some(listener),
        Err(e) => {
            tracing::warn!("viewer page not on {viewer_addr_v6} (IPv4 only): {e}");
            None
        }
    };
    let control_listener = tokio::net::TcpListener::bind(control_addr)
        .await
        .with_context(|| format!("failed to listen on {control_addr}"))?;

    tracing::info!("viewer page:   http://{viewer_addr}");
    tracing::info!("control panel: http://{control_addr}");
    let autostarted = args.iter().any(|a| a == platform::AUTOSTART_ARG);
    platform::app_started(&format!("http://{control_addr}"), autostarted);

    // The viewer page needs the client address (login guessing limit).
    let viewer = axum::serve(
        viewer_listener,
        server::viewer::router(state.clone()).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown());
    let viewer_router_v6 = server::viewer::router(state.clone());
    let viewer_v6 = async move {
        match viewer_listener_v6 {
            Some(listener) => {
                axum::serve(
                    listener,
                    viewer_router_v6.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .with_graceful_shutdown(shutdown())
                .await
            }
            None => Ok(()),
        }
    };
    let control = axum::serve(
        control_listener,
        server::control::router(state, current.control_port),
    )
    .with_graceful_shutdown(shutdown());
    let servers =
        async { tokio::try_join!(async { viewer.await }, viewer_v6, async { control.await }) };
    // Open WebSockets keep the servers busy; don't wait for them forever.
    // Leaving this function drops every task, which also stops cloudflared.
    let served = tokio::select! {
        result = servers => result.map(|_| ()),
        () = async {
            shutdown().await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        } => Ok(()),
    };
    // Stop all sources before exiting: closes browsers we started and gives
    // apps their speakers back.
    tokio::task::spawn_blocking(move || registry.stop_all()).await?;
    // Hosted mode: send what D1 doesn't have yet (the rest waits in a file).
    if let Some(db) = db::current().filter(|db| db.is_hosted()) {
        let data_dir = settings.data_dir();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            hosted::shutdown(&db, &data_dir),
        )
        .await;
    }
    tracing::info!("only-phil stopped");
    served?;
    Ok(())
}

async fn dispatch_media(
    mut media_rx: mpsc::Receiver<media::MediaPacket>,
    direct_tx: mpsc::Sender<media::MediaPacket>,
    relay_tx: broadcast::Sender<media::MediaPacket>,
) {
    while let Some(packet) = media_rx.recv().await {
        if let media::Payload::Video {
            layer: media::Layer::Hi,
            ..
        } = packet.payload
        {
            wrapped::FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if relay_tx.receiver_count() > 0 {
            let _ = relay_tx.send(packet.clone());
        }
        // Like the sources: never block, drop when the transport is behind.
        let _ = direct_tx.try_send(packet);
    }
}

/// DynDNS mode: the viewer page is also served over HTTPS (Let's Encrypt).
fn start_https(state: &AppState, settings: &SettingsStore) {
    let current = settings.get();
    let hostname = current.dyndns.hostname.trim().to_owned();
    if hostname.is_empty() {
        tracing::warn!("DynDNS mode without a hostname: HTTPS is off");
        return;
    }
    #[cfg(feature = "acme")]
    {
        let router = server::viewer::router(state.clone());
        let cache = settings.data_dir().join("acme");
        tokio::spawn(async move {
            if let Err(e) = net::https::serve(router, current.https_port, hostname, cache).await {
                tracing::error!("HTTPS viewer page: {e:#}");
            }
        });
    }
    #[cfg(not(feature = "acme"))]
    {
        let _ = (state, hostname);
        tracing::error!("this build has no HTTPS support (built without the `acme` feature)");
    }
}

/// Resolves when only-phil should quit: Ctrl+C, and also SIGTERM or the
/// Windows console being closed / the user logging off, so cloudflared is
/// stopped cleanly in those cases too.
async fn shutdown() {
    #[cfg(unix)]
    let other = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(windows)]
    let other = async {
        use tokio::signal::windows;
        match (
            windows::ctrl_close(),
            windows::ctrl_shutdown(),
            windows::ctrl_logoff(),
        ) {
            (Ok(mut close), Ok(mut shutdown), Ok(mut logoff)) => {
                tokio::select! {
                    _ = close.recv() => {}
                    _ = shutdown.recv() => {}
                    _ = logoff.recv() => {}
                }
            }
            _ => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = other => {}
        // The tray icon's "Quit" (Windows).
        () = platform::quit_requested() => {}
    }
}

/// Writes crashes (panics) to the log, which is the only place they show up
/// in Windows release builds, and tells the user once.
fn install_crash_handler() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static SHOWN: AtomicBool = AtomicBool::new(false);
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown error".to_owned());
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("unnamed");
        let report = format!(
            "CRASH in thread '{thread}' at {location}: {message} (build {BUILD})\n{}",
            std::backtrace::Backtrace::force_capture()
        );
        tracing::error!("{report}");
        eprintln!("{report}");
        if !SHOWN.swap(true, Ordering::Relaxed) {
            platform::show_crash(&format!(
                "{message}\n\nat {location} (thread '{thread}')\n\nDetails are in only-phil.log."
            ));
        }
        default_hook(info);
    }));
}

/// Predictions run during streams only: tells the game whether one runs.
fn watch_streams(game: Arc<game::Game>, registry: Arc<Registry>) {
    tokio::spawn(async move {
        let mut streams = registry.subscribe();
        loop {
            let running = !streams.borrow_and_update().is_empty();
            let game = game.clone();
            let _ = tokio::task::spawn_blocking(move || game.set_streaming(running)).await;
            if streams.changed().await.is_err() {
                return;
            }
        }
    });
}

/// Points for watching: every few seconds, the accounts with a stream open
/// get the time added (see [`game::Game::award`]).
fn start_points(game: Arc<game::Game>, registry: Arc<Registry>) {
    tokio::spawn(async move {
        let step = (game::award_interval_secs() / 10).clamp(1, 10);
        let period = std::time::Duration::from_secs(step);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let watching = registry.watching_accounts();
            if !watching.is_empty() {
                let game = game.clone();
                let _ = tokio::task::spawn_blocking(move || game.award(&watching, step)).await;
            }
        }
    });
}
