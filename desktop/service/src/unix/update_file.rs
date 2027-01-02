//! The downloaded update, which the user can change until the service has read it.

use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use hard_pause_desktop::release;
use hard_pause_desktop::update::RequestUpdate;
use hard_pause_engine::Error;

use super::enrollment::Enrollment;
use crate::system::{log, UPDATES_FOLDER};
use crate::update_check::{self, MAXIMUM_INSTALLER_BYTES};

/// The name and the content of a newer version with a valid signature. ONLY a file in the
/// updates folder of the app is read.
pub fn load(user: &Enrollment, request: &RequestUpdate) -> Result<(String, Vec<u8>), Error> {
    let key = update_check::PUBLIC_KEY.ok_or_else(|| {
        Error::Invalid("Updates are turned off in this build: it has no update key.".to_owned())
    })?;
    let source = Path::new(&request.installer_path);
    let name = source.file_name().and_then(|name| name.to_str());
    let folder = user.home().map(|home| home.join(UPDATES_FOLDER));
    let (Some(name), true) = (name, folder.as_deref() == source.parent()) else {
        return Err(unreadable());
    };
    let data = read(source).map_err(|error| {
        log(&format!("update not read: {error}"));
        unreadable()
    })?;
    update_check::verify_installer(key, &request.signature, name, &data, release::VERSION)?;
    Ok((name.to_owned(), data))
}

/// The same error for every file that cannot be used, so that the reply says nothing
/// about files the user could not read.
fn unreadable() -> Error {
    Error::Invalid(
        "The update cannot be read. Download it again from the Hard Pause app.".to_owned(),
    )
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let file = open_without_links(path)?;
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

/// Refuses a symbolic link anywhere in the path.
#[cfg(target_os = "macos")]
fn open_without_links(path: &Path) -> Result<File, String> {
    const O_NOFOLLOW_ANY: i32 = 0x2000_0000;
    OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| error.to_string())
}

/// Refuses a symbolic link anywhere in the path: the open file must be the one at `path`.
#[cfg(target_os = "linux")]
fn open_without_links(path: &Path) -> Result<File, String> {
    use std::os::fd::AsRawFd as _;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| error.to_string())?;
    let opened = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .map_err(|error| error.to_string())?;
    if opened == path {
        Ok(file)
    } else {
        Err("the path contains a link".to_owned())
    }
}
