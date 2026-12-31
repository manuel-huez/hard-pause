//! Screen Time protection on Mac: the lifecycle of the private Screen Time code and the
//! websites mirrored into Screen Time.
//!
//! The service creates the 4-digit code, keeps it in its vault and gives it to the app only
//! to set, use or remove it in System Settings. A code is never deleted before the user's
//! wait has ended and the app has confirmed that Screen Time no longer uses it.
//!
//! `inactive` → `provisioningSetup` (the code is being saved) → `pendingSetup` (the app sets
//! it in Screen Time) → `active` → `waitingForFullUnlock` → `releaseInProgress` (the app
//! removes it) → `completingRelease` (the vault forgets it) → `inactive`. A zero full-unlock
//! delay means that protection ends with its plans.

mod engine;
mod protocol;
mod state;
mod storage;
#[cfg(test)]
mod tests;
mod websites;

pub use engine::*;
pub use protocol::*;
pub use state::*;
pub use storage::*;
pub use websites::*;

/// Envelope purpose of the sealed state.
pub const STATE_PURPOSE: &str = "apple-lockdown";
/// The sealed state file in the protected data folder.
pub const STATE_FILE_NAME: &str = "apple-lockdown-state-v1.json";
/// A restored code is never released sooner than this, whatever its backup says.
pub const MINIMUM_RESTORED_WAIT: f64 = 24.0 * 60.0 * 60.0;
const MINIMUM_DELAY: f64 = 60.0;
pub const MAXIMUM_DELAY: f64 = 366.0 * 24.0 * 60.0 * 60.0;
const STATE_SCHEMA_VERSION: i64 = 1;
const MAXIMUM_STATE_BYTES: usize = 32 * 1024;
const CHECKPOINT_INTERVAL: f64 = 30.0;
