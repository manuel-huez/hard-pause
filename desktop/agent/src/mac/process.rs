//! Process identity.

use std::ffi::CStr;
use std::mem::{size_of, zeroed};
use std::thread;
use std::time::{Duration, Instant};

use crate::ProcessIdentity;

pub(crate) fn identity(pid: i32) -> Option<ProcessIdentity> {
    // SAFETY: the buffers outlive the calls and their sizes are passed in.
    unsafe {
        let mut info: libc::proc_bsdinfo = zeroed();
        let size = i32::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
        let read = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size);
        if read != size || info.pbi_uid != libc::geteuid() {
            return None;
        }
        let mut path = vec![0u8; usize::try_from(libc::PROC_PIDPATHINFO_MAXSIZE).ok()?];
        let length = libc::proc_pidpath(
            pid,
            path.as_mut_ptr().cast(),
            u32::try_from(path.len()).ok()?,
        );
        if length <= 0 {
            return None;
        }
        Some(ProcessIdentity {
            pid: u32::try_from(pid).ok()?,
            created: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
            image_path: CStr::from_bytes_until_nul(&path)
                .ok()?
                .to_string_lossy()
                .into_owned(),
        })
    }
}

pub(crate) fn pid(process: &ProcessIdentity) -> i32 {
    i32::try_from(process.pid).unwrap_or(-1)
}

pub(crate) fn is_running(process: &ProcessIdentity) -> bool {
    identity(pid(process)).as_ref() == Some(process)
}

/// Asks the process to end, then forces it.
pub(crate) fn terminate(process: &ProcessIdentity) -> bool {
    for (signal, wait) in [(libc::SIGTERM, 250), (libc::SIGKILL, 1_000)] {
        if !is_running(process) {
            return true;
        }
        // SAFETY: plain system call on the process verified just before.
        if unsafe { libc::kill(pid(process), signal) } != 0 {
            return false;
        }
        let deadline = Instant::now() + Duration::from_millis(wait);
        while Instant::now() < deadline {
            if !is_running(process) {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    !is_running(process)
}
