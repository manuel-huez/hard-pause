//! Encrypted protected state with a transition journal and a rollback anchor.
//!
//! Files: the primary state (purpose `primary`), the journal
//! `{schemaVersion:1, baseStateDigest, candidate}` (purpose `pending`), and
//! backups `state-v2-<unixMillis>-<UUID>.json` (8 newest kept, manual recovery only).
//! Secrets live apart from the files: the 32-byte master key, the committed marker
//! and the anchor `{currentDigest?, pendingDigest?}`. A digest is the SHA-256 of the
//! sorted-keys plaintext. Any inconsistency fails closed as `UnreadableState`.

use std::time::{SystemTime, UNIX_EPOCH};

use hard_pause_core::encrypted_state::{self, Envelope};
use serde::{Deserialize, Serialize};

use crate::engine::StateStorage;
use crate::ipc::MAXIMUM_PAYLOAD_BYTES;
use crate::json;
use crate::model::{Id, State};
use crate::Error;

pub const MAXIMUM_PENDING_BYTES: usize = MAXIMUM_PAYLOAD_BYTES + 4 * 1024;
/// The largest state, journal or backup file the store reads.
pub const MAXIMUM_FILE_BYTES: usize = 2 * MAXIMUM_PENDING_BYTES + 4 * 1024;
pub const DEFAULT_MAXIMUM_BACKUPS: usize = 8;
pub const BACKUP_PREFIX: &str = "state-v2-";
pub const BACKUP_SUFFIX: &str = ".json";

const PRIMARY_PURPOSE: &str = "primary";
const PENDING_PURPOSE: &str = "pending";
const COMMITTED_MARKER: [u8; 1] = [1];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SecretItem {
    /// 32 random bytes.
    MasterKey,
    /// The single byte `0x01`: state has existed.
    CommittedMarker,
    /// JSON `{currentDigest?, pendingDigest?}`.
    Anchor,
}

impl SecretItem {
    pub fn name(self) -> &'static str {
        match self {
            Self::MasterKey => "authentication-key-v1",
            Self::CommittedMarker => "committed-state-v1",
            Self::Anchor => "state-anchor-v1",
        }
    }
}

/// A SYSTEM-only secret store kept apart from the state files (DPAPI + registry on Windows).
pub trait SecretStore {
    fn read(&self, item: SecretItem) -> Result<Option<Vec<u8>>, Error>;
    fn write(&mut self, item: SecretItem, value: &[u8]) -> Result<(), Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProtectedFile {
    /// `state-v2.json`
    Primary,
    /// `pending-state-v2.json`
    Pending,
}

/// SYSTEM-only files. Implementations reject links and non-regular files, refuse
/// files over `maximum_bytes`, and write atomically and durably.
pub trait ProtectedFiles {
    /// `None` when the file does not exist.
    fn read(&self, file: ProtectedFile, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error>;
    fn write_atomic(&mut self, file: ProtectedFile, data: &[u8]) -> Result<(), Error>;
    /// Succeeds when the file does not exist.
    fn delete(&mut self, file: ProtectedFile) -> Result<(), Error>;
    fn write_backup(&mut self, name: &str, data: &[u8]) -> Result<(), Error>;
    /// Names of the files in the backup folder, hidden files excluded.
    fn list_backups(&self) -> Result<Vec<String>, Error>;
    fn delete_backup(&mut self, name: &str) -> Result<(), Error>;
}

/// One protected state file. Same rules as [`ProtectedFiles`].
pub trait StateFile {
    /// `None` when the file does not exist.
    fn read(&self, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error>;
    fn write_atomic(&mut self, data: &[u8]) -> Result<(), Error>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_digest: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Journal {
    schema_version: i64,
    base_state_digest: String,
    candidate: State,
}

struct Stored {
    state: State,
    digest: String,
}

impl Stored {
    fn new(state: State) -> Result<Self, Error> {
        let digest = json::digest(&state)?;
        Ok(Self { state, digest })
    }
}

pub struct StateStore<K, F> {
    secrets: K,
    files: F,
    maximum_backups: usize,
}

impl<K: SecretStore, F: ProtectedFiles> StateStore<K, F> {
    pub fn new(secrets: K, files: F) -> Self {
        Self::with_maximum_backups(secrets, files, DEFAULT_MAXIMUM_BACKUPS)
    }

    pub fn with_maximum_backups(secrets: K, files: F, maximum_backups: usize) -> Self {
        Self {
            secrets,
            files,
            maximum_backups,
        }
    }

    pub fn secrets(&self) -> &K {
        &self.secrets
    }

    pub fn secrets_mut(&mut self) -> &mut K {
        &mut self.secrets
    }

    pub fn files(&self) -> &F {
        &self.files
    }

    pub fn files_mut(&mut self) -> &mut F {
        &mut self.files
    }

    /// Reads without recovering or changing anything, for offline checks.
    /// Fails if an interrupted transition still needs the service.
    pub fn load_read_only(&self) -> Result<State, Error> {
        unreadable_on_error(self.load_read_only_inner())
    }

    pub fn read_anchor(&self) -> Result<Option<Anchor>, Error> {
        let Some(data) = self.secrets.read(SecretItem::Anchor)? else {
            return Ok(None);
        };
        match serde_json::from_slice::<Anchor>(&data) {
            Ok(anchor) if anchor.current_digest.is_some() || anchor.pending_digest.is_some() => {
                Ok(Some(anchor))
            }
            _ => Err(Error::UnreadableState(
                "the protected state anchor is invalid".to_owned(),
            )),
        }
    }

    fn load_read_only_inner(&self) -> Result<State, Error> {
        if self
            .files
            .read(ProtectedFile::Pending, MAXIMUM_FILE_BYTES)?
            .is_some()
        {
            return Err(Error::UnreadableState(
                "a pending protected transition must be recovered by the service".to_owned(),
            ));
        }
        if self
            .read_anchor()?
            .and_then(|anchor| anchor.pending_digest)
            .is_some()
        {
            return Err(Error::UnreadableState(
                "the pending protected state is missing".to_owned(),
            ));
        }
        match self.read_primary_read_only()? {
            Some((stored, _)) => Ok(stored.state),
            None => self.empty_state_if_never_committed(),
        }
    }

    fn load_inner(&mut self) -> Result<State, Error> {
        if let Some(journal) = self.read_journal()? {
            let pending_digest = json::digest(&journal.candidate)?;
            let anchor = self.read_anchor()?.unwrap_or_default();
            let primary = match self.read_primary()? {
                Some((stored, _)) => stored,
                None => Stored::new(self.empty_state_if_no_commit_finished()?)?,
            };
            if primary.digest == pending_digest {
                if anchor.pending_digest.as_ref() != Some(&pending_digest)
                    && anchor.current_digest.as_ref() != Some(&pending_digest)
                {
                    return Err(Error::UnreadableState(
                        "the pending transition is not anchored".to_owned(),
                    ));
                }
                self.save_anchor(&Anchor {
                    current_digest: Some(pending_digest),
                    pending_digest: None,
                })?;
                self.clear_journal()?;
                return Ok(primary.state);
            }
            if anchor.pending_digest.as_ref() != Some(&pending_digest) {
                if anchor.pending_digest.is_some() {
                    return Err(Error::UnreadableState(
                        "the pending transition does not match the secret anchor".to_owned(),
                    ));
                }
                // The journal was written, but its anchor update was interrupted.
                self.clear_journal()?;
                return Ok(primary.state);
            }
            if primary.digest != journal.base_state_digest {
                return Err(Error::UnreadableState(
                    "the pending transition does not match the primary protected state".to_owned(),
                ));
            }
            self.save_inner(&journal.candidate)?;
            return Ok(journal.candidate);
        }
        if self
            .read_anchor()?
            .and_then(|anchor| anchor.pending_digest)
            .is_some()
        {
            return Err(Error::UnreadableState(
                "the pending protected state is missing".to_owned(),
            ));
        }
        match self.read_primary()? {
            Some((stored, _)) => Ok(stored.state),
            None => self.empty_state_if_never_committed(),
        }
    }

    fn save_inner(&mut self, state: &State) -> Result<(), Error> {
        state.validate_for_persistence()?;
        let data = json::encode_sorted(state)?;
        if data.len() > MAXIMUM_PAYLOAD_BYTES {
            return Err(Error::AggregateLimitReached);
        }
        let digest = json::sha256_hex(&data);
        let anchor = self.read_anchor()?.unwrap_or_default();
        if anchor.pending_digest.as_ref() != Some(&digest) {
            self.save_pending_inner(state)?;
        } else {
            let journaled = match self.read_journal()? {
                Some(journal) => json::digest(&journal.candidate)? == digest,
                None => false,
            };
            if !journaled {
                return Err(Error::UnreadableState(
                    "the anchored pending protected state is missing or invalid".to_owned(),
                ));
            }
        }
        match self.read_primary()? {
            Some((_, previous)) => {
                let name = format!(
                    "{BACKUP_PREFIX}{}-{}{BACKUP_SUFFIX}",
                    unix_millis(),
                    Id::new_random()
                );
                self.files.write_backup(&name, &previous)?;
            }
            None => {
                self.empty_state_if_no_commit_finished()?;
            }
        }
        let sealed = seal(&mut self.secrets, &data, PRIMARY_PURPOSE)?;
        self.files.write_atomic(ProtectedFile::Primary, &sealed)?;
        self.save_anchor(&Anchor {
            current_digest: Some(digest),
            pending_digest: None,
        })?;
        mark_committed(&mut self.secrets)?;
        self.clear_journal()?;
        self.prune_backups()
    }

    fn save_pending_inner(&mut self, state: &State) -> Result<(), Error> {
        state.validate_for_persistence()?;
        let primary = self.read_primary()?;
        let primary_exists = primary.is_some();
        let base_digest = match primary {
            Some((stored, _)) => stored.digest,
            // An earlier first commit may not have finished; this one replaces it.
            None => json::digest(&self.empty_state_if_no_commit_finished()?)?,
        };
        if let Some(anchor) = self.read_anchor()?.filter(|_| primary_exists) {
            if anchor.current_digest.as_ref() != Some(&base_digest) {
                return Err(Error::UnreadableState(
                    "the primary protected state does not match the secret anchor".to_owned(),
                ));
            }
        }
        let data = json::encode_sorted(&Journal {
            schema_version: 1,
            base_state_digest: base_digest.clone(),
            candidate: state.clone(),
        })?;
        if data.len() > MAXIMUM_PENDING_BYTES {
            return Err(Error::AggregateLimitReached);
        }
        let sealed = seal(&mut self.secrets, &data, PENDING_PURPOSE)?;
        self.files.write_atomic(ProtectedFile::Pending, &sealed)?;
        self.save_anchor(&Anchor {
            current_digest: primary_exists.then_some(base_digest),
            pending_digest: Some(json::digest(state)?),
        })
    }

    /// Reads, authenticates and anchors the primary state. Returns it with its raw bytes.
    fn read_primary(&mut self) -> Result<Option<(Stored, Vec<u8>)>, Error> {
        let Some((stored, raw)) = self.read_primary_read_only()? else {
            return Ok(None);
        };
        if self.read_anchor()?.is_none() {
            self.save_anchor(&Anchor {
                current_digest: Some(stored.digest.clone()),
                pending_digest: None,
            })?;
        }
        mark_committed(&mut self.secrets)?;
        Ok(Some((stored, raw)))
    }

    fn read_primary_read_only(&self) -> Result<Option<(Stored, Vec<u8>)>, Error> {
        let Some(raw) = self
            .files
            .read(ProtectedFile::Primary, MAXIMUM_FILE_BYTES)?
        else {
            return Ok(None);
        };
        let payload = open(&self.secrets, &raw, PRIMARY_PURPOSE)?;
        if payload.len() > MAXIMUM_PAYLOAD_BYTES {
            return Err(Error::UnreadableState(
                "protected state is too large".to_owned(),
            ));
        }
        // Hash the authenticated bytes, not a re-encoding.
        let digest = json::sha256_hex(&payload);
        let state: State = serde_json::from_slice(&payload)
            .map_err(|error| Error::UnreadableState(error.to_string()))?;
        state.validate_for_persistence()?;
        match self.read_anchor()? {
            Some(anchor) => {
                if anchor.current_digest.as_ref() != Some(&digest)
                    && anchor.pending_digest.as_ref() != Some(&digest)
                {
                    return Err(Error::UnreadableState(
                        "the primary protected state does not match the secret anchor".to_owned(),
                    ));
                }
            }
            None if state.has_active_blocks() => {
                return Err(Error::UnreadableState(
                    "active state has no secret anchor".to_owned(),
                ));
            }
            None => {}
        }
        Ok(Some((Stored { state, digest }, raw)))
    }

    fn read_journal(&self) -> Result<Option<Journal>, Error> {
        let Some(raw) = self
            .files
            .read(ProtectedFile::Pending, MAXIMUM_FILE_BYTES)?
        else {
            return Ok(None);
        };
        let payload = open(&self.secrets, &raw, PENDING_PURPOSE)?;
        if payload.len() > MAXIMUM_PENDING_BYTES {
            return Err(Error::UnreadableState(
                "pending protected state is too large".to_owned(),
            ));
        }
        let journal: Journal = serde_json::from_slice(&payload)
            .map_err(|error| Error::UnreadableState(error.to_string()))?;
        if journal.schema_version != 1 || !json::is_digest(&journal.base_state_digest) {
            return Err(Error::UnreadableState(
                "the pending transition metadata is invalid".to_owned(),
            ));
        }
        journal.candidate.validate_for_persistence()?;
        Ok(Some(journal))
    }

    fn empty_state_if_never_committed(&self) -> Result<State, Error> {
        self.empty_state_without_commit(self.read_anchor()?.is_some())
    }

    fn empty_state_if_no_commit_finished(&self) -> Result<State, Error> {
        match self.read_anchor()? {
            Some(anchor) if anchor.current_digest.is_none() && anchor.pending_digest.is_some() => {
                Ok(State::default())
            }
            anchor => self.empty_state_without_commit(anchor.is_some()),
        }
    }

    fn empty_state_without_commit(&self, has_anchor: bool) -> Result<State, Error> {
        if has_anchor || has_committed_marker(&self.secrets)? {
            return Err(Error::UnreadableState(
                "the protected state is missing".to_owned(),
            ));
        }
        Ok(State::default())
    }

    fn save_anchor(&mut self, anchor: &Anchor) -> Result<(), Error> {
        if anchor.current_digest.is_none() && anchor.pending_digest.is_none() {
            return Err(Error::StateWriteFailed(
                "the protected state anchor is empty".to_owned(),
            ));
        }
        let data = serde_json::to_vec(anchor)
            .map_err(|error| Error::StateWriteFailed(error.to_string()))?;
        self.secrets.write(SecretItem::Anchor, &data)
    }

    fn clear_journal(&mut self) -> Result<(), Error> {
        self.files.delete(ProtectedFile::Pending)
    }

    fn prune_backups(&mut self) -> Result<(), Error> {
        let mut backups: Vec<String> = self
            .files
            .list_backups()?
            .into_iter()
            .filter(|name| name.starts_with(BACKUP_PREFIX) && name.ends_with(BACKUP_SUFFIX))
            .collect();
        backups.sort_unstable_by(|left, right| right.cmp(left));
        for name in backups.iter().skip(self.maximum_backups) {
            self.files.delete_backup(name)?;
        }
        Ok(())
    }
}

fn existing_key(secrets: &impl SecretStore) -> Result<Option<Vec<u8>>, Error> {
    match secrets.read(SecretItem::MasterKey)? {
        Some(key) if key.len() != 32 => Err(Error::UnreadableState(
            "the protected state key is invalid".to_owned(),
        )),
        key => Ok(key),
    }
}

/// Encrypts `payload` for `purpose` with the master key. The first call creates the key.
pub(crate) fn seal(
    secrets: &mut impl SecretStore,
    payload: &[u8],
    purpose: &str,
) -> Result<Vec<u8>, Error> {
    let key = match existing_key(secrets)? {
        Some(key) => key,
        None => {
            let mut key = vec![0; 32];
            getrandom::fill(&mut key).map_err(|_| {
                Error::StateWriteFailed("the protected state key could not be created".to_owned())
            })?;
            secrets.write(SecretItem::MasterKey, &key)?;
            key
        }
    };
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce)
        .map_err(|_| Error::StateWriteFailed("no random nonce is available".to_owned()))?;
    let envelope = encrypted_state::seal(payload, &key, purpose, &nonce)
        .map_err(|error| Error::StateWriteFailed(error.code().to_owned()))?;
    serde_json::to_vec(&envelope).map_err(|error| Error::StateWriteFailed(error.to_string()))
}

/// Decrypts what [`seal`] wrote for the same purpose.
pub(crate) fn open(
    secrets: &impl SecretStore,
    data: &[u8],
    purpose: &str,
) -> Result<Vec<u8>, Error> {
    let Some(key) = existing_key(secrets)? else {
        return Err(Error::UnreadableState(
            "the protected state key is missing".to_owned(),
        ));
    };
    let envelope: Envelope =
        serde_json::from_slice(data).map_err(|error| Error::UnreadableState(error.to_string()))?;
    encrypted_state::open(&envelope, &key, purpose)
        .map_err(|error| Error::UnreadableState(error.code().to_owned()))
}

pub(crate) fn has_committed_marker(secrets: &impl SecretStore) -> Result<bool, Error> {
    match secrets.read(SecretItem::CommittedMarker)? {
        None => Ok(false),
        Some(marker) if marker == COMMITTED_MARKER => Ok(true),
        Some(_) => Err(Error::UnreadableState(
            "the protected state marker is invalid".to_owned(),
        )),
    }
}

pub(crate) fn mark_committed(secrets: &mut impl SecretStore) -> Result<(), Error> {
    if has_committed_marker(secrets)? {
        return Ok(());
    }
    secrets.write(SecretItem::CommittedMarker, &COMMITTED_MARKER)
}

impl<K: SecretStore, F: ProtectedFiles> StateStorage for StateStore<K, F> {
    fn load(&mut self) -> Result<State, Error> {
        let result = self.load_inner();
        unreadable_on_error(result)
    }

    fn save(&mut self, state: &State) -> Result<(), Error> {
        write_failed_on_error(self.save_inner(state))
    }

    fn save_pending(&mut self, state: &State) -> Result<(), Error> {
        write_failed_on_error(self.save_pending_inner(state))
    }

    fn clear_pending(&mut self) -> Result<(), Error> {
        self.clear_journal()
    }
}

/// Uninstall is safe only when no block is active.
pub fn require_safe_uninstall(state: &State) -> Result<(), Error> {
    let mut active: Vec<&str> = state
        .blocks
        .iter()
        .filter(|block| block.activation.is_some())
        .map(|block| block.draft.name.as_str())
        .collect();
    if !active.is_empty() {
        active.sort_unstable();
        return Err(Error::Invalid(format!(
            "protection is active for: {}",
            active.join(", ")
        )));
    }
    Ok(())
}

/// Load failures are all `UnreadableState`, except a save that failed during recovery.
fn unreadable_on_error<T>(result: Result<T, Error>) -> Result<T, Error> {
    result.map_err(|error| match error {
        Error::UnreadableState(_) | Error::StateWriteFailed(_) => error,
        other => Error::UnreadableState(other.to_string()),
    })
}

fn write_failed_on_error<T>(result: Result<T, Error>) -> Result<T, Error> {
    result.map_err(|error| match error {
        Error::UnreadableState(_)
        | Error::StateWriteFailed(_)
        | Error::Invalid(_)
        | Error::AggregateLimitReached => error,
        other => Error::StateWriteFailed(other.to_string()),
    })
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis())
}

/// In-memory secret and file stores for tests and offline tools.
pub mod memory {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, HashMap};
    use std::rc::Rc;

    use super::{ProtectedFile, ProtectedFiles, SecretItem, SecretStore};
    use crate::Error;

    /// Clones share the same contents, so a test can keep a handle.
    #[derive(Clone, Debug, Default)]
    pub struct MemorySecrets {
        pub items: Rc<RefCell<HashMap<SecretItem, Vec<u8>>>>,
    }

    impl SecretStore for MemorySecrets {
        fn read(&self, item: SecretItem) -> Result<Option<Vec<u8>>, Error> {
            Ok(self.items.borrow().get(&item).cloned())
        }

        fn write(&mut self, item: SecretItem, value: &[u8]) -> Result<(), Error> {
            self.items.borrow_mut().insert(item, value.to_vec());
            Ok(())
        }
    }

    #[derive(Debug, Default)]
    pub struct MemoryFilesContents {
        pub files: HashMap<ProtectedFile, Vec<u8>>,
        pub backups: BTreeMap<String, Vec<u8>>,
        /// Fail this many next writes of any file.
        pub write_failures: usize,
    }

    /// Clones share the same contents, so a test can keep a handle.
    #[derive(Clone, Debug, Default)]
    pub struct MemoryFiles {
        pub contents: Rc<RefCell<MemoryFilesContents>>,
    }

    impl MemoryFiles {
        fn fail_write(&self) -> Result<(), Error> {
            let mut contents = self.contents.borrow_mut();
            if contents.write_failures > 0 {
                contents.write_failures -= 1;
                return Err(Error::StateWriteFailed("injected write failure".to_owned()));
            }
            Ok(())
        }
    }

    impl ProtectedFiles for MemoryFiles {
        fn read(
            &self,
            file: ProtectedFile,
            maximum_bytes: usize,
        ) -> Result<Option<Vec<u8>>, Error> {
            match self.contents.borrow().files.get(&file) {
                Some(data) if data.len() > maximum_bytes => {
                    Err(Error::UnreadableState("the file is too large".to_owned()))
                }
                data => Ok(data.cloned()),
            }
        }

        fn write_atomic(&mut self, file: ProtectedFile, data: &[u8]) -> Result<(), Error> {
            self.fail_write()?;
            self.contents.borrow_mut().files.insert(file, data.to_vec());
            Ok(())
        }

        fn delete(&mut self, file: ProtectedFile) -> Result<(), Error> {
            self.contents.borrow_mut().files.remove(&file);
            Ok(())
        }

        fn write_backup(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
            self.fail_write()?;
            self.contents
                .borrow_mut()
                .backups
                .insert(name.to_owned(), data.to_vec());
            Ok(())
        }

        fn list_backups(&self) -> Result<Vec<String>, Error> {
            Ok(self.contents.borrow().backups.keys().cloned().collect())
        }

        fn delete_backup(&mut self, name: &str) -> Result<(), Error> {
            self.contents.borrow_mut().backups.remove(name);
            Ok(())
        }
    }
}
