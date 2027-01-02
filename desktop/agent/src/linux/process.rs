//! Running browsers, from `/proc`.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::checker::Front;
use crate::ProcessIdentity;

/// Lowercase file names of browser programs.
const KNOWN_BROWSERS: &[(&str, &str)] = &[
    ("chrome", "Google Chrome"),
    ("chromium", "Chromium"),
    ("chromium-browser", "Chromium"),
    ("firefox", "Firefox"),
    ("firefox-bin", "Firefox"),
    ("firefox-esr", "Firefox"),
    ("msedge", "Microsoft Edge"),
    ("brave", "Brave"),
    ("opera", "Opera"),
    ("vivaldi-bin", "Vivaldi"),
    ("epiphany", "Web"),
    ("epiphany-browser", "Web"),
    ("falkon", "Falkon"),
    ("konqueror", "Konqueror"),
    ("librewolf", "LibreWolf"),
    ("librewolf-bin", "LibreWolf"),
    ("zen", "Zen"),
    ("zen-bin", "Zen"),
    ("waterfox", "Waterfox"),
    ("waterfox-bin", "Waterfox"),
    ("floorp", "Floorp"),
    ("floorp-bin", "Floorp"),
    ("thorium", "Thorium"),
    ("helium", "Helium"),
    ("yandex_browser", "Yandex Browser"),
    ("firefox.real", "Tor Browser"),
    ("mullvadbrowser.real", "Mullvad Browser"),
];

/// `/proc` counts process start times in hundredths of a second.
const TICKS_PER_SECOND: u64 = 100;

fn read(pid: u32, file: &str) -> Option<String> {
    let bytes = fs::read(format!("/proc/{pid}/{file}")).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The fields of `/proc/<pid>/stat` after the program name, which can hold spaces.
fn stat(pid: u32) -> Option<Vec<String>> {
    let stat = read(pid, "stat")?;
    let (_, fields) = stat.rsplit_once(')')?;
    Some(fields.split_whitespace().map(str::to_string).collect())
}

/// The program of a process of this user.
fn program(pid: u32) -> Option<String> {
    let path = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let path = path.to_string_lossy();
    // An update replaced the file while the browser runs.
    Some(path.strip_suffix(" (deleted)").unwrap_or(&path).to_string())
}

pub(crate) fn identity(pid: i32) -> Option<ProcessIdentity> {
    let pid = u32::try_from(pid).ok()?;
    let fields = stat(pid)?;
    // A zombie has ended.
    if fields.first()? == "Z" {
        return None;
    }
    Some(ProcessIdentity {
        pid,
        created: fields.get(19)?.parse().ok()?,
        image_path: program(pid)?,
    })
}

fn name(program: &str) -> Option<&'static str> {
    let file = Path::new(program).file_name()?.to_str()?.to_lowercase();
    KNOWN_BROWSERS
        .iter()
        .find(|(known, _)| *known == file)
        .map(|(_, name)| *name)
}

/// The browser that runs as `pid`. Its helper processes, which run the same program, and
/// browsers without windows are not included.
fn browser(pid: u32) -> Option<Front> {
    let name = name(&program(pid)?)?.to_string();
    let process = identity(i32::try_from(pid).ok()?)?;
    let parent = stat(pid)?.get(1)?.parse().ok()?;
    if program(parent).as_ref() == Some(&process.image_path)
        || read(pid, "cmdline")?.split(['\0', ' ']).any(|argument| {
            argument == "-headless"
                || argument == "--headless"
                || argument.starts_with("--headless=")
        })
    {
        return None;
    }
    Some(Front {
        window: 0,
        process,
        name,
    })
}

/// Every running browser of this user.
pub(crate) fn browsers() -> Vec<Front> {
    // SAFETY: plain call without arguments.
    let uid = unsafe { libc::getuid() };
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.metadata().is_ok_and(|data| data.uid() == uid))
        .filter_map(|entry| browser(entry.file_name().to_str()?.parse().ok()?))
        .collect()
}

/// The Flatpak app of a process, and the systemd scope that holds all its processes.
fn flatpak(pid: u32) -> Option<(String, String)> {
    let groups = read(pid, "cgroup")?;
    let scope = groups.trim().rsplit('/').next()?;
    let (app, _) = scope.strip_prefix("app-flatpak-")?.rsplit_once('-')?;
    Some((app.replace("\\x2d", "-"), scope.to_string()))
}

/// Whether `pid` connects `browser` to D-Bus: itself, or the proxy of its Flatpak sandbox.
pub(crate) fn connects(pid: u32, browser: &ProcessIdentity) -> bool {
    pid == browser.pid || flatpak(pid).is_some_and(|app| Some(app) == flatpak(browser.pid))
}

pub(crate) fn seconds_running(process: &ProcessIdentity) -> u64 {
    let uptime = fs::read_to_string("/proc/uptime").unwrap_or_default();
    let now = uptime
        .split('.')
        .next()
        .and_then(|seconds| seconds.parse().ok())
        .unwrap_or(0u64);
    now.saturating_sub(process.created / TICKS_PER_SECOND)
}

/// The command that opens a page in this running browser.
pub(crate) fn open_command(process: &ProcessIdentity) -> Vec<String> {
    if let Some((app, _)) = flatpak(process.pid) {
        return ["flatpak", "run", &app].map(str::to_string).to_vec();
    }
    // A snap starts only through its launcher.
    match process.image_path.strip_prefix("/snap/") {
        Some(path) => vec![format!(
            "/snap/bin/{}",
            path.split('/').next().unwrap_or_default()
        )],
        None => vec![process.image_path.clone()],
    }
}
