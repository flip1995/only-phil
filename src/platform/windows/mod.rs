//! Windows: capture windows and the audio of their processes.

mod audio;
pub mod autostart;
mod browser;
mod capture;
mod com;
mod crash;
mod encoder;
mod process;
pub mod selftest;
mod tray;
mod video;
pub mod watchdog;
mod windows_list;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use anyhow::Context as _;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use self::audio::route;
use self::audio::source::AudioController;
use self::browser::BrowserInstance;
use self::capture::WindowCapture;
use super::{AudioSupport, RunningSource, SourceInfo, SourceSpec};
use crate::media::MediaSink;

pub fn list_sources() -> Vec<SourceInfo> {
    let mut sources = vec![SourceInfo {
        spec: SourceSpec::Browser {
            url: None,
            proxy: false,
        },
        title: "New Chrome window (with its own sound)".to_owned(),
    }];
    sources.extend(windows_list::list().into_iter().map(|w| SourceInfo {
        spec: SourceSpec::Window {
            hwnd: w.hwnd,
            pid: w.pid,
        },
        title: if w.process.is_empty() {
            w.title
        } else {
            format!("{} — {}", w.title, w.process)
        },
    }));
    sources
}

/// A process's program name for the yearly stats, e.g. `Vlc` for vlc.exe.
pub fn app_name(pid: u32) -> Option<String> {
    let name = process::process_name(pid)?;
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    let mut chars = stem.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars).collect())
}

/// Minutes to add to UTC for local time, including daylight saving time.
pub fn utc_offset_minutes() -> i32 {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    // GetTimeZoneInformation's results (TIME_ZONE_ID_STANDARD / _DAYLIGHT).
    const STANDARD: u32 = 1;
    const DAYLIGHT: u32 = 2;
    let mut info = TIME_ZONE_INFORMATION::default();
    // SAFETY: fills the struct we pass; no pointers are kept.
    let kind = unsafe { GetTimeZoneInformation(&mut info) };
    // UTC = local time + bias.
    let bias = match kind {
        DAYLIGHT => info.Bias + info.DaylightBias,
        STANDARD => info.Bias + info.StandardBias,
        _ => info.Bias,
    };
    -bias
}

pub fn start(spec: &SourceSpec, sink: MediaSink) -> anyhow::Result<RunningSource> {
    match spec {
        SourceSpec::TestPattern { .. } => {
            anyhow::bail!("test streams are not available on Windows")
        }
        SourceSpec::Window { hwnd, pid } => {
            anyhow::ensure!(
                windows_list::is_window_of(*hwnd, *pid),
                "this window was closed in the meantime"
            );
            start_window(*hwnd, *pid, sink, None)
        }
        SourceSpec::Browser { url, proxy } => {
            anyhow::ensure!(
                !crate::platform::stream_profile_in_use(),
                "Close the stream browser setup window first: its profile is copied into every browser stream."
            );
            let browser = BrowserInstance::launch(
                url.as_deref(),
                &["--autoplay-policy=no-user-gesture-required"],
                true,
                *proxy,
            )?;
            let window = browser.wait_for_window(Duration::from_secs(20))?;
            // Sound comes from the browser's whole process tree.
            let root = browser.pid;
            start_window(window.hwnd, root, sink, Some(browser))
        }
    }
}

/// Streams window `hwnd` with the sound of process tree `audio_root`.
fn start_window(
    hwnd: u64,
    audio_root: u32,
    sink: MediaSink,
    browser: Option<BrowserInstance>,
) -> anyhow::Result<RunningSource> {
    let window_pid = windows_list::window_pid(windows_list::hwnd(hwnd))
        .context("this window was closed in the meantime")?;
    let stop = Arc::new(AtomicBool::new(false));
    // Each step is logged, so after a hard crash the log shows where it was.
    tracing::info!(hwnd, window_pid, audio_root, "stream start: window capture");
    let capture = WindowCapture::start(hwnd)?;
    let audio = if debug_switch("ONLY_PHIL_NO_AUDIO") {
        tracing::warn!("stream start: sound disabled (ONLY_PHIL_NO_AUDIO)");
        None
    } else {
        // Sound starts with the window's own process tree; the streamer can
        // pick another app (or all PC sound) in the control panel.
        let cable = if debug_switch("ONLY_PHIL_NO_ROUTING") {
            tracing::warn!("stream start: VB-CABLE routing disabled (ONLY_PHIL_NO_ROUTING)");
            None
        } else {
            route::find_vb_cable()
        };
        tracing::info!(vb_cable = cable.is_some(), "stream start: sound");
        Some(AudioController::start(audio_root, sink.clone(), cable))
    };
    tracing::info!("stream start: video encoding");
    let video = video::spawn(capture.slot.clone(), (hwnd, window_pid), sink, stop.clone())?;
    tracing::info!("stream start: running");
    // Cleanup runs after the threads and the sound stopped, in this order.
    let mut source = RunningSource::new(stop, vec![video]);
    if let Some(audio) = audio {
        source = source.with_audio_control(audio);
    }
    Ok(source.with_cleanup(capture).with_cleanup(browser))
}

pub fn stream_profile_setup_open() -> bool {
    browser::setup_open()
}

pub fn open_stream_profile_setup() -> anyhow::Result<()> {
    browser::open_setup()
}

pub fn audio_sessions() -> Vec<crate::platform::AudioSessionInfo> {
    audio::sessions::list()
}

pub fn audio_support() -> AudioSupport {
    let vb_cable = route::find_vb_cable().is_some();
    AudioSupport {
        monitor_supported: vb_cable,
        vb_cable,
    }
}

pub fn app_started(control_url: &str, autostarted: bool) {
    autostart::repair();
    browser::clean_old_profiles();
    // Apps left on VB-CABLE (a killed earlier run, or a stream that stopped
    // while its app had no sound) go back to their device as soon as Windows
    // accepts it.
    let _ = std::thread::Builder::new()
        .name("audio-restore".into())
        .spawn(|| {
            loop {
                route::restore_pending();
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    watchdog::start();
    tray::spawn(control_url.to_owned(), crate::platform::request_quit);
    // Started with Windows: only the tray icon, no control panel window.
    if !autostarted && std::env::var_os("ONLY_PHIL_NO_BROWSER").is_none() {
        open_url(control_url);
    }
}

/// Opens `url` in the default browser.
pub fn open_url(url: &str) {
    // SAFETY: all strings are valid, NUL-terminated wide strings for the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(url),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute returns a value > 32 on success.
    if (result.0 as isize) <= 32 {
        tracing::warn!("couldn't open {url} in the browser");
    }
}

/// The log file next to the other runtime data (there is no console).
pub fn show_crash(message: &str) {
    show_message("only-phil crashed", message, true);
}

/// A modal message box (blocks until the user closes it).
pub fn show_message(title: &str, message: &str, error: bool) {
    use ::windows::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_ICONWARNING, MB_OK, MessageBoxW,
    };
    use ::windows::core::HSTRING;
    let icon = if error { MB_ICONERROR } else { MB_ICONWARNING };
    // SAFETY: valid strings for a modal message box without owner.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            &HSTRING::from(title),
            MB_OK | icon,
        )
    };
}

pub fn install_crash_logger() {
    crash::install();
}

pub fn log_file() -> Option<std::fs::File> {
    let dir = super::data_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("only-phil.log");
    // Keep one previous log; start fresh when it gets big.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let _ = std::fs::rename(&path, dir.join("only-phil.old.log"));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
}

/// Troubleshooting switches, set as environment variables before starting
/// only-phil (e.g. `$env:ONLY_PHIL_NO_ROUTING=1` in PowerShell).
pub fn debug_switch(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0")
}
