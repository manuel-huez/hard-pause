//! Windows-only pieces: the service install with one administrator approval, the service
//! presence check, the rules-changed event, the taskbar theme and the browser message.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;

use hard_pause_windows::names::{RULES_CHANGED_EVENT, SERVICE_NAME};
use hard_pause_windows::security::is_owned_by_system;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    LocalFree, ERROR_CANCELLED, ERROR_SERVICE_DOES_NOT_EXIST, HANDLE, HLOCAL, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, SE_KERNEL_OBJECT};
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenEventW, OpenProcessToken, WaitForSingleObject,
    INFINITE, SYNCHRONIZATION_READ_CONTROL, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, SW_HIDE,
};

use crate::service::HostError;

/// True when the taskbar uses the light theme. A missing value means a dark taskbar, as on
/// Windows 10 before the light theme.
pub fn light_taskbar() -> bool {
    let mut value = 0u32;
    let mut size = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
    // SAFETY: the output buffer is a u32 and `size` gives its length.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&raw mut size),
        )
    };
    result.is_ok() && value == 1
}

/// Shows a message in the center of the screen, above other windows. Blocks until the user
/// closes it.
pub fn show_browser_notice(browser: &str) {
    let text = HSTRING::from(format!(
        "Hard Pause cannot check pages in {browser}.\n\nSome website rules may not work there. \
         Your plan is still active. Use another browser."
    ));
    // SAFETY: plain Win32 call; both strings live until it returns.
    unsafe {
        MessageBoxW(
            None,
            &text,
            w!("Hard Pause"),
            MB_OK | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

/// False only when the service manager says the service does not exist.
pub fn service_installed() -> bool {
    // SAFETY: plain Win32 calls; both handles are closed below.
    unsafe {
        let Ok(manager) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else {
            return true;
        };
        let result = OpenServiceW(manager, &HSTRING::from(SERVICE_NAME), SERVICE_QUERY_STATUS);
        let installed = match result {
            Ok(service) => {
                let _ = CloseServiceHandle(service);
                true
            }
            Err(error) => error.code() != ERROR_SERVICE_DOES_NOT_EXIST.to_hresult(),
        };
        let _ = CloseServiceHandle(manager);
        installed
    }
}

/// The SID of the user running the app, such as `S-1-5-21-...`.
fn current_user_sid() -> Option<String> {
    // SAFETY: buffers are sized by the first call; the token and string are freed below.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let token = OwnedHandle::from_raw_handle(token.0);
        let token = HANDLE(token.as_raw_handle());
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

const INSTALL_FAILED: &str =
    "Installation did not finish. Your saved blocks were not reset. Try again or check Developer details.";

/// Runs `hard-pause-service.exe install --enroll-sid <user> --client <app> --client <cli>`
/// with one administrator approval and waits for it. A declined approval is `cancelled`.
pub fn install_service(service: &Path, app: &Path, cli: &Path) -> Result<(), HostError> {
    for file in [service, app, cli] {
        if !file.is_file() {
            return Err(HostError::new(
                "installer_missing",
                "The installer is missing from this app. Download a complete copy of Hard Pause.",
            ));
        }
    }
    let sid = current_user_sid().ok_or_else(|| HostError::new("install_failed", INSTALL_FAILED))?;
    // Install paths never contain quotes, so quoting each path is enough.
    let parameters = HSTRING::from(format!(
        "install --enroll-sid {sid} --client \"{}\" --client \"{}\"",
        app.display(),
        cli.display()
    ));
    let file = HSTRING::from(service.as_os_str());
    let verb = HSTRING::from("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: the strings outlive the call; the process handle is owned below.
    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        return Err(if error.code() == ERROR_CANCELLED.to_hresult() {
            HostError::new("cancelled", "The administrator approval was declined.")
        } else {
            HostError::new("install_failed", format!("{INSTALL_FAILED} ({error})"))
        });
    }
    if info.hProcess.is_invalid() {
        return Err(HostError::new("install_failed", INSTALL_FAILED));
    }
    // SAFETY: SEE_MASK_NOCLOSEPROCESS hands the process handle to us.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess.0) };
    let process = HANDLE(process.as_raw_handle());
    let mut code = 1u32;
    // SAFETY: the process handle is valid until `process` drops.
    unsafe {
        WaitForSingleObject(process, INFINITE);
        GetExitCodeProcess(process, &mut code)
            .map_err(|_| HostError::new("install_failed", INSTALL_FAILED))?;
    }
    if code == 0 {
        Ok(())
    } else {
        Err(HostError::new(
            "install_failed",
            format!("{INSTALL_FAILED} (exit code {code})"),
        ))
    }
}

/// Calls `changed` each time the service pulses `Global\HardPause.RulesChanged`. Never
/// returns. The event is opened again every few seconds, so a restarted service is seen.
/// An event that LocalSystem does not own was made by another program and is ignored.
pub fn watch_rules_changed(changed: impl Fn()) -> ! {
    let name = HSTRING::from(RULES_CHANGED_EVENT);
    loop {
        // SAFETY: plain Win32 call; the handle is owned below.
        let opened = unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE | SYNCHRONIZATION_READ_CONTROL,
                false,
                &name,
            )
        }
        // SAFETY: OpenEventW returned a new handle that nothing else owns.
        .map(|event| unsafe { OwnedHandle::from_raw_handle(event.0) })
        .ok()
        .filter(|event| is_owned_by_system(HANDLE(event.as_raw_handle()), SE_KERNEL_OBJECT));
        match opened {
            Some(event) => {
                // SAFETY: the handle is valid until `event` drops.
                let signalled =
                    unsafe { WaitForSingleObject(HANDLE(event.as_raw_handle()), 5_000) };
                if signalled == WAIT_OBJECT_0 {
                    changed();
                    // A manual-reset event may stay set briefly; do not spin on it.
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
            None => std::thread::sleep(Duration::from_secs(5)),
        }
    }
}
