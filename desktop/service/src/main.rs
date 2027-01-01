//! The Hard Pause protected service. The portable rules are in `hard-pause-engine`; this
//! program adds the storage, enforcement and transport of Windows, macOS or Linux.

mod addresses;
mod args;
#[cfg(any(windows, test))]
mod enrollment;
mod hosts_text;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
mod no_protection;
mod recovery;
mod runtime;
mod storage;
#[cfg(unix)]
mod unix;
mod update_check;
mod wake;
#[cfg(windows)]
mod win;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use mac as system;
#[cfg(windows)]
use win as system;

#[cfg(target_os = "linux")]
use linux::install as platform;
#[cfg(target_os = "macos")]
use mac::install as platform;
#[cfg(windows)]
use win::admin as platform;

use std::process::ExitCode;

use hard_pause_desktop::{guidance, release};

const EX_USAGE: u8 = 64;
const EX_UNAVAILABLE: u8 = 69;
const EX_BLOCKED: u8 = 3;

/// Why a mode failed, with its exit code.
#[derive(Debug)]
pub enum Failure {
    Usage(String),
    Blocked(String),
    Unavailable(String),
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = args::parse(&arguments)
        .map_err(Failure::Usage)
        .and_then(run);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            let (message, code) = match failure {
                Failure::Usage(message) => (message, EX_USAGE),
                Failure::Blocked(message) => (message, EX_BLOCKED),
                Failure::Unavailable(message) => (message, EX_UNAVAILABLE),
            };
            eprintln!("{message}");
            ExitCode::from(code)
        }
    }
}

fn run(mode: args::Mode) -> Result<(), Failure> {
    use args::Mode;
    match mode {
        Mode::Version => {
            println!("{}", release::description());
            Ok(())
        }
        Mode::Help => {
            println!("{}", args::usage());
            Ok(())
        }
        Mode::AgentGuidance => {
            print!("{}", guidance::installed_for_output());
            Ok(())
        }
        Mode::Recover { confirmed } => {
            print!("{}", guidance::installed_for_output());
            if !confirmed {
                return Err(Failure::Usage(format!(
                    "Recovery is only for a protected state that cannot be read. It does not end an \
                     active block whose state is readable. To continue, run:\n  hard-pause-service \
                     recover --corrupt-state --confirm {}",
                    args::RECOVERY_CONFIRMATION
                )));
            }
            platform::recover()
        }
        Mode::Uninstall => {
            eprint!("{}", guidance::installed_for_output());
            platform::uninstall()
        }
        Mode::Run => system::service::run().map_err(Failure::Unavailable),
        #[cfg(windows)]
        Mode::Install(arguments) => platform::install(&arguments),
        #[cfg(windows)]
        Mode::StopForUpdate => platform::stop_for_update(),
        #[cfg(unix)]
        Mode::Install { uid } => platform::install(uid),
        #[cfg(target_os = "linux")]
        Mode::FinishUpdate => platform::finish_update(),
        #[cfg(target_os = "macos")]
        Mode::CheckState => platform::check_state(),
    }
}

fn explain(result: u32) -> Result<(), Failure> {
    use hard_pause_desktop::names::control;
    Err(match result {
        0 => return Ok(()),
        control::BLOCKED_BY_ACTIVE_PROTECTION => Failure::Blocked(
            "Protection is still active. Run `hard-pause can-uninstall` as the enrolled user for \
             details."
                .to_owned(),
        ),
        control::STATE_UNREADABLE => Failure::Unavailable(
            "The protected state cannot be read. Uninstall is not possible; see `recover \
             --corrupt-state`."
                .to_owned(),
        ),
        control::STATE_READABLE => Failure::Blocked(
            "The protected state is readable, so recovery is not needed. Use the normal full \
             unlock."
                .to_owned(),
        ),
        control::STATE_ACCESS_FAILED => Failure::Unavailable(
            "The protected state could not be read because a file or a stored key is locked or \
             has unexpected permissions. It is not proven damaged, so recovery is refused. Fix \
             the access problem or restart the computer; the service loads the state again every \
             5 seconds."
                .to_owned(),
        ),
        control::CLEANUP_FAILED => Failure::Unavailable(
            "Hard Pause could not remove its rules. Nothing was deleted; try again.".to_owned(),
        ),
        _ => Failure::Unavailable(format!("The Hard Pause service refused: {result:#x}")),
    })
}
