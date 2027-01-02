//! Administrator modes: enrollment, uninstall and recovery. The package manager installs
//! the programs and the systemd unit; `install` starts them for one user.
//!
//! The hosts entries and IP rules stay in force while the service restarts.

use std::path::Path;

use hard_pause_desktop::guidance;
use hard_pause_desktop::names::{
    control, data_dir, AGENT_GUIDANCE_FILE, SERVICE_NAME, SERVICE_PROGRAM,
};

use super::enrollment::{self, Enrollment};
use super::{command, files, keeper, updater};
use crate::unix::admin::{self, require_root, unavailable, START_TIMEOUT};
use crate::{storage, Failure};

const SYSTEMCTL: &str = "/usr/bin/systemctl";

/// Starts the protection for `uid`.
pub fn install(uid: u32) -> Result<(), Failure> {
    require_root()?;
    if std::env::current_exe().map_err(unavailable)? != Path::new(SERVICE_PROGRAM) {
        return Err(unavailable(
            "Install the Hard Pause package first, then use its own program.",
        ));
    }
    let user = Enrollment::new(uid);
    if uid == 0 || user.name().is_none() {
        return Err(Failure::Usage(format!(
            "{uid} is not a user of this computer."
        )));
    }
    if enrolled()
        .map_err(unavailable)?
        .is_some_and(|existing| existing != user)
    {
        return Err(Failure::Blocked(
            "Hard Pause already protects another user of this computer.".to_owned(),
        ));
    }
    let dir = data_dir();
    files::prepare_dir(&dir).map_err(unavailable)?;
    enrollment::write(&dir, &user).map_err(unavailable)?;
    restart_service().map_err(unavailable)?;
    println!("The Hard Pause service is installed and running.");
    Ok(())
}

/// Restarts the enrolled service and the app after the package changed.
///
/// A protection problem is printed and is not a failure: that would leave the package half
/// installed and block every other package. systemd keeps starting the service.
pub fn finish_update() -> Result<(), Failure> {
    require_root()?;
    let user = match enrolled() {
        Ok(None) => return Ok(()),
        Ok(user) => user,
        Err(problem) => {
            eprintln!("The enrolled user is unknown: {problem}");
            None
        }
    };
    if let Err(problem) = restart_service() {
        eprintln!("The protection has a problem: {problem}");
    }
    if let Some(Err(problem)) = user.map(|user| keeper::restart_app(&user)) {
        eprintln!("The app starts at the next login: {problem}");
    }
    if let Err(problem) = storage::delete_file(&updater::staged()) {
        eprintln!("The downloaded update was not deleted: {problem}");
    }
    Ok(())
}

fn enrolled() -> Result<Option<Enrollment>, String> {
    let dir = data_dir();
    if dir.exists() {
        enrollment::find(&dir)
    } else {
        Ok(None)
    }
}

/// Restarts the service and waits until its rules are in force. The unit refuses a manual
/// stop, so the process is ended and systemd starts the new one.
fn restart_service() -> Result<(), String> {
    files::write_atomic(
        &data_dir().join(AGENT_GUIDANCE_FILE),
        guidance::installed_for_output().as_bytes(),
    )
    .map_err(|error| error.to_string())?;
    if command::run(SYSTEMCTL, &["is-active", "--quiet", SERVICE_NAME]).is_ok() {
        command::run(SYSTEMCTL, &["kill", SERVICE_NAME])?;
    }
    command::run_with(SYSTEMCTL, &["start", SERVICE_NAME], &[], START_TIMEOUT)?;
    admin::wait_until_healthy()
}

/// Asks the service to remove the protection. It does so ONLY when every block is inactive.
/// The package calls this before its removal, and stays when this fails. After that the
/// protection is gone, so a service or an app that does not end is only printed.
pub fn uninstall() -> Result<(), Failure> {
    require_root()?;
    if !data_dir().exists() {
        println!("Hard Pause protection is not installed.");
        return Ok(());
    }
    let user = enrolled().map_err(unavailable)?;
    admin::send(control::UNINSTALL)?;
    // systemd does not start the unit again: its enrollment is gone.
    if let Err(problem) = command::run(SYSTEMCTL, &["kill", SERVICE_NAME]) {
        eprintln!("The service was not stopped: {problem}");
    }
    if let Some(user) = user {
        if let Err(problem) = keeper::stop_app(user.uid) {
            eprintln!("The app was not stopped: {problem}");
        }
    }
    println!("Hard Pause protection was removed.");
    Ok(())
}

/// Explicit recovery when the protected state cannot be read.
pub fn recover() -> Result<(), Failure> {
    require_root()?;
    admin::send(control::RECOVER_UNREADABLE_STATE)?;
    println!(
        "The unreadable state was moved to the backups folder and Hard Pause started with no blocks."
    );
    Ok(())
}
