//! The System Keychain: the keys of the sealed state files and the Screen Time code. It is
//! the only keychain that a launchd daemon can use. Reads NEVER ask the user.

use hard_pause_engine::screen_time::{Passcode, PasscodeVault, ScreenTimeError};
use hard_pause_engine::store::{SecretItem, SecretStore};
use hard_pause_engine::{Error, Id};
use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
use security_framework::os::macos::keychain::SecKeychain;
use security_framework_sys::keychain::SecPreferencesDomain;

const STATE: &str = "org.hardpause.protected-state";
const SCREEN_TIME_STATE: &str = "org.hardpause.apple-lockdown-state";
const SCREEN_TIME_CODE: &str = "org.hardpause.apple-lockdown";
const LAST_CODE: &str = "org.hardpause.apple-lockdown.last-released";
const LAST_ACCOUNT: &str = "last";
/// `errSecItemNotFound`.
const NOT_FOUND: i32 = -25300;

type KeychainResult<T> = security_framework::base::Result<T>;

fn system_keychain() -> KeychainResult<SecKeychain> {
    SecKeychain::default_for_domain(SecPreferencesDomain::System)
}

/// Turns a missing item into `None`.
fn existing<T>(result: KeychainResult<T>) -> KeychainResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code() == NOT_FOUND => Ok(None),
        Err(error) => Err(error),
    }
}

fn read(service: &str, account: &str) -> KeychainResult<Option<Vec<u8>>> {
    let _quiet = SecKeychain::disable_user_interaction()?;
    existing(system_keychain()?.find_generic_password(service, account))
        .map(|found| found.map(|(value, _)| value.to_vec()))
}

fn write(service: &str, account: &str, value: &[u8]) -> KeychainResult<()> {
    let _quiet = SecKeychain::disable_user_interaction()?;
    system_keychain()?.set_generic_password(service, account, value)
}

/// `Ok(false)` when the item is still there.
fn delete(service: &str, account: &str) -> KeychainResult<bool> {
    let _quiet = SecKeychain::disable_user_interaction()?;
    let keychain = system_keychain()?;
    if let Some((_, item)) = existing(keychain.find_generic_password(service, account))? {
        item.delete();
    }
    existing(keychain.find_generic_password(service, account)).map(|found| found.is_none())
}

/// The keys of one sealed state file.
pub struct Secrets(&'static str);

impl Secrets {
    pub const fn state() -> Self {
        Self(STATE)
    }

    pub const fn screen_time() -> Self {
        Self(SCREEN_TIME_STATE)
    }

    /// The outer error means that the Keychain did not answer, so damage is not proven.
    pub fn read_classified(name: &str) -> Result<Result<Option<Vec<u8>>, Error>, String> {
        read(STATE, name).map(Ok).map_err(|error| error.to_string())
    }

    pub fn delete(name: &str) -> Result<(), Error> {
        remove(STATE, name)
    }

    /// Removes the keys of both state files. The last Screen Time code stays: it is the
    /// user's only copy.
    pub fn delete_all() -> Result<(), Error> {
        for service in [STATE, SCREEN_TIME_STATE] {
            for item in [
                SecretItem::CommittedMarker,
                SecretItem::Anchor,
                SecretItem::MasterKey,
            ] {
                remove(service, item.name())?;
            }
        }
        Ok(())
    }
}

fn remove(service: &str, account: &str) -> Result<(), Error> {
    match delete(service, account) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::StateWriteFailed(
            "a Keychain item was not removed".to_owned(),
        )),
        Err(error) => Err(Error::StateWriteFailed(error.to_string())),
    }
}

impl SecretStore for Secrets {
    fn read(&self, item: SecretItem) -> Result<Option<Vec<u8>>, Error> {
        read(self.0, item.name()).map_err(|error| Error::UnreadableState(error.to_string()))
    }

    fn write(&mut self, item: SecretItem, value: &[u8]) -> Result<(), Error> {
        write(self.0, item.name(), value)
            .map_err(|error| Error::StateWriteFailed(error.to_string()))
    }
}

/// Keeps the Screen Time code.
pub struct Vault;

fn account(id: Id) -> String {
    id.to_string().to_lowercase()
}

fn passcode(value: Vec<u8>) -> Result<Passcode, ScreenTimeError> {
    String::from_utf8(value)
        .map_err(|_| ScreenTimeError::CredentialUnavailable)
        .and_then(Passcode::new)
        .map_err(|_| ScreenTimeError::CredentialUnavailable)
}

impl PasscodeVault for Vault {
    fn save(&mut self, id: Id, code: &Passcode) -> Result<(), ScreenTimeError> {
        write(SCREEN_TIME_CODE, &account(id), code.as_str().as_bytes())
            .map_err(|_| ScreenTimeError::CredentialStoreFailed)
    }

    fn read(&self, id: Id) -> Result<Option<Passcode>, ScreenTimeError> {
        read(SCREEN_TIME_CODE, &account(id))
            .map_err(|_| ScreenTimeError::CredentialUnavailable)?
            .map(passcode)
            .transpose()
    }

    fn delete(&mut self, id: Id) -> Result<(), ScreenTimeError> {
        match delete(SCREEN_TIME_CODE, &account(id)) {
            Ok(true) => Ok(()),
            _ => Err(ScreenTimeError::CredentialStoreFailed),
        }
    }

    fn is_empty(&self) -> Result<bool, ScreenTimeError> {
        let search = || {
            let _quiet = SecKeychain::disable_user_interaction()?;
            let found = ItemSearchOptions::new()
                .class(ItemClass::generic_password())
                .keychains(&[system_keychain()?])
                .service(SCREEN_TIME_CODE)
                .load_attributes(true)
                .limit(Limit::Max(1))
                .search();
            existing(found).map(|items| items.is_none_or(|items| items.is_empty()))
        };
        search()
            .map_err(|_: security_framework::base::Error| ScreenTimeError::CredentialStoreFailed)
    }

    fn save_last_released(&mut self, code: &Passcode) -> Result<(), ScreenTimeError> {
        write(LAST_CODE, LAST_ACCOUNT, code.as_str().as_bytes())
            .map_err(|_| ScreenTimeError::CredentialStoreFailed)?;
        if self.read_last_released()?.as_ref() == Some(code) {
            Ok(())
        } else {
            Err(ScreenTimeError::CredentialStoreFailed)
        }
    }

    fn read_last_released(&self) -> Result<Option<Passcode>, ScreenTimeError> {
        read(LAST_CODE, LAST_ACCOUNT)
            .map_err(|_| ScreenTimeError::CredentialUnavailable)?
            .map(passcode)
            .transpose()
    }
}
