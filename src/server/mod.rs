//! HTTP servers: the viewer page (friends) and the control panel (streamer).

pub mod assets;
pub mod control;
pub mod viewer;

use std::sync::Arc;

use crate::auth::Sessions;
use crate::config::SettingsStore;
use crate::game::Game;
use crate::media::Registry;
use crate::net::dyndns::DynDns;
use crate::net::tunnel::Tunnel;
use crate::transport::DirectTransport;
use crate::transport::cloudflare::Relay;

/// The address friends use (`https://host`), as far as only-phil knows it:
/// the hosting setting, else the last request through the Tunnel, else the
/// DynDNS name.
pub fn site_address(settings: &SettingsStore) -> Option<String> {
    let s = settings.get();
    let host = Some(s.hosting.hostname)
        .filter(|h| !h.is_empty())
        .or_else(|| TUNNEL_HOST.lock().unwrap().clone())
        .or_else(|| Some(s.dyndns.hostname).filter(|h| !h.is_empty()))?;
    Some(format!("https://{host}"))
}

/// The host name of the last request that came through the Cloudflare Tunnel.
pub static TUNNEL_HOST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[derive(Clone)]
pub struct AppState {
    pub settings: Arc<SettingsStore>,
    pub sessions: Arc<Sessions>,
    pub game: Arc<Game>,
    pub registry: Arc<Registry>,
    pub transport: DirectTransport,
    pub relay: Relay,
    pub tunnel: Tunnel,
    pub dyndns: DynDns,
}
