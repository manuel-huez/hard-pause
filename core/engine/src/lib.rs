//! Portable engine of the Hard Pause protected service. No OS APIs: the service
//! of each system supplies storage, secrets, enforcement, clock and signals through traits.

pub mod browser;
pub mod browser_protection;
pub mod engine;
mod error;
pub mod hosts;
pub mod ipc;
pub mod json;
pub mod model;
mod mutations;
pub mod replica;
pub mod screen_time;
pub mod signed_time;
pub mod store;
pub mod sync;

pub use engine::{
    AddressRules, Clock, CompositeEnforcer, Enforcer, Engine, EngineConfig, HostsRules, Notifier,
    StateStorage,
};
pub use error::Error;
pub use hard_pause_core::lifecycle::RequestKind;
pub use model::*;
