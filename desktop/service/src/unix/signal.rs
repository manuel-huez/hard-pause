//! The rules-changed notification and the lock of the one state writer.

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use hard_pause_desktop::names::RULES_CHANGED_NOTIFICATION;
use hard_pause_desktop::notify;
use hard_pause_engine::Notifier;

use crate::wake::Wake;

/// Tells the app, the keeper and the service's own protection that rules changed.
#[derive(Clone)]
pub struct RulesChanged {
    keeper: Arc<Wake>,
    dirty: Arc<AtomicBool>,
}

impl RulesChanged {
    pub fn create(keeper: Arc<Wake>, dirty: Arc<AtomicBool>) -> Self {
        Self { keeper, dirty }
    }
}

impl Notifier for RulesChanged {
    fn rules_changed(&self) {
        notify::post(RULES_CHANGED_NOTIFICATION);
        self.dirty.store(true, Ordering::Release);
        self.keeper.notify();
    }
}

/// Held for the life of the process, so that two services never write the state.
pub struct WriterLock(#[allow(dead_code, reason = "the open file holds the lock")] File);

impl WriterLock {
    pub fn acquire(data_dir: &Path) -> Result<Self, String> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(data_dir.join("state-writer.lock"))
            .map_err(|error| format!("the state writer lock is unavailable: {error}"))?;
        // SAFETY: the descriptor is open.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            Ok(Self(file))
        } else {
            Err("another state writer is active".to_owned())
        }
    }
}
