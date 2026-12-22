//! The windows the streamer can pick.

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

use super::process;

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd: u64,
    pub pid: u32,
    pub title: String,
    pub process: String,
}

pub fn hwnd(raw: u64) -> HWND {
    HWND(raw as usize as *mut core::ffi::c_void)
}

/// Visible, titled top-level windows like the ones in Alt+Tab, except our own.
pub fn list() -> Vec<WindowInfo> {
    let mut handles: Vec<HWND> = Vec::new();
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is the &mut Vec passed to EnumWindows below, which
        // outlives the (synchronous) enumeration.
        let handles = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
        handles.push(hwnd);
        true.into()
    }
    // SAFETY: the callback only touches the Vec behind lparam.
    if let Err(e) = unsafe { EnumWindows(Some(collect), LPARAM(&mut handles as *mut _ as isize)) } {
        tracing::warn!("EnumWindows failed: {e}");
    }

    let own_pid = std::process::id();
    handles
        .into_iter()
        .filter(|&h| is_pickable(h))
        .filter_map(|h| {
            let pid = window_pid(h)?;
            if pid == own_pid {
                return None;
            }
            let title = title(h)?;
            Some(WindowInfo {
                hwnd: h.0 as usize as u64,
                pid,
                title,
                process: process::process_name(pid).unwrap_or_default(),
            })
        })
        .collect()
}

fn is_pickable(h: HWND) -> bool {
    // SAFETY: these calls only read window state; invalid handles just fail.
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            return false;
        }
        if GetWindow(h, GW_OWNER).is_ok_and(|owner| !owner.is_invalid()) {
            return false;
        }
        let ex_style = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }
        GetWindowTextLengthW(h) > 0
    }
}

pub fn title(h: HWND) -> Option<String> {
    // SAFETY: the buffer is sized from GetWindowTextLengthW plus the terminator.
    unsafe {
        let len = GetWindowTextLengthW(h);
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(h, &mut buf);
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

pub fn window_pid(h: HWND) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: writes the owning process id into `pid`.
    let thread = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    (thread != 0 && pid != 0).then_some(pid)
}

/// Whether `raw` still is a window of process `pid`.
/// Whether the window is minimized. Windows Graphics Capture delivers no
/// frames for minimized windows (covered windows are captured fine).
pub fn is_minimized(raw: u64) -> bool {
    // SAFETY: IsIconic only reads window state; invalid handles return false.
    unsafe { IsIconic(hwnd(raw)).as_bool() }
}

pub fn is_window_of(raw: u64, pid: u32) -> bool {
    let h = hwnd(raw);
    // SAFETY: IsWindow accepts any value.
    let exists = unsafe { IsWindow(Some(h)).as_bool() };
    exists && window_pid(h) == Some(pid)
}

/// The pickable top-level windows owned by any of `pids`.
pub fn windows_of(pids: &[u32]) -> Vec<WindowInfo> {
    list()
        .into_iter()
        .filter(|w| pids.contains(&w.pid))
        .collect()
}
