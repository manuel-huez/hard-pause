//! Files in `/Library/Application Support/HardPause`. ONLY root may read or change them.
//! Reads reject links and files with another owner or open permissions. Writes are atomic.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use hard_pause_engine::Error;

/// The user that must own protected files: root for the installed service.
fn owner() -> u32 {
    // SAFETY: plain call without arguments.
    unsafe { libc::geteuid() }
}

/// Creates `dir` for this user only. A folder that exists must already be one.
pub fn prepare_dir(dir: &Path) -> Result<(), Error> {
    match DirBuilder::new().mode(0o700).create(dir) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(failed(dir, error)),
        _ => {}
    }
    let metadata = fs::symlink_metadata(dir).map_err(|error| failed(dir, error))?;
    if metadata.is_dir() && metadata.uid() == owner() && metadata.mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(failed(dir, "the folder has unsafe permissions"))
    }
}

/// Reads at most `maximum_bytes + 1` bytes of a protected file. `None` when it does not
/// exist. `Err` means it could not be opened safely or read; it says nothing about the
/// content.
pub fn read_raw(path: &Path, maximum_bytes: usize) -> Result<Option<Vec<u8>>, String> {
    let describe = |error: String| format!("{}: {error}", path.display());
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(describe(error.to_string())),
    };
    let metadata = file
        .metadata()
        .map_err(|error| describe(error.to_string()))?;
    if !metadata.is_file() || metadata.uid() != owner() || metadata.mode() & 0o077 != 0 {
        return Err(describe("the file has unsafe permissions".to_owned()));
    }
    let mut data = Vec::new();
    file.take(maximum_bytes as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|error| describe(error.to_string()))?;
    Ok(Some(data))
}

/// Reads at most `maximum_bytes` from a protected file.
pub fn read_protected(path: &Path, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
    let data = read_raw(path, maximum_bytes).map_err(Error::UnreadableState)?;
    if data.as_ref().is_some_and(|data| data.len() > maximum_bytes) {
        return Err(Error::UnreadableState(format!(
            "{} is too large",
            path.display()
        )));
    }
    Ok(data)
}

/// Replaces a protected file.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), Error> {
    replace(path, data, 0o600).map_err(|error| failed(path, error))
}

/// Writes a temporary file beside `path`, flushes it, and moves it into place.
pub fn replace(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    let dir = path.parent().ok_or(ErrorKind::InvalidInput)?;
    let temporary = dir.join(format!(".hard-pause-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temporary)?;
        // The service's umask removes the rights of other users.
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Succeeds when the file does not exist.
pub fn delete_file(path: &Path) -> Result<(), Error> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(failed(path, error)),
        _ => Ok(()),
    }
}

/// Removes a folder after a safe uninstall. Succeeds when it does not exist.
pub fn remove_data_dir(dir: &Path) -> Result<(), Error> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(failed(dir, error)),
        _ => Ok(()),
    }
}

fn failed(path: &Path, error: impl std::fmt::Display) -> Error {
    Error::StateWriteFailed(format!("{}: {error}", path.display()))
}

/// The inode, and the change times in seconds and nanoseconds.
type FileState = (u64, i64, i64, i64, i64);

/// Sees changes of one file, also when another file replaces it.
pub struct FileWatch {
    path: PathBuf,
    seen: Option<Option<FileState>>,
}

impl FileWatch {
    pub fn new(path: PathBuf) -> Self {
        Self { path, seen: None }
    }

    /// True for the first call and after each change.
    pub fn changed(&mut self) -> bool {
        let now = fs::symlink_metadata(&self.path).ok().map(|metadata| {
            (
                metadata.ino(),
                metadata.mtime(),
                metadata.mtime_nsec(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            )
        });
        let changed = self.seen != Some(now);
        self.seen = Some(now);
        changed
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_protected_files_private_and_sees_changes() {
        let dir = std::env::temp_dir().join(format!("hard-pause-files-{}", uuid::Uuid::new_v4()));
        prepare_dir(&dir).unwrap();
        let path = dir.join("state");
        let mut watch = FileWatch::new(path.clone());
        assert_eq!(read_protected(&path, 8).unwrap(), None);
        assert!(watch.changed() && !watch.changed());
        write_atomic(&path, b"value").unwrap();
        assert!(watch.changed() && !watch.changed());
        assert_eq!(read_protected(&path, 8).unwrap().unwrap(), b"value");
        assert!(read_protected(&path, 4).is_err());

        let link = dir.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read_protected(&link, 8).is_err());
        replace(&path, b"open", 0o644).unwrap();
        assert!(read_protected(&path, 8).is_err());
        remove_data_dir(&dir).unwrap();
    }
}
