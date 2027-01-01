//! Administrator requests to the running service, from `install`, `uninstall` and `recover`.

use std::time::{Duration, Instant};

use hard_pause_desktop::channel;
use hard_pause_desktop::names::{control, ADMIN_ENDPOINT};

use crate::runtime::Runtime;
use crate::Failure;

pub const START_TIMEOUT: Duration = Duration::from_secs(60);

pub fn unavailable(error: impl std::fmt::Display) -> Failure {
    Failure::Unavailable(error.to_string())
}

pub fn require_root() -> Result<(), Failure> {
    // SAFETY: plain call without arguments.
    if unsafe { libc::geteuid() } == 0 {
        Ok(())
    } else {
        Err(unavailable(
            "Run this command as an administrator, with sudo.",
        ))
    }
}

/// Waits until the rules of a service that just started are in force.
pub fn wait_until_healthy() -> Result<(), String> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match request(control::CHECK_HEALTH, Duration::from_secs(5)) {
            Ok(0) => return Ok(()),
            _ if Instant::now() >= deadline => {
                return Err("the service did not report that protection works".to_owned())
            }
            _ => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

fn request(code: u32, timeout: Duration) -> Result<u32, String> {
    let reply = channel::call(ADMIN_ENDPOINT, &code.to_le_bytes(), timeout)
        .map_err(|error| error.to_string())?;
    <[u8; 4]>::try_from(reply.as_slice())
        .map(u32::from_le_bytes)
        .map_err(|_| "The Hard Pause service returned an invalid response.".to_owned())
}

pub fn send(code: u32) -> Result<(), Failure> {
    crate::explain(request(code, START_TIMEOUT).map_err(unavailable)?)
}

/// What the service does with an administrator request. The result goes back to `request`.
pub fn answer(runtime: &Runtime, request: &[u8]) -> Result<(), u32> {
    match <[u8; 4]>::try_from(request).map(u32::from_le_bytes) {
        Ok(control::CHECK_HEALTH) if runtime.is_healthy() => Ok(()),
        Ok(control::CHECK_HEALTH) => Err(control::STATE_UNREADABLE),
        Ok(control::UNINSTALL) => runtime.uninstall(),
        Ok(control::RECOVER_UNREADABLE_STATE) => runtime.recover(),
        _ => Err(control::INVALID_REQUEST),
    }
}
