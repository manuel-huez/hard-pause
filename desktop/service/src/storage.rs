//! The files of the protected state. The system's `files` module checks the owner and the
//! permissions of each file and writes atomically.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use hard_pause_engine::store::{ProtectedFile, ProtectedFiles};
use hard_pause_engine::Error;

use crate::system::files::{read_protected, write_atomic};
use crate::system::log;

pub const PRIMARY_FILE: &str = "state-v2.json";
pub const PENDING_FILE: &str = "pending-state-v2.json";
pub const BACKUPS_DIR: &str = "backups";

/// Succeeds when the file does not exist.
pub fn delete_file(path: &Path) -> Result<(), Error> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(failed(path, &error)),
        _ => Ok(()),
    }
}

/// Removes a folder after a safe uninstall. Succeeds when it does not exist.
pub fn remove_data_dir(dir: &Path) -> Result<(), Error> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(failed(dir, &error)),
        _ => Ok(()),
    }
}

fn failed(path: &Path, error: &std::io::Error) -> Error {
    Error::StateWriteFailed(format!("{}: {error}", path.display()))
}

/// The protected state files.
pub struct DataFiles {
    dir: PathBuf,
}

impl DataFiles {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn path(&self, file: ProtectedFile) -> PathBuf {
        self.dir.join(match file {
            ProtectedFile::Primary => PRIMARY_FILE,
            ProtectedFile::Pending => PENDING_FILE,
        })
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.dir.join(BACKUPS_DIR)
    }

    fn backup_path(&self, name: &str) -> Result<PathBuf, Error> {
        if name.is_empty() || name.contains(['\\', '/', ':']) || name.starts_with('.') {
            return Err(Error::StateWriteFailed(
                "the backup name is invalid".to_owned(),
            ));
        }
        Ok(self.backups_dir().join(name))
    }
}

impl ProtectedFiles for DataFiles {
    fn read(&self, file: ProtectedFile, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
        read_protected(&self.path(file), maximum_bytes)
    }

    fn write_atomic(&mut self, file: ProtectedFile, data: &[u8]) -> Result<(), Error> {
        write_atomic(&self.path(file), data)
    }

    fn delete(&mut self, file: ProtectedFile) -> Result<(), Error> {
        delete_file(&self.path(file))
    }

    fn write_backup(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        write_atomic(&self.backup_path(name)?, data)
    }

    /// The backups to prune. Pruning is cleanup after the state is saved, so an entry that
    /// cannot be read is logged and skipped instead of failing the save.
    fn list_backups(&self) -> Result<Vec<String>, Error> {
        let entries = match fs::read_dir(self.backups_dir()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(failed(&self.backups_dir(), &error)),
        };
        // The list is only for cleanup, so an unreadable entry is skipped.
        Ok(entries
            .filter_map(|entry| {
                entry
                    .map_err(|error| log(&format!("a backup entry was skipped: {error}")))
                    .ok()
            })
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .collect())
    }

    fn delete_backup(&mut self, name: &str) -> Result<(), Error> {
        delete_file(&self.backup_path(name)?)
    }
}
