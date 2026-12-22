//! The update pipe: installation status, and installing a signed update with the NSIS
//! installer, run silently as SYSTEM. The installer stops, replaces and restarts this
//! service; hosts entries and IP filters stay in force meanwhile.
//!
//! The app downloads the installer to `%LOCALAPPDATA%\HardPause\updates` of the enrolled
//! user as `HardPause_<version>_x64-setup.exe`. The service reads no other path, and its
//! errors do not say whether a file exists.

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hard_pause_desktop::names::data_dir;
use hard_pause_desktop::release;
use hard_pause_desktop::update::{RequestUpdate, UpdateReply, UpdateRequest};
use hard_pause_engine::Error;
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    GetFinalPathNameByHandleW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_NAME_NORMALIZED,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Threading::{
    CreateProcessW, WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP,
    DETACHED_PROCESS, INFINITE, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_registry::LOCAL_MACHINE;

use super::files::UPDATES_DIR;
use super::runtime::Runtime;
use super::{authenticode, log, owned};
use crate::enrollment::same_path;
use crate::update_check::{self, MAXIMUM_INSTALLER_BYTES};

const PROFILE_LIST: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList";

pub fn handle(runtime: &Arc<Runtime>, request: &[u8]) -> Vec<u8> {
    let reply = match UpdateRequest::decode(request) {
        Err(error) => UpdateReply::failure(&error),
        Ok(UpdateRequest::InstallationStatus) => UpdateReply {
            status: Some(runtime.installation_status()),
            ..UpdateReply::default()
        },
        Ok(UpdateRequest::RequestUpdate(request)) => match install(runtime, &request) {
            Ok(ticket) => UpdateReply {
                ticket: Some(ticket),
                ..UpdateReply::default()
            },
            Err(error) => UpdateReply::failure(&error),
        },
    };
    reply.encode_for_wire()
}

fn install(runtime: &Arc<Runtime>, request: &RequestUpdate) -> Result<String, Error> {
    let key = update_check::PUBLIC_KEY.ok_or_else(|| {
        Error::Invalid("Updates are turned off in this build: it has no update key.".to_owned())
    })?;
    let source = Path::new(&request.installer_path);
    let file_name = source
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| update_check::installer_version(name).is_some())
        .ok_or_else(unreadable)?;
    let folder = runtime
        .enrolled_sid()
        .and_then(updates_folder)
        .ok_or_else(unreadable)?;
    if !source
        .parent()
        .is_some_and(|parent| same_path(&parent.to_string_lossy(), &folder.to_string_lossy()))
    {
        return Err(unreadable());
    }
    runtime.begin_update()?;
    let ticket = uuid::Uuid::new_v4().to_string().to_uppercase();
    let staged = data_dir()
        .join(UPDATES_DIR)
        .join(format!("HardPause-update-{ticket}.exe"));
    let result = stage(source, &staged).and_then(|data| {
        update_check::verify_installer(
            key,
            &request.signature,
            file_name,
            &data,
            release::VERSION,
        )?;
        drop(data);
        require_same_signer(&staged)?;
        launch(runtime.clone(), staged.clone())
    });
    if let Err(error) = result {
        let _ = fs::remove_file(&staged);
        runtime.end_update();
        return Err(error);
    }
    Ok(ticket)
}

/// The same error for every file that cannot be used, so that the reply says nothing
/// about files the user could not read.
fn unreadable() -> Error {
    Error::Invalid(
        "The update cannot be read. Download it again from the Hard Pause app.".to_owned(),
    )
}

/// `<profile>\AppData\Local\HardPause\updates` of `sid`, from the machine profile list,
/// which the user cannot change.
fn updates_folder(sid: &str) -> Option<PathBuf> {
    let profile = LOCAL_MACHINE
        .open(format!(r"{PROFILE_LIST}\{sid}"))
        .and_then(|key| key.get_hstring("ProfileImagePath"))
        .ok()?;
    // SAFETY: the first call sizes the buffer; the second fills it.
    let expanded = unsafe {
        let length = ExpandEnvironmentStringsW(&profile, None);
        let mut buffer = vec![0u16; length as usize];
        let written = ExpandEnvironmentStringsW(&profile, Some(&mut buffer));
        if written == 0 || written > length {
            return None;
        }
        buffer.truncate(written as usize - 1);
        String::from_utf16(&buffer).ok()?
    };
    let profile = PathBuf::from(expanded);
    profile
        .is_absolute()
        .then(|| profile.join(r"AppData\Local\HardPause\updates"))
}

/// Copies the installer into the SYSTEM-only updates folder and returns its bytes. All
/// checks run on this copy, which no other user can change. The opened file must be the
/// file at `source` itself, not reached through a link in its path.
fn stage(source: &Path, staged: &Path) -> Result<Vec<u8>, Error> {
    let result = (|| -> Result<Vec<u8>, String> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(source)
            .map_err(|error| error.to_string())?;
        let metadata = file.metadata().map_err(|error| error.to_string())?;
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || metadata.len() > MAXIMUM_INSTALLER_BYTES
        {
            return Err("not a regular file of a supported size".to_owned());
        }
        let opened = final_path(HANDLE(file.as_raw_handle())).ok_or("no final path")?;
        let expected = format!(r"\\?\{}", source.display());
        if !same_path(&opened, &expected) {
            return Err("the path contains a link".to_owned());
        }
        let mut data = Vec::new();
        file.take(MAXIMUM_INSTALLER_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(|error| error.to_string())?;
        if data.len() as u64 > MAXIMUM_INSTALLER_BYTES {
            return Err("too large".to_owned());
        }
        fs::write(staged, &data).map_err(|error| error.to_string())?;
        Ok(data)
    })();
    result.map_err(|detail| {
        log(&format!("update not staged: {detail}"));
        unreadable()
    })
}

/// The normalized path of an open file, such as `\\?\C:\Users\...`.
fn final_path(file: HANDLE) -> Option<String> {
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: valid handle; the buffer size is passed in.
    let length = unsafe { GetFinalPathNameByHandleW(file, &mut buffer, FILE_NAME_NORMALIZED) };
    if length == 0 || length as usize >= buffer.len() {
        return None;
    }
    buffer.truncate(length as usize);
    String::from_utf16(&buffer).ok()
}

/// When this service is signed, the installer must have a trusted signature with the
/// same signer subject. A renewed certificate for the same publisher passes.
fn require_same_signer(staged: &Path) -> Result<(), Error> {
    let current = std::env::current_exe().map_err(|error| Error::Invalid(error.to_string()))?;
    let ours = authenticode::signer_subject(&current).map_err(Error::Invalid)?;
    let Some(ours) = ours else {
        return Ok(());
    };
    match authenticode::signer_subject(staged) {
        Ok(Some(theirs)) if theirs == ours => Ok(()),
        _ => Err(Error::Invalid(
            "The update was rejected: its Authenticode signer does not match.".to_owned(),
        )),
    }
}

/// Starts `<installer> /S` as a detached SYSTEM process. If the service still runs when
/// the installer ends, the install failed: the gate opens again and the copy is removed.
fn launch(runtime: Arc<Runtime>, staged: PathBuf) -> Result<(), Error> {
    let mut command: Vec<u16> = format!("\"{}\" /S", staged.display())
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let application = HSTRING::from(staged.as_os_str());
    let directory = HSTRING::from(staged.parent().unwrap_or(Path::new("")).as_os_str());
    let mut information = PROCESS_INFORMATION::default();
    let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    let mut started = false;
    for flags in [base | CREATE_BREAKAWAY_FROM_JOB, base] {
        // SAFETY: every buffer outlives the call; the returned handles are owned below.
        started = unsafe {
            CreateProcessW(
                &application,
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                flags,
                None,
                &directory,
                &startup,
                &mut information,
            )
        }
        .is_ok();
        if started {
            break;
        }
    }
    if !started {
        return Err(Error::Invalid(format!(
            "The update installer could not start: {}",
            windows::core::Error::from_thread().message()
        )));
    }
    drop(owned(information.hThread));
    let process = owned(information.hProcess);
    log("update installer started");
    std::thread::spawn(move || {
        // SAFETY: the process handle is owned above.
        unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), INFINITE) };
        log("update installer ended while the service still runs");
        let _ = fs::remove_file(&staged);
        runtime.end_update();
    });
    Ok(())
}
