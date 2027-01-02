//! The `run` mode: starts the rules and keeps them in force.

use std::sync::Arc;
use std::time::Duration;

use hard_pause_desktop::names::{data_dir, hosts_path};

use super::enrollment::{self, Enrollment};
use super::files::FileWatch;
use super::prepare_storage;
use super::signal::WriterLock;
use crate::runtime::Runtime;
use crate::system::log;
use crate::wake::Wake;

const TICK: Duration = Duration::from_secs(1);

/// `serve` opens the endpoints. It runs without an enrollment as well, so recovery stays
/// possible.
pub fn run(
    serve: impl FnOnce(&Arc<Runtime>, Option<Enrollment>, Arc<Wake>) -> Result<(), String>,
) -> Result<(), String> {
    let dir = data_dir();
    prepare_storage(&dir).map_err(|error| error.to_string())?;
    let _lock = WriterLock::acquire(&dir)?;
    let enrollment = enrollment::read(&dir)
        .inspect_err(|error| log(&format!("no client can connect: {error}")))
        .ok();
    let wake = Arc::new(Wake::default());
    let runtime =
        Runtime::start(dir, hosts_path(), wake.clone()).map_err(|error| error.to_string())?;
    serve(&runtime, enrollment, wake)?;
    let mut hosts = FileWatch::new(hosts_path());
    loop {
        if hosts.changed() {
            runtime.repair_hosts();
        }
        runtime.tick();
        std::thread::sleep(TICK);
    }
}
