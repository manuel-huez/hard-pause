//! Decides whether explicit recovery may reset the protected state. Recovery is only
//! for damage: bytes that were read in full but fail to decrypt, match their digests
//! or anchor, or decode. A locked file or a registry read error is not damage.
//!
//! The service reads every input once, then loads that copy in memory. If the copy
//! loads, the state is readable and the earlier failure was not damage.

use std::collections::HashMap;

use hard_pause_engine::engine::StateStorage;
use hard_pause_engine::store::{
    ProtectedFile, ProtectedFiles, SecretItem, SecretStore, StateStore,
};
use hard_pause_engine::Error;

/// Every input of the protected state, read once.
#[derive(Default)]
pub struct Captured {
    /// The raw bytes of the files that exist.
    pub files: HashMap<ProtectedFile, Vec<u8>>,
    /// The secrets that exist: the unsealed value, or why it cannot be unsealed.
    pub secrets: HashMap<SecretItem, Result<Vec<u8>, Error>>,
}

impl Captured {
    /// True when the captured state cannot be loaded.
    pub fn fails_to_load(self) -> bool {
        StateStore::new(MemorySecrets(self.secrets), MemoryFiles(self.files))
            .load()
            .is_err()
    }
}

struct MemorySecrets(HashMap<SecretItem, Result<Vec<u8>, Error>>);

impl SecretStore for MemorySecrets {
    fn read(&self, item: SecretItem) -> Result<Option<Vec<u8>>, Error> {
        self.0.get(&item).cloned().transpose()
    }

    fn write(&mut self, item: SecretItem, value: &[u8]) -> Result<(), Error> {
        self.0.insert(item, Ok(value.to_vec()));
        Ok(())
    }
}

/// Backups are never read by a load, so they are not kept.
struct MemoryFiles(HashMap<ProtectedFile, Vec<u8>>);

impl ProtectedFiles for MemoryFiles {
    fn read(&self, file: ProtectedFile, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
        match self.0.get(&file) {
            Some(data) if data.len() > maximum_bytes => {
                Err(Error::UnreadableState("the file is too large".to_owned()))
            }
            data => Ok(data.cloned()),
        }
    }

    fn write_atomic(&mut self, file: ProtectedFile, data: &[u8]) -> Result<(), Error> {
        self.0.insert(file, data.to_vec());
        Ok(())
    }

    fn delete(&mut self, file: ProtectedFile) -> Result<(), Error> {
        self.0.remove(&file);
        Ok(())
    }

    fn write_backup(&mut self, _name: &str, _data: &[u8]) -> Result<(), Error> {
        Ok(())
    }

    fn list_backups(&self) -> Result<Vec<String>, Error> {
        Ok(Vec::new())
    }

    fn delete_backup(&mut self, _name: &str) -> Result<(), Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hard_pause_engine::State;

    /// A saved, committed state, as the real store leaves it.
    fn saved() -> Captured {
        let mut store = StateStore::new(MemorySecrets(HashMap::new()), MemoryFiles(HashMap::new()));
        store.save(&State::default()).unwrap();
        let secrets = std::mem::take(&mut store.secrets_mut().0);
        let files = std::mem::take(&mut store.files_mut().0);
        Captured { files, secrets }
    }

    #[test]
    fn a_readable_copy_is_not_damage() {
        assert!(!saved().fails_to_load());
        assert!(!Captured::default().fails_to_load());
    }

    #[test]
    fn damage_is_detected() {
        let mut changed = saved();
        let primary = changed.files.get_mut(&ProtectedFile::Primary).unwrap();
        let last = primary.len() - 3;
        primary[last] ^= 1;
        assert!(changed.fails_to_load());

        let mut missing = saved();
        missing.files.remove(&ProtectedFile::Primary);
        assert!(missing.fails_to_load());

        let mut sealed = saved();
        sealed.secrets.insert(
            SecretItem::MasterKey,
            Err(Error::UnreadableState(
                "a secret cannot be unsealed".to_owned(),
            )),
        );
        assert!(sealed.fails_to_load());
    }
}
