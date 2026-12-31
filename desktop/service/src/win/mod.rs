//! Windows glue: storage, enforcement, signals, the pipe servers and the SCM host.

pub mod admin;
pub mod authenticode;
pub mod clock;
pub mod files;
pub mod firewall;
pub mod hosts;
pub mod keeper;
pub mod process;
pub mod protection;
pub mod secrets;
pub mod server;
pub mod service;
pub mod signal;
pub mod updater;
pub mod wfp;

use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use hard_pause_engine::ipc::Request;
use hard_pause_engine::Error;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::System::EventLog::{
    DeregisterEventSource, RegisterEventSourceW, ReportEventW, EVENTLOG_INFORMATION_TYPE,
};

pub use admin::delete_own_service;
pub use clock::SystemClock;
pub use hosts::HostsFile;
pub use protection::Protection;
pub use secrets::RegistrySecrets as Secrets;
pub use signal::RulesChanged;
pub use wfp::WfpRules as AddressFilter;

use crate::storage::BACKUPS_DIR;

pub const PLATFORM: &str = "windows";

/// Creates the data folders with their ACLs, the secrets key and the firewall rule for
/// other devices. Returns `Ok` without the firewall rule when Windows refuses it: only sync
/// with other devices needs the rule, and blocking must start without it.
pub fn prepare_storage(data_dir: &Path) -> Result<(), Error> {
    use files::{prepare_dir, DATA_DIR_SDDL, PRIVATE_DIR_SDDL, SYNC_DIR, UPDATES_DIR};
    prepare_dir(data_dir, DATA_DIR_SDDL)?;
    prepare_dir(&data_dir.join(BACKUPS_DIR), DATA_DIR_SDDL)?;
    prepare_dir(&data_dir.join(UPDATES_DIR), PRIVATE_DIR_SDDL)?;
    prepare_dir(&data_dir.join(SYNC_DIR), PRIVATE_DIR_SDDL)?;
    Secrets::prepare()?;
    if let Err(error) = firewall::allow_local_network() {
        log(&format!("other devices may not reach this one: {error}"));
    }
    Ok(())
}

pub fn sync_path(data_dir: &Path) -> PathBuf {
    data_dir.join(files::SYNC_DIR).join("devices-v1.json")
}

pub fn state_secrets() -> Secrets {
    secrets::RegistrySecrets
}

pub fn device_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_owned())
}

/// True for operations of [`Protection::handle`] that change nothing.
pub fn only_reads(_: &Request) -> bool {
    false
}

/// Removes what [`prepare_storage`] and the rules left in Windows.
pub fn remove_system_rules() -> Result<(), Error> {
    wfp::remove_provider()?;
    firewall::remove()
}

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
