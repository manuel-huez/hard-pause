//! Hard Pause plans need no system protection of their own on Windows and Linux, unlike
//! Screen Time on Mac. This answers the shared runtime.

use std::path::Path;

use hard_pause_engine::ipc::{ProtectedRequest, Reply, Request};
use hard_pause_engine::signed_time::SignedSample;
use hard_pause_engine::{Error, Snapshot};

pub struct Protection;

impl Protection {
    pub fn new(_: &Path) -> Self {
        Self
    }

    pub fn handle(&mut self, _: &Request, _: &Snapshot) -> Vec<u8> {
        Reply::failure(&Error::InvalidRequest(
            "This operation is not available on this system.".to_owned(),
        ))
        .encode_for_wire()
    }

    pub fn refuses(&self, _: &ProtectedRequest) -> Option<Reply> {
        None
    }

    pub fn allows_sync(&self) -> bool {
        true
    }

    pub fn is_active_for_lockdown(&self) -> bool {
        true
    }

    #[cfg(unix)]
    pub fn is_readable(&self) -> bool {
        true
    }

    pub fn rules_changed(&mut self, _: &Snapshot) {}

    pub fn tick(&mut self, _: &Snapshot) {}

    pub fn is_waiting(&self) -> bool {
        false
    }

    pub fn credit(&mut self, _: &SignedSample) -> Result<(), Error> {
        Ok(())
    }

    pub fn require_safe_update(&self) -> Result<(), Error> {
        Ok(())
    }

    pub fn require_safe_removal(&self) -> Result<(), Error> {
        Ok(())
    }
}
