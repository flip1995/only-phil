//! Keeps a DynDNS record pointed at this PC (dyndns2-style update URLs).

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::{Mutex, watch};

use super::{date, stun};
use crate::config::{DynDnsSettings, SettingsStore, WebAccess};

/// How often the addresses are compared with the last update.
const CHECK_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Unchanged addresses are re-sent this often. More often counts as abuse
/// with many providers ("nochg" spam).
const REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// After a temporary failure, wait this long before retrying, doubling up to
/// [`MAX_BACKOFF`].
const FIRST_BACKOFF: Duration = Duration::from_secs(5 * 60);
const MAX_BACKOFF: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Default, Serialize)]
pub struct DynDnsStatus {
    /// Whether DynDNS is the selected web access and configured.
    pub active: bool,
    pub last: Option<UpdateResult>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateResult {
    /// Unix seconds.
    pub at: u64,
    pub ok: bool,
    /// The provider's answer (first line), or the error.
    pub response: String,
    /// What it means, in plain words.
    pub message: String,
    pub ipv4: Option<Ipv4Addr>,
    pub ipv6: Option<Ipv6Addr>,
}

/// What the provider said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Updated,
    Unchanged,
    Failed(String),
    /// The dyndns2 protocol says to stop sending updates after these
    /// (wrong login, unknown host, abuse block, …): repeating them gets the
    /// host blocked. Only a settings change or the Test button tries again.
    Refused(String),
}

/// Interprets a dyndns2 response body (`good 1.2.3.4`, `nochg`, `badauth`, …).
pub fn parse_response(status: u16, body: &str) -> Outcome {
    let first = body.trim().lines().next().unwrap_or_default().trim();
    let code = first
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match code.as_str() {
        "good" => Outcome::Updated,
        "nochg" => Outcome::Unchanged,
        "badauth" => Outcome::Refused("Wrong DynDNS username or password.".into()),
        "nohost" => Outcome::Refused("The provider doesn't know this hostname.".into()),
        "notfqdn" => Outcome::Refused("The hostname is not a full domain name.".into()),
        "numhost" => Outcome::Refused("Too many hosts in one update.".into()),
        "abuse" => {
            Outcome::Refused("The provider blocked updates for this host (too many).".into())
        }
        "badagent" => Outcome::Refused("The provider rejected the update client.".into()),
        "dnserr" | "911" => Outcome::Failed("The provider has a problem; try again later.".into()),
        "!donator" => Outcome::Refused("This feature needs a paid account at the provider.".into()),
        _ if status == 401 || status == 403 => {
            Outcome::Refused("Wrong DynDNS username or password.".into())
        }
        _ if (200..300).contains(&status) && first.is_empty() => Outcome::Updated,
        _ => Outcome::Failed(format!("Unexpected answer (HTTP {status}): {first}")),
    }
}

/// Fills `{ip}`, `{ip6}` and `{hostname}` into the update URL.
pub fn build_url(
    template: &str,
    hostname: &str,
    ipv4: Option<Ipv4Addr>,
    ipv6: Option<Ipv6Addr>,
) -> Result<String, String> {
    let mut url = template.replace("{hostname}", hostname);
    if url.contains("{ip6}") {
        let ip = ipv6.ok_or("This PC has no public IPv6 address for {ip6}.")?;
        url = url.replace("{ip6}", &ip.to_string());
    }
    if url.contains("{ip}") {
        let ip = ipv4.ok_or("The public IPv4 address for {ip} couldn't be determined.")?;
        url = url.replace("{ip}", &ip.to_string());
    }
    Ok(url)
}

/// The PC's public (global unicast) IPv6 address, if any. Picks the lowest
/// so the choice is stable while the set of addresses doesn't change.
pub fn public_ipv6() -> Option<Ipv6Addr> {
    let interfaces = if_addrs::get_if_addrs().ok()?;
    interfaces
        .iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V6(ip) => Some(ip),
            std::net::IpAddr::V4(_) => None,
        })
        .filter(is_global_ipv6)
        .min()
}

pub fn is_global_ipv6(ip: &Ipv6Addr) -> bool {
    // 2000::/3 is the global unicast range.
    (ip.segments()[0] & 0xe000) == 0x2000
}

/// What the updater knows between checks.
#[derive(Debug, Default)]
struct UpdateState {
    /// When the last successful update was sent, and for which addresses.
    last_ok: Option<(Instant, Option<Ipv4Addr>, Option<Ipv6Addr>)>,
    /// A permanent refusal: no automatic updates until settings change.
    refused: bool,
    /// After temporary failures: no automatic update before this.
    retry_at: Option<Instant>,
    backoff: Duration,
}

/// How an update attempt ended, for [`UpdateState::record`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attempt {
    Ok,
    Temporary,
    Refused,
}

impl UpdateState {
    /// Whether an automatic (not forced) update should be sent now.
    fn due(&self, now: Instant, ipv4: Option<Ipv4Addr>, ipv6: Option<Ipv6Addr>) -> bool {
        if self.refused || self.retry_at.is_some_and(|at| now < at) {
            return false;
        }
        match self.last_ok {
            None => true,
            Some((at, v4, v6)) => {
                v4 != ipv4 || v6 != ipv6 || now.duration_since(at) >= REFRESH_INTERVAL
            }
        }
    }

    fn record(
        &mut self,
        now: Instant,
        attempt: Attempt,
        ipv4: Option<Ipv4Addr>,
        ipv6: Option<Ipv6Addr>,
    ) {
        match attempt {
            Attempt::Ok => {
                *self = Self {
                    last_ok: Some((now, ipv4, ipv6)),
                    ..Self::default()
                };
            }
            Attempt::Temporary => {
                self.last_ok = None;
                self.backoff = if self.backoff.is_zero() {
                    FIRST_BACKOFF
                } else {
                    (self.backoff * 2).min(MAX_BACKOFF)
                };
                self.retry_at = Some(now + self.backoff);
            }
            Attempt::Refused => {
                self.last_ok = None;
                self.refused = true;
                self.retry_at = None;
            }
        }
    }
}

#[derive(Clone)]
pub struct DynDns {
    settings: Arc<SettingsStore>,
    http: reqwest::Client,
    status: watch::Sender<DynDnsStatus>,
    /// Serializes updates (background loop and the Test button).
    lock: Arc<Mutex<UpdateState>>,
}

impl DynDns {
    pub fn start(settings: Arc<SettingsStore>, http: reqwest::Client) -> Self {
        let this = Self {
            settings,
            http,
            status: watch::Sender::new(DynDnsStatus::default()),
            lock: Arc::new(Mutex::new(UpdateState::default())),
        };
        tokio::spawn(this.clone().run());
        this
    }

    pub fn status(&self) -> DynDnsStatus {
        self.status.borrow().clone()
    }

    fn config(&self) -> Option<DynDnsSettings> {
        let settings = self.settings.get();
        let active =
            settings.web_access == WebAccess::DynDns && !settings.dyndns.update_url.is_empty();
        active.then_some(settings.dyndns)
    }

    async fn run(self) {
        let mut changes = self.settings.subscribe();
        let mut config = self.config();
        loop {
            self.status.send_modify(|s| s.active = config.is_some());
            if config.is_some() {
                self.update(false).await;
            }
            tokio::select! {
                _ = tokio::time::sleep(CHECK_INTERVAL) => {}
                Ok(()) = changes.changed() => {
                    let new = self.config();
                    if new != config {
                        // DynDNS settings changed: update with the new values
                        // (this also lifts a refusal and any backoff).
                        *self.lock.lock().await = UpdateState::default();
                        config = new;
                    }
                }
            }
        }
    }

    /// Sends an update if one is due, or always with `force` (the Test
    /// button). Returns the result.
    pub async fn update(&self, force: bool) -> Option<UpdateResult> {
        let config = self.config()?;
        let mut state = self.lock.lock().await;
        let ipv6 = public_ipv6();
        let ipv4 = match stun::public_ipv4(stun::CLOUDFLARE_STUN).await {
            Ok(ip) => Some(ip),
            Err(e) => {
                tracing::debug!("public IPv4 lookup failed: {e:#}");
                None
            }
        };
        if !force && !state.due(Instant::now(), ipv4, ipv6) {
            return self.status.borrow().last.clone();
        }
        let (mut result, attempt) = self.send(&config, ipv4, ipv6).await;
        state.record(Instant::now(), attempt, ipv4, ipv6);
        match attempt {
            Attempt::Ok => tracing::info!("DynDNS: {}", result.message),
            Attempt::Temporary => {
                let minutes = state.backoff.as_secs().div_ceil(60);
                result.message = format!("{} Next try in {minutes} min.", result.message);
                tracing::warn!("DynDNS update failed: {}", result.message);
            }
            Attempt::Refused => {
                result.message = format!(
                    "{} Automatic updates are paused until you change the DynDNS settings or click Test.",
                    result.message
                );
                tracing::warn!("DynDNS update refused: {}", result.message);
            }
        }
        self.status.send_modify(|s| s.last = Some(result.clone()));
        Some(result)
    }

    async fn send(
        &self,
        config: &DynDnsSettings,
        ipv4: Option<Ipv4Addr>,
        ipv6: Option<Ipv6Addr>,
    ) -> (UpdateResult, Attempt) {
        let result = |attempt: Attempt, response: String, message: String| {
            let result = UpdateResult {
                at: date::unix_now(),
                ok: attempt == Attempt::Ok,
                response,
                message,
                ipv4,
                ipv6,
            };
            (result, attempt)
        };
        let url = match build_url(&config.update_url, &config.hostname, ipv4, ipv6) {
            Ok(url) => url,
            // E.g. no IPv6 address right now: may change, so retry later.
            Err(message) => return result(Attempt::Temporary, String::new(), message),
        };
        let mut request = self.http.get(&url);
        if !config.username.is_empty() || config.password.is_some() {
            request = request.basic_auth(&config.username, config.password.as_deref());
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(e) => {
                return result(
                    Attempt::Temporary,
                    String::new(),
                    format!("Couldn't reach the DynDNS provider: {e}"),
                );
            }
        };
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        let first_line = body.trim().lines().next().unwrap_or_default().to_owned();
        match parse_response(status, &body) {
            Outcome::Updated => result(Attempt::Ok, first_line, "Address updated.".into()),
            Outcome::Unchanged => result(Attempt::Ok, first_line, "Address is up to date.".into()),
            Outcome::Failed(message) => result(Attempt::Temporary, first_line, message),
            Outcome::Refused(message) => result(Attempt::Refused, first_line, message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses() {
        assert_eq!(parse_response(200, "good 1.2.3.4\n"), Outcome::Updated);
        assert_eq!(parse_response(200, "nochg 1.2.3.4"), Outcome::Unchanged);
        assert_eq!(parse_response(200, "GOOD"), Outcome::Updated);
        assert!(
            matches!(parse_response(200, "badauth"), Outcome::Refused(m) if m.contains("password"))
        );
        assert!(
            matches!(parse_response(401, "<html>Unauthorized</html>"), Outcome::Refused(m) if m.contains("password"))
        );
        assert!(
            matches!(parse_response(200, "nohost"), Outcome::Refused(m) if m.contains("hostname"))
        );
        assert!(matches!(parse_response(200, "abuse"), Outcome::Refused(_)));
        assert!(matches!(parse_response(200, "911"), Outcome::Failed(_)));
        assert!(matches!(parse_response(200, "dnserr"), Outcome::Failed(_)));
        assert!(
            matches!(parse_response(500, "oops"), Outcome::Failed(m) if m.contains("HTTP 500"))
        );
    }

    #[test]
    fn refusals_stop_and_failures_back_off() {
        let now = Instant::now();
        let v4 = Some(Ipv4Addr::new(203, 0, 113, 5));
        let mut state = UpdateState::default();
        assert!(state.due(now, v4, None));

        // Temporary failures: 5 min, then doubling up to an hour.
        state.record(now, Attempt::Temporary, v4, None);
        assert!(!state.due(now + Duration::from_secs(60), v4, None));
        assert!(state.due(now + FIRST_BACKOFF, v4, None));
        for _ in 0..10 {
            state.record(now, Attempt::Temporary, v4, None);
        }
        assert_eq!(state.backoff, MAX_BACKOFF);

        // Success resets; unchanged addresses aren't re-sent before an hour.
        state.record(now, Attempt::Ok, v4, None);
        assert!(!state.due(now + CHECK_INTERVAL, v4, None));
        assert!(state.due(
            now + CHECK_INTERVAL,
            Some(Ipv4Addr::new(203, 0, 113, 6)),
            None
        ));
        assert!(state.due(now + REFRESH_INTERVAL, v4, None));

        // A refusal stops automatic updates for good (until settings change).
        state.record(now, Attempt::Refused, v4, None);
        assert!(!state.due(now + Duration::from_secs(24 * 3600), v4, None));
        assert!(!state.due(now, Some(Ipv4Addr::new(198, 51, 100, 1)), None));
    }

    #[test]
    fn url_templates() {
        let v4 = Some(Ipv4Addr::new(203, 0, 113, 5));
        let v6 = Some("2001:db8::1".parse().unwrap());
        assert_eq!(
            build_url("https://dyndns.kasserver.com", "a.example", v4, v6).unwrap(),
            "https://dyndns.kasserver.com"
        );
        assert_eq!(
            build_url(
                "https://x/nic/update?hostname={hostname}&myip={ip},{ip6}",
                "a.example",
                v4,
                v6
            )
            .unwrap(),
            "https://x/nic/update?hostname=a.example&myip=203.0.113.5,2001:db8::1"
        );
        assert!(build_url("https://x/?myip={ip6}", "a", v4, None).is_err());
        assert!(build_url("https://x/?myip={ip}", "a", None, v6).is_err());
    }

    #[test]
    fn global_ipv6() {
        assert!(is_global_ipv6(&"2001:a61:274e::1".parse().unwrap()));
        assert!(!is_global_ipv6(&"fd0a:d174::1".parse().unwrap()));
        assert!(!is_global_ipv6(&"fe80::1".parse().unwrap()));
        assert!(!is_global_ipv6(&"::1".parse().unwrap()));
    }
}
