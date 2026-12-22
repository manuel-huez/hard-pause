//! Wakes the thread that keeps the app running.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// Wakes a waiting thread early, such as the agent keeper.
#[derive(Default)]
pub struct Wake {
    pending: Mutex<bool>,
    condvar: Condvar,
}

impl Wake {
    pub fn notify(&self) {
        if let Ok(mut pending) = self.pending.lock() {
            *pending = true;
            self.condvar.notify_all();
        }
    }

    /// Waits for a notification or `timeout`, then clears the notification.
    pub fn wait(&self, timeout: Duration) {
        let Ok(pending) = self.pending.lock() else {
            std::thread::sleep(timeout);
            return;
        };
        if let Ok((mut pending, _)) = self
            .condvar
            .wait_timeout_while(pending, timeout, |pending| !*pending)
        {
            *pending = false;
        }
    }
}
