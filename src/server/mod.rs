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
