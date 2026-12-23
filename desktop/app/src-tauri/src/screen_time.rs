//! Screen Time protection on Mac: runs the steps in System Settings for the state that the
//! service keeps. The service creates the code, holds it and decides when it may go; this
//! only carries out the steps.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hard_pause_agent::screen_time::{self, Failure, ScreenTime, Website, Websites};
use hard_pause_engine::browser_protection::{WebsiteTargets, MAXIMUM_DELAY};
use hard_pause_engine::ipc::Request;
use hard_pause_engine::model::{Phase, ProtectionMode, Snapshot};
use hard_pause_engine::screen_time::{
    Configuration, Credential, OperationRequest, Passcode, PublicPhase, RestoreRequest,
    ScreenTimeReply, ScreenTimeRequest, ScreenTimeSnapshot, WebsiteSync, WebsiteSyncClaim,
    WebsiteSyncCompletion, MINIMUM_RESTORED_WAIT,
};
use hard_pause_engine::Id;
use serde::{Deserialize, Serialize};

use crate::backup::{self, Backup};
use crate::service::{self, HostError};

const SNOOZE: Duration = Duration::from_secs(600);
/// The filter that the service reads can be old just after a run.
const QUIET_AFTER_RUN: Duration = Duration::from_secs(65);
/// The service needs a moment after a start or an update before it can check.
const CHECK_GRACE: Duration = Duration::from_secs(60);

const REMOVED: &str = "The Screen Time code was removed.";
const RESTORED: &str = "Screen Time protection is on, and its code works.";
const REPLACED: &str = "Screen Time has a new code. Hard Pause tested it and keeps it.";
const SET: &str = "The Screen Time code is set. Hard Pause keeps it.";
const SYNCED: &str = "The websites in Screen Time match your plans.";

/// What the UI asks for.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Operation {
    /// Starts or continues setup. `current_code` is the code that Screen Time has now.
    SetUp {
        filter_websites: bool,
        #[serde(default)]
        current_code: Option<String>,
    },
    /// Tests the code, and puts the protection back if it is gone.
    Repair,
    /// Sets a new code that nobody sees.
    ReplaceCode,
    /// Asks to end protection, and removes the code once the service allows it.
    Remove,
    /// `replace`: the entries of the user that may go, exactly as the UI showed them.
    SyncWebsites {
        #[serde(default)]
        replace: Option<Overwrite>,
    },
    /// Protects this Mac with the code from iCloud Keychain.
    RestoreBackup,
    LastCode,
}

/// Entries in Screen Time that no plan has and Hard Pause did not add.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overwrite {
    pub restricted: Vec<String>,
    pub allowed: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<&'static str>,
    /// Screen Time has another code; ask for it and run setup again.
    pub needs_current_code: bool,
    /// Ask before these entries go, then sync again with them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<Overwrite>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_code: Option<String>,
}

impl Outcome {
    fn done(message: &'static str) -> Self {
        Self {
            message: Some(message),
            ..Self::default()
        }
    }
}

/// The step that Screen Time needs next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Needed {
    Repair,
    /// A replacement of the code did not finish.
    ReplaceCode,
    Remove,
    SyncWebsites,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum BackupStatus {
    Saved,
    Restorable,
    Unavailable { reason: String },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub phase: PublicPhase,
    pub full_unlock_delay: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_delay: Option<f64>,
    pub filters_websites: bool,
    /// An active plan needs Screen Time.
    pub in_use: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needed: Option<Needed>,
    /// Protection must be on, but the service cannot check it.
    pub unchecked: bool,
    /// When Screen Time last accepted the code, in milliseconds since 1970.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_confirmed_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<BackupStatus>,
    /// The text of the step that runs now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<&'static str>,
}

#[derive(Default)]
struct Local {
    /// A run found that the protection is gone from Screen Time.
    missing: bool,
    /// The last known answer said that protection must be on.
    expected: bool,
    /// Since when nothing can tell whether protection is on.
    unchecked_since: Option<Instant>,
    /// The unfinished setup whose saved code Screen Time does not have.
    checked_setup: Option<Id>,
    /// What the last look at the backup was for.
    backup_key: Option<(PublicPhase, f64)>,
    backup: Option<BackupStatus>,
    activity: Option<&'static str>,
    ended_at: Option<Instant>,
    snoozed_until: Option<Instant>,
    report: Option<PathBuf>,
}

impl Local {
    /// True when the check failed for longer than a restart takes.
    fn unchecked(&mut self, failed: bool) -> bool {
        self.unchecked_since = failed.then(|| self.unchecked_since.unwrap_or_else(Instant::now));
        self.unchecked_since
            .is_some_and(|since| since.elapsed() >= CHECK_GRACE)
    }
}

/// The messages that come back until Screen Time protection is right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reminder {
    Removed,
    Unchecked,
}

/// Runs one operation at a time.
#[derive(Default)]
pub struct Host {
    running: Mutex<()>,
    local: Mutex<Local>,
    saving_backup: Mutex<()>,
}

/// Why a run stopped.
enum Stop {
    Screen(Failure),
    Other(HostError),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Screen(failure)
    }
}

impl From<HostError> for Stop {
    fn from(error: HostError) -> Self {
        Self::Other(error)
    }
}

type Run<T> = Result<T, Stop>;

fn call(request: ScreenTimeRequest) -> Result<ScreenTimeReply, HostError> {
    let invalid = || HostError::unavailable("The Hard Pause service returned an invalid response.");
    let bytes = Request::ScreenTime(request)
        .encode()
        .map_err(|error| HostError::new("screen_time", error.to_string()))?;
    let reply: ScreenTimeReply =
        serde_json::from_slice(&service::call_app(&bytes)?).map_err(|_| invalid())?;
    match reply.error {
        Some(error) => Err(HostError::new(&error.code, error.message)),
        None => Ok(reply),
    }
}

fn state(reply: ScreenTimeReply) -> Result<ScreenTimeSnapshot, HostError> {
    reply
        .screen_time
        .ok_or_else(|| HostError::unavailable("The Screen Time state is missing."))
}

fn credential(request: ScreenTimeRequest) -> Result<(Credential, ScreenTimeSnapshot), HostError> {
    let reply = call(request)?;
    let credential = reply
        .credential
        .clone()
        .ok_or_else(|| HostError::unavailable("The Screen Time code is missing."))?;
    Ok((credential, state(reply)?))
}

/// Tells the service that Screen Time accepted this code.
fn confirm(code: &Credential) -> Run<()> {
    call(ScreenTimeRequest::ConfirmCode(OperationRequest {
        operation_id: code.operation_id,
        share_across_devices_verified: None,
    }))?;
    Ok(())
}

/// Tries a code in Screen Time without changing anything.
fn accepts(screen: &ScreenTime, code: &Passcode) -> Run<bool> {
    match screen.verify(code.as_str(), false, false) {
        Ok(_) => Ok(true),
        Err(Failure::VerificationRequired) => Ok(false),
        Err(failure) => Err(failure.into()),
    }
}

fn website_sync(request: ScreenTimeRequest) -> Result<WebsiteSync, HostError> {
    call(request)?
        .website_sync
        .ok_or_else(|| HostError::unavailable("The website list is missing."))
}

fn expects_protection(state: &ScreenTimeSnapshot) -> bool {
    matches!(
        state.phase,
        PublicPhase::Active | PublicPhase::WaitingForFullUnlock | PublicPhase::ReadyForRelease
    )
}

fn delay(state: &ScreenTimeSnapshot) -> f64 {
    state
        .configuration
        .as_ref()
        .map_or(0.0, |configuration| configuration.full_unlock_delay)
}

fn filters(state: &ScreenTimeSnapshot) -> bool {
    state
        .configuration
        .as_ref()
        .is_some_and(|configuration| configuration.enables_adult_filter)
}

fn shares(state: &ScreenTimeSnapshot) -> bool {
    state
        .configuration
        .as_ref()
        .is_some_and(|it| it.share_across_devices_verified == Some(true))
}

fn needed(state: &ScreenTimeSnapshot, plans: &Snapshot, missing: bool) -> Option<Needed> {
    let releasing = state.phase == PublicPhase::ReleaseInProgress;
    let is_ready =
        releasing || (state.phase == PublicPhase::ReadyForRelease && !state.website_sync_pending);
    if is_ready && delay(state) == 0.0 {
        return Some(Needed::Remove);
    }
    if !expects_protection(state) {
        return None;
    }
    if missing || state.drift == Some(true) {
        return Some(Needed::Repair);
    }
    if state.replacing_code {
        return Some(Needed::ReplaceCode);
    }
    let is_synced = !filters(state)
        || (!state.website_sync_pending
            && state.confirmed_website_targets == Some(WebsiteTargets::from_snapshot(plans)));
    (!is_synced).then_some(Needed::SyncWebsites)
}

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

fn texts<'a>(entries: impl IntoIterator<Item = &'a Website>) -> Vec<String> {
    entries
        .into_iter()
        .map(|entry| entry.text.clone())
        .collect()
}

fn domains(entries: &[Website]) -> Vec<String> {
    let mut domains: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry.domain.clone())
        .collect();
    domains.sort_unstable();
    domains.dedup();
    domains
}

/// The changes that bring one list to `required`.
struct Changes {
    add: Vec<String>,
    remove: Vec<String>,
    /// The part of `remove` that Hard Pause did not add.
    foreign: Vec<String>,
}

fn changes(entries: &[Website], required: &[String], owned: &[String]) -> Changes {
    let is_in = |list: &[String], entry: &Website| {
        entry
            .domain
            .as_ref()
            .is_some_and(|domain| list.contains(domain))
    };
    let present = domains(entries);
    let extra: Vec<&Website> = entries.iter().filter(|it| !is_in(required, it)).collect();
    Changes {
        add: required
            .iter()
            .filter(|domain| !present.contains(domain))
            .cloned()
            .collect(),
        foreign: texts(extra.iter().copied().filter(|it| !is_in(owned, it))),
        remove: texts(extra),
    }
}

fn is_exactly(entries: &[Website], required: &[String]) -> bool {
    let mut required = required.to_vec();
    required.sort_unstable();
    domains(entries) == required && entries.len() == required.len()
}

fn both(a: &[String], b: &[String]) -> Vec<String> {
    a.iter().filter(|it| b.contains(it)).cloned().collect()
}

impl Host {
    fn local(&self) -> MutexGuard<'_, Local> {
        self.local.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One change of the backup at a time: each one reads the old backup first.
    fn saving_backup(&self) -> MutexGuard<'_, ()> {
        self.saving_backup
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn step(&self, activity: &'static str) {
        self.local().activity = Some(activity);
    }

    pub fn is_running(&self) -> bool {
        self.local().activity.is_some()
    }

    pub fn status(&self, plans: &Snapshot) -> Result<Status, HostError> {
        let state = state(call(ScreenTimeRequest::Status)?)?;
        if !self.is_running() {
            if !expects_protection(&state) {
                self.local().missing = false;
            }
            self.refresh_backup(&state, plans);
        }
        let mut local = self.local();
        local.expected = expects_protection(&state);
        // Without the web filter, macOS has nothing to check quietly.
        let failed = local.expected && filters(&state) && state.drift.is_none();
        let unchecked = local.unchecked(failed);
        Ok(Status {
            phase: state.phase,
            full_unlock_delay: delay(&state),
            remaining_delay: state.remaining_delay,
            filters_websites: filters(&state),
            in_use: state
                .configuration
                .as_ref()
                .is_some_and(|it| plans.blocks.iter().any(|block| it.is_used_by(block))),
            needed: needed(&state, plans, local.missing),
            unchecked,
            code_confirmed_at: state.code_confirmed_at.map(|it| it.unix_seconds() * 1000.0),
            backup: local.backup.clone(),
            activity: local.activity,
        })
    }

    /// The message that must show now.
    pub fn reminder(&self, status: &Result<Status, HostError>) -> Option<Reminder> {
        let mut local = self.local();
        let reminder = match status {
            Ok(status) if status.needed == Some(Needed::Repair) => Some(Reminder::Removed),
            Ok(status) => status.unchecked.then_some(Reminder::Unchecked),
            Err(error) => {
                // A service that answers with an error has a Screen Time state it cannot use.
                let answered = !matches!(
                    error.code.as_str(),
                    "service_unavailable" | "service_not_installed"
                );
                let failed = local.expected || answered;
                local.unchecked(failed).then_some(Reminder::Unchecked)
            }
        };
        let is_quiet = local.activity.is_some()
            || local
                .ended_at
                .is_some_and(|at| at.elapsed() < QUIET_AFTER_RUN)
            || local
                .snoozed_until
                .is_some_and(|until| Instant::now() < until);
        reminder.filter(|_| !is_quiet)
    }

    pub fn snooze(&self) {
        self.local().snoozed_until = Some(Instant::now() + SNOOZE);
    }

    /// The report about the screen that stopped the last run.
    pub fn report(&self) -> Option<PathBuf> {
        self.local().report.clone()
    }

    /// A restored code has its own wait. Start it when the user asks to end a Hard Pause
    /// plan. `plans` is the reply to that request.
    pub fn plan_end_requested(&self, id: Id, plans: serde_json::Value) {
        let is_lockdown = serde_json::from_value::<Snapshot>(plans).is_ok_and(|plans| {
            plans.blocks.iter().any(|block| {
                block.id == id && block.draft.protection_mode == ProtectionMode::Lockdown
            })
        });
        if !is_lockdown {
            return;
        }
        let state = call(ScreenTimeRequest::Status).and_then(state);
        if state.is_ok_and(|it| it.phase == PublicPhase::Active && delay(&it) > 0.0) {
            let _ = call(ScreenTimeRequest::RequestEnd);
        }
    }

    /// Runs one operation. Blocks for some minutes. An error with a report has the code
    /// `screen_time_report`.
    pub fn run(&self, operation: Operation) -> Result<Outcome, HostError> {
        let Ok(_running) = self.running.try_lock() else {
            return Err(HostError::new(
                "screen_time",
                "Screen Time is in use by another Hard Pause step. Wait for it to finish, then try again.",
            ));
        };
        {
            let mut local = self.local();
            local.activity = Some("Checking Screen Time…");
            local.report = None;
        }
        let screen = ScreenTime::default();
        let result = self.perform(&screen, operation);
        let mut local = self.local();
        local.activity = None;
        local.ended_at = Some(Instant::now());
        local.backup_key = None;
        local.report = screen.report();
        match result {
            Ok(outcome) => Ok(outcome),
            Err(Stop::Screen(Failure::CurrentCodeRequired)) => Ok(Outcome {
                needs_current_code: true,
                ..Outcome::default()
            }),
            Err(Stop::Screen(failure)) => {
                local.missing |= matches!(
                    failure,
                    Failure::ProtectionMissing
                        | Failure::WebFilterNotVerified
                        | Failure::ContentRestrictionsRequired
                );
                let code = if local.report.is_some() {
                    "screen_time_report"
                } else {
                    "screen_time"
                };
                Err(HostError::new(code, failure.to_string()))
            }
            Err(Stop::Other(error)) => Err(error),
        }
    }

    fn perform(&self, screen: &ScreenTime, operation: Operation) -> Run<Outcome> {
        if matches!(operation, Operation::LastCode) {
            let code = call(ScreenTimeRequest::LastCode)?.last_code;
            return Ok(Outcome {
                last_code: code.map(|code| code.as_str().to_owned()),
                ..Outcome::default()
            });
        }
        if !screen_time::is_allowed() {
            return Err(Failure::AccessibilityRequired.into());
        }
        let status = state(call(ScreenTimeRequest::Status)?)?;
        if expects_protection(&status) || status.phase == PublicPhase::ReleaseInProgress {
            let has_next = self.settle_code(screen)?;
            if has_next && matches!(operation, Operation::ReplaceCode) {
                return Ok(Outcome::done(REPLACED));
            }
        }
        self.operate(screen, operation)
    }

    fn operate(&self, screen: &ScreenTime, operation: Operation) -> Run<Outcome> {
        match operation {
            Operation::SetUp {
                filter_websites,
                current_code,
            } => self.set_up(screen, filter_websites, current_code.as_deref()),
            Operation::Repair => self.repair(screen),
            Operation::ReplaceCode => self.replace_code(screen),
            Operation::Remove => self.remove(screen),
            Operation::SyncWebsites { replace } => self.sync_websites(screen, replace, SYNCED),
            Operation::RestoreBackup => self.restore_backup(screen),
            Operation::LastCode => Ok(Outcome::default()),
        }
    }

    // MARK: - Setup

    fn set_up(
        &self,
        screen: &ScreenTime,
        filter_websites: bool,
        current: Option<&str>,
    ) -> Run<Outcome> {
        let status = state(call(ScreenTimeRequest::Status)?)?;
        let (operation, has_code) = match (status.phase, status.operation_id) {
            (PublicPhase::PendingSetup, Some(id)) => {
                if self.local().checked_setup != Some(id) {
                    if let Some(outcome) = self.finish_earlier_setup(screen, id, current)? {
                        return Ok(outcome);
                    }
                }
                let found = screen.inspect(filters(&status), current)?;
                if shares(&status) && !found.shares_across_devices {
                    return Err(Failure::SharingRequired.into());
                }
                let request = OperationRequest {
                    operation_id: id,
                    share_across_devices_verified: None,
                };
                let resumed = credential(ScreenTimeRequest::ResumeSetup(request))?;
                (resumed, found.has_code)
            }
            _ => {
                screen.enable_sharing(current)?;
                let found = screen.inspect(filter_websites, current)?;
                if !found.shares_across_devices {
                    return Err(Failure::SharingRequired.into());
                }
                // The service refuses when it has a code already.
                let started = credential(ScreenTimeRequest::BeginSetup(Configuration {
                    full_unlock_delay: 0.0,
                    enables_adult_filter: filter_websites,
                    filter_was_already_enabled: found.filters_adult_websites,
                    share_across_devices_verified: Some(true),
                    keeps_code_for_legacy_plans: None,
                }))?;
                (started, found.has_code)
            }
        };
        let (operation, status) = operation;
        self.step("Setting the code…");
        self.save_backup(&operation, &status, None)?;
        self.local().checked_setup = None;
        let code = operation.passcode.as_str();
        let old = current.filter(|_| has_code);
        if let Err(failure) = screen.prepare_code(code, old, filters(&status), false) {
            // Screen Time never had this code.
            self.mark_released(&operation);
            return Err(failure.into());
        }
        // From here Screen Time can have the new code, also after an error.
        screen.install_code(code)?;
        self.complete_setup(screen, &operation, &status)
    }

    /// Finishes a setup that stopped after the code was set. `None` when Screen Time has no
    /// code, so that setup must set it.
    fn finish_earlier_setup(
        &self,
        screen: &ScreenTime,
        id: Id,
        current: Option<&str>,
    ) -> Run<Option<Outcome>> {
        let (operation, status) = credential(ScreenTimeRequest::ResumeSetup(OperationRequest {
            operation_id: id,
            share_across_devices_verified: None,
        }))?;
        self.save_backup(&operation, &status, None)?;
        match self.complete_setup(screen, &operation, &status) {
            Err(Stop::Screen(
                Failure::VerificationRequired
                | Failure::ProtectionMissing
                | Failure::WebFilterNotVerified,
            )) => {}
            other => return other.map(Some),
        }
        // The check also fails for unfinished restrictions. Look which code there is.
        self.step("Checking Screen Time…");
        let has_code = screen.has_code()?;
        if !has_code {
            self.mark_released(&operation);
        }
        self.local().checked_setup = Some(id);
        if has_code && current.is_none() {
            return Err(Failure::CurrentCodeRequired.into());
        }
        Ok(None)
    }

    fn complete_setup(
        &self,
        screen: &ScreenTime,
        operation: &Credential,
        status: &ScreenTimeSnapshot,
    ) -> Run<Outcome> {
        self.step("Checking the code…");
        let found = screen.verify(operation.passcode.as_str(), filters(status), shares(status))?;
        call(ScreenTimeRequest::CompleteSetup(OperationRequest {
            operation_id: operation.operation_id,
            share_across_devices_verified: Some(found.shares_across_devices),
        }))?;
        self.local().checked_setup = None;
        if filters(status) {
            self.sync_websites(screen, None, SET)
        } else {
            Ok(Outcome::done(SET))
        }
    }

    // MARK: - Repair, removal and restore

    fn repair(&self, screen: &ScreenTime) -> Run<Outcome> {
        let (operation, status) = credential(ScreenTimeRequest::CurrentCode)?;
        let current = screen.has_code()?.then_some(&operation.passcode);
        self.save_backup(&operation, &status, None)?;
        self.apply_code(screen, &operation, current, &status)?;
        if filters(&status) {
            return self.sync_websites(screen, None, RESTORED);
        }
        self.local().missing = false;
        Ok(Outcome::done(RESTORED))
    }

    /// Every code stays saved until Screen Time accepts the new one.
    fn replace_code(&self, screen: &ScreenTime) -> Run<Outcome> {
        let (old, status) = credential(ScreenTimeRequest::CurrentCode)?;
        // Without iCloud Keychain, stop before the service has a new code.
        self.save_backup(&old, &status, None)?;
        let (new, _) = credential(ScreenTimeRequest::ReplaceCode)?;
        self.save_backup(&old, &status, Some(&new.passcode))?;
        let current = screen.has_code()?.then_some(&old.passcode);
        self.apply_code(screen, &new, current, &status)?;
        Ok(Outcome::done(REPLACED))
    }

    /// Finds the saved code that Screen Time accepts and tells the service: a replacement can
    /// stop halfway, and another Mac can replace the code. True when it is the next code.
    fn settle_code(&self, screen: &ScreenTime) -> Run<bool> {
        let (current, status) = credential(ScreenTimeRequest::CurrentCode)?;
        if !screen.has_code()? {
            if status.replacing_code {
                self.apply_code(screen, &current, None, &status)?;
            }
            return Ok(false);
        }
        let next = status
            .replacing_code
            .then(|| credential(ScreenTimeRequest::ReplaceCode).ok())
            .flatten()
            .map(|(next, _)| next);
        for code in next.iter().chain([&current]) {
            if accepts(screen, &code.passcode)? {
                confirm(code)?;
                return Ok(code != &current);
            }
        }
        let next = next.map(|it| it.passcode);
        let saved = backup::owned().map_err(|reason| HostError::new("screen_time", reason))?;
        for code in saved
            .map(|it| it.codes_besides(&current.passcode, None))
            .unwrap_or_default()
        {
            if Some(&code) != next.as_ref() && accepts(screen, &code)? {
                call(ScreenTimeRequest::AdoptCode(code))?;
                return Ok(false);
            }
        }
        Err(Failure::VerificationRequired.into())
    }

    /// Brings Screen Time from the `current` code to `code`, and proves that it works.
    fn apply_code(
        &self,
        screen: &ScreenTime,
        code: &Credential,
        current: Option<&Passcode>,
        status: &ScreenTimeSnapshot,
    ) -> Run<()> {
        let text = code.passcode.as_str();
        let current = current.map(Passcode::as_str);
        if shares(status) {
            screen.enable_sharing(current)?;
        }
        self.step("Setting the code…");
        if screen.prepare_code(text, current, filters(status), true)? {
            screen.install_code(text)?;
        }
        self.step("Checking the code…");
        screen.verify(text, filters(status), shares(status))?;
        confirm(code)
    }

    fn remove(&self, screen: &ScreenTime) -> Run<Outcome> {
        let mut status = state(call(ScreenTimeRequest::Status)?)?;
        if status.phase == PublicPhase::Active {
            status = state(call(ScreenTimeRequest::RequestEnd)?)?;
        }
        if status.phase == PublicPhase::WaitingForFullUnlock {
            return Ok(Outcome::done(
                "The wait has started. Protection stays on until it finishes.",
            ));
        }
        self.step("Removing the code…");
        let (operation, status) = credential(ScreenTimeRequest::BeginRelease)?;
        let filter = status
            .configuration
            .as_ref()
            .filter(|it| it.enables_adult_filter);
        if filter.is_some() {
            self.remove_own_websites(screen)?;
        }
        let turn_off = filter.is_some_and(|it| !it.filter_was_already_enabled);
        screen.release(operation.passcode.as_str(), turn_off)?;
        call(ScreenTimeRequest::CompleteRelease(OperationRequest {
            operation_id: operation.operation_id,
            share_across_devices_verified: None,
        }))?;
        self.mark_released(&operation);
        Ok(Outcome::done(REMOVED))
    }

    fn restore_backup(&self, screen: &ScreenTime) -> Run<Outcome> {
        let failed = |message: String| HostError::new("screen_time", message);
        if state(call(ScreenTimeRequest::Status)?)?.phase == PublicPhase::Active {
            // An earlier restore gave the code to the service already.
            return self.repair(screen);
        }
        let backup = backup::restorable()
            .map_err(failed)?
            .ok_or_else(|| failed("There is no Screen Time code to restore.".to_owned()))?;
        let mut code = backup.passcode.clone();
        if screen.has_code()? {
            // The copy can be older than the code. NEVER give the service an unproven one.
            let mut codes = vec![code.clone()];
            codes.extend(backup.codes_besides(&code, None));
            code = 'found: {
                for code in codes {
                    if accepts(screen, &code)? {
                        break 'found code;
                    }
                }
                return Err(Failure::VerificationRequired.into());
            };
        }
        call(ScreenTimeRequest::Restore(RestoreRequest {
            passcode: code.clone(),
            setup: Configuration {
                // NEVER sooner than on the other device, and at least one day.
                full_unlock_delay: backup
                    .restore_delay
                    .clamp(MINIMUM_RESTORED_WAIT, MAXIMUM_DELAY),
                enables_adult_filter: backup.enables_adult_filter,
                filter_was_already_enabled: backup.filter_was_already_enabled,
                share_across_devices_verified: Some(true),
                keeps_code_for_legacy_plans: None,
            },
        }))?;
        backup::set_owned(backup.id);
        self.step("Checking the code…");
        screen.verify(code.as_str(), backup.enables_adult_filter, true)?;
        confirm(&credential(ScreenTimeRequest::CurrentCode)?.0)?;
        Ok(Outcome::done(RESTORED))
    }

    // MARK: - Websites

    /// Brings the lists in Screen Time to the active plans.
    fn sync_websites(
        &self,
        screen: &ScreenTime,
        replace: Option<Overwrite>,
        message: &'static str,
    ) -> Run<Outcome> {
        self.step("Syncing websites…");
        let sync = website_sync(ScreenTimeRequest::InspectWebsites)?;
        if !screen.has_code()? {
            return Err(Failure::ProtectionMissing.into());
        }
        let found = screen.websites(sync.passcode.as_str())?;
        let restricted = changes(
            &found.restricted,
            &sync.targets.restricted,
            &sync.mirrored.restricted,
        );
        let allowed = changes(
            &found.allowed,
            &sync.targets.allowed,
            &sync.mirrored.allowed,
        );
        let foreign = Overwrite {
            restricted: restricted.foreign.clone(),
            allowed: allowed.foreign.clone(),
        };
        if foreign != Overwrite::default() && replace.as_ref() != Some(&foreign) {
            return Ok(Outcome {
                overwrite: Some(foreign),
                ..Outcome::default()
            });
        }
        let updated = self.change_websites(screen, &sync, &restricted, &allowed, |updated| {
            is_exactly(&updated.restricted, &sync.targets.restricted)
                && is_exactly(&updated.allowed, &sync.targets.allowed)
        })?;
        if !updated {
            return Err(Failure::ProtectionMissing.into());
        }
        self.local().missing = false;
        Ok(Outcome::done(message))
    }

    /// Before the code goes, removes every website that Hard Pause added, and no other.
    fn remove_own_websites(&self, screen: &ScreenTime) -> Run<()> {
        let sync = website_sync(ScreenTimeRequest::InspectWebsites)?;
        if sync.mirrored == WebsiteTargets::default() && sync.operation_id.is_none() {
            return Ok(());
        }
        let found = screen.websites(sync.passcode.as_str())?;
        let own = |entries: &[Website], mirrored: &[String]| Changes {
            add: Vec::new(),
            foreign: Vec::new(),
            remove: texts(entries.iter().filter(|entry| {
                entry
                    .domain
                    .as_ref()
                    .is_some_and(|domain| mirrored.contains(domain))
            })),
        };
        let restricted = own(&found.restricted, &sync.mirrored.restricted);
        let allowed = own(&found.allowed, &sync.mirrored.allowed);
        let removed = self.change_websites(screen, &sync, &restricted, &allowed, |updated| {
            both(&domains(&updated.restricted), &sync.mirrored.restricted).is_empty()
                && both(&domains(&updated.allowed), &sync.mirrored.allowed).is_empty()
        })?;
        if removed {
            Ok(())
        } else {
            Err(Failure::WebsiteSyncUnavailable.into())
        }
    }

    /// Tells the service first, changes the lists, and completes ONLY a verified result.
    fn change_websites(
        &self,
        screen: &ScreenTime,
        sync: &WebsiteSync,
        restricted: &Changes,
        allowed: &Changes,
        verify: impl Fn(&Websites) -> bool,
    ) -> Run<bool> {
        let claimed = website_sync(ScreenTimeRequest::ClaimWebsites(WebsiteSyncClaim {
            domains: restricted.add.clone(),
            allowed_domains: allowed.add.clone(),
            expected_domains: sync.targets.restricted.clone(),
            expected_allowed_domains: sync.targets.allowed.clone(),
        }))?;
        let operation_id = claimed
            .operation_id
            .ok_or_else(|| HostError::unavailable("The website sync did not start."))?;
        let updated = screen.update_websites(
            claimed.passcode.as_str(),
            &restricted.add,
            &restricted.remove,
            &allowed.add,
            &allowed.remove,
        )?;
        if !verify(&updated) {
            return Ok(false);
        }
        call(ScreenTimeRequest::CompleteWebsites(WebsiteSyncCompletion {
            operation_id,
            verified_domains: domains(&updated.restricted),
            verified_allowed_domains: domains(&updated.allowed),
            mirrored_domains: both(&claimed.mirrored.restricted, &sync.targets.restricted),
            mirrored_allowed_domains: both(&claimed.mirrored.allowed, &sync.targets.allowed),
        }))?;
        Ok(true)
    }

    // MARK: - iCloud Keychain backup

    /// Saves the code before Screen Time gets it. Without a backup NOTHING changes.
    fn save_backup(
        &self,
        operation: &Credential,
        status: &ScreenTimeSnapshot,
        next: Option<&Passcode>,
    ) -> Result<(), HostError> {
        let plans = list_plans()?;
        let _saving = self.saving_backup();
        let result = store_backup(operation, status, &plans, next);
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

    fn mark_released(&self, operation: &Credential) {
        let _saving = self.saving_backup();
        let result = backup::owned().and_then(|owned| match owned {
            Some(backup) if backup.has(&operation.passcode) && !backup.released => {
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
    fn refresh_backup(&self, state: &ScreenTimeSnapshot, plans: &Snapshot) {
        let wait = longest_wait(state, plans);
        let key = Some((state.phase, wait));
        if self.local().backup_key == key {
            return;
        }
        let _saving = self.saving_backup();
        let status = match state.phase {
            PublicPhase::Inactive => {
                backup::restorable().map(|it| it.map(|_| BackupStatus::Restorable))
            }
            _ if expects_protection(state) => credential(ScreenTimeRequest::CurrentCode)
                .map_err(|error| error.message)
                .and_then(|(operation, _)| store_backup(&operation, state, plans, None))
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
    next_code: Option<&Passcode>,
) -> Result<(), String> {
    let previous = backup::owned()?.filter(|backup| {
        backup.has(&operation.passcode)
            && ((expects_protection(state) && !backup.released)
                || operation.operation_id == backup.id)
    });
    let configuration = state.configuration.as_ref();
    let next = Backup {
        id: previous.as_ref().map_or(operation.operation_id, |it| it.id),
        passcode: operation.passcode.clone(),
        other_codes: previous.as_ref().map_or_else(
            || next_code.into_iter().cloned().collect(),
            |it| it.codes_besides(&operation.passcode, next_code),
        ),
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entries(texts: &[&str]) -> Vec<Website> {
        texts
            .iter()
            .map(|text| Website {
                text: (*text).to_owned(),
                domain: (!text.contains('/')).then(|| (*text).to_owned()),
            })
            .collect()
    }

    fn list(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn plans_the_website_changes() {
        let found = entries(&["keep.com", "old.com", "user.com", "keep.com/page"]);
        let changes = changes(
            &found,
            &list(&["keep.com", "new.com"]),
            &list(&["keep.com", "old.com"]),
        );
        assert_eq!(changes.add, ["new.com"]);
        assert_eq!(changes.remove, ["old.com", "user.com", "keep.com/page"]);
        // The user must agree to lose these.
        assert_eq!(changes.foreign, ["user.com", "keep.com/page"]);
        assert!(!is_exactly(&found, &list(&["keep.com"])));
        assert!(is_exactly(
            &entries(&["b.com", "a.com"]),
            &list(&["a.com", "b.com"])
        ));
    }

    #[test]
    fn finds_the_step_that_is_needed() {
        let plans: Snapshot = serde_json::from_value(json!({
            "blocks": [],
            "effectiveRestrictions": { "blockedDomains": [], "blockedURLPatterns": [], "contributingBlockIDs": [] },
            "protection": { "serviceVersion": "19", "isEnforcing": true, "issues": [] },
        }))
        .unwrap();
        let state = |phase: &str, extra: serde_json::Value| -> ScreenTimeSnapshot {
            let mut value = json!({
                "phase": phase,
                "configuration": { "fullUnlockDelay": 0, "enablesAdultFilter": true, "filterWasAlreadyEnabled": false },
                "websiteSyncPending": false,
                "confirmedWebsiteTargets": { "restricted": [], "allowed": [] },
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value(value).unwrap()
        };
        let active = state("active", json!({}));
        assert_eq!(needed(&active, &plans, false), None);
        assert_eq!(needed(&active, &plans, true), Some(Needed::Repair));
        let drifted = state(
            "active",
            json!({ "drift": true, "websiteSyncPending": true }),
        );
        assert_eq!(needed(&drifted, &plans, false), Some(Needed::Repair));
        let pending = state("active", json!({ "websiteSyncPending": true }));
        assert_eq!(needed(&pending, &plans, false), Some(Needed::SyncWebsites));
        let replacing = state("active", json!({ "replacingCode": true }));
        assert_eq!(needed(&replacing, &plans, false), Some(Needed::ReplaceCode));
        let ready = state("readyForRelease", json!({}));
        assert_eq!(needed(&ready, &plans, true), Some(Needed::Remove));
        let inactive = state("inactive", json!({}));
        assert_eq!(needed(&inactive, &plans, true), None);
    }

    #[test]
    fn reminds_while_protection_cannot_be_checked() {
        let host = Host::default();
        let long_ago = Instant::now().checked_sub(CHECK_GRACE);
        let down = Err(HostError::unavailable("No answer."));
        let unreadable = Err(HostError::new("state_unavailable", "Not readable."));

        // Nothing says that Screen Time was on.
        host.local().unchecked_since = long_ago;
        assert_eq!(host.reminder(&down), None);
        // A restart of the service is no problem yet.
        assert_eq!(host.reminder(&unreadable), None);
        host.local().unchecked_since = long_ago;
        assert_eq!(host.reminder(&unreadable), Some(Reminder::Unchecked));
        host.local().expected = true;
        assert_eq!(host.reminder(&down), Some(Reminder::Unchecked));
        host.snooze();
        assert_eq!(host.reminder(&down), None);
    }
}
