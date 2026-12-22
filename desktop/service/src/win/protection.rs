//! What Hard Pause plans need on Windows: the browser policies.

use std::path::Path;

use hard_pause_engine::browser_protection::{SealedBrowserProtectionStore, STATE_FILE_NAME};
use hard_pause_engine::ipc::{ProtectedRequest, Reply, Request};
use hard_pause_engine::signed_time::SignedSample;
use hard_pause_engine::{Error, Snapshot};
use hard_pause_policies::BrowserProtection;

use super::clock::SystemClock;
use super::secrets::RegistrySecrets;
use crate::storage::SealedFile;

pub struct Protection(
    BrowserProtection<SealedBrowserProtectionStore<RegistrySecrets, SealedFile>, SystemClock>,
);

impl Protection {
    pub fn new(data_dir: &Path) -> Self {
        Self(BrowserProtection::new(
            SealedBrowserProtectionStore::new(
                RegistrySecrets,
                SealedFile::new(data_dir.join(STATE_FILE_NAME)),
            ),
            SystemClock,
        ))
    }

    /// Runs a browser protection operation.
    pub fn handle(&mut self, request: &Request, snapshot: &Snapshot) -> Vec<u8> {
        match request {
            Request::BrowserProtection(request) => {
                self.0.handle(request, snapshot).encode_for_wire()
            }
            _ => Reply::failure(&Error::InvalidRequest(
                "This operation is not available on Windows.".to_owned(),
            ))
            .encode_for_wire(),
        }
    }

    /// Why a plan change cannot run now.
    pub fn refuses(&self, request: &ProtectedRequest) -> Option<Reply> {
        (matches!(request, ProtectedRequest::Activate(_)) && self.0.blocks_activation())
            .then(|| Reply::failure(&Error::ProtectionNotActive))
    }

    /// No plan may start, also not from another device, while protection is released.
    pub fn allows_sync(&self) -> bool {
        !self.0.blocks_activation()
    }

    pub fn is_active_for_lockdown(&self) -> bool {
        self.0.is_active_for_lockdown()
    }

    pub fn rules_changed(&mut self, snapshot: &Snapshot) {
        self.0.rules_changed(snapshot);
    }

    pub fn tick(&mut self, snapshot: &Snapshot) {
        self.0.tick(snapshot);
    }

    pub fn is_waiting(&self) -> bool {
        self.0.engine().is_waiting()
    }

    pub fn credit(&mut self, sample: &SignedSample) {
        self.0.engine_mut().credit(sample);
    }

    pub fn require_safe_update(&self) -> Result<(), Error> {
        self.0.require_safe_maintenance()
    }

    pub fn require_safe_removal(&self) -> Result<(), Error> {
        self.0.require_safe_maintenance()
    }
}
