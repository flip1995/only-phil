//! How viewers reach the PC: Cloudflare Tunnel or DynDNS + HTTPS, plus the
//! helpers they share.

pub mod date;
pub mod dyndns;
#[cfg(feature = "acme")]
pub mod https;
pub mod reachability;
pub mod stun;
pub mod tunnel;

use std::time::Duration;

/// The HTTP client for everything only-phil talks to (Cloudflare, GitHub,
/// DynDNS providers). Uses the operating system's TLS (SChannel on Windows).
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("only-phil/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .expect("HTTP client")
}
