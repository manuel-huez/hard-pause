//! Linux-only pieces: the service install with one administrator approval and
//! the panel theme.

use std::path::Path;
use std::process::Command;

use hard_pause_desktop::names::{data_dir, SERVICE_PROGRAM};

use crate::service::HostError;
pub use crate::unix::watch_rules_changed;

const INSTALL_FAILED: &str = "Installation did not finish. Your plans did not change. Try again.";
/// `pkexec`: the user closed the password window.
const DISMISSED: i32 = 126;

/// The panel is light only in KDE Plasma with a light color scheme. Other desktops have a
/// dark panel, also with a light theme.
pub fn light_taskbar() -> bool {
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.contains("KDE"));
    kde && !std::env::home_dir()
        .and_then(|home| std::fs::read_to_string(home.join(".config/kdeglobals")).ok())
        .is_some_and(|settings| {
            settings
                .lines()
                .any(|line| line.starts_with("ColorScheme=") && line.contains("Dark"))
        })
}

pub fn service_installed() -> bool {
    data_dir().exists()
}

/// Runs `hard-pause-service install` with one administrator approval and waits for it. A
/// declined approval is `cancelled`.
pub fn install_service() -> Result<(), HostError> {
    let failed =
        |detail: &str| HostError::new("install_failed", format!("{INSTALL_FAILED}{detail}"));
    if !Path::new(SERVICE_PROGRAM).is_file() {
        return Err(HostError::new(
            "installer_missing",
            "The installer is missing from this app. Download a complete copy of Hard Pause.",
        ));
    }
    // SAFETY: plain call without arguments.
    let uid = unsafe { libc::getuid() };
    let output = Command::new("/usr/bin/pkexec")
        .args([SERVICE_PROGRAM, "install", "--enroll-uid"])
        .arg(uid.to_string())
        .output()
        .map_err(|error| failed(&format!(" ({error})")))?;
    match output.status.code() {
        Some(0) => Ok(()),
        Some(DISMISSED) => Err(HostError::new(
            "cancelled",
            "The administrator approval was declined.",
        )),
        _ => Err(failed(&format!(
            " ({})",
            String::from_utf8_lossy(&output.stderr).trim()
        ))),
    }
}
