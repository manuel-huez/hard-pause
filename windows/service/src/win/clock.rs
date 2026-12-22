//! Protected time: unbiased interrupt time and the boot ID.
//!
//! It counts only while Windows runs. After sleep or hibernation, Windows takes the missed
//! time from the hardware clock, which a user can change in the firmware settings. Signed
//! internet time adds the real missed time (`hard_pause_engine::signed_time`).

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use hard_pause_engine::{AppleDate, Clock, ClockReading};
use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use windows_registry::LOCAL_MACHINE;

const BOOT_ID_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";

pub struct SystemClock;

impl Clock for SystemClock {
    fn read(&self) -> ClockReading {
        let mut unbiased = 0u64;
        // SAFETY: plain Win32 call. It fails only for a null pointer.
        let _ = unsafe { QueryUnbiasedInterruptTime(&mut unbiased) };
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs_f64())
            .unwrap_or(0.0);
        ClockReading {
            wall_time: AppleDate::from_unix_seconds(unix),
            continuous_time: unbiased as f64 / 10_000_000.0,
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
