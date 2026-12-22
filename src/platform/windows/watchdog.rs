//! Puts apps back on the speakers if only-phil is killed (Task Manager, crash,
//! power loss of the process) while streams had them on VB-CABLE.
//!
//! only-phil starts `only-phil.exe watchdog-launch <pid>`, which starts
//! `only-phil.exe watchdog <pid>` and exits at once. That orphans the
//! watchdog: it is no child of only-phil, so Task Manager's "End task" on
//! only-phil doesn't end it too. The watchdog waits for only-phil to exit and
//! then restores what the routing journal still lists. After a normal exit the
//! journal is empty and the watchdog ends right away.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows::Win32::System::Threading::{
    GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use super::audio::route;
use super::process::OwnedHandle;

const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How long the watchdog keeps retrying apps that don't play sound yet
/// (Windows only accepts the setting for a process with sound).
const RETRY_FOR: Duration = Duration::from_secs(10 * 60);

/// Starts the watchdog for this process (called once at startup).
pub fn start() {
    let pid = std::process::id().to_string();
    if let Err(e) = spawn_detached(&["watchdog-launch", &pid]) {
        tracing::warn!("couldn't start the audio watchdog: {e:#}");
    }
}

fn spawn_detached(args: &[&str]) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
    let spawn = |flags: u32| {
        Command::new(&exe)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
    };
    // Breaking away from a job (if only-phil runs in one) can be refused.
    spawn(base | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| spawn(base))?;
    Ok(())
}

/// `watchdog-launch <pid>`: starts the real watchdog and exits, orphaning it.
pub fn launch(args: &[String]) -> i32 {
    let Some(pid) = args.first() else {
        return 2;
    };
    match spawn_detached(&["watchdog", pid]) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// `watchdog <pid>`: waits for only-phil to exit, then restores routing.
pub fn run(args: &[String]) -> i32 {
    let Some(pid) = args.first().and_then(|p| p.parse::<u32>().ok()) else {
        return 2;
    };
    // SAFETY: the handle is owned and closed by OwnedHandle; waiting on a
    // process handle returns when the process has exited, then its exit code
    // can be read.
    let exit_code = unsafe {
        let access = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        let Ok(handle) = OpenProcess(access, false, pid) else {
            return 0; // already gone
        };
        let handle = OwnedHandle(handle);
        WaitForSingleObject(handle.0, INFINITE);
        let mut code = 0u32;
        GetExitCodeProcess(handle.0, &mut code).map(|()| code).ok()
    };
    // A normal exit restored everything; then this pass finds nothing.
    let pending = route::restore_pending();
    let unexpected = exit_code.is_some_and(|code| code != 0);
    if !pending && !unexpected {
        return 0;
    }
    // Log next to only-phil's own log lines.
    if let Some(file) = crate::platform::log_file() {
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .try_init();
    }
    if let Some(code) = exit_code.filter(|&code| code != 0) {
        // E.g. 0xc0000374 heap corruption, 0xc0000409 abort, 0xc0000005 access violation.
        tracing::error!(
            pid,
            "only-phil ended unexpectedly with exit code {code:#010x}"
        );
        crate::wrapped::log_exit(code);
    }
    if !pending {
        return 0;
    }
    tracing::warn!(
        pid,
        "only-phil ended without restoring sound; putting apps back on their device"
    );
    // Running apps without sound refuse the setting: retry for a while.
    // Ended ones don't keep the watchdog alive; the next only-phil checks them.
    let deadline = Instant::now() + RETRY_FOR;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(2));
        if !route::restore_pending() {
            break;
        }
    }
    0
}
