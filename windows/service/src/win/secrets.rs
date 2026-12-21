//! Secrets in `HKLM\SOFTWARE\HardPause\Secrets`, each sealed with machine-scope DPAPI.
//! The key ACL allows SYSTEM only; that ACL, not DPAPI, keeps other users out.

use hard_pause_engine::browser_protection::{BrowserProtectionSecrets, ANCHOR_SECRET_NAME};
use hard_pause_engine::store::{SecretItem, SecretStore};
use hard_pause_engine::Error;
use hard_pause_windows::names::SECRETS_KEY;
use hard_pause_windows::security::SecurityDescriptor;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{LocalFree, ERROR_FILE_NOT_FOUND, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN,
    CRYPT_INTEGER_BLOB,
};
use windows::Win32::Security::DACL_SECURITY_INFORMATION;
use windows::Win32::Security::PROTECTED_DACL_SECURITY_INFORMATION;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegFlushKey, RegOpenKeyExW,
    RegQueryValueExW, RegSetKeySecurity, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS,
    KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS,
};

const KEY_SDDL: &str = "O:SYD:P(A;CI;KA;;;SY)";
const MAXIMUM_SECRET_BYTES: u32 = 64 * 1024;

pub struct RegistrySecrets;

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key was opened here and is closed once.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// Creates the key if needed and resets its ACL to SYSTEM only.
fn prepare_key() -> Result<Key, Error> {
    let descriptor = SecurityDescriptor::from_sddl(KEY_SDDL).map_err(failed)?;
    let attributes = descriptor.attributes();
    let mut key = HKEY::default();
    // SAFETY: valid arguments; the key is closed by `Key`.
    unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(SECRETS_KEY),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_ALL_ACCESS,
            Some(&attributes),
            &mut key,
            None,
        )
        .ok()
        .map_err(failed)?;
        let key = Key(key);
        RegSetKeySecurity(
            key.0,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor.as_raw(),
        )
        .ok()
        .map_err(failed)?;
        Ok(key)
    }
}

/// Opens the existing key. `None` when it does not exist.
fn open(access: REG_SAM_FLAGS) -> Result<Option<Key>, Error> {
    let mut key = HKEY::default();
    // SAFETY: valid arguments; the key is closed by `Key`.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(SECRETS_KEY),
            None,
            access,
            &mut key,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    status.ok().map_err(failed)?;
    Ok(Some(Key(key)))
}

fn open_for_write() -> Result<Key, Error> {
    open(KEY_SET_VALUE)?.ok_or_else(|| failed(ERROR_FILE_NOT_FOUND.into()))
}

fn entropy(name: &str) -> Vec<u8> {
    format!("HardPause/secret/{name}").into_bytes()
}

impl RegistrySecrets {
    /// Creates the key with its ACL. Called at service start.
    pub fn prepare() -> Result<(), Error> {
        prepare_key().map(drop)
    }

    /// Removes the key and every secret. Used only after a safe uninstall.
    pub fn delete_all() -> Result<(), Error> {
        // SAFETY: valid root key and subkey name.
        let status = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(SECRETS_KEY)) };
        if status.is_ok() || status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(failed(status.into()))
        }
    }

    /// Reads one secret. The outer `Err` is a registry failure: the secret is not proven
    /// damaged. The inner result is the unsealed value, or why the stored value is damaged.
    pub fn read_classified(name: &str) -> Result<Result<Option<Vec<u8>>, Error>, String> {
        let Some(sealed) = read_sealed(name)? else {
            return Ok(Ok(None));
        };
        if sealed.is_empty() || sealed.len() > MAXIMUM_SECRET_BYTES as usize {
            return Ok(Err(Error::UnreadableState(
                "a secret has an invalid size".to_owned(),
            )));
        }
        Ok(unprotect(&sealed, &entropy(name)).map(Some))
    }

    /// Removes one secret. Used only by explicit recovery.
    pub fn delete(name: &str) -> Result<(), Error> {
        let key = open_for_write()?;
        // SAFETY: valid key and name.
        let status = unsafe { RegDeleteValueW(key.0, &HSTRING::from(name)) };
        if status.is_ok() || status == ERROR_FILE_NOT_FOUND {
            // SAFETY: valid key.
            unsafe { RegFlushKey(key.0) }.ok().map_err(failed)
        } else {
            Err(failed(status.into()))
        }
    }
}

impl SecretStore for RegistrySecrets {
    fn read(&self, item: SecretItem) -> Result<Option<Vec<u8>>, Error> {
        read(item.name())
    }

    fn write(&mut self, item: SecretItem, value: &[u8]) -> Result<(), Error> {
        write(item.name(), value)
    }
}

impl BrowserProtectionSecrets for RegistrySecrets {
    fn read_anchor(&self) -> Result<Option<Vec<u8>>, Error> {
        read(ANCHOR_SECRET_NAME)
    }

    fn write_anchor(&mut self, value: &[u8]) -> Result<(), Error> {
        write(ANCHOR_SECRET_NAME, value)
    }
}

fn read(name: &str) -> Result<Option<Vec<u8>>, Error> {
    RegistrySecrets::read_classified(name).map_err(Error::UnreadableState)?
}

/// The sealed bytes of a secret, or why the registry could not return them.
fn read_sealed(name: &str) -> Result<Option<Vec<u8>>, String> {
    let Some(key) = open(KEY_QUERY_VALUE).map_err(|error| error.to_string())? else {
        return Ok(None);
    };
    let value_name = HSTRING::from(name);
    let mut size = 0u32;
    // SAFETY: size query with a valid key and name.
    let status = unsafe { RegQueryValueExW(key.0, &value_name, None, None, None, Some(&mut size)) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    status.ok().map_err(|error| failed(error).to_string())?;
    // A value over the limit is read only to its limit plus one byte, so it counts as
    // damage, not as a read failure.
    let mut sealed = vec![0u8; size.min(MAXIMUM_SECRET_BYTES + 1) as usize];
    if size > MAXIMUM_SECRET_BYTES {
        return Ok(Some(sealed));
    }
    // SAFETY: the buffer holds `size` bytes.
    unsafe {
        RegQueryValueExW(
            key.0,
            &value_name,
            None,
            None,
            Some(sealed.as_mut_ptr()),
            Some(&mut size),
        )
    }
    .ok()
    .map_err(|error| failed(error).to_string())?;
    sealed.truncate(size as usize);
    Ok(Some(sealed))
}

fn write(name: &str, value: &[u8]) -> Result<(), Error> {
    let sealed = protect(value, &entropy(name))?;
    let key = open_for_write()?;
    // SAFETY: valid key, name and data; flushed so that the anchor is durable before the
    // files that depend on it.
    unsafe {
        RegSetValueExW(key.0, &HSTRING::from(name), None, REG_BINARY, Some(&sealed))
            .ok()
            .map_err(failed)?;
        RegFlushKey(key.0).ok().map_err(failed)
    }
}

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    }
}

/// Copies and frees a DPAPI output blob.
fn take(output: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY: DPAPI allocated `cbData` bytes at `pbData` with LocalAlloc.
    unsafe {
        let data = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        data
    }
}

fn protect(value: &[u8], entropy: &[u8]) -> Result<Vec<u8>, Error> {
    let input = blob(value);
    let entropy = blob(entropy);
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input blobs borrow live slices; the output is freed by `take`.
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    }
    .map_err(failed)?;
    Ok(take(output))
}

fn unprotect(sealed: &[u8], entropy: &[u8]) -> Result<Vec<u8>, Error> {
    let input = blob(sealed);
    let entropy = blob(entropy);
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input blobs borrow live slices; the output is freed by `take`.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    }
    .map_err(|_| Error::UnreadableState("a secret cannot be unsealed".to_owned()))?;
    Ok(take(output))
}

fn failed(error: windows::core::Error) -> Error {
    Error::StateWriteFailed(format!("the secret store failed: {}", error.message()))
}
