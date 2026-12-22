//! `enrollment-v1.json`: the one user that the service accepts.

use std::ffi::CStr;
use std::path::{Path, PathBuf};

use hard_pause_desktop::names::ENROLLMENT_FILE;
use serde::{Deserialize, Serialize};

use super::files;

const SCHEMA_VERSION: i64 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Enrollment {
    schema_version: i64,
    #[serde(rename = "enrolledUID")]
    pub uid: u32,
}

impl Enrollment {
    pub fn new(uid: u32) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            uid,
        }
    }

    pub fn name(&self) -> Option<String> {
        self.account().map(|(name, _)| name)
    }

    pub fn home(&self) -> Option<PathBuf> {
        self.account().map(|(_, home)| home.into())
    }

    fn account(&self) -> Option<(String, String)> {
        // SAFETY: an all-zero record is valid; the strings point into `buffer` and are
        // copied before it ends.
        unsafe {
            let mut record: libc::passwd = std::mem::zeroed();
            let mut buffer = [0 as libc::c_char; 4096];
            let mut found = std::ptr::null_mut();
            libc::getpwuid_r(
                self.uid,
                &mut record,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            );
            if found.is_null() {
                return None;
            }
            let text = |value| CStr::from_ptr(value).to_str().ok().map(str::to_owned);
            Some((text(record.pw_name)?, text(record.pw_dir)?))
        }
    }
}

/// `Err` when the file is missing, damaged or names no user.
pub fn read(data_dir: &Path) -> Result<Enrollment, String> {
    find(data_dir)?.ok_or_else(|| "the enrollment file is missing".to_owned())
}

pub fn find(data_dir: &Path) -> Result<Option<Enrollment>, String> {
    let Some(data) = files::read_protected(&data_dir.join(ENROLLMENT_FILE), 128 * 1024)
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    let enrollment: Enrollment = serde_json::from_slice(&data)
        .map_err(|error| format!("the enrollment file is invalid: {error}"))?;
    if enrollment.schema_version != SCHEMA_VERSION || enrollment.uid == 0 {
        return Err("the enrollment file is not supported".to_owned());
    }
    Ok(Some(enrollment))
}

pub fn write(data_dir: &Path, enrollment: &Enrollment) -> Result<(), String> {
    serde_json::to_vec(enrollment)
        .map_err(|error| error.to_string())
        .and_then(|data| {
            files::write_atomic(&data_dir.join(ENROLLMENT_FILE), &data)
                .map_err(|error| error.to_string())
        })
}
