//! The files of the protected state. The system's `files` module checks the owner and the
//! permissions of each file and writes atomically.

use std::fs;
use std::path::PathBuf;

use hard_pause_engine::store::{ProtectedFile, ProtectedFiles, StateFile};
use hard_pause_engine::Error;

use crate::system::files::{delete_file, read_protected, write_atomic};

pub const PRIMARY_FILE: &str = "state-v2.json";
pub const PENDING_FILE: &str = "pending-state-v2.json";
pub const BACKUPS_DIR: &str = "backups";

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

    fn list_backups(&self) -> Result<Vec<String>, Error> {
        let entries = match fs::read_dir(self.backups_dir()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::StateWriteFailed(error.to_string())),
        };
        Ok(entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .collect())
    }

    fn delete_backup(&mut self, name: &str) -> Result<(), Error> {
        delete_file(&self.backup_path(name)?)
    }
}

/// One more sealed state file, with the same checks as the protected state.
pub struct SealedFile {
    path: PathBuf,
}

impl SealedFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl StateFile for SealedFile {
    fn read(&self, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
        read_protected(&self.path, maximum_bytes)
    }

    fn write_atomic(&mut self, data: &[u8]) -> Result<(), Error> {
        write_atomic(&self.path, data)
    }
}
