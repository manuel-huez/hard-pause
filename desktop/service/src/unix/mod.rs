//! What the Mac and the Linux service share: root-only files, the hosts file, the enrolled
//! user, system programs, the rules-changed signal, and the modes of the service program.

pub mod admin;
pub mod command;
pub mod enrollment;
pub mod files;
pub mod host;
pub mod hosts;
pub mod signal;
pub mod update_file;

use std::path::Path;

use hard_pause_engine::Error;

use crate::storage::BACKUPS_DIR;

pub fn prepare_storage(data_dir: &Path) -> Result<(), Error> {
    files::prepare_dir(data_dir)?;
    files::prepare_dir(&data_dir.join(BACKUPS_DIR))
}
