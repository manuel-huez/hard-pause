//! Protected time: time since the start, which also counts while the computer sleeps, and
//! the ID of that start. Root can change the wall clock, but not these.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use hard_pause_engine::{AppleDate, Clock, ClockReading};

pub struct SystemClock;

impl Clock for SystemClock {
    fn read(&self) -> ClockReading {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: valid out pointer. It fails only for an unknown clock.
        unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) };
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs_f64())
            .unwrap_or(0.0);
        ClockReading {
            wall_time: AppleDate::from_unix_seconds(unix),
            continuous_time: time.tv_sec as f64 + time.tv_nsec as f64 / 1e9,
            boot_identifier: boot_identifier(),
        }
    }
}

/// Without it, protected time pauses (fail closed).
fn boot_identifier() -> Option<String> {
    static BOOT: OnceLock<Option<String>> = OnceLock::new();
    BOOT.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
    })
    .clone()
}
