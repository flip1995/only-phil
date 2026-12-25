//! HTTP servers: the viewer page (friends) and the control panel (streamer).

pub mod assets;
mod calendar;
pub mod control;
pub mod viewer;

use std::sync::Arc;

use crate::auth::Sessions;
use crate::config::{SettingsStore, WebAccess};
use crate::game::Game;
use crate::media::Registry;
use crate::net::dyndns::DynDns;
use crate::net::tunnel::Tunnel;
use crate::transport::DirectTransport;
use crate::transport::cloudflare::Relay;

/// The address friends use (`https://host`), as far as only-phil knows it.
pub fn site_address(settings: &SettingsStore) -> Option<String> {
    let s = settings.get();
    let tunnel_host = TUNNEL_HOST.lock().unwrap().clone();
    let host = pick_site_host(
        &s.hosting.hostname,
        s.web_access,
        tunnel_host,
        &s.dyndns.hostname,
    )?;
    Some(format!("https://{host}"))
}

/// The hosting setting, else the address of the current way in: the last
/// request through the Tunnel, or the DynDNS name. A request's Host only
/// counts in Tunnel mode (see `viewer::via_tunnel`).
fn pick_site_host(
    hosting: &str,
    web_access: WebAccess,
    tunnel_host: Option<String>,
    dyndns: &str,
) -> Option<String> {
    let set = |h: &str| Some(h.to_owned()).filter(|h| !h.is_empty());
    set(hosting).or(match web_access {
        WebAccess::Tunnel => tunnel_host,
        WebAccess::DynDns => set(dyndns),
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_host_comes_from_settings_before_requests() {
        let seen = || Some("stream.example.com".to_owned());
        assert_eq!(
            pick_site_host("hosted.example.com", WebAccess::Tunnel, seen(), "").as_deref(),
            Some("hosted.example.com")
        );
        assert_eq!(
            pick_site_host("", WebAccess::Tunnel, seen(), "old.dyndns.example").as_deref(),
            Some("stream.example.com")
        );
        assert_eq!(
            pick_site_host("", WebAccess::Tunnel, None, "x.example"),
            None
        );
        // DynDNS: the configured name, never a Host a request sent.
        assert_eq!(
            pick_site_host(
                "",
                WebAccess::DynDns,
                Some("evil.example".into()),
                "phil.dyndns.example"
            )
            .as_deref(),
            Some("phil.dyndns.example")
        );
        assert_eq!(
            pick_site_host("", WebAccess::DynDns, Some("evil.example".into()), ""),
            None
        );
    }
}
