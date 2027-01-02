//! Fixed names and paths. The service, the CLI and the app must agree on all of them.

use std::time::Duration;

pub const ENROLLMENT_FILE: &str = "enrollment-v1.json";
pub const AGENT_GUIDANCE_FILE: &str = "AGENTS.md";

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(windows)]
pub use win::*;

/// Each call to the service.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Calls that install an update.
pub const UPDATE_CALL_TIMEOUT: Duration = Duration::from_secs(45);

/// Requests on [`ADMIN_ENDPOINT`]. A request is one `u32` (little endian); the reply is one
/// `u32`: 0 when done, else one of the result codes below.
pub mod control {
    /// Reply 0 while the protected state is readable and its rules are in force.
    pub const CHECK_HEALTH: u32 = 199;
    /// Remove Hard Pause when every block and its protection are inactive.
    pub const UNINSTALL: u32 = 200;
    /// Explicit recovery when the protected state cannot be read.
    pub const RECOVER_UNREADABLE_STATE: u32 = 201;

    /// Results of those requests.
    pub const BLOCKED_BY_ACTIVE_PROTECTION: u32 = 0x2000_0001;
    pub const STATE_UNREADABLE: u32 = 0x2000_0002;
    pub const STATE_READABLE: u32 = 0x2000_0003;
    pub const CLEANUP_FAILED: u32 = 0x2000_0004;
    /// A file or secret could not be read, so damage is not proven.
    pub const STATE_ACCESS_FAILED: u32 = 0x2000_0005;
    pub const INVALID_REQUEST: u32 = 0x2000_0006;
}

#[cfg(windows)]
mod win {
    use std::path::PathBuf;

    pub const SERVICE_NAME: &str = "HardPause";
    pub const SERVICE_DISPLAY_NAME: &str = "Hard Pause Protection";
    pub const SERVICE_DESCRIPTION: &str =
        "Keeps Hard Pause blocks in force and owns their saved state.";

    /// Main pipe: blocks and the browser close request.
    pub const SERVICE_ENDPOINT: &str = r"\\.\pipe\HardPause.Service";
    /// Update pipe: accepts only the app.
    pub const APP_ENDPOINT: &str = r"\\.\pipe\HardPause.Service.Updates";
    /// Administrator requests from the service program itself (`uninstall`, `recover`).
    pub const ADMIN_ENDPOINT: &str = r"\\.\pipe\HardPause.Service.Admin";
    /// Manual-reset event pulsed after a block starts, ends or changes. No data; fetch again.
    /// Clients must check that SYSTEM owns it, because any user can create this name first.
    pub const RULES_CHANGED_EVENT: &str = r"Global\HardPause.RulesChanged";
    /// Held by the one process that may write protected state. It lives in a private
    /// namespace that only SYSTEM can create or open, so no user can take the name first.
    pub const STATE_WRITER_NAMESPACE: &str = "HardPause";
    pub const STATE_WRITER_MUTEX: &str = r"HardPause\StateWriter";
    /// `HKEY_LOCAL_MACHINE` key with the DPAPI-protected secrets. SYSTEM only.
    pub const SECRETS_KEY: &str = r"SOFTWARE\HardPause\Secrets";

    pub const SERVICE_EXECUTABLE: &str = "hard-pause-service.exe";
    pub const CLI_EXECUTABLE: &str = "hard-pause.exe";

    /// `%ProgramData%\HardPause`.
    pub fn data_dir() -> PathBuf {
        let base = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(base).join("HardPause")
    }

    /// `%SystemRoot%\System32\drivers\etc\hosts`.
    pub fn hosts_path() -> PathBuf {
        let base = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(base)
            .join("System32")
            .join("drivers")
            .join("etc")
            .join("hosts")
    }

    /// The folder of the running executable: the install folder for installed binaries.
    pub fn install_dir() -> std::io::Result<PathBuf> {
        let exe = std::env::current_exe()?;
        exe.parent()
            .map(PathBuf::from)
            .ok_or_else(|| std::io::Error::other("the executable has no folder"))
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::PathBuf;

    /// The launchd job of the service.
    pub const SERVICE_NAME: &str = "org.hardpause.service";
    /// Plans, device sync and the Screen Time status. The app and the CLI may connect.
    pub const SERVICE_ENDPOINT: &str = "org.hardpause.service";
    /// Everything, with updates and the Screen Time code. ONLY the app may connect.
    pub const APP_ENDPOINT: &str = "org.hardpause.service.app";
    /// Requests from the service program itself, run as root (`uninstall`, `recover`).
    pub const ADMIN_ENDPOINT: &str = "org.hardpause.service.admin";
    /// Posted after a plan starts, ends or changes. No data; fetch again.
    pub const RULES_CHANGED_NOTIFICATION: &std::ffi::CStr = c"org.hardpause.service.rules-changed";

    /// The launchd job that keeps the app running for the enrolled user.
    pub const APP_AGENT: &str = "org.hardpause.app";
    pub const APP_IDENTIFIER: &str = "org.hardpause.app";
    pub const CLI_IDENTIFIER: &str = "hard-pause";
    pub const SERVICE_IDENTIFIER: &str = "hard-pause-service";

    /// Root-owned programs. A user cannot change them without an administrator password.
    pub const TOOLS_DIR: &str = "/Library/PrivilegedHelperTools/HardPause";
    pub const INSTALLED_APP: &str = "/Library/PrivilegedHelperTools/HardPause/HardPause.app";
    pub const SERVICE_JOB: &str = "/Library/LaunchDaemons/org.hardpause.service.plist";
    pub const APP_JOB: &str = "/Library/LaunchAgents/org.hardpause.app.plist";

    pub fn data_dir() -> PathBuf {
        PathBuf::from("/Library/Application Support/HardPause")
    }

    pub fn hosts_path() -> PathBuf {
        PathBuf::from("/etc/hosts")
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::PathBuf;

    /// The systemd unit of the service.
    pub const SERVICE_NAME: &str = "hard-pause.service";
    /// Plans and device sync. The app and the CLI may connect.
    pub const SERVICE_ENDPOINT: &str = "/run/hard-pause/service.sock";
    /// Updates. ONLY the app may connect.
    pub const APP_ENDPOINT: &str = "/run/hard-pause/app.sock";
    /// Requests from the service program itself, run as root (`uninstall`, `recover`).
    pub const ADMIN_ENDPOINT: &str = "/run/hard-pause/admin.sock";
    /// Written after a plan starts, ends or changes. No data; fetch again.
    pub const RULES_CHANGED_NOTIFICATION: &str = "/run/hard-pause/rules-changed";

    /// The programs of the package. A user cannot change them without an administrator
    /// password.
    pub const APP_PROGRAM: &str = "/usr/bin/HardPause";
    pub const CLI_PROGRAM: &str = "/usr/bin/hard-pause";
    pub const SERVICE_PROGRAM: &str = "/usr/bin/hard-pause-service";

    pub fn data_dir() -> PathBuf {
        PathBuf::from("/var/lib/hard-pause")
    }

    /// The keys of the protected state, apart from the state itself.
    pub fn secrets_dir() -> PathBuf {
        PathBuf::from("/etc/hard-pause")
    }

    pub fn hosts_path() -> PathBuf {
        PathBuf::from("/etc/hosts")
    }
}
