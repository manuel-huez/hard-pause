//! Wakes the thread that keeps the app running.

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

/// Wakes a waiting thread early, such as the agent keeper.
#[derive(Default)]
pub struct Wake {
    pending: Mutex<bool>,
    condvar: Condvar,
}

impl Wake {
    pub fn notify(&self) {
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.condvar.notify_all();
    }

    /// Waits for a notification or `timeout`, then clears the notification.
    pub fn wait(&self, timeout: Duration) {
        // The flag is valid after a panic in any thread, so a poisoned lock is still used.
        let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut pending, _) = self
            .condvar
            .wait_timeout_while(pending, timeout, |pending| !*pending)
            .unwrap_or_else(PoisonError::into_inner);
        *pending = false;
    }
}
