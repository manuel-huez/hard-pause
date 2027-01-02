//! Linux glue: storage, keys, enforcement, sockets and the systemd host.

pub mod clock;
pub mod install;
pub mod keeper;
pub mod nft;
pub mod secrets;
pub mod service;
pub mod updater;

use std::path::{Path, PathBuf};

use hard_pause_engine::ipc::Request;
use hard_pause_engine::Error;

pub use clock::SystemClock;
pub use nft::NftRules as AddressFilter;
pub use secrets::Secrets;

pub use crate::no_protection::Protection;
pub use crate::unix::hosts::HostsFile;
pub use crate::unix::signal::RulesChanged;
pub use crate::unix::{command, enrollment, files};

pub const PLATFORM: &str = "linux";
/// In the home folder of the user.
pub const UPDATES_FOLDER: &str = ".local/share/HardPause/updates";

pub fn state_secrets() -> Secrets {
    Secrets
}

pub fn sync_path(data_dir: &Path) -> PathBuf {
    data_dir.join("devices-v1.json")
}

pub fn device_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Linux PC".to_owned())
}

/// True for operations of [`Protection::handle`] that change nothing.
pub fn only_reads(_: &Request) -> bool {
    false
}

/// The hosts section and the IP rules are the only rules in Linux.
pub fn remove_system_rules() -> Result<(), Error> {
    Ok(())
}

/// The package manager owns the programs and the unit. The unit does not start without an
/// enrollment, which the uninstall removed.
pub fn delete_own_service() -> Result<(), String> {
    Ok(())
}

/// Writes a line to the journal. Never include URLs or secrets.
pub fn log(message: &str) {
    eprintln!("{message}");
}
