//! Process identity.

use std::ffi::CStr;
use std::mem::{size_of, zeroed};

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
