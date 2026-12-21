//! Framed messages over an overlapped named pipe, with deadlines on every transfer.
//! Each message is a u32 little-endian length and that many JSON bytes (at most 1 MiB).

use std::fmt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};

use hard_pause_engine::ipc;
use windows::core::HSTRING;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::SE_KERNEL_OBJECT;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::security::is_owned_by_system;

/// Read and write data, read attributes, read control and synchronize: exactly what the
/// service grants the enrolled user on its pipes.
pub const CLIENT_ACCESS: u32 = 0x0012_0083;

#[derive(Debug)]
pub enum PipeError {
    /// The service is not running, or it refused this user.
    Unavailable(String),
    TimedOut(Duration),
    /// The pipe is not owned by SYSTEM, so it does not belong to the service.
    Untrusted,
    /// The other side closed the pipe or sent an incomplete message.
    Closed,
    TooLarge,
    Io(windows::core::Error),
}

impl fmt::Display for PipeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => f.write_str(message),
            Self::TimedOut(timeout) => write!(
                f,
                "The Hard Pause service did not respond within {} seconds.",
                timeout.as_secs()
            ),
            Self::Untrusted => f.write_str("The Hard Pause service could not be verified."),
            Self::Closed | Self::TooLarge => {
                f.write_str("The Hard Pause service returned an invalid response.")
            }
            Self::Io(error) => write!(f, "The Hard Pause service connection failed: {error}"),
        }
    }
}

impl std::error::Error for PipeError {}

/// Sends one request and returns the reply bytes. Verifies that SYSTEM owns the pipe.
pub fn call(pipe_name: &str, request: &[u8], timeout: Duration) -> Result<Vec<u8>, PipeError> {
    let deadline = Instant::now() + timeout;
    let name = HSTRING::from(pipe_name);
    let handle = loop {
        // SAFETY: plain Win32 call; the handle is owned below.
        let result = unsafe {
            CreateFileW(
                &name,
                CLIENT_ACCESS,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                None,
            )
        };
        match result {
            Ok(handle) => break handle,
            Err(error) if error.code() == ERROR_PIPE_BUSY.to_hresult() => {
                let remaining = remaining_millis(deadline);
                if remaining == 0 {
                    return Err(PipeError::TimedOut(timeout));
                }
                // SAFETY: plain Win32 call.
                let _ = unsafe { WaitNamedPipeW(&name, remaining) };
            }
            Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {
                return Err(PipeError::Unavailable(
                    "The Hard Pause service is not running.".to_owned(),
                ))
            }
            Err(error) if error.code() == ERROR_ACCESS_DENIED.to_hresult() => {
                return Err(PipeError::Unavailable(
                    "The Hard Pause service does not accept requests from this user.".to_owned(),
                ))
            }
            Err(error) => return Err(PipeError::Io(error)),
        }
    };
    // SAFETY: CreateFileW returned a new handle that nothing else owns.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    if !is_owned_by_system(HANDLE(handle.as_raw_handle()), SE_KERNEL_OBJECT) {
        return Err(PipeError::Untrusted);
    }
    let connection = PipeConnection::new(handle)?;
    connection.write_frame(request, deadline, timeout)?;
    connection.read_frame(deadline, timeout)
}

/// One end of a connected pipe opened with `FILE_FLAG_OVERLAPPED`.
pub struct PipeConnection {
    handle: OwnedHandle,
    event: OwnedHandle,
}

impl PipeConnection {
    pub fn new(handle: OwnedHandle) -> Result<Self, PipeError> {
        // SAFETY: plain Win32 call; the event is owned below.
        let event = unsafe { CreateEventW(None, true, false, None) }.map_err(PipeError::Io)?;
        Ok(Self {
            handle,
            // SAFETY: CreateEventW returned a new handle that nothing else owns.
            event: unsafe { OwnedHandle::from_raw_handle(event.0) },
        })
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.handle.as_raw_handle())
    }

    /// `timeout` only names the limit in the error.
    pub fn read_frame(&self, deadline: Instant, timeout: Duration) -> Result<Vec<u8>, PipeError> {
        let mut header = [0u8; 4];
        self.read_exact(&mut header, deadline, timeout)?;
        let length = ipc::frame_length(header).map_err(|_| PipeError::TooLarge)?;
        let mut body = vec![0u8; length];
        self.read_exact(&mut body, deadline, timeout)?;
        Ok(body)
    }

    pub fn write_frame(
        &self,
        payload: &[u8],
        deadline: Instant,
        timeout: Duration,
    ) -> Result<(), PipeError> {
        let framed = ipc::frame(payload).map_err(|_| PipeError::TooLarge)?;
        let mut written = 0;
        while written < framed.len() {
            let chunk = &framed[written..];
            written += self.transfer(deadline, timeout, |overlapped| {
                // SAFETY: the buffer and OVERLAPPED outlive the I/O; `transfer` waits for it.
                unsafe { WriteFile(self.handle(), Some(chunk), None, Some(overlapped)) }
            })?;
        }
        Ok(())
    }

    /// Waits until the other side closes the pipe, so that a reply is read before the
    /// server disconnects. Extra bytes from the client end the wait as well.
    pub fn wait_for_close(&self, deadline: Instant) {
        let mut byte = [0u8; 1];
        let _ = self.read_exact(&mut byte, deadline, Duration::ZERO);
    }

    fn read_exact(
        &self,
        buffer: &mut [u8],
        deadline: Instant,
        timeout: Duration,
    ) -> Result<(), PipeError> {
        let mut filled = 0;
        while filled < buffer.len() {
            let chunk = &mut buffer[filled..];
            let read = self.transfer(deadline, timeout, |overlapped| {
                // SAFETY: the buffer and OVERLAPPED outlive the I/O; `transfer` waits for it.
                unsafe { ReadFile(self.handle(), Some(chunk), None, Some(overlapped)) }
            })?;
            if read == 0 {
                return Err(PipeError::Closed);
            }
            filled += read;
        }
        Ok(())
    }

    /// Starts one overlapped operation and waits for it until `deadline`, then cancels it.
    fn transfer(
        &self,
        deadline: Instant,
        timeout: Duration,
        start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> Result<usize, PipeError> {
        let event = HANDLE(self.event.as_raw_handle());
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        // SAFETY: the event handle is owned by self.
        unsafe { ResetEvent(event) }.map_err(PipeError::Io)?;
        match start(&mut overlapped) {
            Ok(()) => {}
            Err(error) if error.code() == ERROR_IO_PENDING.to_hresult() => {}
            Err(error) => return Err(map_error(error)),
        }
        let mut transferred = 0u32;
        // SAFETY: `overlapped` stays in place until the operation completes or is cancelled
        // and finished below.
        unsafe {
            if WaitForSingleObject(event, remaining_millis(deadline)) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(self.handle(), Some(&overlapped));
                let _ = GetOverlappedResult(self.handle(), &overlapped, &mut transferred, true);
                return Err(PipeError::TimedOut(timeout));
            }
            GetOverlappedResult(self.handle(), &overlapped, &mut transferred, false)
                .map_err(map_error)?;
        }
        Ok(transferred as usize)
    }
}

fn map_error(error: windows::core::Error) -> PipeError {
    let closed = [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, ERROR_NO_DATA];
    if closed.iter().any(|code| error.code() == code.to_hresult()) {
        PipeError::Closed
    } else {
        PipeError::Io(error)
    }
}

fn remaining_millis(deadline: Instant) -> u32 {
    let remaining = deadline.saturating_duration_since(Instant::now());
    u32::try_from(remaining.as_millis()).unwrap_or(u32::MAX)
}
