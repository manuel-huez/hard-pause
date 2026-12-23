//! macOS glue: storage, Keychain, enforcement, signals, XPC and the launchd host.

pub mod clock;
pub mod command;
pub mod enrollment;
pub mod files;
pub mod hosts;
pub mod install;
pub mod keeper;
pub mod keychain;
pub mod pf;
pub mod protection;
pub mod service;
pub mod signal;
pub mod signature;
pub mod updater;

use std::ffi::CString;
use std::path::{Path, PathBuf};

use hard_pause_engine::ipc::Request;
use hard_pause_engine::screen_time::ScreenTimeRequest;
use hard_pause_engine::Error;

pub use clock::SystemClock;
pub use hosts::HostsFile;
pub use install::delete_own_service;
pub use keychain::Secrets;
pub use pf::PacketFilter as AddressFilter;
pub use protection::Protection;
pub use signal::RulesChanged;

use crate::storage::BACKUPS_DIR;

pub const PLATFORM: &str = "mac";

pub fn prepare_storage(data_dir: &Path) -> Result<(), Error> {
    files::prepare_dir(data_dir)?;
    files::prepare_dir(&data_dir.join(BACKUPS_DIR))
}

pub fn state_secrets() -> Secrets {
    Secrets::state()
}

pub fn sync_path(data_dir: &Path) -> PathBuf {
    data_dir.join("devices-v1.json")
}

pub fn device_name() -> String {
    command::run("/usr/sbin/scutil", &["--get", "ComputerName"])
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Mac".to_owned())
}

/// True for operations of [`Protection::handle`] that change nothing.
pub fn only_reads(request: &Request) -> bool {
    use ScreenTimeRequest as R;
    matches!(
        request,
        Request::ScreenTime(R::Status | R::CurrentCode | R::LastCode | R::InspectWebsites)
    )
}

/// The hosts section and the IP rules are the only rules in macOS.
pub fn remove_system_rules() -> Result<(), Error> {
    Ok(())
}

/// Writes a line to the system log. Never include URLs or secrets.
pub fn log(message: &str) {
    if let Ok(message) = CString::new(format!("Hard Pause: {message}")) {
        // SAFETY: a constant format and a valid C string.
        unsafe { libc::syslog(libc::LOG_NOTICE, c"%s".as_ptr(), message.as_ptr()) };
    }
}
