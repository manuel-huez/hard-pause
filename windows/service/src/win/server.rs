//! The two named pipes. Each connection carries one request and one reply.
//!
//! The pipe ACL admits SYSTEM and the enrolled user only (read and write data, never
//! "create instance"). Each client process must be an approved program, and when this
//! service is signed, it must have a trusted Authenticode signature with the same signer
//! subject.

use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hard_pause_engine::ipc::{Reply, Request};
use hard_pause_engine::Error;
use hard_pause_windows::names::{CALL_TIMEOUT, PIPE_NAME, UPDATES_PIPE_NAME};
use hard_pause_windows::pipe::{PipeConnection, PipeError, CLIENT_ACCESS};
use hard_pause_windows::security::SecurityDescriptor;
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

use super::process::Process;
use super::runtime::Runtime;
use super::{authenticode, log, owned, updater};
use crate::enrollment::Enrollment;

const MAXIMUM_CONNECTIONS: usize = 16;
const BUFFER_BYTES: u32 = 64 * 1024;
const RETRY: Duration = Duration::from_secs(5);
const CONNECT_RETRY: Duration = Duration::from_millis(100);

/// Which approved clients a pipe accepts.
#[derive(Clone, Copy)]
enum Audience {
    AnyClient,
    AppOnly,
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
        let mut pid = 0u32;
        // SAFETY: valid pipe handle and out pointer.
        unsafe { GetNamedPipeClientProcessId(pipe, &mut pid) }
            .map_err(|error| format!("client process unknown: {error}"))?;
        let path = Process::open(pid, Default::default())
            .and_then(|process| process.image_path())
            .ok_or("client image path unknown")?;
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

/// Starts both pipe servers on their own threads.
pub fn serve(runtime: Arc<Runtime>, check: Arc<ClientCheck>) {
    let sid = check.enrollment.enrolled_sid.clone();
    // Never `FILE_CREATE_PIPE_INSTANCE` for the user, so the user cannot serve this name.
    let sddl = format!("O:SYD:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;0x{CLIENT_ACCESS:x};;;{sid})");
    let main = runtime.clone();
    spawn_listener(
        PIPE_NAME,
        sddl.clone(),
        Audience::AnyClient,
        check.clone(),
        Arc::new(move |request: &[u8]| handle_main(&main, request)),
    );
    spawn_listener(
        UPDATES_PIPE_NAME,
        sddl,
        Audience::AppOnly,
        check,
        Arc::new(move |request: &[u8]| updater::handle(&runtime, request)),
    );
}

fn handle_main(runtime: &Runtime, request: &[u8]) -> Vec<u8> {
    match Request::decode(request) {
        Err(error) => Reply::failure(&error).encode_for_wire(),
        Ok(Request::Protected(request)) => runtime.perform(&request).encode_for_wire(),
        Ok(Request::BrowserProtection(request)) => runtime.browser_protection(&request),
        Ok(Request::CloseUnreadableBrowser(request)) => {
            runtime.close_unreadable_browser(&request).encode_for_wire()
        }
    }
}

type Handler = Arc<dyn Fn(&[u8]) -> Vec<u8> + Send + Sync>;

fn spawn_listener(
    name: &'static str,
    sddl: String,
    audience: Audience,
    check: Arc<ClientCheck>,
    handler: Handler,
) {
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
            let (active, check, handler) = (active.clone(), check.clone(), handler.clone());
            std::thread::spawn(move || {
                serve_connection(pipe, audience, &check, handler.as_ref());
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
    audience: Audience,
    check: &ClientCheck,
    handler: &dyn Fn(&[u8]) -> Vec<u8>,
) {
    let connection = match PipeConnection::new(pipe) {
        Ok(connection) => connection,
        Err(error) => return log(&format!("pipe: {error}")),
    };
    match check.check(connection.handle()) {
        Ok(0) => {}
        Ok(_) if matches!(audience, Audience::AnyClient) => {}
        Ok(_) => return log("update pipe: only the app may connect"),
        Err(error) => return log(&format!("rejected client: {error}")),
    }
    let deadline = Instant::now() + CALL_TIMEOUT;
    let reply = match connection.read_frame(deadline, CALL_TIMEOUT) {
        Ok(request) => handler(&request),
        Err(PipeError::TooLarge) => Reply::failure(&Error::RequestTooLarge).encode_for_wire(),
        Err(_) => return,
    };
    let deadline = Instant::now() + CALL_TIMEOUT;
    if connection
        .write_frame(&reply, deadline, CALL_TIMEOUT)
        .is_ok()
    {
        connection.wait_for_close(deadline);
    }
}
