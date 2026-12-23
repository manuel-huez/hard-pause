//! The Screen Time code in iCloud Keychain. If a Mac is lost or erased, another device still
//! asks for the code; the backup can restore protection there. Backups are NEVER deleted.

use hard_pause_engine::screen_time::Passcode;
use hard_pause_engine::Id;
use objc2_foundation::{NSString, NSUserDefaults};
use security_framework::item::{CloudSync, ItemClass, ItemSearchOptions, Limit};
use security_framework::passwords::{generic_password, set_generic_password_options};
use security_framework::passwords_options::PasswordOptions;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const SERVICE: &str = "org.hardpause.screen-time-code-backup";
const LABEL: &str = "Hard Pause Screen Time code backup";
/// The account of backups made before each code had its own item. Read only.
const FIRST_ACCOUNT: &str = "backup";
/// The preference with the backup whose code this Mac set or restored.
const OWNED_KEY: &str = "ScreenTimeCodeBackup.ownedBackupID";
const NOT_FOUND: i32 = -25300;
const MISSING_ENTITLEMENT: i32 = -34018;
const INTERACTION_NOT_ALLOWED: i32 = -25308;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backup {
    #[serde(rename = "backupID")]
    pub id: Id,
    pub passcode: Passcode,
    /// Codes that Screen Time had before, or gets next, newest first. A stopped replacement
    /// can leave Screen Time with the first one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_codes: Vec<Passcode>,
    /// The longest wait of a plan while this code was active. A restore waits this long.
    pub restore_delay: f64,
    pub enables_adult_filter: bool,
    pub filter_was_already_enabled: bool,
    pub released: bool,
}

impl Backup {
    pub fn has(&self, code: &Passcode) -> bool {
        self.passcode == *code || self.other_codes.contains(code)
    }

    /// Every code except `current`, with `next` first.
    pub fn codes_besides(&self, current: &Passcode, next: Option<&Passcode>) -> Vec<Passcode> {
        let mut codes: Vec<Passcode> = Vec::new();
        for code in next
            .into_iter()
            .chain([&self.passcode])
            .chain(&self.other_codes)
        {
            if code != current && !codes.contains(code) {
                codes.push(code.clone());
            }
        }
        codes
    }
}

const INVALID: &str = "The iCloud Keychain backup is invalid.";

fn unavailable(error: security_framework::base::Error) -> String {
    match error.code() {
        MISSING_ENTITLEMENT => "This build of Hard Pause cannot use iCloud Keychain.".to_owned(),
        INTERACTION_NOT_ALLOWED => {
            "Unlock this device to use the iCloud Keychain backup.".to_owned()
        }
        code => format!("iCloud Keychain is unavailable ({code})."),
    }
}

fn options(account: &str) -> PasswordOptions {
    let mut options = PasswordOptions::new_generic_password(SERVICE, account);
    options.use_protected_keychain();
    options.set_access_synchronized(Some(true));
    options
}

fn accounts() -> Result<Vec<String>, String> {
    let found = ItemSearchOptions::new()
        .class(ItemClass::generic_password())
        .service(SERVICE)
        .cloud_sync(CloudSync::MatchSyncYes)
        .ignore_legacy_keychains()
        .load_attributes(true)
        .limit(Limit::All)
        .search();
    match found {
        Ok(items) => items
            .iter()
            .map(|item| item.simplify_dict()?.remove("acct"))
            .collect::<Option<_>>()
            .ok_or_else(|| INVALID.to_owned()),
        Err(error) if error.code() == NOT_FOUND => Ok(Vec::new()),
        Err(error) => Err(unavailable(error)),
    }
}

fn account(id: Id) -> String {
    format!("backup-{id}")
}

pub fn read_all() -> Result<Vec<Backup>, String> {
    let mut backups = HashMap::new();
    for name in accounts()? {
        let is_first = name == FIRST_ACCOUNT;
        if !is_first && !name.starts_with("backup-") {
            continue;
        }
        let data = generic_password(options(&name)).map_err(unavailable)?;
        let backup: Backup = serde_json::from_slice(&data).map_err(|_| INVALID.to_owned())?;
        let valid = Passcode::new(backup.passcode.as_str().to_owned()).is_ok()
            && backup.restore_delay.is_finite()
            && backup.restore_delay >= 0.0
            && (is_first || name == account(backup.id));
        if !valid {
            return Err(INVALID.to_owned());
        }
        // A later change of the first backup has its own item, which counts.
        if is_first {
            backups.entry(backup.id).or_insert(backup);
        } else {
            backups.insert(backup.id, backup);
        }
    }
    Ok(backups.into_values().collect())
}

/// Saves the backup and proves that it can be read again.
pub fn save(backup: &Backup) -> Result<(), String> {
    let data = serde_json::to_vec(backup).map_err(|error| error.to_string())?;
    let mut options = options(&account(backup.id));
    options.set_label(LABEL);
    set_generic_password_options(&data, options).map_err(unavailable)?;
    if read_all()?.contains(backup) {
        Ok(())
    } else {
        Err(INVALID.to_owned())
    }
}

fn owned_id() -> Option<Id> {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(OWNED_KEY))?
        .to_string()
        .parse()
        .ok()
}

pub fn set_owned(id: Id) {
    let value = NSString::from_str(&id.to_string());
    // SAFETY: a string is a valid preference value.
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&value), &NSString::from_str(OWNED_KEY));
    }
}

/// The backup of the code that this Mac uses.
pub fn owned() -> Result<Option<Backup>, String> {
    let Some(id) = owned_id() else {
        return Ok(None);
    };
    Ok(read_all()?.into_iter().find(|backup| backup.id == id))
}

/// The one code that is still in use on another device.
pub fn restorable() -> Result<Option<Backup>, String> {
    let mut backups = read_all()?.into_iter().filter(|backup| !backup.released);
    let backup = backups.next();
    if backups.next().is_some() {
        return Err("More than one Screen Time code is saved in iCloud Keychain. Hard Pause cannot tell which one to restore.".to_owned());
    }
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Backups of earlier versions must stay readable.
    #[test]
    fn reads_the_saved_format() {
        let saved = r#"{"backupID":"6F9619FF-8B86-D011-B42D-00C04FC964FF","enablesAdultFilter":true,"filterWasAlreadyEnabled":false,"passcode":"0042","released":false,"restoreDelay":86400}"#;
        let backup: Backup = serde_json::from_str(saved).unwrap();
        assert_eq!(backup.restore_delay, 86400.0);
        assert_eq!(
            account(backup.id),
            "backup-6F9619FF-8B86-D011-B42D-00C04FC964FF"
        );
        assert!(!format!("{backup:?}").contains("0042"));

        // Replacing the code keeps both, before and after Screen Time accepts the new one.
        let code = |text: &str| Passcode::new(text.to_owned()).unwrap();
        let (old, new) = (code("0042"), code("1234"));
        let during = Backup {
            other_codes: backup.codes_besides(&old, Some(&new)),
            ..backup.clone()
        };
        assert!(during.has(&old) && during.has(&new));
        assert_eq!(during.codes_besides(&old, None), std::slice::from_ref(&new));
        assert_eq!(during.codes_besides(&new, None), [old]);
        assert_eq!(
            serde_json::from_str::<Backup>(&serde_json::to_string(&backup).unwrap()).unwrap(),
            backup
        );
    }
}
