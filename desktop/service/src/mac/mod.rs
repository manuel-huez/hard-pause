//! macOS glue: storage, Keychain, enforcement, signals, XPC and the launchd host.

pub mod clock;
pub mod install;
pub mod keeper;
pub mod keychain;
pub mod pf;
pub mod protection;
pub mod service;
pub mod signature;
pub mod updater;

use std::ffi::CString;
use std::path::{Path, PathBuf};

use hard_pause_engine::ipc::Request;
use hard_pause_engine::screen_time::ScreenTimeRequest;
use hard_pause_engine::Error;

pub use crate::unix::hosts::HostsFile;
pub use crate::unix::signal::RulesChanged;
pub use crate::unix::{command, enrollment, files};
pub use clock::SystemClock;
pub use install::delete_own_service;
pub use keychain::Secrets;
pub use pf::PacketFilter as AddressFilter;
pub use protection::Protection;

pub const PLATFORM: &str = "mac";
/// In the home folder of the user.
pub const UPDATES_FOLDER: &str = "Library/Application Support/HardPause/updates";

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
