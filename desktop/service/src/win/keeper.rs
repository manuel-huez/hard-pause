//! Keeps the app (the browser agent) running in the enrolled user's console session
//! while browser rules apply, and once after an installation or update, which closes it.
//! Checks every 10 seconds and when a session changes.

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
};

use super::process::{console_user, runs_in_session};
use super::{log, owned};
use crate::runtime::Runtime;
use crate::wake::Wake;
use hard_pause_desktop::security::token_user_sid;

const INTERVAL: Duration = Duration::from_secs(10);

pub fn spawn(
    runtime: Arc<Runtime>,
    app: String,
    enrolled_sid: String,
    wake: Arc<Wake>,
    mut installed: bool,
) {
    std::thread::spawn(move || loop {
        wake.wait(INTERVAL);
        if !installed && !runtime.browser_rules_apply() {
            continue;
        }
        let Some((session, token)) = console_user() else {
            continue;
        };
        let token_handle = HANDLE(token.as_raw_handle());
        let enrolled =
            token_user_sid(token_handle).is_some_and(|sid| sid.eq_ignore_ascii_case(&enrolled_sid));
        if !enrolled {
            continue;
        }
        installed = false;
        let runs = runs_in_session(&app, session).unwrap_or_else(|error| {
            log(&format!("the running programs are unknown: {error}"));
            false
        });
        if runs {
            continue;
        }
        match launch(&token, &app) {
            Ok(()) => log("started the app for browser checks"),
            Err(error) => log(&format!("could not start the app: {error}")),
        }
    });
}

fn launch(token: &OwnedHandle, app: &str) -> windows::core::Result<()> {
    let token = HANDLE(token.as_raw_handle());
    let mut command: Vec<u16> = format!("\"{app}\" --background")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut desktop: Vec<u16> = "winsta0\\default".encode_utf16().chain(Some(0)).collect();
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop.as_mut_ptr()),
        ..Default::default()
    };
    let directory = HSTRING::from(Path::new(app).parent().unwrap_or(Path::new("")).as_os_str());
    let mut environment: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut information = PROCESS_INFORMATION::default();
    // SAFETY: every buffer outlives the calls; the environment block and the process
    // handles are released below.
    unsafe {
        CreateEnvironmentBlock(&mut environment, Some(token), false)?;
        let result = CreateProcessAsUserW(
            Some(token),
            &HSTRING::from(app),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT,
            Some(environment),
            &directory,
            &startup,
            &mut information,
        );
        let _ = DestroyEnvironmentBlock(environment);
        result?;
    }
    drop(owned(information.hThread));
    drop(owned(information.hProcess));
    Ok(())
}
