//! The backup of the Screen Time code in iCloud Keychain.

use hard_pause_engine::model::{Phase, Snapshot};
use hard_pause_engine::screen_time::{
    Credential, PublicPhase, ScreenTimeRequest, ScreenTimeSnapshot,
};

use super::{credential, delay, expects_protection, BackupStatus, Host};
use crate::backup::{self, Backup};
use crate::service::{self, HostError};

/// The longest wait that protects the code now.
fn longest_wait(state: &ScreenTimeSnapshot, plans: &Snapshot) -> f64 {
    plans
        .blocks
        .iter()
        .filter(|block| !matches!(block.phase, Phase::Inactive {}))
        .map(|block| block.draft.full_unlock_delay)
        .fold(delay(state), f64::max)
}

fn list_plans() -> Result<Snapshot, HostError> {
    let reply = service::call(&service::list_request())?;
    reply
        .get("snapshot")
        .and_then(|snapshot| serde_json::from_value(snapshot.clone()).ok())
        .ok_or_else(|| HostError::unavailable("The Hard Pause service did not send the plans."))
}

impl Host {
    /// Saves the code before Screen Time gets it. Without a backup NOTHING changes.
    pub(super) fn save_backup(
        &self,
        operation: &Credential,
        status: &ScreenTimeSnapshot,
    ) -> Result<(), HostError> {
        let plans = list_plans()?;
        let result = store_backup(operation, status, &plans);
        let mut local = self.local();
        local.backup = Some(match &result {
            Ok(()) => BackupStatus::Saved,
            Err(reason) => BackupStatus::Unavailable {
                reason: reason.clone(),
            },
        });
        result.map_err(|reason| {
            HostError::new(
                "screen_time",
                format!("Could not save the Screen Time code to iCloud Keychain. Nothing was changed. {reason}"),
            )
        })
    }

    pub(super) fn mark_released(&self, operation: &Credential) {
        let result = backup::owned().and_then(|owned| match owned {
            Some(backup) if backup.passcode == operation.passcode && !backup.released => {
                backup::save(&Backup {
                    released: true,
                    ..backup
                })
            }
            _ => Ok(()),
        });
        self.local().backup = result
            .err()
            .map(|reason| BackupStatus::Unavailable { reason });
    }

    /// Keeps the backup up to date: it is there, and it has the longest wait. Looks again
    /// ONLY after a change.
    pub(super) fn refresh_backup(&self, state: &ScreenTimeSnapshot, plans: &Snapshot) {
        let wait = longest_wait(state, plans);
        let key = Some((state.phase, wait));
        if self.local().backup_key == key {
            return;
        }
        let status = match state.phase {
            PublicPhase::Inactive => {
                backup::restorable().map(|it| it.map(|_| BackupStatus::Restorable))
            }
            _ if expects_protection(state) => credential(ScreenTimeRequest::CurrentCode)
                .map_err(|error| error.message)
                .and_then(|(operation, _)| store_backup(&operation, state, plans))
                .map(|()| Some(BackupStatus::Saved)),
            _ => Ok(None),
        };
        let mut local = self.local();
        // The Keychain can be locked now, so look again after an error.
        local.backup_key = key.filter(|_| status.is_ok());
        local.backup = status.unwrap_or_else(|reason| Some(BackupStatus::Unavailable { reason }));
    }
}

fn store_backup(
    operation: &Credential,
    state: &ScreenTimeSnapshot,
    plans: &Snapshot,
) -> Result<(), String> {
    let previous = backup::owned()?.filter(|backup| {
        backup.passcode == operation.passcode
            && ((expects_protection(state) && !backup.released)
                || operation.operation_id == backup.id)
    });
    let configuration = state.configuration.as_ref();
    let next = Backup {
        id: previous.as_ref().map_or(operation.operation_id, |it| it.id),
        passcode: operation.passcode.clone(),
        restore_delay: previous
            .as_ref()
            .map_or(0.0, |it| it.restore_delay)
            .max(longest_wait(state, plans)),
        enables_adult_filter: configuration.is_some_and(|it| it.enables_adult_filter),
        filter_was_already_enabled: configuration.is_some_and(|it| it.filter_was_already_enabled),
        released: false,
    };
    if previous.as_ref() != Some(&next) {
        backup::save(&next)?;
    }
    backup::set_owned(next.id);
    Ok(())
}
