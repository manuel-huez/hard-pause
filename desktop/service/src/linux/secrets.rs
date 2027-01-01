//! The keys of the protected state: files that ONLY root may read, apart from the state.

use std::path::PathBuf;

use hard_pause_desktop::names::secrets_dir;
use hard_pause_engine::store::{SecretItem, SecretStore};
use hard_pause_engine::Error;

use super::files;
use crate::storage;

const MAXIMUM_BYTES: usize = 64 * 1024;

pub struct Secrets;

fn path(name: &str) -> PathBuf {
    secrets_dir().join(name)
}

impl Secrets {
    /// The outer error means that the file could not be read, so damage is not proven.
    pub fn read_classified(name: &str) -> Result<Result<Option<Vec<u8>>, Error>, String> {
        files::read_raw(&path(name), MAXIMUM_BYTES).map(Ok)
    }

    pub fn delete(name: &str) -> Result<(), Error> {
        storage::delete_file(&path(name))
    }

    pub fn delete_all() -> Result<(), Error> {
        storage::remove_data_dir(&secrets_dir())
    }
}

impl SecretStore for Secrets {
    fn read(&self, item: SecretItem) -> Result<Option<Vec<u8>>, Error> {
        files::read_protected(&path(item.name()), MAXIMUM_BYTES)
    }

    fn write(&mut self, item: SecretItem, value: &[u8]) -> Result<(), Error> {
        files::prepare_dir(&secrets_dir())?;
        files::write_atomic(&path(item.name()), value)
    }
}
