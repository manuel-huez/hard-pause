//! Sync between paired devices on the local network, and signed internet time.
//! See `README.md` in this folder for the security rules.

pub mod ffi;
mod link;
pub mod node;
pub mod time;
