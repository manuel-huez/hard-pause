//! Process identity, sessions and the user's token.

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::time::Duration;

use hard_pause_engine::ipc::BrowserProcessRequest;
use hard_pause_engine::Error;
use windows::core::PWSTR;
use windows::Win32::Foundation::{LocalFree, FILETIME, HANDLE, HLOCAL, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSGetActiveConsoleSessionId, WTSQueryUserToken,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, TerminateProcess,
    WaitForSingleObject, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

use super::owned;
use crate::enrollment::same_path;

const TERMINATE_WAIT: Duration = Duration::from_secs(1);

pub struct Process(OwnedHandle);

impl Process {
    pub fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Option<Self> {
        // SAFETY: plain Win32 call; the handle is owned by the result.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | access, false, pid) }
            .ok()
            .map(|handle| Self(owned(handle)))
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub fn image_path(&self) -> Option<String> {
        let mut buffer = vec![0u16; 32_768];
        let mut size = buffer.len() as u32;
        // SAFETY: the buffer outlives the call and its size is passed in.
        unsafe {
            QueryFullProcessImageNameW(
                self.handle(),
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
        }
        .ok()?;
        buffer.truncate(size as usize);
        String::from_utf16(&buffer).ok()
    }

    /// The SID of the user the process runs as.
    pub fn user_sid(&self) -> Option<String> {
        let mut token = HANDLE::default();
        // SAFETY: valid process handle and out pointer; the token is owned below.
        unsafe { OpenProcessToken(self.handle(), TOKEN_QUERY, &mut token) }.ok()?;
        let token = owned(token);
        token_user_sid(HANDLE(token.as_raw_handle()))
    }

    /// Creation time as a FILETIME value.
    pub fn created(&self) -> Option<u64> {
        let mut times = [FILETIME::default(); 4];
        let [created, exit, kernel, user] = &mut times;
        // SAFETY: valid out pointers.
        unsafe { GetProcessTimes(self.handle(), created, exit, kernel, user) }.ok()?;
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

pub fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: valid out pointer.
    unsafe { ProcessIdToSessionId(pid, &mut session) }
        .ok()
        .map(|()| session)
}

/// The console session and its signed-in user's primary token, if someone is signed in.
pub fn console_user() -> Option<(u32, OwnedHandle)> {
    // SAFETY: plain Win32 calls; the token is owned below.
    unsafe {
        let session = WTSGetActiveConsoleSessionId();
        if session == u32::MAX {
            return None;
        }
        let mut token = HANDLE::default();
        WTSQueryUserToken(session, &mut token).ok()?;
        Some((session, owned(token)))
    }
}

/// The user SID of a token as a string, such as `S-1-5-21-...`.
pub fn token_user_sid(token: HANDLE) -> Option<String> {
    // SAFETY: buffers are sized by the first call; the string is freed below.
    unsafe {
        let mut size = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size,
            &mut size,
        )
        .ok()?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

/// True if a process with this image path runs in `session`.
pub fn runs_in_session(path: &str, session: u32) -> bool {
    let file_name = path.rsplit('\\').next().unwrap_or(path).to_lowercase();
    // SAFETY: plain Win32 calls; the snapshot handle is owned below.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return false;
    };
    let snapshot = owned(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: valid snapshot and entry.
    let mut next = unsafe { Process32FirstW(HANDLE(snapshot.as_raw_handle()), &mut entry) };
    while next.is_ok() {
        let length = entry
            .szExeFile
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(0);
        let name = String::from_utf16_lossy(&entry.szExeFile[..length]).to_lowercase();
        if name == file_name
            && session_of(entry.th32ProcessID) == Some(session)
            && Process::open(entry.th32ProcessID, PROCESS_ACCESS_RIGHTS(0))
                .and_then(|process| process.image_path())
                .is_some_and(|image| same_path(&image, path))
        {
            return true;
        }
        // SAFETY: as above.
        next = unsafe { Process32NextW(HANDLE(snapshot.as_raw_handle()), &mut entry) };
    }
    false
}

/// Terminates a browser the user agent could not close. The process must still have the
/// same ID, creation time and image path, be a known browser, run in `session` and run
/// as the user `sid`. Returns once the process is gone. A service cannot post `WM_CLOSE`
/// across sessions, so this ends the process directly.
pub fn close_browser(
    request: &BrowserProcessRequest,
    session: u32,
    sid: &str,
) -> Result<(), Error> {
    if hard_pause_agent::known_browser_name(&request.image_path).is_none() {
        return Err(Error::Invalid(
            "The process is not a known browser.".to_owned(),
        ));
    }
    let Some(process) = Process::open(request.pid, PROCESS_SYNCHRONIZE | PROCESS_TERMINATE) else {
        return Ok(());
    };
    let same = process.created() == Some(request.created)
        && process
            .image_path()
            .is_some_and(|path| same_path(&path, &request.image_path));
    if !same {
        return Ok(());
    }
    let user = process.user_sid();
    if session_of(request.pid) != Some(session)
        || !user.is_some_and(|user| user.eq_ignore_ascii_case(sid))
    {
        return Err(Error::Invalid(
            "The browser does not run as the enrolled user in their session.".to_owned(),
        ));
    }
    // SAFETY: the handle was verified to belong to the same process just above.
    unsafe { TerminateProcess(process.handle(), 1) }.map_err(|error| {
        Error::EnforcementFailed(format!(
            "the browser could not be closed: {}",
            error.message()
        ))
    })?;
    // SAFETY: the handle has SYNCHRONIZE access.
    let millis = TERMINATE_WAIT.as_millis() as u32;
    if unsafe { WaitForSingleObject(process.handle(), millis) } == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(Error::EnforcementFailed(
            "the browser did not close in time".to_owned(),
        ))
    }
}
