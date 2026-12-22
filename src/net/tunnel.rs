//! Runs Cloudflare's `cloudflared` connector for the Tunnel web access.
//!
//! only-phil downloads the official binary on first use and keeps it running
//! (restarting it with a backoff) while Tunnel mode is selected and a token is
//! set. The token is passed in the environment, never on the command line.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use serde::Serialize;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::Command;
use tokio::sync::{Notify, watch};

use crate::config::{SettingsStore, WebAccess};

const LOG_LINES: usize = 30;
const DOWNLOAD_BASE: &str = "https://github.com/cloudflare/cloudflared/releases/latest/download";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelState {
    /// Tunnel mode isn't selected or no token is set.
    Off,
    Downloading,
    Connecting,
    Connected,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct TunnelStatus {
    pub state: TunnelState,
    pub message: String,
    /// Open connections from cloudflared to Cloudflare (normally 4).
    pub connections: usize,
    pub cloudflared_version: Option<String>,
    /// The last lines cloudflared logged.
    pub log: VecDeque<String>,
    /// Cloudflare reaches the tunnel, but cloudflared can't reach only-phil
    /// (friends get "502 Bad Gateway"). Cleared when a request comes through.
    pub origin_problem: Option<OriginProblem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OriginProblem {
    /// What to do about it.
    pub message: String,
    /// The Service URL cloudflared used, if its log named it.
    pub service: Option<String>,
    /// Unix seconds of the last such error.
    pub at: u64,
}

/// An origin problem older than this is no longer shown.
const ORIGIN_PROBLEM_TTL: u64 = 10 * 60;

impl Default for TunnelStatus {
    fn default() -> Self {
        Self {
            state: TunnelState::Off,
            message: "Tunnel is not in use.".into(),
            connections: 0,
            cloudflared_version: None,
            log: VecDeque::new(),
            origin_problem: None,
        }
    }
}

#[derive(Clone)]
pub struct Tunnel {
    status: watch::Sender<TunnelStatus>,
    reinstall: Arc<Notify>,
}

/// The release asset for this platform, and the local file name.
fn asset() -> anyhow::Result<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok(("cloudflared-windows-amd64.exe", "cloudflared.exe")),
        ("windows", "x86") => Ok(("cloudflared-windows-386.exe", "cloudflared.exe")),
        ("linux", "x86_64") => Ok(("cloudflared-linux-amd64", "cloudflared")),
        ("linux", "aarch64") => Ok(("cloudflared-linux-arm64", "cloudflared")),
        (os, arch) => anyhow::bail!("no cloudflared download for {os}/{arch}"),
    }
}

impl Tunnel {
    pub fn start(settings: Arc<SettingsStore>, http: reqwest::Client) -> Self {
        let this = Self {
            status: watch::Sender::new(TunnelStatus::default()),
            reinstall: Arc::new(Notify::new()),
        };
        let dir = settings.data_dir();
        tokio::spawn(supervise(
            settings,
            http,
            dir,
            this.status.clone(),
            this.reinstall.clone(),
        ));
        this
    }

    pub fn status(&self) -> TunnelStatus {
        let mut status = self.status.borrow().clone();
        if status
            .origin_problem
            .as_ref()
            .is_some_and(|p| unix_now().saturating_sub(p.at) > ORIGIN_PROBLEM_TTL)
        {
            status.origin_problem = None;
        }
        status
    }

    /// A request arrived through the tunnel, so cloudflared reaches only-phil.
    pub fn origin_ok(&self) {
        self.status
            .send_if_modified(|s| s.origin_problem.take().is_some());
    }

    /// Downloads cloudflared again (it doesn't update itself on Windows) and restarts it.
    pub fn reinstall(&self) {
        self.reinstall.notify_one();
    }
}

/// The token to run with, if Tunnel mode is active.
fn wanted_token(settings: &SettingsStore) -> Option<String> {
    let s = settings.get();
    (s.web_access == WebAccess::Tunnel)
        .then_some(s.tunnel_token)
        .flatten()
}

fn set(status: &watch::Sender<TunnelStatus>, state: TunnelState, message: impl Into<String>) {
    let message = message.into();
    status.send_modify(|s| {
        s.state = state;
        s.message = message;
        if state != TunnelState::Connected {
            s.connections = 0;
        }
    });
}

async fn supervise(
    settings: Arc<SettingsStore>,
    http: reqwest::Client,
    dir: PathBuf,
    status: watch::Sender<TunnelStatus>,
    reinstall: Arc<Notify>,
) {
    let mut changes = settings.subscribe();
    let mut backoff = Duration::from_secs(2);
    loop {
        let Some(token) = wanted_token(&settings) else {
            set(&status, TunnelState::Off, "Tunnel is not in use.");
            tokio::select! {
                _ = changes.changed() => {}
                () = reinstall.notified() => { let _ = remove_binary(&dir).await; }
            }
            continue;
        };

        let binary = match ensure_binary(&http, &dir, &status).await {
            Ok(binary) => binary,
            Err(e) => {
                set(&status, TunnelState::Error, format!("{e:#}"));
                tokio::select! {
                    () = tokio::time::sleep(backoff) => {}
                    _ = changes.changed() => {}
                    () = reinstall.notified() => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(300));
                continue;
            }
        };

        set(&status, TunnelState::Connecting, "Starting cloudflared…");
        let started = tokio::time::Instant::now();
        let outcome = tokio::select! {
            outcome = run_cloudflared(&binary, &token, settings.get().viewer_port, &status) => outcome,
            _ = wait_for_token_change(&settings, &mut changes, &token) => Ok(Exit::Restart),
            () = reinstall.notified() => Ok(Exit::Reinstall),
        };
        // `run_cloudflared` is dropped now, which only starts killing the
        // child. Windows can't delete a running exe, so make sure it's gone.
        if matches!(outcome, Ok(Exit::Reinstall)) {
            kill_leftover(&binary).await;
            if let Err(e) = remove_binary_retrying(&dir).await {
                tracing::warn!("cloudflared reinstall failed: {e:#}");
                set(
                    &status,
                    TunnelState::Error,
                    format!(
                        "Couldn't replace cloudflared ({e:#}). Close cloudflared.exe in Task Manager and click Update again."
                    ),
                );
                // Keep the message visible for a moment before restarting.
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
            continue;
        }
        match outcome {
            // Handled above.
            Ok(Exit::Restart | Exit::Reinstall) => {
                backoff = Duration::from_secs(2);
                continue;
            }
            Ok(Exit::Exited(message)) | Err(message) => {
                tracing::warn!("cloudflared stopped: {message}");
                set(&status, TunnelState::Error, message);
            }
        }
        if started.elapsed() > Duration::from_secs(60) {
            backoff = Duration::from_secs(2);
        }
        tokio::select! {
            () = tokio::time::sleep(backoff) => {}
            _ = wait_for_token_change(&settings, &mut changes, &token) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

async fn wait_for_token_change(
    settings: &SettingsStore,
    changes: &mut watch::Receiver<u64>,
    token: &str,
) {
    loop {
        if changes.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if wanted_token(settings).as_deref() != Some(token) {
            return;
        }
    }
}

/// Deletes cloudflared, retrying while the process that used it ends.
async fn remove_binary_retrying(dir: &Path) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match remove_binary(dir).await {
            Ok(()) => return Ok(()),
            Err(_) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn remove_binary(dir: &Path) -> anyhow::Result<()> {
    let (_, name) = asset()?;
    match tokio::fs::remove_file(dir.join(name)).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Returns the path of cloudflared, downloading it if needed.
async fn ensure_binary(
    http: &reqwest::Client,
    dir: &Path,
    status: &watch::Sender<TunnelStatus>,
) -> anyhow::Result<PathBuf> {
    let (asset, name) = asset()?;
    let path = dir.join(name);
    if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
        set(status, TunnelState::Downloading, "Downloading cloudflared…");
        download(http, &format!("{DOWNLOAD_BASE}/{asset}"), &path).await?;
        tracing::info!("downloaded {}", path.display());
    }
    let version = Command::new(&path)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .no_window()
        .output()
        .await
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|v| !v.is_empty());
    status.send_modify(|s| s.cloudflared_version = version);
    Ok(path)
}

async fn download(http: &reqwest::Client, url: &str, path: &Path) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir)
            .await
            .with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let response = http
        .get(url)
        .timeout(Duration::from_secs(600))
        .send()
        .await
        .context("cannot download cloudflared")?
        .error_for_status()
        .context("cannot download cloudflared")?;
    let bytes = response
        .bytes()
        .await
        .context("cloudflared download interrupted")?;
    anyhow::ensure!(
        bytes.len() > 1_000_000,
        "cloudflared download looks broken ({} bytes)",
        bytes.len()
    );
    let tmp = path.with_extension("download");
    tokio::fs::write(&tmp, &bytes)
        .await
        .with_context(|| format!("cannot write {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).await?;
    }
    tokio::fs::rename(&tmp, path)
        .await
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

enum Exit {
    /// Stopped on purpose (settings changed); start again right away.
    Restart,
    /// Stopped to download cloudflared again ("Update cloudflared").
    Reinstall,
    /// The process ended by itself.
    Exited(String),
}

/// Remembers the running cloudflared, so one left behind by a crash or a
/// killed only-phil can be stopped on the next start.
fn pid_file(binary: &Path) -> PathBuf {
    binary.with_extension("pid")
}

/// Stops a cloudflared that a previous only-phil run left behind.
async fn kill_leftover(binary: &Path) {
    let file = pid_file(binary);
    let Ok(text) = tokio::fs::read_to_string(&file).await else {
        return;
    };
    let _ = tokio::fs::remove_file(&file).await;
    let Ok(pid) = text.trim().parse::<u32>() else {
        return;
    };
    // Only kill it if that process really is our cloudflared.
    #[cfg(target_os = "linux")]
    let ours = std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe == binary);
    #[cfg(windows)]
    let ours = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .no_window()
        .output()
        .await
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("cloudflared"));
    #[cfg(not(any(target_os = "linux", windows)))]
    let ours = false;
    if !ours {
        return;
    }
    tracing::info!("stopping cloudflared left over from an earlier run (pid {pid})");
    #[cfg(windows)]
    let mut kill = Command::new("taskkill");
    #[cfg(windows)]
    kill.args(["/PID", &pid.to_string(), "/F"]);
    #[cfg(not(windows))]
    let mut kill = Command::new("kill");
    #[cfg(not(windows))]
    kill.arg(pid.to_string());
    let _ = kill.no_window().status().await;
}

async fn run_cloudflared(
    binary: &Path,
    token: &str,
    viewer_port: u16,
    status: &watch::Sender<TunnelStatus>,
) -> Result<Exit, String> {
    kill_leftover(binary).await;
    let mut child = Command::new(binary)
        .args(["tunnel", "--no-autoupdate", "run"])
        .env("TUNNEL_TOKEN", token)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .no_window()
        .spawn()
        .map_err(|e| format!("cannot start cloudflared: {e}"))?;
    if let Some(pid) = child.id() {
        let _ = tokio::fs::write(pid_file(binary), pid.to_string()).await;
    }

    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel();
    for pipe in [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
    ]
    .into_iter()
    .flatten()
    {
        let tx = line_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(pipe).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    drop(line_tx);

    let mut parser = LogParser::default();
    loop {
        tokio::select! {
            line = line_rx.recv() => {
                let Some(line) = line else {
                    // Both pipes closed: the process is ending.
                    let exit = child.wait().await.map_err(|e| e.to_string())?;
                    let _ = tokio::fs::remove_file(pid_file(binary)).await;
                    let reason = parser.last_error.clone().unwrap_or_else(|| format!("cloudflared exited ({exit})"));
                    return Ok(Exit::Exited(reason));
                };
                tracing::debug!(target: "cloudflared", "{line}");
                let event = parser.feed(&line);
                status.send_modify(|s| {
                    s.log.push_back(line);
                    while s.log.len() > LOG_LINES {
                        s.log.pop_front();
                    }
                    s.connections = parser.connections.len();
                    match event {
                        Some(LogEvent::Connected) => {
                            s.state = TunnelState::Connected;
                            s.message = format!("Connected ({} connections to Cloudflare).", s.connections);
                        }
                        Some(LogEvent::Disconnected) if s.connections == 0 => {
                            s.state = TunnelState::Connecting;
                            s.message = "Reconnecting to Cloudflare…".into();
                        }
                        Some(LogEvent::Disconnected) => {
                            s.message = format!("Connected ({} connections to Cloudflare).", s.connections);
                        }
                        Some(LogEvent::OriginError { ref service, ref detail }) => {
                            s.origin_problem = Some(OriginProblem {
                                message: origin_message(service.as_deref(), detail, viewer_port),
                                service: service.clone(),
                                at: unix_now(),
                            });
                        }
                        Some(LogEvent::Error(ref e)) if s.state != TunnelState::Connected => {
                            s.state = TunnelState::Error;
                            s.message = e.clone();
                        }
                        _ => {}
                    }
                });
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LogEvent {
    Connected,
    Disconnected,
    /// cloudflared couldn't forward a request to only-phil.
    OriginError {
        service: Option<String>,
        detail: String,
    },
    Error(String),
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The value of `key=` in a cloudflared log line; quoted values may contain
/// spaces (`error="dial tcp …: connection refused"`).
fn log_field(line: &str, key: &str) -> Option<String> {
    let start = line.find(&format!("{key}="))? + key.len() + 1;
    let rest = &line[start..];
    if let Some(quoted) = rest.strip_prefix('"') {
        let mut value = String::new();
        let mut chars = quoted.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => value.extend(chars.next()),
                '"' => return Some(value),
                c => value.push(c),
            }
        }
        Some(value)
    } else {
        Some(
            rest.split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned(),
        )
    }
}

/// What the streamer should do when cloudflared can't reach only-phil.
fn origin_message(service: Option<&str>, detail: &str, viewer_port: u16) -> String {
    let wanted = format!("http://127.0.0.1:{viewer_port}");
    let mut reason = String::new();
    if let Some(service) = service {
        if service.starts_with("https") || detail.contains("TLS handshake") {
            reason = format!(" It uses {service}: only-phil speaks plain http, not https.");
        } else if service.contains("localhost") {
            reason = format!(
                " It uses {service}: \"localhost\" can mean the IPv6 address ::1, use 127.0.0.1 instead."
            );
        } else if !service.ends_with(&format!(":{viewer_port}")) {
            reason = format!(
                " It uses {service}, but only-phil's viewer page is on port {viewer_port}."
            );
        } else {
            reason = format!(" It uses {service}.");
        }
    }
    format!(
        "Friends get \"502 Bad Gateway\": Cloudflare reaches your tunnel, but the tunnel can't reach only-phil.{reason} \
         In Cloudflare → Networking → Tunnels → your tunnel → Routes, set the Service URL to {wanted}."
    )
}

/// Follows cloudflared's log to know whether the tunnel is up.
#[derive(Default)]
struct LogParser {
    connections: BTreeSet<u32>,
    last_error: Option<String>,
}

impl LogParser {
    fn feed(&mut self, line: &str) -> Option<LogEvent> {
        let conn_index = || {
            line.split_whitespace()
                .find_map(|w| w.strip_prefix("connIndex="))
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0)
        };
        if line.contains("Registered tunnel connection") {
            self.connections.insert(conn_index());
            return Some(LogEvent::Connected);
        }
        if line.contains("Unregistered tunnel connection")
            || line.contains("Connection terminated")
            || line.contains("Serve tunnel error")
        {
            self.connections.remove(&conn_index());
            return Some(LogEvent::Disconnected);
        }
        let origin_error = line.contains("Unable to reach the origin service")
            || (line.contains("originService=")
                && (line.contains("dial tcp")
                    || line.contains("connection refused")
                    || line.contains("first record does not look like a TLS handshake")));
        if origin_error {
            return Some(LogEvent::OriginError {
                service: log_field(line, "originService"),
                detail: log_field(line, "error").unwrap_or_else(|| line.to_owned()),
            });
        }
        let is_error = line.contains(" ERR ") || line.contains(" FTL ");
        let invalid_token = line.contains("token is not valid")
            || line.contains("Unauthorized")
            || line.contains("Invalid tunnel secret")
            || line.contains("Failed to get tunnel");
        if invalid_token {
            let message = "Cloudflare doesn't accept this tunnel token. Copy it again from the Cloudflare dashboard (and check the tunnel still exists)."
                .to_owned();
            self.last_error = Some(message.clone());
            return Some(LogEvent::Error(message));
        }
        if is_error {
            let message = line
                .split_once(" ERR ")
                .or_else(|| line.split_once(" FTL "))
                .map_or(line, |(_, rest)| rest)
                .trim()
                .to_owned();
            self.last_error = Some(message.clone());
            return Some(LogEvent::Error(message));
        }
        None
    }
}

/// Keeps cloudflared from opening a console window on Windows.
trait NoWindow {
    fn no_window(&mut self) -> &mut Self;
}

impl NoWindow for Command {
    #[cfg(windows)]
    fn no_window(&mut self) -> &mut Self {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        self.creation_flags(CREATE_NO_WINDOW)
    }

    #[cfg(not(windows))]
    fn no_window(&mut self) -> &mut Self {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cloudflared_log() {
        let mut p = LogParser::default();
        assert_eq!(
            p.feed("2026-12-21T20:00:00Z INF Starting tunnel tunnelID=abc"),
            None
        );
        assert_eq!(
            p.feed("2026-12-21T20:00:01Z INF Registered tunnel connection connIndex=0 connection=x event=0 ip=198.41.200.13 location=fra08 protocol=quic"),
            Some(LogEvent::Connected)
        );
        p.feed("2026-12-21T20:00:01Z INF Registered tunnel connection connIndex=1 connection=y");
        assert_eq!(p.connections.len(), 2);
        assert_eq!(
            p.feed("2026-12-21T20:05:00Z WRN Connection terminated error=\"timeout\" connIndex=1"),
            Some(LogEvent::Disconnected)
        );
        assert_eq!(p.connections.len(), 1);
        assert!(matches!(
            p.feed("2026-12-21T20:00:00Z ERR Provided Tunnel token is not valid."),
            Some(LogEvent::Error(m)) if m.contains("doesn't accept this tunnel token")
        ));
        // A well-formed token for a tunnel Cloudflare doesn't know.
        assert!(matches!(
            p.feed("2026-12-21T21:18:23Z ERR Register tunnel error from server side error=\"Failed to get tunnel\" connIndex=0"),
            Some(LogEvent::Error(m)) if m.contains("doesn't accept this tunnel token")
        ));
        assert!(matches!(
            p.feed("2026-12-21T20:00:00Z ERR failed to dial edge error=\"timeout\""),
            Some(LogEvent::Error(m)) if m == "failed to dial edge error=\"timeout\""
        ));
    }
    #[test]
    fn origin_errors_explain_502() {
        let mut p = LogParser::default();
        // cloudflared on Windows resolving localhost to ::1.
        let refused = r#"2026-12-22T10:00:00Z ERR  error="Unable to reach the origin service. The service may be down or it may not be responding to traffic from cloudflared: dial tcp [::1]:8080: connectex: No connection could be made because the target machine actively refused it." connIndex=0 event=1 ingressRule=0 originService=http://localhost:8080"#;
        let Some(LogEvent::OriginError { service, detail }) = p.feed(refused) else {
            panic!("not classified as an origin error");
        };
        assert_eq!(service.as_deref(), Some("http://localhost:8080"));
        assert!(detail.contains("dial tcp [::1]:8080"), "{detail}");
        let message = origin_message(service.as_deref(), &detail, 8080);
        assert!(message.contains("502 Bad Gateway"), "{message}");
        assert!(message.contains("127.0.0.1 instead"), "{message}");
        assert!(message.ends_with("http://127.0.0.1:8080."), "{message}");

        // https instead of http.
        let tls = r#"2026-12-22T10:00:00Z ERR Request failed error="Unable to reach the origin service. The service may be down or it may not be responding to traffic from cloudflared: tls: first record does not look like a TLS handshake" connIndex=1 dest=https://stream.example.com/ event=0 ip=198.41.200.23 originService=https://127.0.0.1:8080 type=http"#;
        let Some(LogEvent::OriginError { service, detail }) = p.feed(tls) else {
            panic!("not classified as an origin error");
        };
        let message = origin_message(service.as_deref(), &detail, 8080);
        assert!(message.contains("not https"), "{message}");

        // Wrong port.
        let message = origin_message(Some("http://127.0.0.1:8000"), "connection refused", 8080);
        assert!(message.contains("port 8080"), "{message}");

        // Origin errors don't count as tunnel errors.
        assert_eq!(p.last_error, None);
    }

    #[test]
    fn log_fields() {
        let line = r#"ERR x error="a \"b\" c" originService=http://localhost:8080 type=http"#;
        assert_eq!(log_field(line, "error").as_deref(), Some(r#"a "b" c"#));
        assert_eq!(
            log_field(line, "originService").as_deref(),
            Some("http://localhost:8080")
        );
        assert_eq!(log_field(line, "missing"), None);
    }
}
