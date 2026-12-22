//! Sends an app's sound to the VB-CABLE virtual device instead of the
//! speakers, so the streamer doesn't hear it while it is still captured.
//!
//! Uses Windows' internal per-app audio device setting (the one behind
//! "Settings → Sound → Volume mixer → Output device" per app), the same way
//! EarTrumpet does. This interface is undocumented; if it isn't available the
//! stream still works, the app just keeps playing on the speakers.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole,
    eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::core::{HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, interface, w};

use crate::platform::windows::com::ComApartment;
use crate::platform::windows::process;

const RENDER_SUFFIX: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
const MMDEVAPI_PREFIX: &str = r"\\?\SWD#MMDEVAPI#";

/// The VB-CABLE playback device ("CABLE Input"), as an endpoint id.
pub fn find_vb_cable() -> Option<String> {
    let _com = ComApartment::init().ok()?;
    // SAFETY: enumerates render endpoints; every string and PROPVARIANT that
    // COM allocates is freed.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let devices = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .ok()?;
        for i in 0..devices.GetCount().ok()? {
            let Ok(device) = devices.Item(i) else {
                continue;
            };
            let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
                continue;
            };
            let Ok(mut name) = store.GetValue(&PKEY_Device_FriendlyName) else {
                continue;
            };
            let friendly = name
                .Anonymous
                .Anonymous
                .Anonymous
                .pwszVal
                .to_string()
                .unwrap_or_default();
            let _ = PropVariantClear(&mut name);
            if friendly.contains("CABLE Input") {
                let id = device.GetId().ok()?;
                let text = id.to_string().ok();
                CoTaskMemFree(Some(id.0 as *const c_void));
                return text;
            }
        }
    }
    None
}

// An IInspectable-based WinRT factory interface. The method slots before
// SetPersistedDefaultAudioEndpoint are listed in vtable order; their
// signatures don't matter because they are never called.
#[interface("ab3d4648-e242-459f-b02f-541c70306324")]
unsafe trait IAudioPolicyConfigFactory21H2: IUnknown {
    // IInspectable's methods (declared here because only IUnknown can be a
    // base of a custom interface).
    fn get_iids(&self) -> HRESULT;
    fn get_runtime_class_name(&self) -> HRESULT;
    fn get_trust_level(&self) -> HRESULT;
    fn add_ctx_volume_change(&self) -> HRESULT;
    fn remove_ctx_volume_changed(&self) -> HRESULT;
    fn add_ringer_vibrate_state_changed(&self) -> HRESULT;
    fn remove_ringer_vibrate_state_change(&self) -> HRESULT;
    fn set_volume_group_gain_for_id(&self) -> HRESULT;
    fn get_volume_group_gain_for_id(&self) -> HRESULT;
    fn get_active_volume_group_for_endpoint_id(&self) -> HRESULT;
    fn get_volume_groups_for_endpoint(&self) -> HRESULT;
    fn get_current_volume_context(&self) -> HRESULT;
    fn set_volume_group_mute_for_id(&self) -> HRESULT;
    fn get_volume_group_mute_for_id(&self) -> HRESULT;
    fn set_ringer_vibrate_state(&self) -> HRESULT;
    fn get_ringer_vibrate_state(&self) -> HRESULT;
    fn set_preferred_chat_application(&self) -> HRESULT;
    fn reset_preferred_chat_application(&self) -> HRESULT;
    fn get_preferred_chat_application(&self) -> HRESULT;
    fn get_current_chat_applications(&self) -> HRESULT;
    fn add_chat_context_changed(&self) -> HRESULT;
    fn remove_chat_context_changed(&self) -> HRESULT;
    fn set_persisted_default_audio_endpoint(
        &self,
        process_id: u32,
        flow: EDataFlow,
        role: ERole,
        device_id: *mut c_void,
    ) -> HRESULT;
    fn get_persisted_default_audio_endpoint(
        &self,
        process_id: u32,
        flow: EDataFlow,
        role: ERole,
        device_id: *mut *mut c_void,
    ) -> HRESULT;
}

/// The same interface under the id used before Windows build 21390.
#[interface("2a59116d-6c4f-45e0-a74f-707e3fef9258")]
unsafe trait IAudioPolicyConfigFactoryDownlevel: IUnknown {
    // IInspectable's methods (declared here because only IUnknown can be a
    // base of a custom interface).
    fn get_iids(&self) -> HRESULT;
    fn get_runtime_class_name(&self) -> HRESULT;
    fn get_trust_level(&self) -> HRESULT;
    fn add_ctx_volume_change(&self) -> HRESULT;
    fn remove_ctx_volume_changed(&self) -> HRESULT;
    fn add_ringer_vibrate_state_changed(&self) -> HRESULT;
    fn remove_ringer_vibrate_state_change(&self) -> HRESULT;
    fn set_volume_group_gain_for_id(&self) -> HRESULT;
    fn get_volume_group_gain_for_id(&self) -> HRESULT;
    fn get_active_volume_group_for_endpoint_id(&self) -> HRESULT;
    fn get_volume_groups_for_endpoint(&self) -> HRESULT;
    fn get_current_volume_context(&self) -> HRESULT;
    fn set_volume_group_mute_for_id(&self) -> HRESULT;
    fn get_volume_group_mute_for_id(&self) -> HRESULT;
    fn set_ringer_vibrate_state(&self) -> HRESULT;
    fn get_ringer_vibrate_state(&self) -> HRESULT;
    fn set_preferred_chat_application(&self) -> HRESULT;
    fn reset_preferred_chat_application(&self) -> HRESULT;
    fn get_preferred_chat_application(&self) -> HRESULT;
    fn get_current_chat_applications(&self) -> HRESULT;
    fn add_chat_context_changed(&self) -> HRESULT;
    fn remove_chat_context_changed(&self) -> HRESULT;
    fn set_persisted_default_audio_endpoint(
        &self,
        process_id: u32,
        flow: EDataFlow,
        role: ERole,
        device_id: *mut c_void,
    ) -> HRESULT;
    fn get_persisted_default_audio_endpoint(
        &self,
        process_id: u32,
        flow: EDataFlow,
        role: ERole,
        device_id: *mut *mut c_void,
    ) -> HRESULT;
}

enum Factory {
    Current(IAudioPolicyConfigFactory21H2),
    Downlevel(IAudioPolicyConfigFactoryDownlevel),
}

/// Per-app output device settings. Create and use on one thread.
pub struct AudioPolicy(Factory);

impl AudioPolicy {
    pub fn new() -> anyhow::Result<Self> {
        let class = HSTRING::from("Windows.Media.Internal.AudioPolicyConfig");
        // SAFETY: activation factory lookup by class name; the returned
        // interfaces are reference counted.
        unsafe {
            if let Ok(f) = RoGetActivationFactory::<IAudioPolicyConfigFactory21H2>(&class) {
                return Ok(Self(Factory::Current(f)));
            }
            let f = RoGetActivationFactory::<IAudioPolicyConfigFactoryDownlevel>(&class)?;
            Ok(Self(Factory::Downlevel(f)))
        }
    }

    /// Sends `pid`'s sound to `endpoint` (an endpoint id), or back to the
    /// default device with `None`.
    pub fn set(&self, pid: u32, endpoint: Option<&str>) -> anyhow::Result<()> {
        let device =
            endpoint.map(|id| HSTRING::from(format!("{MMDEVAPI_PREFIX}{id}{RENDER_SUFFIX}")));
        for role in [eConsole, eMultimedia] {
            // An empty (null) HSTRING resets the app to the default device.
            let raw = device
                .as_ref()
                // SAFETY: HSTRING is a transparent wrapper around its handle;
                // we only lend the handle for the call.
                .map_or(std::ptr::null_mut(), |h| unsafe {
                    std::mem::transmute_copy(h)
                });
            // SAFETY: vtable call with valid arguments.
            let hr = unsafe {
                match &self.0 {
                    Factory::Current(f) => {
                        f.set_persisted_default_audio_endpoint(pid, eRender, role, raw)
                    }
                    Factory::Downlevel(f) => {
                        f.set_persisted_default_audio_endpoint(pid, eRender, role, raw)
                    }
                }
            };
            hr.ok()?;
        }
        Ok(())
    }

    /// The endpoint `pid`'s sound currently goes to, if it was set per app.
    pub fn get(&self, pid: u32) -> Option<String> {
        let mut raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: on success `raw` is an HSTRING we now own (freed on drop).
        unsafe {
            let hr = match &self.0 {
                Factory::Current(f) => {
                    f.get_persisted_default_audio_endpoint(pid, eRender, eMultimedia, &mut raw)
                }
                Factory::Downlevel(f) => {
                    f.get_persisted_default_audio_endpoint(pid, eRender, eMultimedia, &mut raw)
                }
            };
            if hr.is_err() || raw.is_null() {
                return None;
            }
            let value: HSTRING = std::mem::transmute(raw);
            let text = value.to_string();
            let id = text
                .strip_prefix(MMDEVAPI_PREFIX)
                .and_then(|t| t.strip_suffix(RENDER_SUFFIX))
                .unwrap_or(&text);
            (!id.is_empty()).then(|| id.to_owned())
        }
    }
}

/// Processes whose output device we changed, so a crash doesn't leave the
/// user's apps silent. Several only-phil processes share this file (a
/// watchdog of a killed run, a new run), so every entry names its owner and
/// the file is guarded by a named mutex across processes.
#[derive(Default, Serialize, Deserialize)]
struct Journal {
    #[serde(default)]
    processes: Vec<RoutedProcess>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RoutedProcess {
    pid: u32,
    exe: String,
    /// The endpoint it used before (None = system default).
    previous: Option<String>,
    /// The only-phil process that routed it (0 in older journals).
    #[serde(default)]
    owner: u32,
    /// Unix seconds when it was routed (0 in older journals).
    #[serde(default)]
    since: u64,
}

impl RoutedProcess {
    /// Still the same process (a reused pid runs another program).
    fn alive(&self) -> bool {
        process::process_path(self.pid).is_some_and(|path| path.eq_ignore_ascii_case(&self.exe))
    }
}

/// Entries of ended processes are kept this long at most while it is unclear
/// whether Windows remembers the setting for the program (see
/// [`restore_pending`]).
const ENDED_ENTRY_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Holds the journal's named mutex (shared by all only-phil processes).
struct JournalLock(HANDLE);

impl JournalLock {
    fn acquire() -> Option<Self> {
        // SAFETY: a named mutex handle, closed in Drop. A wait result of
        // WAIT_ABANDONED (a holder crashed) still grants ownership.
        unsafe {
            let handle = CreateMutexW(None, false, w!("Local\\only-phil-audio-journal")).ok()?;
            let result = WaitForSingleObject(handle, 5_000);
            if result == WAIT_OBJECT_0 || result == WAIT_ABANDONED {
                Some(Self(handle))
            } else {
                let _ = CloseHandle(handle);
                tracing::warn!("the audio journal is busy; skipping this update");
                None
            }
        }
    }
}

impl Drop for JournalLock {
    fn drop(&mut self) {
        // SAFETY: we own the mutex (acquired above) and its handle.
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

fn journal_path() -> PathBuf {
    crate::platform::data_dir().join("audio-routing.json")
}

fn read_journal() -> Journal {
    // Older versions wrote another format: it is simply ignored.
    std::fs::read_to_string(journal_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Changes the journal under the cross-process lock. Returns `f`'s result.
fn update_journal<R>(f: impl FnOnce(&mut Journal) -> R) -> Option<R> {
    let _lock = JournalLock::acquire()?;
    let path = journal_path();
    let mut journal = read_journal();
    let result = f(&mut journal);
    let written = if journal.processes.is_empty() {
        std::fs::remove_file(&path).or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        })
    } else {
        std::fs::create_dir_all(path.parent().unwrap())
            .and_then(|()| std::fs::write(&path, serde_json::to_string_pretty(&journal).unwrap()))
    };
    if let Err(e) = written {
        tracing::warn!("failed to update {}: {e}", path.display());
    }
    Some(result)
}

fn forget(pid: u32) {
    update_journal(|j| j.processes.retain(|p| p.pid != pid));
}

/// Whether `pid` is a running only-phil (the owner of journal entries).
fn only_phil_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Ok(me) = std::env::current_exe() else {
        return false;
    };
    process::process_path(pid).is_some_and(|path| path.eq_ignore_ascii_case(&me.to_string_lossy()))
}

/// Whether this process may restore `entry`: its owner has ended, or it is
/// our own entry that no stream routes anymore. Entries of another running
/// only-phil are its business.
fn eligible(entry: &RoutedProcess, me: u32) -> bool {
    if entry.owner == me {
        let active = ACTIVE.lock().unwrap();
        return !active.as_ref().is_some_and(|a| a.contains_key(&entry.pid));
    }
    !only_phil_running(entry.owner)
}

/// One pass over the journal: puts processes back on their previous device
/// where this process is in charge (see [`eligible`]). Runs every few seconds
/// in only-phil, and in the watchdog after only-phil was killed.
///
/// Returns whether running processes are still waiting (they refuse the
/// setting while they have no sound).
///
/// Ended processes: Windows is expected to drop the setting with the
/// process. Should it remember it for the program instead, a new process of
/// that program shows the cable as its stored device: then that one is put
/// back, too. Otherwise the entry is dropped once a process of the program
/// plays sound without the cable, or after [`ENDED_ENTRY_MAX_AGE`].
pub fn restore_pending() -> bool {
    let me = std::process::id();
    let journal = match JournalLock::acquire() {
        Some(_lock) => read_journal(),
        None => return true,
    };
    if journal.processes.is_empty() {
        // Also removes a journal in an older format.
        update_journal(|_| ());
        return false;
    }
    // Processes a running stream routes (ours or another only-phil's): the
    // clean-up of ended processes must not put those back on the speakers.
    let (entries, in_use): (Vec<RoutedProcess>, Vec<RoutedProcess>) =
        journal.processes.into_iter().partition(|e| eligible(e, me));
    let in_use: HashSet<u32> = in_use.iter().map(|e| e.pid).collect();
    if entries.is_empty() {
        return false;
    }
    let _com = ComApartment::init();
    let Ok(policy) = AudioPolicy::new() else {
        return false;
    };
    let mut waiting = false;
    let mut ended = Vec::new();
    for entry in entries {
        if !entry.alive() {
            ended.push(entry);
            continue;
        }
        match policy.set(entry.pid, entry.previous.as_deref()) {
            Ok(()) => {
                tracing::info!(pid = entry.pid, exe = %entry.exe, "restored the output device");
                forget(entry.pid);
            }
            Err(e) => {
                tracing::debug!(pid = entry.pid, "output device not restored yet: {e}");
                waiting = true;
            }
        }
    }
    if !ended.is_empty() {
        restore_ended(&policy, ended, &in_use);
    }
    waiting
}

/// See [`restore_pending`]: entries whose process has ended.
fn restore_ended(policy: &AudioPolicy, ended: Vec<RoutedProcess>, in_use: &HashSet<u32>) {
    let cable = find_vb_cable();
    // Processes that have sound now: only those accept or report a setting.
    let with_sound: Vec<(u32, String)> = super::sessions::by_device()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| Some((s.pid, process::process_path(s.pid)?)))
        .collect();
    let now = crate::net::date::unix_now();
    for entry in ended {
        let same_program: Vec<u32> = with_sound
            .iter()
            .filter(|(_, path)| path.eq_ignore_ascii_case(&entry.exe))
            .map(|(pid, _)| *pid)
            .filter(|pid| !in_use.contains(pid) && !routed_by_us(*pid))
            .collect();
        if same_program.is_empty() {
            if now.saturating_sub(entry.since) > ENDED_ENTRY_MAX_AGE.as_secs() {
                forget(entry.pid);
            }
            continue;
        }
        for pid in same_program {
            let on_cable = cable.is_some() && policy.get(pid) == cable;
            if on_cable {
                // Windows kept the setting for the program: undo it.
                match policy.set(pid, entry.previous.as_deref()) {
                    Ok(()) => tracing::info!(
                        pid,
                        exe = %entry.exe,
                        "restored the output device of a restarted app"
                    ),
                    Err(e) => tracing::debug!(pid, "output device not restored yet: {e}"),
                }
            }
        }
        // Either restored now, or the program plays sound without the
        // cable: the setting went with the old process.
        forget(entry.pid);
    }
}

/// Processes routed by running streams of this only-phil: pid → (streams
/// routing it, device before the first one). Two streams of the same app
/// share its processes; the last one restores them.
type ActiveRoutes = HashMap<u32, (usize, Option<String>)>;
static ACTIVE: Mutex<Option<ActiveRoutes>> = Mutex::new(None);

/// Whether a stream of this only-phil routes `pid` right now.
fn routed_by_us(pid: u32) -> bool {
    ACTIVE
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|a| a.contains_key(&pid))
}

/// Registers a stream's use of `pid`. Returns the device to remember: the
/// one from before the first stream, or from the journal if an earlier
/// only-phil (killed) routed the process already.
fn claim(pid: u32, exe: &str, previous: Option<String>) -> Option<String> {
    let mut active = ACTIVE.lock().unwrap();
    let map = active.get_or_insert_with(HashMap::new);
    if let Some((count, first)) = map.get_mut(&pid) {
        *count += 1;
        return first.clone();
    }
    let me = std::process::id();
    let previous = update_journal(|j| {
        let earlier = j
            .processes
            .iter()
            .find(|p| p.pid == pid && p.exe.eq_ignore_ascii_case(exe))
            .map(|p| p.previous.clone());
        // Still on the cable from that run: its saved device is the real one.
        let previous = earlier.unwrap_or(previous.clone());
        j.processes.retain(|p| p.pid != pid);
        j.processes.push(RoutedProcess {
            pid,
            exe: exe.to_owned(),
            previous: previous.clone(),
            owner: me,
            since: crate::net::date::unix_now(),
        });
        previous
    })
    .unwrap_or(previous);
    map.insert(pid, (1, previous.clone()));
    previous
}

/// Ends a stream's use of `pid`; true if it was the last one.
fn unclaim(pid: u32) -> bool {
    let mut active = ACTIVE.lock().unwrap();
    let map = active.get_or_insert_with(HashMap::new);
    let Some((count, _)) = map.get_mut(&pid) else {
        return true;
    };
    *count -= 1;
    if *count > 0 {
        return false;
    }
    map.remove(&pid);
    true
}

/// Keeps a process tree's sound on VB-CABLE while alive; restores the
/// previous device on drop. Checks for new child processes every second
/// (browsers start their audio process lazily).
pub struct RouteGuard {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RouteGuard {
    pub fn start(root_pid: u32, cable: String) -> anyhow::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("audio-route".into())
            .spawn(move || {
                let _com = ComApartment::init();
                let policy = match AudioPolicy::new() {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                // Reported after the first routing pass, so a stream switching
                // between processes of the same app hands the routing over
                // without putting the app back on the speakers in between.
                let mut ready_tx = Some(ready_tx);
                // Windows stores the output per process, and only accepts it
                // for a process that has sound (E_INVALIDARG otherwise).
                // Browsers start their audio process lazily, so processes
                // that were refused are tried again every second.
                // pid → (executable, device it used before).
                let mut routed: HashMap<u32, (String, Option<String>)> = HashMap::new();
                let mut refused: HashSet<u32> = Default::default();
                while !thread_stop.load(Ordering::Relaxed) {
                    for pid in process::process_tree(root_pid) {
                        if routed.contains_key(&pid) {
                            // Something put it back on another device (e.g.
                            // the volume mixer): the streamer would hear it
                            // twice, so route it again.
                            let on_cable = policy
                                .get(pid)
                                .is_some_and(|d| d.eq_ignore_ascii_case(&cable));
                            if !on_cable && policy.set(pid, Some(&cable)).is_ok() {
                                tracing::info!(pid, "sound routed to VB-CABLE again");
                            }
                            continue;
                        }
                        let Some(exe) = process::process_path(pid) else {
                            continue;
                        };
                        let previous = policy.get(pid).filter(|p| *p != cable);
                        match policy.set(pid, Some(&cable)) {
                            Ok(()) => {
                                let previous = claim(pid, &exe, previous);
                                tracing::info!(pid, %exe, "sound routed to VB-CABLE");
                                routed.insert(pid, (exe, previous));
                            }
                            Err(e) => {
                                if refused.insert(pid) {
                                    tracing::debug!(pid, %exe, "not routed (no sound yet?): {e}");
                                }
                            }
                        }
                    }
                    if let Some(ready_tx) = ready_tx.take() {
                        let _ = ready_tx.send(Ok(()));
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                // Put every process we moved back where it was, unless
                // another stream still routes it.
                for (pid, (exe, previous)) in &routed {
                    if !unclaim(*pid) {
                        continue;
                    }
                    match policy.set(*pid, previous.as_deref()) {
                        Ok(()) => {
                            tracing::info!(pid, %exe, "sound back on its previous device");
                            forget(*pid);
                        }
                        // E.g. no sound right now, or the process ended: the
                        // journal keeps it, and only-phil's periodic restore
                        // pass (restore_pending) takes care of it.
                        Err(e) => tracing::info!(pid, %exe, "output device not restored yet: {e}"),
                    }
                }
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e.context("per-app output devices are not available on this Windows"))
            }
            Err(_) => anyhow::bail!("audio routing thread failed to start"),
        }
    }
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
