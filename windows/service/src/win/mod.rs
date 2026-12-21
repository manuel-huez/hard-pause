//! Windows glue: storage, enforcement, signals, the pipe servers and the SCM host.

pub mod admin;
pub mod authenticode;
pub mod clock;
pub mod files;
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

use windows::core::HSTRING;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;

/// Writes a line to the debugger output (DebugView). Never include URLs or secrets.
pub fn log(message: &str) {
    // SAFETY: plain Win32 call with a valid string.
    unsafe { OutputDebugStringW(&HSTRING::from(format!("HardPause: {message}\n"))) };
}

/// Takes ownership of a handle returned by a Win32 call.
pub fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: callers pass a new, valid handle that nothing else owns.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}
