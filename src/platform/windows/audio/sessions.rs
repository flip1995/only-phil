//! Apps that currently have sound: the audio sessions on every active output
//! device (including VB-CABLE, so apps already routed there still show up).

use std::collections::{BTreeMap, HashMap};

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, IAudioSessionControl2,
    IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::core::Interface;

use crate::platform::AudioSessionInfo;
use crate::platform::windows::com::ComApartment;
use crate::platform::windows::{process, windows_list};

pub fn list() -> Vec<AudioSessionInfo> {
    let _com = ComApartment::init();
    let playing = match session_pids() {
        Ok(pids) => pids,
        Err(e) => {
            tracing::warn!("couldn't list apps with sound: {e:#}");
            return Vec::new();
        }
    };
    let own = std::process::id();
    let windows = windows_list::list();
    let parents = process::parents();
    let mut sessions: Vec<AudioSessionInfo> = playing
        .into_iter()
        .filter(|&(pid, _)| pid != own)
        .filter_map(|(pid, playing)| {
            // Skip processes that exited since the session was reported.
            let name = process::process_name(pid)?;
            Some(AudioSessionInfo {
                pid,
                name,
                title: window_title(pid, &windows, &parents),
                playing,
            })
        })
        .collect();
    sessions.sort_by(|a, b| {
        b.playing
            .cmp(&a.playing)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    sessions
}

/// One app's sound on one output device (for diagnostics).
pub struct DeviceSession {
    pub device: String,
    pub pid: u32,
    pub playing: bool,
}

/// Every app sound session with the output device it plays on.
pub fn by_device() -> anyhow::Result<Vec<DeviceSession>> {
    let _com = ComApartment::init();
    let mut out = Vec::new();
    // SAFETY: plain COM enumeration; results are checked, interfaces and the
    // PROPVARIANT are released by their wrappers.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let Ok(device) = devices.Item(i) else {
                continue;
            };
            let name = device
                .OpenPropertyStore(STGM_READ)
                .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
                .ok()
                .and_then(|v| v.Anonymous.Anonymous.Anonymous.pwszVal.to_string().ok())
                .unwrap_or_else(|| format!("device {i}"));
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control) = sessions.GetSession(j) else {
                    continue;
                };
                let Ok(control) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let (Ok(pid), Ok(state)) = (control.GetProcessId(), control.GetState()) else {
                    continue;
                };
                if pid != 0 && state != AudioSessionStateExpired {
                    out.push(DeviceSession {
                        device: name.clone(),
                        pid,
                        playing: state == AudioSessionStateActive,
                    });
                }
            }
        }
    }
    Ok(out)
}

/// pid → whether any of its sessions is playing right now.
fn session_pids() -> anyhow::Result<BTreeMap<u32, bool>> {
    let mut pids = BTreeMap::new();
    // SAFETY: plain COM enumeration; every call's result is checked and the
    // interfaces are released by their wrappers.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let Ok(device) = devices.Item(i) else {
                continue;
            };
            let manager: IAudioSessionManager2 = match device.Activate(CLSCTX_ALL, None) {
                Ok(manager) => manager,
                Err(e) => {
                    tracing::debug!("no session manager for an output device: {e}");
                    continue;
                }
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control) = sessions.GetSession(j) else {
                    continue;
                };
                let Ok(control) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                // S_OK means "this is the Windows system sounds session".
                if control.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                // Fails for sessions shared by several processes; skip those.
                let Ok(pid) = control.GetProcessId() else {
                    continue;
                };
                let Ok(state) = control.GetState() else {
                    continue;
                };
                if pid == 0 || state == AudioSessionStateExpired {
                    continue;
                }
                *pids.entry(pid).or_insert(false) |= state == AudioSessionStateActive;
            }
        }
    }
    Ok(pids)
}

/// A window title of `pid`, or of its parent (a browser's sound comes from a
/// helper process without windows).
fn window_title(
    pid: u32,
    windows: &[windows_list::WindowInfo],
    parents: &HashMap<u32, u32>,
) -> Option<String> {
    let mut candidate = Some(pid);
    for _ in 0..2 {
        let pid = candidate?;
        if let Some(window) = windows.iter().find(|w| w.pid == pid) {
            return Some(window.title.clone());
        }
        candidate = parents.get(&pid).copied().filter(|&parent| parent != pid);
    }
    None
}
