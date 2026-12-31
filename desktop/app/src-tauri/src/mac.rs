//! Mac-only pieces: the two copies of the app, the install with one administrator approval,
//! the rules-changed signal and the app menu.
//!
//! The app that runs is the copy that only root can change. The copy in Applications
//! installs or updates it, or else hands over to it.

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use hard_pause_desktop::names::{
    APP_AGENT, INSTALLED_APP, RULES_CHANGED_NOTIFICATION, SERVICE_IDENTIFIER, SERVICE_JOB,
};
use hard_pause_desktop::{notify, release};
use objc2_foundation::{NSAppleScript, NSNumber, NSString};
use tauri::menu::{Menu, MenuItem, SubmenuBuilder};
use tauri::{AppHandle, Wry};

use crate::service::HostError;
use crate::tray;

const INSTALL_FAILED: &str = "Installation did not finish. Your plans did not change. Try again.";
/// Where the running app listens (`tauri-plugin-single-instance`).
const INSTANCE_SOCKET: &str = "/tmp/org_hardpause_app_si.sock";
/// AppleScript: the user cancelled.
const CANCELLED: i32 = -128;

/// True for the protected copy.
pub fn is_installed_copy() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.starts_with(INSTALLED_APP))
}

pub fn service_installed() -> bool {
    is_installed_copy() && Path::new(SERVICE_JOB).exists()
}

/// True when the protected copy is at least as new as this one.
pub fn installed_is_current() -> bool {
    let installed = || {
        let info = plist::Value::from_file(Path::new(INSTALLED_APP).join("Contents/Info.plist"))
            .ok()?
            .into_dictionary()?;
        let version = info.get("CFBundleShortVersionString")?.as_string()?;
        semver::Version::parse(version).ok()
    };
    let own = semver::Version::parse(release::VERSION).ok();
    Path::new(SERVICE_JOB).exists() && installed().is_some_and(|it| Some(it) >= own)
}

/// The menu bar colors the black icons itself.
pub fn light_taskbar() -> bool {
    true
}

fn uid() -> u32 {
    // SAFETY: plain call without arguments.
    unsafe { libc::getuid() }
}

fn open(arguments: &mut Command) -> std::io::Result<()> {
    let status = arguments.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("open ended with {status}")))
    }
}

/// Shows the window of the protected copy, or opens `links` there. The caller then exits.
pub fn hand_over(links: &[String]) -> std::io::Result<()> {
    // `open` starts it apart from this app, so that macOS checks its own permissions.
    open(
        Command::new("/usr/bin/open")
            .args(["-n", INSTALLED_APP, "--args"])
            .args(links),
    )
}

pub fn show_in_finder(file: &Path) -> std::io::Result<()> {
    open(Command::new("/usr/bin/open").arg("-R").arg(file))
}

/// Starts the launchd job of the app, so that the app always runs as that job. The caller
/// then passes its arguments to the running app and exits.
pub fn start_job() {
    let job = format!("gui/{}/{APP_AGENT}", uid());
    let started = Command::new("/bin/launchctl")
        .args(["kickstart", &job])
        .output()
        .is_ok_and(|output| output.status.success());
    // Until the job accepts messages, the caller would run as a second app.
    for _ in 0..if started { 50 } else { 0 } {
        if UnixStream::connect(INSTANCE_SOCKET).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Runs `hard-pause-service install` of this copy with one administrator approval and waits
/// for it. A declined approval is `cancelled`.
pub fn install_service() -> Result<(), HostError> {
    let failed =
        |detail: &str| HostError::new("install_failed", format!("{INSTALL_FAILED}{detail}"));
    let service: PathBuf = std::env::current_exe()
        .map_err(|_| failed(""))?
        .with_file_name(SERVICE_IDENTIFIER);
    if !service.is_file() {
        return Err(HostError::new(
            "installer_missing",
            "The installer is missing from this app. Download a complete copy of Hard Pause.",
        ));
    }
    let command = format!(
        "{} install --enroll-uid {}",
        shell_quote(&service.to_string_lossy()),
        uid()
    );
    let script = format!(
        "do shell script {} with administrator privileges",
        script_quote(&command)
    );
    let mut error = None;
    let script = NSAppleScript::initWithSource(
        <NSAppleScript as objc2::AnyThread>::alloc(),
        &NSString::from_str(&script),
    )
    .ok_or_else(|| failed(""))?;
    // SAFETY: the error is an owned dictionary.
    unsafe { script.executeAndReturnError(Some(&mut error)) };
    let Some(error) = error else { return Ok(()) };
    let code = error
        .objectForKey(&NSString::from_str("NSAppleScriptErrorNumber"))
        .and_then(|number| number.downcast::<NSNumber>().ok())
        .map(|number| number.intValue());
    Err(match code {
        Some(CANCELLED) => HostError::new("cancelled", "The administrator approval was declined."),
        Some(code) => failed(&format!(" (exit code {code})")),
        None => failed(""),
    })
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn script_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', r"\\").replace('"', "\\\""))
}

/// Calls `changed` each time the service changes its rules. Never returns.
pub fn watch_rules_changed(changed: impl Fn()) -> ! {
    loop {
        notify::watch(RULES_CHANGED_NOTIFICATION, &changed);
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// The app menu. Its Quit item has the rules of the one in the menu bar; Apple's own item
/// cannot be stopped.
pub fn app_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let quit = MenuItem::with_id(app, tray::QUIT, "Quit Hard Pause", true, Some("Cmd+Q"))?;
    let app_items = SubmenuBuilder::new(app, "Hard Pause")
        .about(None)
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .item(&quit)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let window = SubmenuBuilder::new(app, "Window")
        .minimize()
        .close_window()
        .build()?;
    Menu::with_items(app, &[&app_items, &edit, &window])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_paths_for_the_shell_and_the_script() {
        let command = shell_quote(r#"/Apps/It's "new"\/x"#);
        assert_eq!(command, r#"'/Apps/It'\''s "new"\/x'"#);
        assert_eq!(script_quote(&command), r#""'/Apps/It'\\''s \"new\"\\/x'""#);
    }
}
