//! COM and Media Foundation lifetime guards for worker threads.

use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// Joins the calling thread to the multithreaded COM apartment for as long as
/// the guard lives.
pub struct ComApartment {
    initialized: bool,
}

impl ComApartment {
    pub fn init() -> anyhow::Result<Self> {
        // SAFETY: plain COM initialization; balanced by `CoUninitialize` in Drop
        // only if it succeeded (S_OK or S_FALSE).
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_err() {
            // RPC_E_CHANGED_MODE: the thread already lives in another
            // apartment. COM still works; we just must not uninitialize it.
            tracing::debug!("CoInitializeEx: {hr:?}");
            return Ok(Self { initialized: false });
        }
        Ok(Self { initialized: true })
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: balances the successful CoInitializeEx above, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Keeps Media Foundation started (it is reference counted per process).
pub struct MediaFoundation(());

impl MediaFoundation {
    pub fn start() -> anyhow::Result<Self> {
        // SAFETY: MFStartup/MFShutdown are reference counted and thread safe.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        Ok(Self(()))
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        // SAFETY: balances the successful MFStartup above.
        if let Err(e) = unsafe { MFShutdown() } {
            tracing::debug!("MFShutdown: {e}");
        }
    }
}
