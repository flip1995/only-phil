//! Logs hard crashes: access violations and other exceptions in Windows,
//! driver or our own unsafe code. Rust panics are handled in `main.rs`; these
//! end the process without one, so the log would otherwise just stop.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::core::PCWSTR;

pub fn install() {
    // SAFETY: registers a plain function as the process-wide last-chance
    // exception filter.
    unsafe { SetUnhandledExceptionFilter(Some(on_crash)) };
}

/// Logs the exception, the module it happened in and the offset inside it
/// (which the build's PDB turns into a source line), then lets Windows
/// continue with its normal crash handling (Event Viewer, error report).
unsafe extern "system" fn on_crash(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: Windows passes valid pointers (or null) to the filter.
    let record = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) };
    if let Some(record) = record {
        let code = record.ExceptionCode.0 as u32;
        let address = record.ExceptionAddress as usize;
        let (module, offset) = module_of(address);
        let detail = if code == 0xC000_0005 && record.NumberParameters >= 2 {
            let action = match record.ExceptionInformation[0] {
                0 => "reading",
                1 => "writing",
                8 => "executing",
                _ => "accessing",
            };
            format!(" ({action} address {:#x})", record.ExceptionInformation[1])
        } else {
            String::new()
        };
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("unnamed");
        let message = format!(
            "Hard crash {code:#010x}{detail} in {module}+{offset:#x} (thread '{thread}', build {})",
            crate::BUILD
        );
        tracing::error!("{message}");
        // The self-test runs before logging is set up: print it as well.
        eprintln!("{message}");
        super::show_crash(&format!("{message}\n\nDetails are in only-phil.log."));
    }
    0 // EXCEPTION_CONTINUE_SEARCH
}

/// The file name of the module containing `address`, and the offset in it.
fn module_of(address: usize) -> (String, usize) {
    let mut module = HMODULE::default();
    // SAFETY: with FROM_ADDRESS the "name" is an address inside the module;
    // UNCHANGED_REFCOUNT means there is nothing to release.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(address as *const u16),
            &mut module,
        )
    }
    .is_ok();
    if !found {
        return ("unknown module".into(), address);
    }
    let mut buf = [0u16; 260];
    // SAFETY: `buf` is a valid output buffer.
    let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
    let path = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    let name = path.rsplit('\\').next().unwrap_or(&path).to_owned();
    (name, address.wrapping_sub(module.0 as usize))
}
