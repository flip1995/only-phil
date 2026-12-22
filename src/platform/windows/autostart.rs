//! "Start with Windows": a value in the current user's `Run` registry key,
//! so no admin rights are needed. It starts only-phil with [`ARG`], which
//! keeps the control panel from opening (only the tray icon appears).

use anyhow::Context as _;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteValueW,
    RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::HSTRING;

use crate::platform::AUTOSTART_ARG as ARG;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "only-phil";

/// The command line the Run entry should contain for this exe.
fn wanted_command() -> anyhow::Result<String> {
    let exe = std::env::current_exe().context("can't find only-phil's own path")?;
    Ok(format!("\"{}\" {ARG}", exe.display()))
}

/// The Run entry's command line, if there is one.
fn read() -> anyhow::Result<Option<String>> {
    let key = HSTRING::from(RUN_KEY);
    let name = HSTRING::from(VALUE_NAME);
    let mut size = 0u32;
    // First call: ask for the size in bytes.
    // SAFETY: no buffer is passed, only the size output.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    result.ok().context("can't read the autostart entry")?;
    let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: the buffer and its byte size are passed consistently.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    result.ok().context("can't read the autostart entry")?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(Some(String::from_utf16_lossy(&buf[..len])))
}

/// The opened `Run` key, closed on drop.
struct RunKey(HKEY);

impl RunKey {
    fn open_for_writing() -> anyhow::Result<Self> {
        let mut key = HKEY::default();
        // SAFETY: `key` receives the handle; it's closed in `Drop`.
        unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                None,
                KEY_SET_VALUE,
                &mut key,
            )
        }
        .ok()
        .context("can't open the Windows autostart list")?;
        Ok(Self(key))
    }
}

impl Drop for RunKey {
    fn drop(&mut self) {
        // SAFETY: the handle came from RegOpenKeyExW and is closed once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn write(command: &str) -> anyhow::Result<()> {
    let key = RunKey::open_for_writing()?;
    // REG_SZ data: UTF-16 including the terminating zero, as bytes.
    let data: Vec<u8> = command
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    // SAFETY: the data slice is valid for the call.
    unsafe { RegSetValueExW(key.0, &HSTRING::from(VALUE_NAME), None, REG_SZ, Some(&data)) }
        .ok()
        .context("can't add only-phil to the Windows autostart list")
}

fn delete() -> anyhow::Result<()> {
    let key = RunKey::open_for_writing()?;
    // SAFETY: plain call with a valid key and name.
    let result = unsafe { RegDeleteValueW(key.0, &HSTRING::from(VALUE_NAME)) };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    result
        .ok()
        .context("can't remove only-phil from the Windows autostart list")
}

/// Whether only-phil starts with Windows.
pub fn is_enabled() -> anyhow::Result<bool> {
    Ok(read()?.is_some())
}

pub fn set(enabled: bool) -> anyhow::Result<()> {
    if enabled {
        write(&wanted_command()?)
    } else {
        delete()
    }
}

/// If autostart is on but points to another exe (only-phil was moved or
/// replaced by a download elsewhere), point it to this one.
pub fn repair() {
    let (Ok(Some(current)), Ok(wanted)) = (read(), wanted_command()) else {
        return;
    };
    if current != wanted {
        // Started from inside a zip (Windows unpacks it to a temporary
        // folder that disappears later): keep the old entry.
        if std::env::current_exe().is_ok_and(|exe| exe.starts_with(std::env::temp_dir())) {
            tracing::warn!(
                "only-phil runs from a temporary folder; autostart keeps starting {current}. \
                 Unpack only-phil.exe to a folder of its own."
            );
            return;
        }
        match write(&wanted) {
            Ok(()) => tracing::info!("autostart now starts {wanted} (was {current})"),
            Err(e) => tracing::warn!("autostart points to {current}: {e:#}"),
        }
    }
}
