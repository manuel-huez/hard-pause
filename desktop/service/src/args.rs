//! Command-line modes of the service program.

/// The phrase `recover` requires, typed in full.
pub const RECOVERY_CONFIRMATION: &str = "remove-unreadable-protection";

#[cfg(any(windows, test))]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EnrollmentArgs {
    pub enroll_sid: Option<String>,
    /// The first client is the app; the update pipe accepts only it.
    pub clients: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    /// Started by the system.
    Run,
    #[cfg(windows)]
    Install(EnrollmentArgs),
    #[cfg(unix)]
    Install {
        uid: u32,
    },
    /// Called by the package after it replaced the programs.
    #[cfg(target_os = "linux")]
    FinishUpdate,
    /// Called before an update: can this version read the saved state?
    #[cfg(target_os = "macos")]
    CheckState,
    /// Called by the installer, as SYSTEM, before it replaces the binaries.
    #[cfg(windows)]
    StopForUpdate,
    Uninstall,
    Recover {
        confirmed: bool,
    },
    Version,
    AgentGuidance,
    Help,
}

pub fn usage() -> String {
    #[cfg(windows)]
    let install = "  hard-pause-service install [--enroll-sid <user-SID>] --client <app.exe> [--client <path>]...
  hard-pause-service stop-for-update";
    #[cfg(target_os = "macos")]
    let install = "  hard-pause-service install --enroll-uid <user-ID>
  hard-pause-service check-state";
    #[cfg(target_os = "linux")]
    let install = "  hard-pause-service install --enroll-uid <user-ID>
  hard-pause-service finish-update";
    format!(
        "Usage:
  hard-pause-service run
{install}
  hard-pause-service uninstall
  hard-pause-service recover --corrupt-state --confirm {RECOVERY_CONFIRMATION}
  hard-pause-service agent-guidance
  hard-pause-service --version"
    )
}

pub fn parse(arguments: &[&str]) -> Result<Mode, String> {
    match arguments {
        ["run"] => Ok(Mode::Run),
        #[cfg(windows)]
        ["install", rest @ ..] => parse_enrollment(rest).map(Mode::Install),
        #[cfg(windows)]
        ["stop-for-update"] => Ok(Mode::StopForUpdate),
        #[cfg(unix)]
        ["install", "--enroll-uid", uid] => uid
            .parse()
            .map(|uid| Mode::Install { uid })
            .map_err(|_| usage()),
        #[cfg(target_os = "linux")]
        ["finish-update"] => Ok(Mode::FinishUpdate),
        #[cfg(target_os = "macos")]
        ["check-state"] => Ok(Mode::CheckState),
        ["uninstall"] => Ok(Mode::Uninstall),
        ["recover", "--corrupt-state"] => Ok(Mode::Recover { confirmed: false }),
        ["recover", "--corrupt-state", "--confirm", phrase] => Ok(Mode::Recover {
            confirmed: *phrase == RECOVERY_CONFIRMATION,
        }),
        ["agent-guidance"] => Ok(Mode::AgentGuidance),
        ["--version"] => Ok(Mode::Version),
        ["help" | "--help" | "-h"] => Ok(Mode::Help),
        _ => Err(usage()),
    }
}

#[cfg(any(windows, test))]
/// `[--enroll-sid <SID>] --client <path>...`. Also the service start arguments.
pub fn parse_enrollment(arguments: &[&str]) -> Result<EnrollmentArgs, String> {
    let mut result = EnrollmentArgs::default();
    let mut rest = arguments.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or_else(usage)?;
        match *flag {
            "--enroll-sid" if result.enroll_sid.is_none() => {
                result.enroll_sid = Some((*value).to_owned());
            }
            "--client" => result.clients.push((*value).to_owned()),
            _ => return Err(usage()),
        }
    }
    if result.clients.is_empty() {
        return Err(usage());
    }
    Ok(result)
}

#[cfg(any(windows, test))]
/// The inverse of [`parse_enrollment`], for the service start arguments.
pub fn enrollment_arguments(args: &EnrollmentArgs) -> Vec<String> {
    let mut result = Vec::new();
    if let Some(sid) = &args.enroll_sid {
        result.extend(["--enroll-sid".to_owned(), sid.clone()]);
    }
    for client in &args.clients {
        result.extend(["--client".to_owned(), client.clone()]);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes() {
        assert_eq!(parse(&["run"]), Ok(Mode::Run));
        assert_eq!(parse(&["--version"]), Ok(Mode::Version));
        assert!(parse(&[]).is_err());
        assert!(parse(&["run", "x"]).is_err());
        assert_eq!(
            parse(&["recover", "--corrupt-state"]),
            Ok(Mode::Recover { confirmed: false })
        );
        assert_eq!(
            parse(&["recover", "--corrupt-state", "--confirm", "yes"]),
            Ok(Mode::Recover { confirmed: false })
        );
        assert_eq!(
            parse(&[
                "recover",
                "--corrupt-state",
                "--confirm",
                RECOVERY_CONFIRMATION
            ]),
            Ok(Mode::Recover { confirmed: true })
        );
        assert!(parse(&["recover"]).is_err());
    }

    #[test]
    fn parses_enrollment_and_round_trips_it() {
        let enrollment = parse_enrollment(&[
            "--enroll-sid",
            "S-1-5-21-1-2-3-1001",
            "--client",
            r"C:\Program Files\Hard Pause\hard-pause-app.exe",
            "--client",
            r"C:\Program Files\Hard Pause\hard-pause.exe",
        ])
        .unwrap();
        assert_eq!(
            enrollment.enroll_sid.as_deref(),
            Some("S-1-5-21-1-2-3-1001")
        );
        assert_eq!(enrollment.clients.len(), 2);
        let again = enrollment_arguments(&enrollment);
        let again: Vec<&str> = again.iter().map(String::as_str).collect();
        assert_eq!(parse_enrollment(&again).unwrap(), enrollment);
        assert!(parse(&["install"]).is_err());
        assert!(parse_enrollment(&["--client"]).is_err());
        assert!(parse_enrollment(&["--enroll-sid", "S", "--enroll-sid", "S"]).is_err());
        assert!(parse_enrollment(&["--other", "x", "--client", "a"]).is_err());
    }
}
