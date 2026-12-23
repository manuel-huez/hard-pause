//! Keeps the app (the browser agent) running for the enrolled user while browser rules
//! apply. Checks every 10 seconds and after a rule change.

use std::os::unix::fs::MetadataExt as _;
use std::sync::Arc;
use std::time::Duration;

use hard_pause_desktop::names::{APP_AGENT, APP_JOB};

use super::command;
use super::log;
use crate::runtime::Runtime;
use crate::wake::Wake;

const INTERVAL: Duration = Duration::from_secs(10);

pub fn spawn(runtime: Arc<Runtime>, uid: u32, wake: Arc<Wake>) {
    std::thread::spawn(move || {
        let mut failed = false;
        loop {
            wake.wait(INTERVAL);
            // The owner of the console is the user on the screen.
            let on_screen = std::fs::metadata("/dev/console").is_ok_and(|it| it.uid() == uid);
            if !on_screen || !runtime.browser_rules_apply() {
                continue;
            }
            let result = start_app(uid);
            if let (Err(error), false) = (&result, failed) {
                log(&format!("could not start the app: {error}"));
            }
            failed = result.is_err();
        }
    });
}

fn launchctl(arguments: &[&str]) -> Result<(), String> {
    command::run("/bin/launchctl", arguments).map(drop)
}

/// Starts the app's launchd job. Does nothing while the app runs.
pub fn start_app(uid: u32) -> Result<(), String> {
    let domain = format!("gui/{uid}");
    let job = format!("{domain}/{APP_AGENT}");
    launchctl(&["kickstart", &job]).or_else(|_| {
        // The user can unload or disable their own job.
        launchctl(&["enable", &job])?;
        let _ = launchctl(&["bootstrap", &domain, APP_JOB]);
        launchctl(&["kickstart", &job])
    })
}

/// Starts the app again, for a new version.
pub fn restart_app(uid: u32) -> Result<(), String> {
    launchctl(&["kickstart", "-k", &format!("gui/{uid}/{APP_AGENT}")]).or_else(|_| start_app(uid))
}
