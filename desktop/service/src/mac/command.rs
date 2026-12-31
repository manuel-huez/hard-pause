//! System programs: `pfctl`, `launchctl`, `ditto` and others, each with a time limit.

use std::io::Write as _;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

pub fn run(program: &str, arguments: &[&str]) -> Result<String, String> {
    run_with(program, arguments, &[], TIMEOUT)
}

/// Runs `program` with `input` and returns both of its outputs. A nonzero exit code or a
/// timeout is an error.
pub fn run_with(
    program: &str,
    arguments: &[&str],
    input: &[u8],
    timeout: Duration,
) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(arguments)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    let pid = child.id();
    // The input is small, so it fits in the pipe.
    let written = match child.stdin.take() {
        Some(mut stdin) => stdin.write_all(input),
        None => Ok(()),
    };
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || sender.send(child.wait_with_output()));
    let output: Output = match receiver.recv_timeout(timeout) {
        Ok(output) => output.map_err(|error| format!("{program}: {error}"))?,
        Err(_) => {
            // SAFETY: the child is not reaped yet: its thread still waits for it.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            return Err(format!("{program} did not finish in time"));
        }
    };
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    if !output.status.success() {
        return Err(format!("{program} failed ({}): {err}", output.status));
    }
    written.map_err(|error| format!("{program} did not read its input: {error}"))?;
    Ok(format!("{out}\n{err}"))
}
