//! `HKEY_LOCAL_MACHINE` policy keys through `windows-registry`, in the native
//! 64-bit view. `SOFTWARE\Policies` is shared by both views.

use std::collections::BTreeMap;

use hard_pause_engine::browser_protection::{PolicyAction, PolicyRegistry, PolicyValue};
use hard_pause_engine::Error;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_registry::{Key, Type, Value, LOCAL_MACHINE};

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsRegistry;

impl PolicyRegistry for WindowsRegistry {
    fn read_key(&self, path: &str) -> Result<Option<BTreeMap<String, PolicyValue>>, Error> {
        let Some(key) = open(path, false)? else {
            return Ok(None);
        };
        let values = key.values().map_err(|e| failed("read", path, &e))?;
        Ok(Some(
            values
                .map(|(name, value)| (name, policy_value(value)))
                .collect(),
        ))
    }

    fn apply(&mut self, action: &PolicyAction) -> Result<(), Error> {
        match action {
            PolicyAction::SetValue { key, name, value } => {
                let handle = LOCAL_MACHINE
                    .create(key)
                    .map_err(|e| failed("create", key, &e))?;
                let result = match value {
                    PolicyValue::Dword(value) => handle.set_u32(name, *value),
                    PolicyValue::String(value) => handle.set_string(name, value),
                    PolicyValue::Raw { kind, data } => {
                        handle.set_bytes(name, Type::from(*kind), data)
                    }
                };
                result.map_err(|e| failed("write", key, &e))
            }
            PolicyAction::DeleteValue { key, name } => {
                let Some(handle) = open(key, true)? else {
                    return Ok(());
                };
                match handle.remove_value(name) {
                    Err(error) if !is_not_found(&error) => Err(failed("delete", key, &error)),
                    _ => Ok(()),
                }
            }
            PolicyAction::DeleteKeyIfEmpty { key } => {
                let Some(handle) = open(key, false)? else {
                    return Ok(());
                };
                let has_values = handle
                    .values()
                    .map_err(|e| failed("read", key, &e))?
                    .next()
                    .is_some();
                let has_keys = handle
                    .keys()
                    .map_err(|e| failed("read", key, &e))?
                    .next()
                    .is_some();
                drop(handle);
                if has_values || has_keys {
                    return Ok(());
                }
                match LOCAL_MACHINE.remove_tree(key) {
                    Err(error) if !is_not_found(&error) => Err(failed("delete", key, &error)),
                    _ => Ok(()),
                }
            }
        }
    }
}

fn open(path: &str, write: bool) -> Result<Option<Key>, Error> {
    let mut options = LOCAL_MACHINE.options();
    options.read();
    if write {
        options.write();
    }
    match options.open(path) {
        Ok(key) => Ok(Some(key)),
        Err(error) if is_not_found(&error) => Ok(None),
        Err(error) => Err(failed("open", path, &error)),
    }
}

/// DWORD and plain strings map to their own variants; anything else is kept raw.
fn policy_value(value: Value) -> PolicyValue {
    let raw = |value: &Value| PolicyValue::Raw {
        kind: u32::from(value.ty()),
        data: value.to_vec(),
    };
    match value.ty() {
        Type::U32 if value.len() == 4 => {
            let fallback = raw(&value);
            u32::try_from(value).map_or(fallback, PolicyValue::Dword)
        }
        Type::String => {
            let fallback = raw(&value);
            String::try_from(value).map_or(fallback, PolicyValue::String)
        }
        _ => raw(&value),
    }
}

fn is_not_found(error: &windows::core::Error) -> bool {
    error.code() == ERROR_FILE_NOT_FOUND.to_hresult()
}

fn failed(action: &str, path: &str, error: &windows::core::Error) -> Error {
    Error::EnforcementFailed(format!("cannot {action} HKLM\\{path}: {}", error.message()))
}
