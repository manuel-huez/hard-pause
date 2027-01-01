//! Checks and ends processes, on Mac and Linux.

use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::linux::process::identity;
#[cfg(target_os = "macos")]
use crate::mac::process::identity;
use crate::ProcessIdentity;

pub(crate) fn pid(process: &ProcessIdentity) -> i32 {
    i32::try_from(process.pid).unwrap_or(-1)
}

pub(crate) fn is_running(process: &ProcessIdentity) -> bool {
    identity(pid(process)).as_ref() == Some(process)
}

/// Asks the process to end, then forces it.
pub(crate) fn terminate(process: &ProcessIdentity) -> bool {
    for (signal, wait) in [(libc::SIGTERM, 250), (libc::SIGKILL, 1_000)] {
        if !is_running(process) {
            return true;
        }
        // SAFETY: plain system call on the process verified just before.
        if unsafe { libc::kill(pid(process), signal) } != 0 {
            return false;
        }
        let deadline = Instant::now() + Duration::from_millis(wait);
        while Instant::now() < deadline {
            if !is_running(process) {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    !is_running(process)
}
