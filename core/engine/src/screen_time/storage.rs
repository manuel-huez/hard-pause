use super::{Passcode, ScreenTimeError, ScreenTimeState, MAXIMUM_STATE_BYTES, STATE_PURPOSE};
use crate::json;
use crate::model::Id;
use crate::store::{self, SecretStore, StateFile};
use crate::Error;

/// Where the code is kept, apart from the state file (the System Keychain).
pub trait PasscodeVault {
    fn save(&mut self, id: Id, passcode: &Passcode) -> Result<(), ScreenTimeError>;
    /// `None` when the vault does not hold this code.
    fn read(&self, id: Id) -> Result<Option<Passcode>, ScreenTimeError>;
    fn delete(&mut self, id: Id) -> Result<(), ScreenTimeError>;
    fn is_empty(&self) -> Result<bool, ScreenTimeError>;
    /// Replaces the code kept after the last full unlock. It is never removed.
    fn save_last_released(&mut self, passcode: &Passcode) -> Result<(), ScreenTimeError>;
    fn read_last_released(&self) -> Result<Option<Passcode>, ScreenTimeError>;
}

pub trait ScreenTimeStorage {
    /// The inactive default when nothing was ever saved; any doubt fails.
    fn load(&mut self) -> Result<ScreenTimeState, Error>;
    fn save(&mut self, state: &ScreenTimeState) -> Result<(), Error>;
}

/// The sealed state file. A marker in the secret store proves that the file existed, so a
/// missing file fails closed.
pub struct SealedScreenTimeStore<K, F> {
    secrets: K,
    pub(super) file: F,
}

impl<K: SecretStore, F: StateFile> SealedScreenTimeStore<K, F> {
    pub fn new(secrets: K, file: F) -> Self {
        Self { secrets, file }
    }

    /// Reads without changing anything, for checks before an install or removal.
    pub fn load_read_only(&self) -> Result<ScreenTimeState, Error> {
        let Some(raw) = self.file.read(2 * MAXIMUM_STATE_BYTES + 4 * 1024)? else {
            return if store::has_committed_marker(&self.secrets)? {
                Err(Error::UnreadableState(
                    "the Screen Time state is missing".to_owned(),
                ))
            } else {
                Ok(ScreenTimeState::default())
            };
        };
        let payload = store::open(&self.secrets, &raw, STATE_PURPOSE)?;
        let state: ScreenTimeState = serde_json::from_slice(&payload)
            .map_err(|error| Error::UnreadableState(error.to_string()))?;
        state
            .validate()
            .map_err(|error| Error::UnreadableState(error.to_string()))?;
        Ok(state)
    }
}

impl<K: SecretStore, F: StateFile> ScreenTimeStorage for SealedScreenTimeStore<K, F> {
    fn load(&mut self) -> Result<ScreenTimeState, Error> {
        self.load_read_only()
    }

    fn save(&mut self, state: &ScreenTimeState) -> Result<(), Error> {
        // Never replace a state that cannot be read.
        self.load_read_only()?;
        state
            .validate()
            .map_err(|error| Error::StateWriteFailed(error.to_string()))?;
        let data = json::encode_sorted(state)?;
        if data.len() > MAXIMUM_STATE_BYTES {
            return Err(Error::StateWriteFailed(
                "the Screen Time state is too large".to_owned(),
            ));
        }
        let sealed = store::seal(&mut self.secrets, &data, STATE_PURPOSE)?;
        self.file.write_atomic(&sealed)?;
        store::mark_committed(&mut self.secrets)
    }
}
