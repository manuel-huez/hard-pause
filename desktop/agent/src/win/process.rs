//! Process identity, rights and windows.

use std::sync::OnceLock;

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
};

use crate::ProcessIdentity;

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Process(OwnedHandle);

impl Process {
    fn open(pid: u32) -> Option<Self> {
        // SAFETY: plain Win32 call; the handle is owned by the returned value.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .ok()
            .map(|handle| Self(OwnedHandle(handle)))
    }

    fn handle(&self) -> HANDLE {
        self.0 .0
    }

    fn identity(&self, pid: u32) -> Option<ProcessIdentity> {
        let mut buffer = vec![0u16; 32_768];
        let mut size = u32::try_from(buffer.len()).ok()?;
        let mut created = FILETIME::default();
        let mut unused = [FILETIME::default(); 3];
        // SAFETY: the buffers outlive the calls and their sizes are passed in.
        unsafe {
            QueryFullProcessImageNameW(
                self.handle(),
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
            .ok()?;
            let [exit, kernel, user] = &mut unused;
            GetProcessTimes(self.handle(), &mut created, exit, kernel, user).ok()?;
        }
        buffer.truncate(usize::try_from(size).ok()?);
        Some(ProcessIdentity {
            pid,
            created: (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
            image_path: String::from_utf16(&buffer).ok()?,
        })
    }

    /// True when the process runs with a higher integrity level than this one, or when its
    /// token cannot be read at all (for example an elevated process).
    fn has_higher_rights(&self) -> bool {
        match (integrity(self.handle()), own_integrity()) {
            (Some(theirs), Some(ours)) => theirs > ours,
            _ => true,
        }
    }
}

fn integrity(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: the token handle is closed below; buffers are sized by the first call.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let token = OwnedHandle(token);
        let mut size = 0u32;
        let _ = GetTokenInformation(token.0, TokenIntegrityLevel, None, 0, &mut size);
        let mut buffer = vec![0u64; usize::try_from(size).ok()?.div_ceil(8)];
        GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            size,
            &mut size,
        )
        .ok()?;
        let label = &*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let sid = label.Label.Sid;
        let count = u32::from(*GetSidSubAuthorityCount(sid));
        Some(*GetSidSubAuthority(sid, count.checked_sub(1)?))
    }
}

fn own_integrity() -> Option<u32> {
    static OWN: OnceLock<Option<u32>> = OnceLock::new();
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing.
    *OWN.get_or_init(|| integrity(unsafe { GetCurrentProcess() }))
}

pub(crate) fn window_process(window: HWND) -> Option<ProcessIdentity> {
    let mut pid = 0u32;
    // SAFETY: plain Win32 call with a valid out pointer.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    Process::open(pid)?.identity(pid)
}

pub(crate) fn is_running(identity: &ProcessIdentity) -> bool {
    Process::open(identity.pid)
        .and_then(|process| process.identity(identity.pid))
        .is_some_and(|current| current == *identity)
}

pub(crate) fn has_higher_rights(identity: &ProcessIdentity) -> bool {
    Process::open(identity.pid).is_some_and(|process| {
        process.identity(identity.pid).as_ref() == Some(identity) && process.has_higher_rights()
    })
}

/// When Windows stops the listing early, the windows found so far are returned and the
/// failure is logged: a blocked page in one of them must still be closed.
fn visible_windows() -> Vec<HWND> {
    unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` points to the vector below for the duration of EnumWindows.
        unsafe {
            let owned = GetWindow(window, GW_OWNER).is_ok_and(|owner| !owner.is_invalid());
            if IsWindowVisible(window).as_bool() && !owned {
                (*(list.0 as *mut Vec<HWND>)).push(window);
            }
        }
        true.into()
    }
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `windows`, which outlives the call.
    let listed = unsafe {
        EnumWindows(
            Some(collect),
            LPARAM(&mut windows as *mut Vec<HWND> as isize),
        )
    };
    if let Err(error) = listed {
        eprintln!("Hard Pause could not list every window: {error}");
    }
    windows
}

/// Processes that own a visible top-level window. Child processes without windows, such
/// as sandboxed renderers, are never included.
pub(crate) fn window_owners() -> Vec<ProcessIdentity> {
    let mut owners: Vec<ProcessIdentity> = visible_windows()
        .into_iter()
        .filter_map(window_process)
        .collect();
    owners.sort_by_key(|identity| (identity.created, identity.pid));
    owners.dedup();
    owners
}
