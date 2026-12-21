//! Protected time: interrupt time (includes sleep) and the boot ID.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use hard_pause_engine::{AppleDate, Clock, ClockReading};
use windows::Win32::System::WindowsProgramming::QueryInterruptTime;
use windows_registry::LOCAL_MACHINE;

const BOOT_ID_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";

pub struct SystemClock;

impl Clock for SystemClock {
    fn read(&self) -> ClockReading {
        // SAFETY: plain Win32 call.
        let interrupt_time = unsafe { QueryInterruptTime() };
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs_f64())
            .unwrap_or(0.0);
        ClockReading {
            wall_time: AppleDate::from_unix_seconds(unix),
            continuous_time: interrupt_time as f64 / 10_000_000.0,
            boot_identifier: boot_identifier(),
        }
    }
}

/// `windows-boot-<BootId>`. Without it, protected time pauses (fail closed).
fn boot_identifier() -> Option<String> {
    static BOOT: OnceLock<Option<String>> = OnceLock::new();
    BOOT.get_or_init(|| {
        LOCAL_MACHINE
            .open(BOOT_ID_KEY)
            .and_then(|key| key.get_u32("BootId"))
            .ok()
            .map(|id| format!("windows-boot-{id}"))
    })
    .clone()
}
