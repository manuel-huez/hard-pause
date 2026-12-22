//! Windows glue: storage, enforcement, signals, the pipe servers and the SCM host.

pub mod admin;
pub mod authenticode;
pub mod clock;
pub mod files;
pub mod firewall;
pub mod hosts;
pub mod keeper;
pub mod process;
pub mod runtime;
pub mod secrets;
pub mod server;
pub mod service;
pub mod signal;
pub mod updater;
pub mod wfp;

use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::System::EventLog::{
    DeregisterEventSource, RegisterEventSourceW, ReportEventW, EVENTLOG_INFORMATION_TYPE,
};

/// Writes a line to the Application event log (source "HardPause") and the debugger
/// output. Never include URLs or secrets.
pub fn log(message: &str) {
    let text = HSTRING::from(format!("HardPause: {message}"));
    // SAFETY: plain Win32 calls with valid strings; the event source is closed below.
    unsafe {
        OutputDebugStringW(&text);
        if let Ok(source) = RegisterEventSourceW(None, &HSTRING::from("HardPause")) {
            let strings = [PCWSTR(text.as_ptr())];
            let _ = ReportEventW(
                source,
                EVENTLOG_INFORMATION_TYPE,
                0,
                1,
                None,
                0,
                Some(&strings),
                None,
            );
            let _ = DeregisterEventSource(source);
        }
    }
}

/// Takes ownership of a handle returned by a Win32 call.
pub fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: callers pass a new, valid handle that nothing else owns.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}
