//! `hard-pause-service.exe`: the Hard Pause protected Windows service and its
//! administrator modes. See `args::usage`.

// The pure modules are used only by the Windows glue and by tests.
#![cfg_attr(not(windows), allow(dead_code))]

mod args;
mod enrollment;
mod hosts_text;
mod recovery;
mod update_check;
#[cfg(windows)]
mod win;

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
        other => platform::run(other),
    }
}

#[cfg(windows)]
mod platform {
    use super::{args::Mode, win, Failure};

    pub fn recover() -> Result<(), Failure> {
        win::admin::recover()
    }

    pub fn run(mode: Mode) -> Result<(), Failure> {
        match mode {
            Mode::Run => win::service::run().map_err(Failure::Unavailable),
            Mode::Install(arguments) => win::admin::install(&arguments),
            Mode::StopForUpdate => win::admin::stop_for_update(),
            Mode::Uninstall => {
                eprint!("{}", hard_pause_desktop::guidance::installed_for_output());
                win::admin::uninstall()
            }
            Mode::Recover { .. } | Mode::Version | Mode::Help | Mode::AgentGuidance => Ok(()),
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{args::Mode, Failure};

    fn windows_only() -> Result<(), Failure> {
        Err(Failure::Unavailable(
            "The Hard Pause service runs only on Windows.".to_owned(),
        ))
    }

    pub fn recover() -> Result<(), Failure> {
        windows_only()
    }

    pub fn run(_mode: Mode) -> Result<(), Failure> {
        windows_only()
    }
}
