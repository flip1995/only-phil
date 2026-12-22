//! Separate browser instances for browser streams: their own profile folder
//! makes them their own process tree, so their sound can be captured alone.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::core::{HSTRING, PCWSTR};

use super::process::{self, KillOnDropJob};
use super::windows_list::{self, WindowInfo};
use crate::platform::stream_profile;

/// Flags that keep a background browser window rendering and quiet.
///
/// Extensions stay enabled (no `--disable-extensions`): the streamer's stream
/// profile may carry a proxy extension. `--disable-sync` only stops Google
/// sync from running in the copy; logins and extensions are local data.
const FLAGS: &[&str] = &[
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-sync",
    // Keep painting while covered by other windows, or the capture freezes.
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-background-timer-throttling",
    "--disable-features=CalculateNativeWinOcclusion",
    "--new-window",
];

/// Shown when Chrome is missing (the control panel turns the link into a link).
pub const CHROME_MISSING: &str =
    "Install Google Chrome to use browser streams: https://www.google.com/chrome/";

/// The installed Google Chrome.
///
/// Only Chrome is used (the streamer's choice): only-phil relies on its
/// command-line flags for throwaway profiles, occlusion and proxies. How the
/// per-app output device behaves (per process or per program) is handled in
/// `audio/route.rs`.
pub fn find_chrome() -> Option<PathBuf> {
    if let Some(path) = app_path("chrome.exe") {
        return Some(path);
    }
    let relative = r"Google\Chrome\Application\chrome.exe";
    ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|base| Path::new(&base).join(relative))
        .find(|path| path.is_file())
}

/// `HKLM/HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\<exe>`.
fn app_path(exe: &str) -> Option<PathBuf> {
    let key = HSTRING::from(format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe}"
    ));
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        if let Some(path) = read_default_value(root, &key) {
            let path = PathBuf::from(path.trim_matches('"'));
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn read_default_value(root: HKEY, key: &HSTRING) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: the buffer and its byte size are passed consistently.
    let result = unsafe {
        RegGetValueW(
            root,
            key,
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    if result.is_err() {
        return None;
    }
    let chars = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..chars.min(buf.len())]))
}

/// A running browser instance with a throwaway profile. Dropping it closes
/// the browser and deletes the profile.
pub struct BrowserInstance {
    pub name: String,
    pub pid: u32,
    child: Child,
    job: KillOnDropJob,
    profile: PathBuf,
}

impl BrowserInstance {
    /// Starts Chrome with a throwaway profile. With `from_template`, the
    /// profile starts as a copy of the stream profile (if one is set up).
    pub fn launch(
        url: Option<&str>,
        extra_flags: &[&str],
        from_template: bool,
        use_proxy: bool,
    ) -> anyhow::Result<Self> {
        let path = find_chrome().context(CHROME_MISSING)?;
        let name = "Google Chrome".to_owned();
        let profile = crate::platform::data_dir()
            .join("browser-profiles")
            .join(format!("{}-{}", std::process::id(), unique()));
        std::fs::create_dir_all(&profile)
            .with_context(|| format!("failed to create {}", profile.display()))?;
        let template = stream_profile::template_dir();
        if from_template && template.is_dir() {
            let started = Instant::now();
            match stream_profile::copy_profile(&template, &profile) {
                Ok(bytes) => tracing::info!(
                    mb = bytes / 1_000_000,
                    ms = started.elapsed().as_millis() as u64,
                    "copied the stream profile"
                ),
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&profile);
                    return Err(e.context("failed to copy the stream profile"));
                }
            }
        }
        let job = KillOnDropJob::new()?;
        // Without an address: Chrome's New Tab page, with the shortcuts the
        // streamer set up in the stream profile.
        let url = url
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .unwrap_or("chrome://newtab/");
        // The streamer picks the proxy per stream window.
        let proxy = if use_proxy {
            crate::platform::browser_proxy_flags()
        } else {
            Vec::new()
        };
        if use_proxy && proxy.is_empty() {
            tracing::warn!("this browser stream should use the proxy, but none is set");
        }
        let child = Command::new(&path)
            .arg(format!("--user-data-dir={}", profile.display()))
            .args(FLAGS)
            .args(extra_flags)
            .args(&proxy)
            .arg(url)
            // Chrome writes diagnostics to the console; not ours to show.
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .with_context(|| format!("failed to start {}", path.display()))?;
        if let Err(e) = job.assign(&child) {
            tracing::warn!("browser not tied to only-phil's lifetime: {e:#}");
        }
        let pid = child.id();
        tracing::info!(pid, browser = %name, "browser started");
        Ok(Self {
            name,
            pid,
            child,
            job,
            profile,
        })
    }

    /// Waits for the browser's main window to appear.
    pub fn wait_for_window(&self, timeout: Duration) -> anyhow::Result<WindowInfo> {
        let deadline = Instant::now() + timeout;
        loop {
            let tree = process::process_tree(self.pid);
            if let Some(window) = windows_list::windows_of(&tree).into_iter().next() {
                return Ok(window);
            }
            if Instant::now() > deadline {
                anyhow::bail!("{} didn't open a window in time", self.name);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

impl Drop for BrowserInstance {
    fn drop(&mut self) {
        self.job.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
        // The profile can stay locked for a moment after the processes exit.
        for _ in 0..20 {
            match std::fs::remove_dir_all(&self.profile) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(Duration::from_millis(250)),
            }
        }
        tracing::warn!("couldn't delete browser profile {}", self.profile.display());
    }
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Removes profile folders left behind by earlier runs (e.g. after a crash).
pub fn clean_old_profiles() {
    let dir = crate::platform::data_dir().join("browser-profiles");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let own = format!("{}-", std::process::id());
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(&own) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The Chrome window for setting up the stream profile, while it runs.
static SETUP: Mutex<Option<Child>> = Mutex::new(None);

/// Whether the setup window we started is still open.
pub fn setup_open() -> bool {
    let mut setup = SETUP.lock().unwrap_or_else(|e| e.into_inner());
    match setup.as_mut().map(Child::try_wait) {
        Some(Ok(None)) => true,
        Some(_) => {
            *setup = None;
            false
        }
        None => false,
    }
}

/// Opens Chrome on the stream profile as a normal window: not captured, not
/// routed, and not tied to only-phil's lifetime (killing it mid-write could
/// damage the profile).
pub fn open_setup() -> anyhow::Result<()> {
    anyhow::ensure!(
        !crate::platform::stream_profile_in_use(),
        "The stream browser setup window is already open."
    );
    let path = find_chrome().context(CHROME_MISSING)?;
    let template = stream_profile::template_dir();
    std::fs::create_dir_all(&template)
        .with_context(|| format!("failed to create {}", template.display()))?;
    let child = Command::new(&path)
        .arg(format!("--user-data-dir={}", template.display()))
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--new-window",
        ])
        // Log in through the same proxy the stream windows use.
        .args(crate::platform::browser_proxy_flags())
        .arg("chrome://extensions")
        .spawn()
        .with_context(|| format!("failed to start {}", path.display()))?;
    tracing::info!(pid = child.id(), "stream profile setup window opened");
    *SETUP.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
    Ok(())
}
