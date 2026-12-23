//! The hosts file: the owned section, a DNS cache flush, and a folder watcher that puts
//! the section back after someone edits the file.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use hard_pause_engine::hosts::MAXIMUM_HOSTS_BYTES;
use hard_pause_engine::{Error, HostsRules};
use windows::core::HSTRING;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, ReadDirectoryChangesW, SetFileAttributesW, FILE_ATTRIBUTE_NORMAL,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_CHANGE_SECURITY, FILE_NOTIFY_CHANGE_SIZE, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH,
};

use crate::hosts_text;

windows_link::link!("dnsapi.dll" "system" fn DnsFlushResolverCache() -> i32);

const DEBOUNCE: Duration = Duration::from_secs(1);
const WATCH_RETRY: Duration = Duration::from_secs(5);

pub struct HostsFile {
    path: PathBuf,
}

impl HostsFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn read(&self) -> Result<Vec<u8>, Error> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&self.path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(failed(error)),
        };
        let mut data = Vec::new();
        file.take(MAXIMUM_HOSTS_BYTES as u64 + 1)
            .read_to_end(&mut data)
            .map_err(failed)?;
        Ok(data)
    }

    fn write(&self, data: &[u8]) -> Result<(), Error> {
        let dir = self
            .path
            .parent()
            .ok_or_else(|| Error::EnforcementFailed("the hosts file has no folder".to_owned()))?;
        let temporary = dir.join(format!(".hard-pause-hosts-{}", uuid::Uuid::new_v4()));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(data)?;
            file.sync_all()?;
            drop(file);
            // SAFETY: plain Win32 calls with valid paths. A read-only hosts file cannot be
            // replaced, so its attributes are cleared first.
            unsafe {
                let _ = SetFileAttributesW(
                    &HSTRING::from(self.path.as_os_str()),
                    FILE_ATTRIBUTE_NORMAL,
                );
                MoveFileExW(
                    &HSTRING::from(temporary.as_os_str()),
                    &HSTRING::from(self.path.as_os_str()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            }
            .map_err(std::io::Error::other)
        })();
        result.map_err(|error| {
            let _ = fs::remove_file(&temporary);
            failed(error)
        })
    }
}

impl HostsRules for HostsFile {
    fn apply(&mut self, domains: &[String]) -> Result<(), Error> {
        let domains = hosts_text::ascii_domains(domains);
        let original = self.read()?;
        if let Some(next) = hosts_text::rewrite(&original, &domains)? {
            self.write(&next)?;
            // SAFETY: plain call without arguments. The DNS Client caches earlier answers.
            unsafe { DnsFlushResolverCache() };
        }
        Ok(())
    }
}

fn failed(error: std::io::Error) -> Error {
    Error::EnforcementFailed(format!("the hosts file cannot be updated: {error}"))
}

/// Calls `repair` once at start and 1 s after the last change in the hosts folder.
pub fn watch(path: PathBuf, repair: impl Fn() + Send + 'static) {
    let (sender, receiver) = mpsc::channel::<()>();
    let dir = path.parent().map(PathBuf::from).unwrap_or_default();
    std::thread::spawn(move || loop {
        if let Err(error) = watch_folder(&dir, &sender) {
            super::log(&format!("hosts watcher: {error}"));
        }
        if sender.send(()).is_err() {
            return;
        }
        std::thread::sleep(WATCH_RETRY);
    });
    std::thread::spawn(move || {
        repair();
        while receiver.recv().is_ok() {
            loop {
                match receiver.recv_timeout(DEBOUNCE) {
                    Ok(()) => continue,
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            repair();
        }
    });
}

/// Blocks while watching; returns when watching fails.
fn watch_folder(dir: &std::path::Path, changed: &mpsc::Sender<()>) -> std::io::Result<()> {
    let folder = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY.0)
        .share_mode(7)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(dir)?;
    let mut buffer = vec![0u64; 1024];
    loop {
        let mut returned = 0u32;
        // SAFETY: the buffer outlives the synchronous call; its size is passed in bytes.
        unsafe {
            ReadDirectoryChangesW(
                HANDLE(folder.as_raw_handle()),
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_ATTRIBUTES
                    | FILE_NOTIFY_CHANGE_SECURITY,
                Some(&mut returned),
                None,
                None,
            )
        }
        .map_err(std::io::Error::other)?;
        // Any change, or an overflow (returned == 0), may touch the hosts file.
        if changed.send(()).is_err() {
            return Ok(());
        }
    }
}
