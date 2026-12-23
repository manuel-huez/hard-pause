//! Installs a signed update. The app downloads `HardPause_<version>_macos.zip` to its
//! updates folder. The service copies it, checks it, exchanges the app and restarts.

use std::fs::OpenOptions;
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hard_pause_desktop::names::SERVICE_IDENTIFIER;
use hard_pause_desktop::release;
use hard_pause_desktop::update::{RequestUpdate, UpdateReply, UpdateRequest};
use hard_pause_desktop::xpc::Response;
use hard_pause_engine::Error;

use super::enrollment::Enrollment;
use super::install::{program, version_of, Staging};
use super::signature::Team;
use super::{command, keeper, log};
use crate::runtime::Runtime;
use crate::update_check::{self, MAXIMUM_INSTALLER_BYTES};

const TIMEOUT: Duration = Duration::from_secs(120);
/// Refuses a symbolic link anywhere in the path (`O_NOFOLLOW_ANY`).
const NO_LINKS: i32 = 0x2000_0000;

pub fn handle(
    runtime: &Arc<Runtime>,
    enrollment: &Enrollment,
    team: &Team,
    request: UpdateRequest,
) -> Response {
    let UpdateRequest::RequestUpdate(request) = request else {
        let status = Some(runtime.installation_status());
        return UpdateReply {
            status,
            ..UpdateReply::default()
        }
        .encode_for_wire()
        .into();
    };
    let result = runtime.begin_update().and_then(|()| {
        install(enrollment, team, &request).inspect_err(|error| {
            log(&format!("update refused: {error}"));
            runtime.end_update();
        })
    });
    match result {
        Err(error) => UpdateReply::failure(&error).encode_for_wire().into(),
        Ok(()) => {
            let uid = enrollment.uid;
            let reply = UpdateReply {
                ticket: Some(uuid::Uuid::new_v4().to_string().to_uppercase()),
                ..UpdateReply::default()
            };
            Response {
                reply: reply.encode_for_wire(),
                // launchd starts the new service at once.
                then: Some(Box::new(move || {
                    if let Err(error) = keeper::restart_app(uid) {
                        log(&format!("the new app did not start: {error}"));
                    }
                    std::process::exit(0);
                })),
            }
        }
    }
}

fn rejected(detail: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("The update was rejected: {detail}."))
}

fn install(enrollment: &Enrollment, team: &Team, request: &RequestUpdate) -> Result<(), Error> {
    let key = update_check::PUBLIC_KEY.ok_or_else(|| {
        Error::Invalid("Updates are turned off in this build: it has no update key.".to_owned())
    })?;
    let source = Path::new(&request.installer_path);
    let name = source.file_name().and_then(|name| name.to_str());
    let folder = enrollment
        .home()
        .map(|home| home.join("Library/Application Support/HardPause/updates"));
    let (Some(name), true) = (name, folder.as_deref() == source.parent()) else {
        return Err(unreadable());
    };
    let data = read(source).map_err(|error| {
        log(&format!("update not read: {error}"));
        unreadable()
    })?;
    update_check::verify_installer(key, &request.signature, name, &data, release::VERSION)?;

    let staging = Staging::new().map_err(rejected)?;
    let archive = staging.path().join("update.zip");
    std::fs::write(&archive, &data).map_err(rejected)?;
    drop(data);
    command::run_with(
        "/usr/bin/ditto",
        &[
            "-x",
            "-k",
            &archive.to_string_lossy(),
            &staging.path().to_string_lossy(),
        ],
        &[],
        TIMEOUT,
    )
    .map_err(rejected)?;
    staging.verify(team).map_err(rejected)?;
    if version_of(&staging.app()).and_then(|version| update_check::Version::parse(&version))
        != update_check::installer_version(name)
    {
        return Err(rejected("the app has another version than its file name"));
    }
    // The new version must be able to read the plans and the Screen Time state.
    let service = program(&staging.app(), SERVICE_IDENTIFIER);
    command::run_with(&service.to_string_lossy(), &["check-state"], &[], TIMEOUT)
        .map_err(rejected)?;
    staging.swap().map_err(rejected)
}

/// The same error for every file that cannot be used, so that the reply says nothing
/// about files the user could not read.
fn unreadable() -> Error {
    Error::Invalid(
        "The update cannot be read. Download it again from the Hard Pause app.".to_owned(),
    )
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(NO_LINKS | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| error.to_string())?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > MAXIMUM_INSTALLER_BYTES {
        return Err("not a regular file of a supported size".to_owned());
    }
    let mut data = Vec::new();
    file.take(MAXIMUM_INSTALLER_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|error| error.to_string())?;
    Ok(data)
}
