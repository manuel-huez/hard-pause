//! A named signal without data: the service writes a file, and listeners get an event of
//! the kernel. Only root can write it, and a listener only fetches again.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use inotify::{Inotify, WatchMask};

/// A signal that cannot be sent is not an error: listeners also fetch at intervals.
pub fn post(path: &str) {
    let _ = std::fs::write(path, b"")
        .and_then(|()| std::fs::set_permissions(path, Permissions::from_mode(0o644)));
}

/// Calls `changed` for each post of `path`. Blocks; returns only when the kernel refuses or
/// ends the watch, as when the service was removed.
pub fn watch(path: &str, changed: impl Fn()) {
    let _ = follow(Path::new(path), changed);
}

fn follow(path: &Path, changed: impl Fn()) -> std::io::Result<()> {
    let mut signals = Inotify::init()?;
    signals
        .watches()
        .add(path, WatchMask::CLOSE_WRITE | WatchMask::DELETE_SELF)?;
    let mut buffer = [0; 1024];
    loop {
        let ended = signals
            .read_events_blocking(&mut buffer)?
            .any(|event| event.mask.contains(inotify::EventMask::IGNORED));
        if ended {
            return Ok(());
        }
        changed();
    }
}
