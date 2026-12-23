//! Media sources. Each platform lists what can be streamed and starts it.
//!
//! On Windows this captures windows and the audio of their processes;
//! elsewhere it offers synthetic test streams so the whole pipeline can be
//! developed and tested without Windows.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use serde::{Deserialize, Serialize};

use crate::media::MediaSink;

// Used by the Windows capture pipeline; compiled everywhere so it is unit
// tested on every platform.
#[cfg_attr(not(windows), allow(dead_code))]
pub mod convert;
pub mod stream_profile;
// The test patterns' sound; they don't exist on Windows.
#[cfg(not(windows))]
mod tone;

#[cfg(not(windows))]
mod test_pattern;

#[cfg(windows)]
pub mod windows;

/// What to stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceSpec {
    /// Moving color bars with a tone. `variant` changes colors and pitch.
    TestPattern { variant: u32 },
    /// A top-level window and the sound of its process tree (Windows).
    Window { hwnd: u64, pid: u32 },
    /// A fresh browser instance with its own profile, so its sound can be
    /// captured separately from every other browser window (Windows).
    Browser {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// Start this window with the stream browser proxy (if one is set).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        proxy: bool,
    },
}

/// Where a stream's sound comes from, as picked in the control panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AudioChoice {
    /// The streamed window's own process tree (falls back to all PC sound).
    #[default]
    Automatic,
    /// A specific app that plays sound, and its child processes.
    Process { pid: u32 },
    /// Everything the default speakers play.
    System,
}

/// An app that currently has sound (an audio session) on this PC.
#[derive(Debug, Clone, Serialize)]
pub struct AudioSessionInfo {
    pub pid: u32,
    /// Executable name, e.g. `Spotify.exe`.
    pub name: String,
    /// A window title of the app (or of its parent process), if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Whether it is playing right now (vs. only holding a session open).
    pub playing: bool,
}

/// Apps that currently have sound, for the "Sound from" picker.
pub fn audio_sessions() -> Vec<AudioSessionInfo> {
    #[cfg(windows)]
    {
        windows::audio_sessions()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Switches a running stream's sound to another source.
pub trait AudioControl: Send + Sync {
    /// Starts capturing from `choice`; on error the previous source keeps going.
    fn set_source(&self, choice: AudioChoice) -> anyhow::Result<()>;
    /// What is captured right now.
    fn choice(&self) -> AudioChoice;
    /// Where the sound comes from, for the control panel.
    fn label(&self) -> String;
    /// Stops the sound for good (called when the stream stops).
    fn shutdown(&self);
}

/// A source the streamer can pick in the control panel.
#[derive(Debug, Clone, Serialize)]
pub struct SourceInfo {
    pub spec: SourceSpec,
    pub title: String,
}

pub fn list_sources() -> Vec<SourceInfo> {
    #[cfg(not(windows))]
    {
        test_pattern::list()
    }
    #[cfg(windows)]
    {
        windows::list_sources()
    }
}

/// The title a source would get, if it is still available.
pub fn title_of(spec: &SourceSpec) -> Option<String> {
    if let SourceSpec::Browser { url, .. } = spec {
        return Some(browser_title(url.as_deref()));
    }
    list_sources()
        .into_iter()
        .find(|s| &s.spec == spec)
        .map(|s| s.title)
}

/// What a stream counts as in the yearly stats when it has no name: the
/// site or the program, never a window title (those can show anything).
pub fn stats_label(spec: &SourceSpec) -> String {
    match spec {
        SourceSpec::TestPattern { variant } => format!("Test pattern {variant}"),
        SourceSpec::Browser { url, .. } => browser_title(url.as_deref()),
        #[cfg(windows)]
        SourceSpec::Window { pid, .. } => windows::app_name(*pid).unwrap_or_else(|| "App".into()),
        #[cfg(not(windows))]
        SourceSpec::Window { .. } => "App".into(),
    }
}

/// Minutes to add to UTC for the PC's local time (the yearly stats count
/// evenings and hours in local time). Linux (development only) uses UTC.
pub fn utc_offset_minutes() -> i32 {
    #[cfg(windows)]
    {
        windows::utc_offset_minutes()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

fn browser_title(url: Option<&str>) -> String {
    let host = url.map(|u| u.trim()).filter(|u| !u.is_empty()).map(|u| {
        let rest = u.split_once("://").map_or(u, |(_, rest)| rest);
        rest.split(['/', '?', '#'])
            .next()
            .unwrap_or(rest)
            .to_owned()
    });
    match host {
        Some(host) if !host.is_empty() => format!("Browser · {host}"),
        _ => "Browser".to_owned(),
    }
}

pub fn start(spec: &SourceSpec, sink: MediaSink) -> anyhow::Result<RunningSource> {
    #[cfg(windows)]
    {
        windows::start(spec, sink)
    }
    #[cfg(not(windows))]
    match spec {
        SourceSpec::TestPattern { variant } => test_pattern::start(*variant, sink),
        SourceSpec::Window { .. } | SourceSpec::Browser { .. } => {
            let _ = sink;
            anyhow::bail!("capturing windows is only supported on Windows")
        }
    }
}

/// A started source. Dropping it stops the source and waits for its threads.
pub struct RunningSource {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    /// The switchable sound of a window stream.
    audio: Option<Arc<dyn AudioControl>>,
    /// Dropped after the threads have stopped (e.g. a browser to close).
    cleanup: Vec<Box<dyn Send>>,
}

impl RunningSource {
    pub fn new(stop: Arc<AtomicBool>, threads: Vec<JoinHandle<()>>) -> Self {
        Self {
            stop,
            threads,
            audio: None,
            cleanup: Vec::new(),
        }
    }

    /// Makes the stream's sound switchable from the control panel.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn with_audio_control(mut self, control: Arc<dyn AudioControl>) -> Self {
        self.audio = Some(control);
        self
    }

    /// Keeps `value` alive until the source has stopped, then drops it.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn with_cleanup(mut self, value: impl Send + 'static) -> Self {
        self.cleanup.push(Box::new(value));
        self
    }

    /// Where the stream's sound comes from (shown in the control panel).
    pub fn audio_label(&self) -> Option<String> {
        self.audio.as_ref().map(|control| control.label())
    }

    pub fn audio_control(&self) -> Option<Arc<dyn AudioControl>> {
        self.audio.clone()
    }
}

impl Drop for RunningSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        // The sound stops (and app routing is restored) before the cleanup,
        // which may close the app (a browser) it belongs to.
        if let Some(audio) = self.audio.take() {
            audio.shutdown();
        }
        self.cleanup.clear();
    }
}

/// Platform information for the control panel.
#[derive(Debug, Clone, Serialize)]
pub struct AudioSupport {
    /// Whether sources can be muted for the streamer only.
    pub monitor_supported: bool,
    /// Whether the VB-CABLE virtual audio device is installed.
    pub vb_cable: bool,
}

pub fn audio_support() -> AudioSupport {
    #[cfg(windows)]
    {
        windows::audio_support()
    }
    #[cfg(not(windows))]
    {
        AudioSupport {
            monitor_supported: false,
            vb_cable: false,
        }
    }
}

/// The stream profile's state, for the control panel.
pub fn stream_profile_status() -> stream_profile::StreamProfileStatus {
    let dir = stream_profile::template_dir();
    let exists = dir.is_dir();
    let (size_bytes, modified) = if exists {
        stream_profile::measure(&dir)
    } else {
        (0, None)
    };
    stream_profile::StreamProfileStatus {
        supported: cfg!(windows),
        exists,
        size_bytes,
        modified,
        in_use: stream_profile_in_use(),
    }
}

/// Whether the setup window (or another Chrome) has the template open. Copying
/// a profile while Chrome writes to it can produce a broken copy.
pub fn stream_profile_in_use() -> bool {
    #[cfg(windows)]
    if windows::stream_profile_setup_open() {
        return true;
    }
    let dir = stream_profile::template_dir();
    dir.is_dir() && stream_profile::locked_by_chrome(&dir)
}

/// Opens Chrome on the stream profile, so the streamer can install
/// extensions and log in.
pub fn open_stream_profile_setup() -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        windows::open_stream_profile_setup()
    }
    #[cfg(not(windows))]
    {
        anyhow::bail!("browser streams only exist on Windows")
    }
}

/// Deletes the stream profile; refused while it's open.
pub fn reset_stream_profile() -> anyhow::Result<()> {
    anyhow::ensure!(
        !stream_profile_in_use(),
        "Close the stream browser setup window first."
    );
    stream_profile::reset()
}

/// Called once the servers are listening: on Windows this shows the tray
/// icon and opens the control panel in the default browser.
pub fn app_started(control_url: &str, autostarted: bool) {
    #[cfg(windows)]
    windows::app_started(control_url, autostarted);
    #[cfg(not(windows))]
    let _ = (control_url, autostarted);
}

/// Whether "Start with Windows" exists on this platform.
pub const AUTOSTART_SUPPORTED: bool = cfg!(windows);

/// The argument the autostart entry passes to only-phil.
pub const AUTOSTART_ARG: &str = "--autostart";

/// Whether only-phil starts with the OS (Windows only).
pub fn autostart_enabled() -> anyhow::Result<bool> {
    #[cfg(windows)]
    {
        windows::autostart::is_enabled()
    }
    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

pub fn set_autostart(enabled: bool) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        windows::autostart::set(enabled)
    }
    #[cfg(not(windows))]
    {
        anyhow::ensure!(!enabled, "starting with the system only exists on Windows");
        Ok(())
    }
}

static BROWSER_PROXY: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

/// Sets the proxy flags for only-phil's Chrome windows (from the settings).
pub fn set_browser_proxy(proxy: &crate::config::BrowserProxy) {
    *BROWSER_PROXY.write().unwrap_or_else(|e| e.into_inner()) = proxy.chrome_flags();
}

/// Chrome flags for the configured proxy (stream windows and setup window).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn browser_proxy_flags() -> Vec<String> {
    BROWSER_PROXY
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

static QUIT: std::sync::OnceLock<tokio::sync::watch::Sender<bool>> = std::sync::OnceLock::new();

fn quit_sender() -> &'static tokio::sync::watch::Sender<bool> {
    QUIT.get_or_init(|| tokio::sync::watch::Sender::new(false))
}

/// Asks only-phil to quit (tray icon, control panel).
pub fn request_quit() {
    quit_sender().send_replace(true);
}

/// Resolves when the user asked to quit.
pub async fn quit_requested() {
    let mut rx = quit_sender().subscribe();
    let _ = rx.wait_for(|quit| *quit).await;
}

/// Handles `only-phil <subcommand>` before the app starts. Returns the
/// process exit code if a subcommand was run.
pub fn run_subcommand(args: &[String]) -> Option<i32> {
    match args.first().map(String::as_str) {
        Some("selftest") => {
            #[cfg(windows)]
            {
                Some(windows::selftest::run(&args[1..]))
            }
            #[cfg(not(windows))]
            {
                eprintln!("The self-tests only exist on Windows.");
                Some(2)
            }
        }
        #[cfg(windows)]
        Some("watchdog-launch") => Some(windows::watchdog::launch(&args[1..])),
        #[cfg(windows)]
        Some("watchdog") => Some(windows::watchdog::run(&args[1..])),
        _ => None,
    }
}

/// Shows a crash message to the user (Windows: a message box, since release
/// builds have no console). Elsewhere the log on stderr is enough.
pub fn show_crash(message: &str) {
    #[cfg(windows)]
    windows::show_crash(message);
    #[cfg(not(windows))]
    let _ = message;
}

/// Tells the user something important without a console: a message box on
/// Windows (blocking), stderr elsewhere.
pub fn show_message(title: &str, message: &str, error: bool) {
    #[cfg(windows)]
    windows::show_message(title, message, error);
    #[cfg(not(windows))]
    eprintln!("{title}: {message} (error: {error})");
}

/// Logs hard crashes (not Rust panics) where the platform supports it.
pub fn install_crash_logger() {
    #[cfg(windows)]
    windows::install_crash_logger();
}

/// A file to write logs to, on platforms without a visible console.
pub fn log_file() -> Option<std::fs::File> {
    #[cfg(windows)]
    {
        windows::log_file()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Where logs, browser profiles and other runtime files live.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn data_dir() -> std::path::PathBuf {
    std::env::var_os("ONLY_PHIL_DATA_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|d| d.join("only-phil")))
        .unwrap_or_else(|| std::env::temp_dir().join("only-phil"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_titles_use_the_host() {
        assert_eq!(browser_title(None), "Browser");
        assert_eq!(browser_title(Some("  ")), "Browser");
        assert_eq!(
            browser_title(Some("https://www.twitch.tv/somebody?x=1")),
            "Browser · www.twitch.tv"
        );
        assert_eq!(
            browser_title(Some("youtube.com/watch")),
            "Browser · youtube.com"
        );
    }

    #[test]
    fn audio_choices_match_the_control_panel() {
        let cases = [
            (AudioChoice::Automatic, r#"{"kind":"automatic"}"#),
            (
                AudioChoice::Process { pid: 7 },
                r#"{"kind":"process","pid":7}"#,
            ),
            (AudioChoice::System, r#"{"kind":"system"}"#),
        ];
        for (choice, json) in cases {
            assert_eq!(serde_json::to_string(&choice).unwrap(), json);
            assert_eq!(serde_json::from_str::<AudioChoice>(json).unwrap(), choice);
        }
    }

    #[test]
    fn source_specs_round_trip_as_json() {
        let specs = [
            SourceSpec::TestPattern { variant: 2 },
            SourceSpec::Window {
                hwnd: 0x1234,
                pid: 42,
            },
            SourceSpec::Browser {
                url: None,
                proxy: false,
            },
            SourceSpec::Browser {
                url: Some("https://example.com".into()),
                proxy: true,
            },
        ];
        for spec in specs {
            let json = serde_json::to_string(&spec).unwrap();
            assert_eq!(serde_json::from_str::<SourceSpec>(&json).unwrap(), spec);
        }
        let from_page: SourceSpec = serde_json::from_str(r#"{"kind":"browser"}"#).unwrap();
        assert_eq!(
            from_page,
            SourceSpec::Browser {
                url: None,
                proxy: false
            }
        );
    }
}
