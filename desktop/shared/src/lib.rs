//! Names, paths, agent guidance, the update contract and the client of the service, shared
//! by the Hard Pause service, CLI and app.

#[cfg(not(target_os = "macos"))]
pub mod call_error;
pub mod guidance;
pub mod names;
pub mod release;
pub mod update;

#[cfg(target_os = "linux")]
#[path = "notify_linux.rs"]
pub mod notify;
#[cfg(target_os = "macos")]
#[path = "notify_mac.rs"]
pub mod notify;
#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
pub mod security;
#[cfg(target_os = "linux")]
pub mod socket;
#[cfg(target_os = "macos")]
pub mod xpc;

/// The client of the service: `call(endpoint, request, timeout)`.
#[cfg(windows)]
pub use pipe as channel;
#[cfg(target_os = "linux")]
pub use socket as channel;
#[cfg(target_os = "macos")]
pub use xpc as channel;
