//! Protected time: continuous time, which also counts while the Mac sleeps, and the boot
//! session ID.

use std::ffi::CStr;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use hard_pause_engine::{AppleDate, Clock, ClockReading};

#[repr(C)]
#[derive(Default)]
struct Timebase {
    numer: u32,
    denom: u32,
}

extern "C" {
    fn mach_continuous_time() -> u64;
    fn mach_timebase_info(info: *mut Timebase) -> i32;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn read(&self) -> ClockReading {
        let mut timebase = Timebase::default();
        // SAFETY: plain calls; the out pointer is valid.
        let ticks = unsafe {
            mach_timebase_info(&mut timebase);
            mach_continuous_time()
        };
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs_f64())
            .unwrap_or(0.0);
        ClockReading {
            wall_time: AppleDate::from_unix_seconds(unix),
            continuous_time: ticks as f64 * f64::from(timebase.numer)
                / f64::from(timebase.denom)
                / 1e9,
            boot_identifier: boot_identifier(),
        }
    }
}

/// Without it, protected time pauses (fail closed).
pub fn boot_identifier() -> Option<String> {
    static BOOT: OnceLock<Option<String>> = OnceLock::new();
    BOOT.get_or_init(|| {
        let mut buffer = [0u8; 128];
        let mut size = buffer.len();
        // SAFETY: valid name; the buffer size is passed in.
        let status = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        let value = CStr::from_bytes_until_nul(&buffer).ok()?.to_str().ok()?;
        (status == 0 && !value.is_empty()).then(|| value.to_owned())
    })
    .clone()
}
