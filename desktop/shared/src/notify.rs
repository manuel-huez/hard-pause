//! Darwin notifications: named signals without data. Any program can post them, so a
//! listener must only fetch again or show a window.

use std::ffi::{c_char, c_int, CString};
use std::io::Read as _;
use std::os::fd::FromRawFd as _;

extern "C" {
    fn notify_post(name: *const c_char) -> u32;
    fn notify_register_file_descriptor(
        name: *const c_char,
        fd: *mut c_int,
        flags: c_int,
        token: *mut c_int,
    ) -> u32;
}

pub fn post(name: &str) {
    if let Ok(name) = CString::new(name) {
        // SAFETY: a valid C string.
        unsafe { notify_post(name.as_ptr()) };
    }
}

/// Calls `changed` for each post of `name`. Blocks; returns only when the system refuses
/// or ends the registration.
pub fn watch(name: &str, changed: impl Fn()) {
    let Ok(name) = CString::new(name) else { return };
    let (mut fd, mut token) = (-1, 0);
    // SAFETY: valid C string and out pointers.
    if unsafe { notify_register_file_descriptor(name.as_ptr(), &mut fd, 0, &mut token) } != 0 {
        return;
    }
    // SAFETY: the call above opened this descriptor for us.
    let mut signals = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut value = [0u8; 4];
    while signals.read_exact(&mut value).is_ok() {
        changed();
    }
}
