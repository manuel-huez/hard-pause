//! The update endpoint: installation status, and installing a signed package. The app
//! downloads `HardPause_<version>_amd64.deb` to its updates folder. The service reads no
//! other path. Hosts entries and IP rules stay in force while the package is replaced.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use hard_pause_desktop::names::data_dir;
use hard_pause_desktop::update::{RequestUpdate, UpdateReply, UpdateRequest};
use hard_pause_engine::Error;

use super::enrollment::Enrollment;
use super::{files, log};
use crate::runtime::Runtime;
use crate::storage;
use crate::unix::update_file;

pub fn handle(runtime: &Arc<Runtime>, user: &Enrollment, request: &[u8]) -> Vec<u8> {
    let reply = match UpdateRequest::decode(request) {
        Err(error) => UpdateReply::failure(&error),
        Ok(UpdateRequest::InstallationStatus) => UpdateReply {
            status: Some(runtime.installation_status()),
            ..UpdateReply::default()
        },
        Ok(UpdateRequest::RequestUpdate(request)) => match install(runtime, user, &request) {
            Ok(()) => UpdateReply {
                ticket: Some(uuid::Uuid::new_v4().to_string().to_uppercase()),
                ..UpdateReply::default()
            },
            Err(error) => UpdateReply::failure(&error),
        },
    };
    reply.encode_for_wire()
}

fn install(
    runtime: &Arc<Runtime>,
    user: &Enrollment,
    request: &RequestUpdate,
) -> Result<(), Error> {
    runtime.begin_update()?;
    stage(user, request)
        .and_then(|package| launch(runtime.clone(), package))
        .inspect_err(|error| {
            log(&format!("update refused: {error}"));
            runtime.end_update();
        })
}

/// The copy of the package that only root can change.
pub fn staged() -> PathBuf {
    data_dir().join("update.deb")
}

/// Checks the package and keeps a copy that only root can change.
fn stage(user: &Enrollment, request: &RequestUpdate) -> Result<PathBuf, Error> {
    let (_, data) = update_file::load(user, request)?;
    let staged = staged();
    files::write_atomic(&staged, &data)?;
    Ok(staged)
}

/// Installs the package in a unit of its own, because the package restarts this service. If
/// the service still runs when that unit ends, the install failed: the gate opens again.
fn launch(runtime: Arc<Runtime>, package: PathBuf) -> Result<(), Error> {
    let mut installer = Command::new("/usr/bin/systemd-run")
        .args(["--unit=hard-pause-update", "--collect", "--wait", "--quiet"])
        .arg("--setenv=DEBIAN_FRONTEND=noninteractive")
        .args(["/usr/bin/apt-get", "install", "--yes"])
        .arg("--option=DPkg::Lock::Timeout=60")
        .arg(&package)
        .stdin(Stdio::null())
        .spawn()
        .map_err(|error| Error::Invalid(format!("The update could not start: {error}")))?;
    log("update started");
    std::thread::spawn(move || {
        let result = installer.wait();
        log(&format!(
            "the update ended while the service still runs: {result:?}"
        ));
        if let Err(error) = storage::delete_file(&package) {
            log(&error.to_string());
        }
        runtime.end_update();
    });
    Ok(())
}
