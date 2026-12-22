//! "Test connection": explains which addresses friends use to reach the PC
//! and what has to be open, based on what only-phil knows locally.

use std::net::{IpAddr, SocketAddr};

use serde::Serialize;

use super::dyndns::{DynDnsStatus, is_global_ipv6};
use super::tunnel::{TunnelState, TunnelStatus};
use crate::config::{Settings, Transport, WebAccess};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Error,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub level: Level,
    pub title: String,
    pub detail: String,
}

fn check(level: Level, title: impl Into<String>, detail: impl Into<String>) -> Check {
    Check {
        level,
        title: title.into(),
        detail: detail.into(),
    }
}

pub async fn report(
    settings: &Settings,
    media_addrs: &[SocketAddr],
    tunnel: &TunnelStatus,
    dyndns: &DynDnsStatus,
) -> Vec<Check> {
    let mut checks = Vec::new();

    // How friends open the page.
    match settings.web_access {
        WebAccess::Tunnel => checks.push(match tunnel.state {
            TunnelState::Connected => check(
                Level::Ok,
                "Web page: Cloudflare Tunnel connected",
                "Friends open the hostname you set up for the tunnel in Cloudflare. No port forwarding is needed for the page.",
            ),
            TunnelState::Off => check(
                Level::Error,
                "Web page: Cloudflare Tunnel not set up",
                "Paste your tunnel token under Web access.",
            ),
            _ => check(
                Level::Error,
                "Web page: Cloudflare Tunnel not connected",
                tunnel.message.clone(),
            ),
        }),
        WebAccess::DynDns => {
            let host = settings.dyndns.hostname.trim();
            if host.is_empty() {
                checks.push(check(
                    Level::Error,
                    "Web page: no address set",
                    "Enter your hostname under Web access → DynDNS.",
                ));
            } else {
                checks.push(dns_check(host, dyndns).await);
                checks.push(check(
                    Level::Info,
                    format!("Web page: https://{host}"),
                    format!(
                        "Forward TCP port {} in your router to this PC (and allow it in the IPv6 firewall). The HTTPS certificate is fetched automatically on the first visit.",
                        settings.https_port
                    ),
                ));
            }
            match &dyndns.last {
                Some(last) if last.ok => {
                    checks.push(check(Level::Ok, "DynDNS update", last.message.clone()))
                }
                Some(last) => {
                    checks.push(check(Level::Error, "DynDNS update failed", last.message.clone()))
                }
                None => checks.push(check(
                    Level::Warn,
                    "DynDNS",
                    "No update sent yet. Check the update URL, then click Test.",
                )),
            }
        }
    }

    // How media reaches them.
    let port = media_addrs
        .first()
        .map(SocketAddr::port)
        .unwrap_or(settings.udp_port);
    let public_v6: Vec<_> = media_addrs
        .iter()
        .filter(|a| matches!(a.ip(), IpAddr::V6(ip) if is_global_ipv6(&ip)))
        .collect();
    let private_v4: Vec<_> = media_addrs.iter().filter(|a| a.is_ipv4()).collect();
    match settings.transport {
        Transport::Cloudflare => checks.push(check(
            Level::Info,
            "Streams: through Cloudflare",
            "Your PC uploads each stream once to Cloudflare. No port needs to be open for the streams.",
        )),
        Transport::Direct => {
            if public_v6.is_empty() {
                checks.push(check(
                    Level::Warn,
                    "Streams: no public IPv6 address",
                    format!(
                        "Friends can only reach the streams through an IPv4 port forwarding of UDP {port} to this PC{}.",
                        if settings.relay_ipv4 { ", or through the Cloudflare relay" } else { "" }
                    ),
                ));
            } else {
                let list = public_v6.iter().map(|a| a.ip().to_string()).collect::<Vec<_>>().join(", ");
                checks.push(check(
                    Level::Info,
                    "Streams: direct over IPv6",
                    format!(
                        "Friends with IPv6 connect to {list} on UDP port {port}. Allow incoming UDP {port} to this PC in your router's IPv6 firewall."
                    ),
                ));
            }
            if !private_v4.is_empty() {
                checks.push(check(
                    Level::Info,
                    "Streams: IPv4",
                    format!(
                        "For friends with IPv4 only: forward UDP {port} to {} in your router. This doesn't work with DS-Lite; use the IPv4 relay instead.",
                        private_v4.iter().map(|a| a.ip().to_string()).collect::<Vec<_>>().join(", ")
                    ),
                ));
            }
            checks.push(if settings.relay_ipv4 {
                check(
                    Level::Info,
                    "IPv4 relay: on",
                    "Friends whose direct connection fails are relayed through Cloudflare (counts toward your traffic limit).",
                )
            } else {
                check(
                    Level::Info,
                    "IPv4 relay: off",
                    "Friends whose direct connection fails see a message asking you to turn on the IPv4 relay.",
                )
            });
        }
    }
    checks
}

/// Does the hostname point at this PC?
async fn dns_check(host: &str, dyndns: &DynDnsStatus) -> Check {
    let resolved: Vec<IpAddr> = match tokio::net::lookup_host((host, 443)).await {
        Ok(addrs) => addrs.map(|a| a.ip()).collect(),
        Err(e) => {
            return check(
                Level::Error,
                format!("DNS: {host} doesn't resolve"),
                format!("{e}. Check the DynDNS settings and wait a few minutes."),
            );
        }
    };
    let expected: Vec<IpAddr> = dyndns
        .last
        .iter()
        .flat_map(|l| [l.ipv4.map(IpAddr::V4), l.ipv6.map(IpAddr::V6)])
        .flatten()
        .collect();
    let list = resolved
        .iter()
        .map(IpAddr::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    if expected.is_empty() || resolved.iter().any(|ip| expected.contains(ip)) {
        check(
            Level::Ok,
            format!("DNS: {host}"),
            format!("Points to {list}."),
        )
    } else {
        check(
            Level::Warn,
            format!("DNS: {host} points elsewhere"),
            format!(
                "It points to {list}, but this PC's addresses are {}. DNS changes can take a few minutes.",
                expected
                    .iter()
                    .map(IpAddr::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
    }
}
