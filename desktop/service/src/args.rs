//! Command-line modes of `hard-pause-service.exe`.

/// The phrase `recover` requires, typed in full.
pub const RECOVERY_CONFIRMATION: &str = "remove-unreadable-protection";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct EnrollmentArgs {
    pub enroll_sid: Option<String>,
    /// The first client is the app; the update pipe accepts only it.
    pub clients: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    /// Started by the service control manager.
    Run,
    Install(EnrollmentArgs),
    /// Called by the installer, as SYSTEM, before it replaces the binaries.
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
    format!(
        "Usage:
  hard-pause-service run
  hard-pause-service install [--enroll-sid <user-SID>] --client <app.exe> [--client <path>]...
  hard-pause-service stop-for-update
  hard-pause-service uninstall
  hard-pause-service recover --corrupt-state --confirm {RECOVERY_CONFIRMATION}
  hard-pause-service agent-guidance
  hard-pause-service --version

The first --client must be the Hard Pause app. --enroll-sid is required for the first install."
    )
}

pub fn parse(arguments: &[String]) -> Result<Mode, String> {
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match arguments.as_slice() {
        ["run"] => Ok(Mode::Run),
        ["install", rest @ ..] => parse_enrollment(rest).map(Mode::Install),
        ["stop-for-update"] => Ok(Mode::StopForUpdate),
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

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn parses_modes() {
        assert_eq!(parse(&args(&["run"])), Ok(Mode::Run));
        assert_eq!(parse(&args(&["--version"])), Ok(Mode::Version));
        assert!(parse(&args(&[])).is_err());
        assert!(parse(&args(&["run", "x"])).is_err());
        assert_eq!(
            parse(&args(&["recover", "--corrupt-state"])),
            Ok(Mode::Recover { confirmed: false })
        );
        assert_eq!(
            parse(&args(&["recover", "--corrupt-state", "--confirm", "yes"])),
            Ok(Mode::Recover { confirmed: false })
        );
        assert_eq!(
            parse(&args(&[
                "recover",
                "--corrupt-state",
                "--confirm",
                RECOVERY_CONFIRMATION
            ])),
            Ok(Mode::Recover { confirmed: true })
        );
        assert!(parse(&args(&["recover"])).is_err());
    }

    #[test]
    fn parses_enrollment_and_round_trips_it() {
        let mode = parse(&args(&[
            "install",
            "--enroll-sid",
            "S-1-5-21-1-2-3-1001",
            "--client",
            r"C:\Program Files\Hard Pause\hard-pause-app.exe",
            "--client",
            r"C:\Program Files\Hard Pause\hard-pause.exe",
        ]))
        .unwrap();
        let Mode::Install(enrollment) = mode else {
            panic!("not install")
        };
        assert_eq!(
            enrollment.enroll_sid.as_deref(),
            Some("S-1-5-21-1-2-3-1001")
        );
        assert_eq!(enrollment.clients.len(), 2);
        let again = enrollment_arguments(&enrollment);
        let again: Vec<&str> = again.iter().map(String::as_str).collect();
        assert_eq!(parse_enrollment(&again).unwrap(), enrollment);
        assert!(parse(&args(&["install"])).is_err());
        assert!(parse(&args(&["install", "--client"])).is_err());
        assert!(parse(&args(&[
            "install",
            "--enroll-sid",
            "S",
            "--enroll-sid",
            "S"
        ]))
        .is_err());
        assert!(parse(&args(&["install", "--other", "x", "--client", "a"])).is_err());
    }
}
