//! Persistent settings, stored as TOML in the user's config directory.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

/// How media reaches the viewers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// The PC sends every stream to every viewer itself (WebRTC).
    #[default]
    Direct,
    /// The PC uploads each stream once to Cloudflare Realtime, which fans it out.
    Cloudflare,
}

/// How viewers reach the page and the signaling WebSocket.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebAccess {
    /// A Cloudflare Tunnel forwards to the local viewer port.
    #[default]
    Tunnel,
    /// The PC is reachable directly; a DynDNS record points at it.
    DynDns,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// PBKDF2 hash of the viewer password ([`crate::auth`]). `None` until
    /// one is set; a hash in another format counts as not set.
    pub password_hash: Option<String>,
    /// Port of the viewer page (bound to 127.0.0.1; the Tunnel origin).
    pub viewer_port: u16,
    /// Port of the control panel (bound to 127.0.0.1 only).
    pub control_port: u16,
    /// UDP port for WebRTC media in Direct mode.
    pub udp_port: u16,
    pub transport: Transport,
    pub web_access: WebAccess,
    /// In Direct mode, relay viewers without an IPv6 path via Cloudflare TURN.
    pub relay_ipv4: bool,
    /// Cloudflare Tunnel token (secret), for [`WebAccess::Tunnel`].
    pub tunnel_token: Option<String>,
    /// HTTPS port of the viewer page in [`WebAccess::DynDns`] mode.
    pub https_port: u16,
    pub dyndns: DynDnsSettings,
    pub cloudflare: CloudflareSettings,
    /// How new streams are sent: the quality last chosen for any stream.
    pub stream_quality: crate::media::StreamQuality,
    /// Proxy for the stream browser (Chrome's `--proxy-server`).
    pub browser_proxy: BrowserProxy,
    /// Collect the yearly "Wrapped" stats on this PC.
    pub wrapped_collect: bool,
    /// Show friends a "Wrapped" button on the viewer page.
    pub wrapped_button: bool,
    /// Send friends who want it a notification when streaming starts.
    pub notify_live: bool,
    /// Names given to streams, newest first: the dashboard offers them
    /// again, so the same show keeps the same name (and adds up in Wrapped).
    pub stream_names: Vec<String>,
    /// Hosted mode: the data in Cloudflare D1 and a Worker serving the site
    /// while the PC is off.
    pub hosting: HostingSettings,
}

/// Hosted mode (see [`crate::hosted`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostingSettings {
    /// The data is in D1 (else in the local SQLite file).
    pub enabled: bool,
    pub account_id: String,
    pub database_id: String,
    /// Secret: API token with D1 and Workers permissions.
    pub api_token: Option<String>,
    /// The site's address, e.g. `stream.example.com`.
    pub hostname: String,
    /// The only-phil version whose Worker is deployed.
    pub worker_version: String,
}

impl HostingSettings {
    /// What [`crate::db::d1`] needs, if everything is there.
    pub fn d1(&self) -> Option<crate::db::d1::D1Config> {
        let token = self.api_token.clone()?;
        (!self.account_id.is_empty() && !self.database_id.is_empty()).then(|| {
            crate::db::d1::D1Config {
                account_id: self.account_id.clone(),
                database_id: self.database_id.clone(),
                api_token: token,
                api_base: crate::db::d1::API_BASE.to_owned(),
            }
        })
    }
}

/// How many stream names the dashboard remembers.
pub const MAX_STREAM_NAMES: usize = 50;

impl Settings {
    /// Puts `name` first in [`Settings::stream_names`] and returns the
    /// spelling to use: an earlier name that differs only in case wins, so
    /// "darts" stays "Darts" (one show in Wrapped). Empty names: `""`.
    pub fn remember_stream_name(&mut self, name: &str) -> String {
        let name = name.trim();
        if name.is_empty() {
            return String::new();
        }
        let earlier = self
            .stream_names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(name));
        let name = match earlier {
            Some(i) => self.stream_names.remove(i),
            None => name.to_owned(),
        };
        self.stream_names.insert(0, name.clone());
        self.stream_names.truncate(MAX_STREAM_NAMES);
        name
    }
}

/// A proxy that only-phil's Chrome windows can use, e.g. `socks5://127.0.0.1:1080`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserProxy {
    /// Empty = no proxy.
    pub server: String,
    /// Which sites go through the proxy.
    pub scope: ProxyScope,
    /// [`ProxyScope::All`]: hosts that bypass the proxy, `;`-separated.
    pub bypass: String,
    /// [`ProxyScope::Only`]: the only hosts that use the proxy, `;`-separated
    /// patterns like `*.example.com` (which also matches `example.com`).
    pub only: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyScope {
    /// Every site, except the bypass list (Chrome's `--proxy-server`).
    #[default]
    All,
    /// Only the listed sites (a generated PAC script); everything else direct.
    Only,
}

/// Host patterns, lowercased: Chrome hands PAC scripts lowercase host names,
/// and `shExpMatch` is case-sensitive.
fn host_list(text: &str) -> Vec<String> {
    text.split([';', ',', '\n', ' '])
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn valid_pattern(pattern: &str) -> bool {
    !pattern.is_empty()
        && pattern
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-*_[]:<>".contains(c))
}

impl BrowserProxy {
    /// Normalizes and checks the values; the error is shown to the user.
    pub fn validated(
        server: &str,
        scope: ProxyScope,
        bypass: &str,
        only: &str,
    ) -> Result<Self, String> {
        let server = server.trim().to_owned();
        let bypass = host_list(bypass);
        let only = host_list(only);
        if let Some(bad) = bypass.iter().chain(&only).find(|h| !valid_pattern(h)) {
            return Err(format!(
                "\"{bad}\" isn't a host name or pattern like *.example.com"
            ));
        }
        let proxy = Self {
            server: server.clone(),
            scope,
            bypass: bypass.join(";"),
            only: only.join(";"),
        };
        if server.is_empty() {
            return Ok(proxy);
        }
        let (_, rest) = split_scheme(&server)
            .ok_or("The proxy must start with socks5://, socks4://, http:// or https://")?;
        let (host, port) = rest
            .rsplit_once(':')
            .ok_or("Add the port, e.g. socks5://127.0.0.1:1080")?;
        let port_ok = port.parse::<u16>().is_ok_and(|p| p > 0);
        let host_ok = !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_[]:".contains(c));
        if !port_ok || !host_ok {
            return Err("That doesn't look like host:port, e.g. socks5://127.0.0.1:1080".into());
        }
        if scope == ProxyScope::Only && only.is_empty() {
            return Err("List the sites that should use the proxy, e.g. *.example.com".into());
        }
        Ok(proxy)
    }

    /// Chrome command-line flags for this proxy (none if unset).
    pub fn chrome_flags(&self) -> Vec<String> {
        let Some((scheme, address)) = split_scheme(&self.server) else {
            return Vec::new();
        };
        match self.scope {
            ProxyScope::All => {
                let mut flags = vec![format!("--proxy-server={}", self.server)];
                if !self.bypass.is_empty() {
                    flags.push(format!("--proxy-bypass-list={}", self.bypass));
                }
                flags
            }
            ProxyScope::Only => {
                let kind = match scheme {
                    "socks5" => "SOCKS5",
                    "socks4" => "SOCKS",
                    "https" => "HTTPS",
                    _ => "PROXY",
                };
                let pac = pac_script(&format!("{kind} {address}"), &host_list(&self.only));
                vec![format!(
                    "--proxy-pac-url=data:application/x-ns-proxy-autoconfig,{}",
                    percent_encode(&pac)
                )]
            }
        }
    }
}

fn split_scheme(server: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = server.split_once("://")?;
    matches!(scheme, "socks5" | "socks4" | "http" | "https").then_some((scheme, rest))
}

/// A PAC script: the listed hosts go through `proxy`, everything else direct.
/// No DIRECT fallback for them, so a site never sees the real location.
fn pac_script(proxy: &str, sites: &[String]) -> String {
    let list = sites
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "function FindProxyForURL(url, host) {{\n\
         var sites = [{list}];\n\
         for (var i = 0; i < sites.length; i++) {{\n\
         var s = sites[i];\n\
         if (shExpMatch(host, s) || (s.substring(0, 2) == \"*.\" && host == s.substring(2))) return \"{proxy}\";\n\
         }}\n\
         return \"DIRECT\";\n\
         }}\n"
    )
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// DynDNS updater settings for [`WebAccess::DynDns`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DynDnsSettings {
    /// The address friends open, e.g. `stream.example.com`. Also the name of
    /// the HTTPS certificate.
    pub hostname: String,
    /// The provider's update URL. `{ip}`, `{ip6}` and `{hostname}` are
    /// replaced; without placeholders the provider detects the address.
    pub update_url: String,
    pub username: String,
    /// Secret.
    pub password: Option<String>,
}

/// Cloudflare Realtime (SFU relay, TURN) and usage-limit settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudflareSettings {
    pub account_id: String,
    pub sfu_app_id: String,
    /// Secret: the SFU app's secret ("app token").
    pub sfu_app_secret: Option<String>,
    pub turn_key_id: String,
    /// Secret: the TURN key's API token.
    pub turn_api_token: Option<String>,
    /// Secret: API token with "Account Analytics: Read", used for the limit.
    pub analytics_token: Option<String>,
    /// Hard limit for Cloudflare egress per billing period.
    pub monthly_limit_gb: f64,
    /// Day of the month (1-28) on which the billing period starts.
    pub billing_cycle_day: u8,
}

impl Default for CloudflareSettings {
    fn default() -> Self {
        Self {
            account_id: String::new(),
            sfu_app_id: String::new(),
            sfu_app_secret: None,
            turn_key_id: String::new(),
            turn_api_token: None,
            analytics_token: None,
            monthly_limit_gb: 950.0,
            billing_cycle_day: 1,
        }
    }
}

impl CloudflareSettings {
    /// Everything needed to relay media through the SFU.
    pub fn sfu_configured(&self) -> bool {
        !self.sfu_app_id.trim().is_empty() && self.sfu_app_secret.is_some()
    }

    /// Everything needed to read the usage for the traffic limit.
    pub fn usage_configured(&self) -> bool {
        !self.account_id.trim().is_empty() && self.analytics_token.is_some()
    }

    pub fn turn_configured(&self) -> bool {
        !self.turn_key_id.trim().is_empty() && self.turn_api_token.is_some()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            password_hash: None,
            viewer_port: 8080,
            control_port: 8090,
            udp_port: 443,
            transport: Transport::default(),
            web_access: WebAccess::default(),
            relay_ipv4: false,
            tunnel_token: None,
            https_port: 443,
            dyndns: DynDnsSettings::default(),
            cloudflare: CloudflareSettings::default(),
            stream_quality: crate::media::StreamQuality::default(),
            browser_proxy: BrowserProxy::default(),
            wrapped_collect: true,
            wrapped_button: false,
            notify_live: true,
            stream_names: Vec::new(),
            hosting: HostingSettings::default(),
        }
    }
}

/// Settings as shown to the control panel: no secrets.
#[derive(Debug, Clone, Serialize)]
pub struct SettingsView {
    pub password_set: bool,
    pub viewer_port: u16,
    pub control_port: u16,
    pub udp_port: u16,
    pub transport: Transport,
    pub web_access: WebAccess,
    pub relay_ipv4: bool,
    pub tunnel_token_set: bool,
    pub https_port: u16,
    pub dyndns: DynDnsView,
    pub cloudflare: CloudflareView,
    pub wrapped_collect: bool,
    pub wrapped_button: bool,
    pub notify_live: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DynDnsView {
    pub hostname: String,
    pub update_url: String,
    pub username: String,
    pub password_set: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CloudflareView {
    pub account_id: String,
    pub sfu_app_id: String,
    pub sfu_app_secret_set: bool,
    pub turn_key_id: String,
    pub turn_api_token_set: bool,
    pub analytics_token_set: bool,
    pub monthly_limit_gb: f64,
    pub billing_cycle_day: u8,
}

/// A partial update from the control panel. Port changes apply after a restart.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsUpdate {
    pub viewer_port: Option<u16>,
    pub control_port: Option<u16>,
    pub udp_port: Option<u16>,
    pub transport: Option<Transport>,
    pub web_access: Option<WebAccess>,
    pub relay_ipv4: Option<bool>,
    /// Secrets: `Some("")` clears, `None` keeps the current value.
    pub tunnel_token: Option<String>,
    pub https_port: Option<u16>,
    pub dyndns: Option<DynDnsUpdate>,
    pub cloudflare: Option<CloudflareUpdate>,
    pub wrapped_collect: Option<bool>,
    pub wrapped_button: Option<bool>,
    pub notify_live: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DynDnsUpdate {
    pub hostname: Option<String>,
    pub update_url: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudflareUpdate {
    pub account_id: Option<String>,
    pub sfu_app_id: Option<String>,
    pub sfu_app_secret: Option<String>,
    pub turn_key_id: Option<String>,
    pub turn_api_token: Option<String>,
    pub analytics_token: Option<String>,
    pub monthly_limit_gb: Option<f64>,
    pub billing_cycle_day: Option<u8>,
}

/// Applies a secret from the control panel: `None` keeps it, an empty string clears it.
fn set_secret(target: &mut Option<String>, value: Option<String>) {
    if let Some(value) = value {
        let value = value.trim();
        *target = (!value.is_empty()).then(|| value.to_owned());
    }
}

fn set_text(target: &mut String, value: Option<String>) {
    if let Some(value) = value {
        *target = value.trim().to_owned();
    }
}

impl Settings {
    pub fn view(&self) -> SettingsView {
        SettingsView {
            password_set: self
                .password_hash
                .as_deref()
                .is_some_and(crate::auth::is_password_hash),
            viewer_port: self.viewer_port,
            control_port: self.control_port,
            udp_port: self.udp_port,
            transport: self.transport,
            web_access: self.web_access,
            relay_ipv4: self.relay_ipv4,
            tunnel_token_set: self.tunnel_token.is_some(),
            https_port: self.https_port,
            dyndns: DynDnsView {
                hostname: self.dyndns.hostname.clone(),
                update_url: self.dyndns.update_url.clone(),
                username: self.dyndns.username.clone(),
                password_set: self.dyndns.password.is_some(),
            },
            cloudflare: CloudflareView {
                account_id: self.cloudflare.account_id.clone(),
                sfu_app_id: self.cloudflare.sfu_app_id.clone(),
                sfu_app_secret_set: self.cloudflare.sfu_app_secret.is_some(),
                turn_key_id: self.cloudflare.turn_key_id.clone(),
                turn_api_token_set: self.cloudflare.turn_api_token.is_some(),
                analytics_token_set: self.cloudflare.analytics_token.is_some(),
                monthly_limit_gb: self.cloudflare.monthly_limit_gb,
                billing_cycle_day: self.cloudflare.billing_cycle_day,
            },
            wrapped_collect: self.wrapped_collect,
            wrapped_button: self.wrapped_button,
            notify_live: self.notify_live,
        }
    }

    /// Applies a control-panel change. Port conflicts are refused (the error
    /// is shown to the user) and leave `self` unchanged.
    pub fn apply(&mut self, update: SettingsUpdate) -> Result<(), String> {
        let mut next = self.clone();
        next.apply_unchecked(update);
        next.check_ports()?;
        *self = next;
        Ok(())
    }

    /// Ports that can't work: 0, or two listeners on the same TCP port. A bad
    /// combination would keep only-phil from starting at all.
    pub fn check_ports(&self) -> Result<(), String> {
        let named = [
            ("Viewer page port", self.viewer_port),
            ("Control panel port", self.control_port),
            ("UDP port", self.udp_port),
            ("HTTPS port", self.https_port),
        ];
        if let Some((name, _)) = named.iter().find(|(_, port)| *port == 0) {
            return Err(format!("{name} can't be 0."));
        }
        if self.viewer_port == self.control_port {
            return Err("The viewer page and the control panel need different ports.".into());
        }
        if self.web_access == WebAccess::DynDns
            && (self.https_port == self.viewer_port || self.https_port == self.control_port)
        {
            return Err(
                "The HTTPS port must differ from the viewer page and control panel ports.".into(),
            );
        }
        Ok(())
    }

    fn apply_unchecked(&mut self, update: SettingsUpdate) {
        let SettingsUpdate {
            viewer_port,
            control_port,
            udp_port,
            transport,
            web_access,
            relay_ipv4,
            tunnel_token,
            https_port,
            dyndns,
            cloudflare,
            wrapped_collect,
            wrapped_button,
            notify_live,
        } = update;
        if let Some(v) = notify_live {
            self.notify_live = v;
        }
        if let Some(v) = wrapped_collect {
            self.wrapped_collect = v;
        }
        if let Some(v) = wrapped_button {
            self.wrapped_button = v;
        }
        if let Some(v) = viewer_port {
            self.viewer_port = v;
        }
        if let Some(v) = control_port {
            self.control_port = v;
        }
        if let Some(v) = udp_port {
            self.udp_port = v;
        }
        if let Some(v) = transport {
            self.transport = v;
        }
        if let Some(v) = web_access {
            self.web_access = v;
        }
        if let Some(v) = relay_ipv4 {
            self.relay_ipv4 = v;
        }
        set_secret(&mut self.tunnel_token, tunnel_token);
        if let Some(v) = https_port {
            self.https_port = v;
        }
        if let Some(d) = dyndns {
            set_text(&mut self.dyndns.hostname, d.hostname);
            set_text(&mut self.dyndns.update_url, d.update_url);
            set_text(&mut self.dyndns.username, d.username);
            set_secret(&mut self.dyndns.password, d.password);
        }
        if let Some(c) = cloudflare {
            let cf = &mut self.cloudflare;
            set_text(&mut cf.account_id, c.account_id);
            set_text(&mut cf.sfu_app_id, c.sfu_app_id);
            set_secret(&mut cf.sfu_app_secret, c.sfu_app_secret);
            set_text(&mut cf.turn_key_id, c.turn_key_id);
            set_secret(&mut cf.turn_api_token, c.turn_api_token);
            set_secret(&mut cf.analytics_token, c.analytics_token);
            if let Some(v) = c.monthly_limit_gb
                && v.is_finite()
                && v >= 0.0
            {
                cf.monthly_limit_gb = v;
            }
            if let Some(v) = c.billing_cycle_day {
                cf.billing_cycle_day = v.clamp(1, 28);
            }
        }
    }
}

/// Settings plus the file they live in. Every change is written to disk.
pub struct SettingsStore {
    path: PathBuf,
    settings: RwLock<Settings>,
    /// Bumped after every change, so background tasks can react.
    changed: tokio::sync::watch::Sender<u64>,
}

impl SettingsStore {
    /// Default location: `<config dir>/only-phil/settings.toml`, overridable
    /// with the `ONLY_PHIL_CONFIG_DIR` environment variable.
    pub fn default_path() -> anyhow::Result<PathBuf> {
        let dir = match std::env::var_os("ONLY_PHIL_CONFIG_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => dirs::config_dir()
                .context("no config directory on this system")?
                .join("only-phil"),
        };
        Ok(dir.join("settings.toml"))
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let settings = match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text)
                .with_context(|| format!("invalid settings file {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                return Err(e).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        Ok(Self {
            path: path.to_owned(),
            settings: RwLock::new(settings),
            changed: tokio::sync::watch::Sender::new(0),
        })
    }

    /// Like [`load`](Self::load), but a settings file that can't be parsed is
    /// renamed to `settings.toml.broken` and only-phil starts with defaults
    /// instead of not starting at all. Returns the backup's path then.
    pub fn load_or_reset(path: &Path) -> anyhow::Result<(Self, Option<PathBuf>)> {
        match Self::load(path) {
            Ok(store) => Ok((store, None)),
            Err(e) if path.is_file() && std::fs::read_to_string(path).is_ok() => {
                let backup = path.with_extension("toml.broken");
                std::fs::rename(path, &backup)
                    .with_context(|| format!("{e:#}; also failed to move it aside"))?;
                tracing::warn!(
                    "{e:#}; moved it to {} and started with defaults",
                    backup.display()
                );
                Ok((Self::load(path)?, Some(backup)))
            }
            Err(e) => Err(e),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Notifies after every settings change.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Where downloaded tools (cloudflared) and certificates live:
    /// `<local data dir>/only-phil`, or the `ONLY_PHIL_CONFIG_DIR` directory.
    pub fn data_dir(&self) -> PathBuf {
        if std::env::var_os("ONLY_PHIL_CONFIG_DIR").is_some() {
            return self.path.parent().map(Path::to_owned).unwrap_or_default();
        }
        dirs::data_local_dir()
            .map(|d| d.join("only-phil"))
            .or_else(|| self.path.parent().map(Path::to_owned))
            .unwrap_or_default()
    }

    pub fn get(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }

    /// Changes the settings and saves them.
    pub fn update<R>(&self, f: impl FnOnce(&mut Settings) -> R) -> anyhow::Result<R> {
        let mut settings = self.settings.write().unwrap();
        let mut changed = settings.clone();
        let result = f(&mut changed);
        save(&self.path, &changed)?;
        *settings = changed;
        drop(settings);
        self.changed.send_modify(|v| *v += 1);
        Ok(result)
    }

    /// The UDP port actually used: `ONLY_PHIL_UDP_PORT` overrides the setting
    /// (handy for development, where port 443 needs extra privileges).
    pub fn effective_udp_port(&self) -> u16 {
        std::env::var("ONLY_PHIL_UDP_PORT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| self.get().udp_port)
    }
}

fn save(path: &Path, settings: &Settings) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let text = toml::to_string_pretty(settings)?;
    // Write to a temporary file first so a crash never leaves half a file.
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).with_context(|| format!("failed to write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn browser_proxy_validation() {
        use super::{BrowserProxy, ProxyScope};
        let all = |server: &str, bypass: &str| {
            BrowserProxy::validated(server, ProxyScope::All, bypass, "")
        };
        let p = all(" socks5://127.0.0.1:1080 ", "localhost; *.example.com,").unwrap();
        assert_eq!(p.server, "socks5://127.0.0.1:1080");
        assert_eq!(p.bypass, "localhost;*.example.com");
        assert_eq!(
            p.chrome_flags(),
            [
                "--proxy-server=socks5://127.0.0.1:1080",
                "--proxy-bypass-list=localhost;*.example.com"
            ]
        );
        assert!(all("", "x").unwrap().chrome_flags().is_empty());
        assert!(all("socks5://[::1]:1080", "").is_ok());
        assert!(all("127.0.0.1:1080", "").is_err());
        assert!(all("socks5://127.0.0.1", "").is_err());
        assert!(all("socks5://a b:1", "").is_err());
        assert!(all("socks5://h:1", "a\"b").is_err());

        // Only some sites: a PAC script in a data: URL.
        let only = BrowserProxy::validated(
            "socks5://127.0.0.1:1080",
            ProxyScope::Only,
            "",
            "*.example.com; example.org",
        )
        .unwrap();
        assert_eq!(only.only, "*.example.com;example.org");
        let flags = only.chrome_flags();
        assert_eq!(flags.len(), 1);
        let encoded = flags[0]
            .strip_prefix("--proxy-pac-url=data:application/x-ns-proxy-autoconfig,")
            .unwrap();
        assert!(!encoded.contains([' ', '"', '\n']));
        let decoded: Vec<u8> = {
            let b = encoded.as_bytes();
            let mut out = Vec::new();
            let mut i = 0;
            while i < b.len() {
                if b[i] == b'%' {
                    out.push(u8::from_str_radix(&encoded[i + 1..i + 3], 16).unwrap());
                    i += 3;
                } else {
                    out.push(b[i]);
                    i += 1;
                }
            }
            out
        };
        let pac = String::from_utf8(decoded).unwrap();
        assert!(
            pac.contains(r#"var sites = ["*.example.com","example.org"];"#),
            "{pac}"
        );
        assert!(pac.contains(r#"return "SOCKS5 127.0.0.1:1080";"#), "{pac}");
        assert!(pac.contains(r#"return "DIRECT";"#), "{pac}");
        assert!(BrowserProxy::validated("socks5://h:1", ProxyScope::Only, "", "").is_err());
        // Patterns are lowercased (PAC host names are lowercase).
        let upper = BrowserProxy::validated(
            "socks5://h:1",
            ProxyScope::Only,
            "LocalHost",
            "*.EXAMPLE.com",
        )
        .unwrap();
        assert_eq!(upper.only, "*.example.com");
        assert_eq!(upper.bypass, "localhost");
    }

    use super::*;

    #[test]
    fn stream_names_are_remembered_newest_first() {
        let mut s = Settings::default();
        assert_eq!(s.remember_stream_name(" Darts "), "Darts");
        s.remember_stream_name("Bundesliga");
        assert_eq!(s.remember_stream_name("darts"), "Darts");
        assert_eq!(s.remember_stream_name("   "), "");
        assert_eq!(s.stream_names, ["Darts", "Bundesliga"]);
        assert_eq!(s.remember_stream_name("BUNDESLIGA"), "Bundesliga");
        assert_eq!(s.stream_names, ["Bundesliga", "Darts"]);
        for i in 0..MAX_STREAM_NAMES + 5 {
            s.remember_stream_name(&format!("Show {i}"));
        }
        assert_eq!(s.stream_names.len(), MAX_STREAM_NAMES);
        assert_eq!(s.stream_names[0], format!("Show {}", MAX_STREAM_NAMES + 4));
    }

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "only-phil-test-{name}-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        dir.join("settings.toml")
    }

    #[test]
    fn missing_file_gives_defaults() {
        let store = SettingsStore::load(&temp_path("missing")).unwrap();
        assert_eq!(store.get(), Settings::default());
    }

    #[test]
    fn broken_file_is_moved_aside() {
        let path = temp_path("broken");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "this is = = not toml").unwrap();
        assert!(SettingsStore::load(&path).is_err());
        let (store, backup) = SettingsStore::load_or_reset(&path).unwrap();
        assert_eq!(store.get(), Settings::default());
        let backup = backup.unwrap();
        assert!(backup.is_file() && !path.exists());
        assert_eq!(
            std::fs::read_to_string(backup).unwrap(),
            "this is = = not toml"
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn round_trip() {
        let path = temp_path("roundtrip");
        let store = SettingsStore::load(&path).unwrap();
        store
            .update(|s| {
                s.password_hash = Some(crate::auth::hash_password("pass"));
                s.apply(SettingsUpdate {
                    transport: Some(Transport::Cloudflare),
                    relay_ipv4: Some(true),
                    udp_port: Some(50443),
                    ..Default::default()
                })
                .unwrap();
            })
            .unwrap();
        let reloaded = SettingsStore::load(&path).unwrap().get();
        assert_eq!(reloaded, store.get());
        assert_eq!(reloaded.transport, Transport::Cloudflare);
        assert_eq!(reloaded.udp_port, 50443);
        assert!(reloaded.view().password_set);
        // A hash in another format (Argon2) counts as not set: Phil sets it again.
        let old = Settings {
            password_hash: Some("$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA".into()),
            ..Settings::default()
        };
        assert!(!old.view().password_set);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn bad_ports_are_refused() {
        let mut settings = Settings::default();
        let before = settings.clone();
        let port = |viewer: u16, control: u16| SettingsUpdate {
            viewer_port: Some(viewer),
            control_port: Some(control),
            ..Default::default()
        };
        assert!(settings.apply(port(0, 8090)).is_err());
        assert!(settings.apply(port(8090, 8090)).is_err());
        assert_eq!(settings, before, "a refused change must not stick");
        settings.apply(port(8081, 8091)).unwrap();
        assert_eq!((settings.viewer_port, settings.control_port), (8081, 8091));
        // In DynDNS mode the HTTPS port joins the TCP ports.
        let dyndns = SettingsUpdate {
            web_access: Some(WebAccess::DynDns),
            https_port: Some(8091),
            ..Default::default()
        };
        assert!(settings.apply(dyndns).is_err());
    }

    #[test]
    fn secrets_are_write_only() {
        let mut settings = Settings::default();
        settings
            .apply(SettingsUpdate {
                tunnel_token: Some("tunnel-secret".into()),
                dyndns: Some(DynDnsUpdate {
                    hostname: Some(" stream.example.com ".into()),
                    password: Some("dyndns-secret".into()),
                    ..Default::default()
                }),
                cloudflare: Some(CloudflareUpdate {
                    sfu_app_secret: Some("sfu-secret".into()),
                    turn_api_token: Some("turn-secret".into()),
                    analytics_token: Some("analytics-secret".into()),
                    billing_cycle_day: Some(31),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        let view = serde_json::to_string(&settings.view()).unwrap();
        for secret in [
            "tunnel-secret",
            "dyndns-secret",
            "sfu-secret",
            "turn-secret",
            "analytics-secret",
        ] {
            assert!(!view.contains(secret), "{secret} leaked: {view}");
        }
        let view = settings.view();
        assert!(view.tunnel_token_set && view.dyndns.password_set);
        assert!(view.cloudflare.sfu_app_secret_set && view.cloudflare.analytics_token_set);
        assert_eq!(view.dyndns.hostname, "stream.example.com");
        assert_eq!(view.cloudflare.billing_cycle_day, 28);

        // Omitted secrets stay, empty ones are cleared.
        settings
            .apply(SettingsUpdate {
                tunnel_token: Some(String::new()),
                cloudflare: Some(CloudflareUpdate::default()),
                ..Default::default()
            })
            .unwrap();
        assert!(settings.tunnel_token.is_none());
        assert_eq!(
            settings.cloudflare.sfu_app_secret.as_deref(),
            Some("sfu-secret")
        );
    }

    #[test]
    fn partial_file_fills_defaults() {
        let settings: Settings = toml::from_str("transport = \"cloudflare\"").unwrap();
        assert_eq!(settings.transport, Transport::Cloudflare);
        assert_eq!(settings.viewer_port, 8080);
    }
}
