//! Keeps the app (the browser agent) running in the graphical session of the enrolled user
//! while browser rules apply. Checks every 10 seconds and after a rule change.

use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hard_pause_desktop::names::APP_PROGRAM;

use super::command;
use super::enrollment::Enrollment;
use super::log;
use crate::runtime::Runtime;
use crate::wake::Wake;

const INTERVAL: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

pub fn spawn(runtime: Arc<Runtime>, user: Enrollment, wake: Arc<Wake>) {
    std::thread::spawn(move || {
        let mut failed = false;
        loop {
            wake.wait(INTERVAL);
            if !runtime.browser_rules_apply() {
                continue;
            }
            let result = start_if_ended(&user);
            if let (Err(error), false) = (&result, failed) {
                log(&format!("could not start the app: {error}"));
            }
            failed = result.is_err();
        }
    });
}

/// The program of an app that an update replaced.
fn replaced_app() -> String {
    format!("{APP_PROGRAM} (deleted)")
}

fn processes(uid: u32, programs: &[&str]) -> Result<Vec<i32>, String> {
    let failed = |error: std::io::Error| format!("/proc: {error}");
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let Some(pid) = entry.file_name().to_str().and_then(|it| it.parse().ok()) else {
            continue;
        };
        // A process that ended in the meantime has no owner and no program.
        let runs = entry.metadata().is_ok_and(|it| it.uid() == uid)
            && std::fs::read_link(entry.path().join("exe"))
                .is_ok_and(|exe| programs.iter().any(|program| exe == Path::new(program)));
        if runs {
            found.push(pid);
        }
    }
    Ok(found)
}

fn start_if_ended(user: &Enrollment) -> Result<(), String> {
    if processes(user.uid, &[APP_PROGRAM])?.is_empty() {
        start_app(user)
    } else {
        Ok(())
    }
}

/// Runs a systemd command in the user's own service manager.
fn in_session(user: &Enrollment, arguments: &[&str]) -> Result<String, String> {
    let name = user.name().ok_or("the enrolled user does not exist")?;
    let runtime = format!("XDG_RUNTIME_DIR=/run/user/{}", user.uid);
    let mut all = vec!["-u", &name, "--", "/usr/bin/env", &runtime];
    all.extend(arguments);
    command::run("/usr/sbin/runuser", &all)
}

/// Starts the app when the user has a graphical session. The desktop gives its display to
/// the user's service manager, which then starts the app with it.
fn start_app(user: &Enrollment) -> Result<(), String> {
    if !Path::new(&format!("/run/user/{}/systemd/private", user.uid)).exists() {
        return Ok(());
    }
    let environment = in_session(user, &["/usr/bin/systemctl", "--user", "show-environment"])?;
    let has_display = |line: &str| {
        ["DISPLAY=", "WAYLAND_DISPLAY="]
            .iter()
            .any(|name| line.starts_with(name))
    };
    if !environment.lines().any(has_display) {
        return Ok(());
    }
    // The name of the unit is new each time, so the user cannot mask it.
    in_session(
        user,
        &[
            "/usr/bin/systemd-run",
            "--user",
            "--collect",
            "--quiet",
            APP_PROGRAM,
            "--background",
        ],
    )
    .map(drop)
}

/// Ends the app of this user, also an earlier version, and waits for its end: a new one
/// quits while another one runs.
pub fn stop_app(uid: u32) -> Result<(), String> {
    let replaced = replaced_app();
    let programs = [APP_PROGRAM, &replaced];
    for pid in processes(uid, &programs)? {
        // SAFETY: plain call. The process ended already when it fails.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    while !processes(uid, &programs)?.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Starts the app again, for a new version.
pub fn restart_app(user: &Enrollment) -> Result<(), String> {
    stop_app(user.uid)?;
    start_app(user)
}
