//! What the Mac and the Linux app share.

use std::time::Duration;

use hard_pause_desktop::names::RULES_CHANGED_NOTIFICATION;
use hard_pause_desktop::notify;

/// Calls `changed` each time the service changes its rules. Never returns. The signal is
/// opened again every few seconds, so a new service is seen.
pub fn watch_rules_changed(changed: impl Fn()) -> ! {
    loop {
        notify::watch(RULES_CHANGED_NOTIFICATION, &changed);
        std::thread::sleep(Duration::from_secs(5));
    }
}
