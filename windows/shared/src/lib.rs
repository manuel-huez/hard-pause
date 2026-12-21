//! Names, paths, agent guidance, the update contract and the pipe client shared by the
//! Hard Pause Windows service, CLI and app.

pub mod guidance;
pub mod names;
pub mod release;
pub mod update;

#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
pub mod security;
