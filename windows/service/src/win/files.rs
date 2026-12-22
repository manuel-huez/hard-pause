//! Files in `%ProgramData%\HardPause`. The folder has a protected ACL (SYSTEM full,
//! Administrators read) and SYSTEM as owner. Reads reject links, folders and files that
//! anyone but SYSTEM owns or may change. Writes are atomic and owned by SYSTEM.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use hard_pause_engine::browser_protection::{BrowserProtectionFile, STATE_FILE_NAME};
use hard_pause_engine::store::{ProtectedFile, ProtectedFiles, BACKUP_PREFIX};
use hard_pause_engine::Error;
use hard_pause_windows::names::ENROLLMENT_FILE;
use hard_pause_windows::security::SecurityDescriptor;
use windows::core::HSTRING;
use windows::core::PWSTR;
use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, GetSecurityInfo, SetNamedSecurityInfoW,
    SetSecurityInfo, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    CreateWellKnownSid, GetAce, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
    IsWellKnownSid, WinBuiltinAdministratorsSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER,
    ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_MAX_SID_SIZE,
};
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};

pub const DATA_DIR_SDDL: &str = "O:SYD:P(A;OICI;FA;;;SY)(A;OICI;FR;;;BA)";
/// The device key and the paired devices. SYSTEM only.
pub const SYNC_DIR: &str = "sync";
pub const SYNC_FILE: &str = "devices-v1.json";
pub const PRIVATE_DIR_SDDL: &str = "O:SYD:P(A;OICI;FA;;;SY)";
pub const BACKUPS_DIR: &str = "backups";
pub const UPDATES_DIR: &str = "updates";

/// Rights that change a file or folder, its contents or its security.
const WRITE_RIGHTS: u32 = 0x0002 // FILE_WRITE_DATA, FILE_ADD_FILE
    | 0x0004 // FILE_APPEND_DATA, FILE_ADD_SUBDIRECTORY
    | 0x0010 // FILE_WRITE_EA
    | 0x0040 // FILE_DELETE_CHILD
    | 0x0100 // FILE_WRITE_ATTRIBUTES
    | 0x0001_0000 // DELETE
    | 0x0004_0000 // WRITE_DAC
    | 0x0008_0000 // WRITE_OWNER
    | 0x1000_0000 // GENERIC_ALL
    | 0x4000_0000; // GENERIC_WRITE
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const ACCESS_DENIED_OBJECT_ACE_TYPE: u8 = 6;
const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 9;
const ACCESS_DENIED_CALLBACK_ACE_TYPE: u8 = 10;
const ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE: u8 = 12;
const INHERIT_ONLY_ACE: u8 = 0x08;
const FILE_GENERIC_WRITE: u32 = 0x0012_0116;
const WRITE_OWNER: u32 = 0x0008_0000;
const PRIMARY_FILE: &str = "state-v2.json";
const PENDING_FILE: &str = "pending-state-v2.json";
const TRUSTED_INSTALLER_SID: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1847922859-2271614711";

/// Who may change a protected object.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Writers {
    System,
    /// SYSTEM, Administrators and TrustedInstaller, as in Program Files.
    Administrators,
}

/// Names that Hard Pause keeps in the data folder and its subfolders.
fn is_own_entry(name: &str) -> bool {
    matches!(
        name,
        PRIMARY_FILE | PENDING_FILE | STATE_FILE_NAME | ENROLLMENT_FILE | BACKUPS_DIR | UPDATES_DIR
    ) || (name.starts_with('.') && name.ends_with(".tmp"))
        || [BACKUP_PREFIX, "recovered-", "HardPause-update-"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Creates `dir` if needed and applies `sddl` as its protected ACL and SYSTEM as owner.
/// A folder that already exists must be a plain folder owned by SYSTEM. One owned by
/// Administrators is accepted only with Hard Pause entries in it; anyone else could
/// have created it first and kept a handle or planted files.
pub fn prepare_dir(dir: &Path, sddl: &str) -> Result<(), Error> {
    match fs::create_dir(dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => require_own_dir(dir)?,
        Err(error) => return Err(failed(format!("{}: {error}", dir.display()))),
    }
    let descriptor =
        SecurityDescriptor::from_sddl(sddl).map_err(|error| failed(error.to_string()))?;
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut present = false.into();
    let mut defaulted = false.into();
    // SAFETY: the descriptor outlives the pointers taken from it.
    unsafe {
        GetSecurityDescriptorOwner(descriptor.as_raw(), &mut owner, &mut defaulted)
            .map_err(|error| failed(error.to_string()))?;
        GetSecurityDescriptorDacl(descriptor.as_raw(), &mut present, &mut dacl, &mut defaulted)
            .map_err(|error| failed(error.to_string()))?;
        SetNamedSecurityInfoW(
            &HSTRING::from(dir.as_os_str()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            Some(owner),
            None,
            Some(dacl),
            None,
        )
        .ok()
        .map_err(|error| failed(format!("{}: {}", dir.display(), error.message())))
    }
}

fn require_own_dir(dir: &Path) -> Result<(), Error> {
    let refused = |reason: &str| {
        failed(format!(
            "{} {reason}. Remove it as an administrator, then install again.",
            dir.display()
        ))
    };
    let metadata = fs::symlink_metadata(dir).map_err(|error| failed(error.to_string()))?;
    if !metadata.is_dir() || is_reparse(&metadata) {
        return Err(refused("is not a plain folder"));
    }
    match owner_of(dir) {
        Some(Owner::System) => Ok(()),
        Some(Owner::Administrators) => {
            let entries = fs::read_dir(dir).map_err(|error| failed(error.to_string()))?;
            for entry in entries {
                let entry = entry.map_err(|error| failed(error.to_string()))?;
                if !is_own_entry(&entry.file_name().to_string_lossy()) {
                    return Err(refused("holds files that Hard Pause did not create"));
                }
            }
            Ok(())
        }
        None => Err(refused(
            "was created by someone other than SYSTEM or Administrators",
        )),
    }
}

enum Owner {
    System,
    Administrators,
}

fn owner_of(path: &Path) -> Option<Owner> {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: out pointers are valid; `owner` points into `descriptor`, freed last.
    unsafe {
        let status = GetNamedSecurityInfoW(
            &HSTRING::from(path.as_os_str()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            &mut descriptor,
        );
        let result = if status.is_err() {
            None
        } else if IsWellKnownSid(owner, WinLocalSystemSid).as_bool() {
            Some(Owner::System)
        } else if IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool() {
            Some(Owner::Administrators)
        } else {
            None
        };
        if !descriptor.0.is_null() {
            LocalFree(Some(HLOCAL(descriptor.0)));
        }
        result
    }
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

/// Opens a protected file for reading. `None` when it does not exist. `Err` means the
/// file could not be opened safely: it is locked, a link, or has unsafe permissions.
fn open_protected(path: &Path) -> Result<Option<File>, String> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || is_reparse(&metadata) {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if !is_protected(HANDLE(file.as_raw_handle())) {
        return Err(format!("{} has unsafe permissions", path.display()));
    }
    Ok(Some(file))
}

/// Reads at most `maximum_bytes + 1` bytes of a protected file. `Err` means it could not
/// be read (see [`open_protected`]) or an I/O error; it says nothing about the content.
pub fn read_raw(path: &Path, maximum_bytes: usize) -> Result<Option<Vec<u8>>, String> {
    let Some(file) = open_protected(path)? else {
        return Ok(None);
    };
    let mut data = Vec::new();
    file.take(maximum_bytes as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Some(data))
}

/// Reads at most `maximum_bytes` from a protected file.
pub fn read_protected(path: &Path, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
    let data = read_raw(path, maximum_bytes).map_err(unreadable)?;
    if data.as_ref().is_some_and(|data| data.len() > maximum_bytes) {
        return Err(unreadable(format!("{} is too large", path.display())));
    }
    Ok(data)
}

/// Writes a temporary file beside `path`, flushes it, and moves it into place.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), Error> {
    let dir = path
        .parent()
        .ok_or_else(|| failed("the file has no folder".to_owned()))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = dir.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .access_mode(FILE_GENERIC_WRITE | WRITE_OWNER)
            .create_new(true)
            .open(&temporary)?;
        set_system_owner(HANDLE(file.as_raw_handle()))?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        // SAFETY: plain Win32 call with valid paths.
        unsafe {
            MoveFileExW(
                &HSTRING::from(temporary.as_os_str()),
                &HSTRING::from(path.as_os_str()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(std::io::Error::other)
    })();
    result.map_err(|error: std::io::Error| {
        let _ = fs::remove_file(&temporary);
        failed(format!("{}: {error}", path.display()))
    })
}

fn set_system_owner(handle: HANDLE) -> std::io::Result<()> {
    let mut buffer = [0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut size = SECURITY_MAX_SID_SIZE;
    let system = PSID(buffer.as_mut_ptr().cast());
    // SAFETY: the SID buffer outlives both calls; the handle is open for writing.
    unsafe {
        CreateWellKnownSid(WinLocalSystemSid, None, Some(system), &mut size)
            .map_err(std::io::Error::other)?;
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(system),
            None,
            None,
            None,
        )
        .ok()
        .map_err(std::io::Error::other)
    }
}

/// Removes the data folder after a safe uninstall.
pub fn remove_data_dir(dir: &Path) -> Result<(), Error> {
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(failed(format!("{}: {error}", dir.display()))),
    }
}

fn delete_file(path: &Path) -> Result<(), Error> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(failed(format!("{}: {error}", path.display()))),
    }
}

/// Owner SYSTEM, and no entry that lets anyone but SYSTEM change the file.
fn is_protected(handle: HANDLE) -> bool {
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: out pointers are valid; `owner` and `dacl` point into `descriptor`, freed last.
    unsafe {
        let status = GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            Some(&mut descriptor),
        );
        let safe = status.is_ok()
            && !dacl.is_null()
            && IsWellKnownSid(owner, WinLocalSystemSid).as_bool()
            && only_writers_can_change(dacl, Writers::System);
        if !descriptor.0.is_null() {
            LocalFree(Some(HLOCAL(descriptor.0)));
        }
        safe
    }
}

/// True when only SYSTEM, Administrators and TrustedInstaller own or can change `path`,
/// as for a folder in Program Files.
pub fn only_administrators_can_change(path: &Path) -> bool {
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: out pointers are valid; `owner` and `dacl` point into `descriptor`, freed last.
    unsafe {
        let status = GetNamedSecurityInfoW(
            &HSTRING::from(path.as_os_str()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            &mut descriptor,
        );
        let safe = status.is_ok()
            && !dacl.is_null()
            && is_writer(owner, Writers::Administrators)
            && only_writers_can_change(dacl, Writers::Administrators);
        if !descriptor.0.is_null() {
            LocalFree(Some(HLOCAL(descriptor.0)));
        }
        safe
    }
}

/// # Safety
/// `sid` must point to a valid SID.
unsafe fn is_writer(sid: PSID, writers: Writers) -> bool {
    // SAFETY: the caller passes a valid SID.
    unsafe {
        if IsWellKnownSid(sid, WinLocalSystemSid).as_bool() {
            return true;
        }
        if writers == Writers::System {
            return false;
        }
        IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
            || sid_string(sid).as_deref() == Some(TRUSTED_INSTALLER_SID)
    }
}

/// # Safety
/// `sid` must point to a valid SID.
unsafe fn sid_string(sid: PSID) -> Option<String> {
    let mut text = PWSTR::null();
    // SAFETY: the caller passes a valid SID; the string is freed below.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text).ok()?;
        let result = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        result
    }
}

/// Deny entries and inherit-only entries are skipped. An allow entry of any other
/// layout than the plain one fails the check.
///
/// # Safety
/// `dacl` must point to a valid ACL.
unsafe fn only_writers_can_change(dacl: *const ACL, writers: Writers) -> bool {
    // SAFETY: the caller passes a valid ACL; each ACE pointer comes from GetAce.
    unsafe {
        for index in 0..u32::from((*dacl).AceCount) {
            let mut ace = std::ptr::null_mut();
            if GetAce(dacl, index, &mut ace).is_err() {
                return false;
            }
            let header = &*(ace as *const ACE_HEADER);
            match header.AceType {
                ACCESS_DENIED_ACE_TYPE
                | ACCESS_DENIED_OBJECT_ACE_TYPE
                | ACCESS_DENIED_CALLBACK_ACE_TYPE
                | ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE => continue,
                _ if header.AceFlags & INHERIT_ONLY_ACE != 0 => continue,
                // A callback entry has the same layout as a plain one.
                ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE => {}
                _ => return false,
            }
            let allowed = &*(ace as *const ACCESS_ALLOWED_ACE);
            let sid = PSID(std::ptr::addr_of!(allowed.SidStart) as *mut _);
            if allowed.Mask & WRITE_RIGHTS != 0 && !is_writer(sid, writers) {
                return false;
            }
        }
    }
    true
}

/// The protected state files.
pub struct DataFiles {
    dir: PathBuf,
}

impl DataFiles {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn path(&self, file: ProtectedFile) -> PathBuf {
        self.dir.join(match file {
            ProtectedFile::Primary => PRIMARY_FILE,
            ProtectedFile::Pending => PENDING_FILE,
        })
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.dir.join(BACKUPS_DIR)
    }

    fn backup_path(&self, name: &str) -> Result<PathBuf, Error> {
        if name.is_empty() || name.contains(['\\', '/', ':']) || name.starts_with('.') {
            return Err(failed("the backup name is invalid".to_owned()));
        }
        Ok(self.backups_dir().join(name))
    }
}

impl ProtectedFiles for DataFiles {
    fn read(&self, file: ProtectedFile, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
        read_protected(&self.path(file), maximum_bytes)
    }

    fn write_atomic(&mut self, file: ProtectedFile, data: &[u8]) -> Result<(), Error> {
        write_atomic(&self.path(file), data)
    }

    fn delete(&mut self, file: ProtectedFile) -> Result<(), Error> {
        delete_file(&self.path(file))
    }

    fn write_backup(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        write_atomic(&self.backup_path(name)?, data)
    }

    fn list_backups(&self) -> Result<Vec<String>, Error> {
        let entries = match fs::read_dir(self.backups_dir()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(failed(error.to_string())),
        };
        Ok(entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .collect())
    }

    fn delete_backup(&mut self, name: &str) -> Result<(), Error> {
        delete_file(&self.backup_path(name)?)
    }
}

/// `browser-protection-v1.json`, with the same checks as the protected state.
pub struct PolicyStateFile {
    path: PathBuf,
}

impl PolicyStateFile {
    pub fn new(dir: &Path) -> Self {
        Self {
            path: dir.join(STATE_FILE_NAME),
        }
    }
}

impl BrowserProtectionFile for PolicyStateFile {
    fn read(&self, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
        read_protected(&self.path, maximum_bytes)
    }

    fn write_atomic(&mut self, data: &[u8]) -> Result<(), Error> {
        write_atomic(&self.path, data)
    }
}

fn failed(detail: String) -> Error {
    Error::StateWriteFailed(detail)
}

fn unreadable(detail: String) -> Error {
    Error::UnreadableState(detail)
}
