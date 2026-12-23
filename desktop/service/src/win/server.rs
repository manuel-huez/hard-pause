//! The named pipes. Each connection carries one request and one reply.
//!
//! The main and update pipe ACLs admit SYSTEM and the enrolled user only (read and write
//! data, never "create instance"). Each client process must be an approved program, and
//! when this service is signed, it must have a trusted Authenticode signature with the
//! same signer subject.
//!
//! The admin pipe admits SYSTEM and elevated administrators, and ONLY this service
//! program as the client. Custom service controls cannot carry a refusal back to the
//! caller, so `uninstall` and `recover` use this pipe.

use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hard_pause_desktop::names::{
    control, ADMIN_ENDPOINT, APP_ENDPOINT, CALL_TIMEOUT, SERVICE_ENDPOINT,
};
use hard_pause_desktop::pipe::{PipeConnection, PipeError, CLIENT_ACCESS};
use hard_pause_desktop::security::SecurityDescriptor;
use hard_pause_engine::browser::rules_from;
use hard_pause_engine::ipc::{BrowserProcessRequest, Reply, Request};
use hard_pause_engine::Error;
use windows::core::HSTRING;
use windows::Win32::Foundation::{ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

use super::process::{self, Process};
use super::{authenticode, log, owned, updater};
use crate::enrollment::{same_path, Enrollment};
use crate::runtime::Runtime;

const MAXIMUM_CONNECTIONS: usize = 16;
const BUFFER_BYTES: u32 = 64 * 1024;
const RETRY: Duration = Duration::from_secs(5);
const CONNECT_RETRY: Duration = Duration::from_millis(100);

/// Accepts or refuses the process on the other end of a pipe.
type Admit = Arc<dyn Fn(HANDLE) -> Result<(), String> + Send + Sync>;

/// A reply, and an action to run after the client has read it.
struct Response {
    reply: Vec<u8>,
    then: Option<Box<dyn FnOnce() + Send>>,
}

impl From<Vec<u8>> for Response {
    fn from(reply: Vec<u8>) -> Self {
        Self { reply, then: None }
    }
}

type Handler = Arc<dyn Fn(&[u8]) -> Response + Send + Sync>;

/// The image path of the pipe's client process.
fn client_image(pipe: HANDLE) -> Result<String, String> {
    let mut pid = 0u32;
    // SAFETY: valid pipe handle and out pointer.
    unsafe { GetNamedPipeClientProcessId(pipe, &mut pid) }
        .map_err(|error| format!("client process unknown: {error}"))?;
    Process::open(pid, Default::default())
        .and_then(|process| process.image_path())
        .ok_or_else(|| "client image path unknown".to_owned())
}

/// A signer check for one file size and modification time.
struct CachedSigner {
    size: u64,
    modified: u64,
    result: Result<Option<String>, String>,
}

/// Checks the program on the other end of a pipe.
pub struct ClientCheck {
    enrollment: Enrollment,
    /// The signer subject of this service, when it is signed.
    signer: Option<String>,
    signers: Mutex<HashMap<String, CachedSigner>>,
}

impl ClientCheck {
    pub fn new(enrollment: Enrollment, signer: Option<String>) -> Self {
        if signer.is_none() {
            log("client_unsigned: this service is unsigned; clients are checked by path only");
        }
        Self {
            enrollment,
            signer,
            signers: Mutex::new(HashMap::new()),
        }
    }

    /// The approved client index (0 is the app) of the pipe's client process.
    fn check(&self, pipe: HANDLE) -> Result<usize, String> {
        let path = client_image(pipe)?;
        let index = self
            .enrollment
            .client_index(&path)
            .ok_or("client is not an approved program")?;
        let Some(expected) = &self.signer else {
            return Ok(index);
        };
        if self.signer_of(&path)?.as_ref() != Some(expected) {
            return Err("client signer does not match the service".to_owned());
        }
        Ok(index)
    }

    /// Cached by path, size and modification time.
    fn signer_of(&self, path: &str) -> Result<Option<String>, String> {
        let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_nanos() as u64);
        let key = path.to_lowercase();
        let mut cache = self.signers.lock().map_err(|_| "signer cache failed")?;
        if let Some(cached) = cache.get(&key) {
            if cached.size == metadata.len() && cached.modified == modified {
                return cached.result.clone();
            }
        }
        let result = authenticode::signer_subject(Path::new(path));
        cache.insert(
            key,
            CachedSigner {
                size: metadata.len(),
                modified,
                result: result.clone(),
            },
        );
        result
    }
}

/// Starts the main and update pipe servers on their own threads.
pub fn serve(runtime: Arc<Runtime>, check: Arc<ClientCheck>) {
    let sid = check.enrollment.enrolled_sid.clone();
    // Never `FILE_CREATE_PIPE_INSTANCE` for the user, so the user cannot serve this name.
    let sddl = format!("O:SYD:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;0x{CLIENT_ACCESS:x};;;{sid})");
    let main = runtime.clone();
    let (user, updating_user) = (sid.clone(), sid);
    let any_client = check.clone();
    spawn_listener(
        SERVICE_ENDPOINT,
        sddl.clone(),
        Arc::new(move |pipe| any_client.check(pipe).map(drop)),
        Arc::new(move |request: &[u8]| handle_main(&main, &user, request).into()),
    );
    spawn_listener(
        APP_ENDPOINT,
        sddl,
        Arc::new(move |pipe| match check.check(pipe)? {
            0 => Ok(()),
            _ => Err("update pipe: only the app may connect".to_owned()),
        }),
        Arc::new(move |request: &[u8]| updater::handle(&runtime, &updating_user, request).into()),
    );
}

/// Starts the admin pipe server. `removed` runs after an uninstall reply is read.
pub fn serve_admin(
    runtime: Arc<Runtime>,
    removed: impl Fn() + Clone + Send + Sync + 'static,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let exe = exe.to_string_lossy().into_owned();
    let sddl = format!("O:SYD:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;0x{CLIENT_ACCESS:x};;;BA)");
    spawn_listener(
        ADMIN_ENDPOINT,
        sddl,
        Arc::new(move |pipe| {
            if same_path(&client_image(pipe)?, &exe) {
                Ok(())
            } else {
                Err("admin pipe: the client is not the service program".to_owned())
            }
        }),
        Arc::new(move |request: &[u8]| {
            let code = <[u8; 4]>::try_from(request).map(u32::from_le_bytes);
            let (result, then): (_, Option<Box<dyn FnOnce() + Send>>) = match code {
                Ok(control::UNINSTALL) => match runtime.uninstall() {
                    Ok(()) => (Ok(()), Some(Box::new(removed.clone()))),
                    Err(code) => (Err(code), None),
                },
                Ok(control::RECOVER_UNREADABLE_STATE) => (runtime.recover(), None),
                _ => (Err(control::INVALID_REQUEST), None),
            };
            Response {
                reply: result.err().unwrap_or(0).to_le_bytes().to_vec(),
                then,
            }
        }),
    );
    Ok(())
}

fn handle_main(runtime: &Runtime, sid: &str, request: &[u8]) -> Vec<u8> {
    match Request::decode(request) {
        Err(error) => Reply::failure(&error).encode_for_wire(),
        Ok(Request::CloseUnreadableBrowser(request)) => {
            close_unreadable_browser(runtime, sid, &request).encode_for_wire()
        }
        Ok(request) => runtime.handle(&request),
    }
}

/// Closes an unreadable browser for the agent, only while browser rules apply and only in
/// the enrolled user's console session. It runs outside the runtime lock: it waits for the
/// browser to end.
fn close_unreadable_browser(
    runtime: &Runtime,
    sid: &str,
    request: &BrowserProcessRequest,
) -> Reply {
    let snapshot = match runtime.snapshot() {
        Ok(snapshot) => snapshot,
        Err(error) => return Reply::failure(&error),
    };
    if rules_from(&snapshot).is_empty() {
        return Reply::failure(&Error::Invalid(
            "Browser rules are not active, so Hard Pause does not close browsers.".to_owned(),
        ));
    }
    let session = process::console_user().and_then(|(session, token)| {
        let user = process::token_user_sid(HANDLE(token.as_raw_handle()))?;
        user.eq_ignore_ascii_case(sid).then_some(session)
    });
    let Some(session) = session else {
        return Reply::failure(&Error::Invalid(
            "The enrolled user is not signed in at the console.".to_owned(),
        ));
    };
    match process::close_browser(request, session, sid) {
        Ok(()) => Reply::success(snapshot),
        Err(error) => Reply::failure(&error),
    }
}

fn spawn_listener(name: &'static str, sddl: String, admit: Admit, handler: Handler) {
    std::thread::spawn(move || {
        let active = Arc::new(AtomicUsize::new(0));
        let mut first = true;
        // The instance that waits for the next client. It is created before a connected
        // instance is handed off, so the name always has a listening instance.
        let mut listening = None;
        loop {
            let pipe = match listening.take() {
                Some(pipe) => pipe,
                None => match create_instance(name, &sddl, first) {
                    Ok(pipe) => {
                        first = false;
                        pipe
                    }
                    Err(error) => {
                        log(&format!("{name}: {error}"));
                        std::thread::sleep(RETRY);
                        continue;
                    }
                },
            };
            if let Err(error) = connect(&pipe) {
                log(&format!("{name}: {error}"));
                std::thread::sleep(CONNECT_RETRY);
                continue;
            }
            match create_instance(name, &sddl, false) {
                Ok(next) => listening = Some(next),
                Err(error) => log(&format!("{name}: {error}")),
            }
            if active.fetch_add(1, Ordering::AcqRel) >= MAXIMUM_CONNECTIONS {
                active.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let (active, admit, handler) = (active.clone(), admit.clone(), handler.clone());
            std::thread::spawn(move || {
                serve_connection(pipe, admit.as_ref(), handler.as_ref());
                active.fetch_sub(1, Ordering::AcqRel);
            });
        }
    });
}

fn create_instance(name: &str, sddl: &str, first: bool) -> windows::core::Result<OwnedHandle> {
    let descriptor = SecurityDescriptor::from_sddl(sddl)?;
    let attributes = descriptor.attributes();
    let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: the attributes point at `descriptor`, which outlives the call.
    let handle = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name),
            FILE_FLAGS_AND_ATTRIBUTES(mode.0),
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            // The served connections plus the one that listens.
            MAXIMUM_CONNECTIONS as u32 + 1,
            BUFFER_BYTES,
            BUFFER_BYTES,
            0,
            Some(&attributes),
        )
    };
    if handle.is_invalid() {
        return Err(windows::core::Error::from_thread());
    }
    Ok(owned(handle))
}

/// Waits for a client to connect.
fn connect(pipe: &OwnedHandle) -> windows::core::Result<()> {
    // SAFETY: plain Win32 call; the event is owned below.
    let event = owned(unsafe { CreateEventW(None, true, false, None) }?);
    let handle = HANDLE(pipe.as_raw_handle());
    let mut overlapped = OVERLAPPED {
        hEvent: HANDLE(event.as_raw_handle()),
        ..Default::default()
    };
    // SAFETY: `overlapped` stays in place until the connection completes below.
    unsafe {
        match ConnectNamedPipe(handle, Some(&mut overlapped)) {
            Ok(()) => return Ok(()),
            Err(error) if error.code() == ERROR_PIPE_CONNECTED.to_hresult() => return Ok(()),
            Err(error) if error.code() == ERROR_IO_PENDING.to_hresult() => {}
            Err(error) => return Err(error),
        }
        if WaitForSingleObject(overlapped.hEvent, INFINITE) != WAIT_OBJECT_0 {
            return Err(windows::core::Error::from_thread());
        }
        let mut transferred = 0u32;
        GetOverlappedResult(handle, &overlapped, &mut transferred, false)
    }
}

fn serve_connection(
    pipe: OwnedHandle,
    admit: &dyn Fn(HANDLE) -> Result<(), String>,
    handler: &dyn Fn(&[u8]) -> Response,
) {
    let connection = match PipeConnection::new(pipe) {
        Ok(connection) => connection,
        Err(error) => return log(&format!("pipe: {error}")),
    };
    if let Err(error) = admit(connection.handle()) {
        return log(&format!("rejected client: {error}"));
    }
    let deadline = Instant::now() + CALL_TIMEOUT;
    let response = match connection.read_frame(deadline, CALL_TIMEOUT) {
        Ok(request) => handler(&request),
        Err(PipeError::TooLarge) => Reply::failure(&Error::RequestTooLarge)
            .encode_for_wire()
            .into(),
        Err(_) => return,
    };
    let deadline = Instant::now() + CALL_TIMEOUT;
    if connection
        .write_frame(&response.reply, deadline, CALL_TIMEOUT)
        .is_ok()
    {
        connection.wait_for_close(deadline);
    }
    if let Some(then) = response.then {
        then();
    }
}
