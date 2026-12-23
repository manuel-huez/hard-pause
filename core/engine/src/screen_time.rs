//! Screen Time protection on Mac: the lifecycle of the private Screen Time code and the
//! websites mirrored into Screen Time.
//!
//! The service creates the 4-digit code, keeps it in its vault and gives it to the app only
//! to set, use or remove it in System Settings. A code is never deleted before the user's
//! wait has ended and the app has confirmed that Screen Time no longer uses it.
//!
//! `inactive` → `provisioningSetup` (the code is being saved) → `pendingSetup` (the app sets
//! it in Screen Time) → `active` → `waitingForFullUnlock` → `releaseInProgress` (the app
//! removes it) → `completingRelease` (the vault forgets it) → `inactive`. A zero full-unlock
//! delay means that protection ends with its plans.

use std::collections::BTreeSet;
use std::fmt;

use hard_pause_core::clock::{self, ClockCheckpoint};
use hard_pause_core::policy::normalize_domain;
use serde::{Deserialize, Serialize};

use crate::browser_protection::{has_website_rules, WebsiteTargets, MAXIMUM_DELAY, MINIMUM_DELAY};
use crate::engine::Clock;
use crate::ipc::{self, ErrorPayload, MAXIMUM_ERROR_MESSAGE_BYTES};
use crate::json;
use crate::model::{
    utf8_prefix, AppleDate, BlockSnapshot, ClockReading, Id, Phase, ProtectionMode, Snapshot,
    MAXIMUM_BOOT_IDENTIFIER_LENGTH,
};
use crate::signed_time::{credit, SignedAnchor, SignedSample};
use crate::store::{self, SecretStore, StateFile};
use crate::Error;

/// Envelope purpose of the sealed state.
pub const STATE_PURPOSE: &str = "apple-lockdown";
/// The sealed state file in the protected data folder.
pub const STATE_FILE_NAME: &str = "apple-lockdown-state-v1.json";
/// A restored code is never released sooner than this, whatever its backup says.
pub const MINIMUM_RESTORED_WAIT: f64 = 24.0 * 60.0 * 60.0;
const STATE_SCHEMA_VERSION: i64 = 1;
const MAXIMUM_STATE_BYTES: usize = 32 * 1024;
const CHECKPOINT_INTERVAL: f64 = 30.0;

// MARK: - State

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StoredPhase {
    Inactive,
    ProvisioningSetup,
    PendingSetup,
    Active,
    WaitingForFullUnlock,
    ReleaseInProgress,
    CompletingRelease,
}

/// What the user chose at setup. Also the body of `beginScreenTimeSetup`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Configuration {
    /// 0: protection ends with its plans. Otherwise 60 s to 366 days.
    #[serde(default)]
    pub full_unlock_delay: f64,
    pub enables_adult_filter: bool,
    pub filter_was_already_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_across_devices_verified: Option<bool>,
    /// Every active plan keeps the code, not only plans with website rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeps_code_for_legacy_plans: Option<bool>,
}

impl Configuration {
    /// True while `block` needs the code or the websites in Screen Time.
    pub fn is_used_by(&self, block: &BlockSnapshot) -> bool {
        !matches!(block.phase, Phase::Inactive {})
            && (self.keeps_code_for_legacy_plans == Some(true)
                || block.draft.protection_mode == ProtectionMode::Lockdown
                || (self.enables_adult_filter && has_website_rules(&block.draft.rules)))
    }

    fn validate(&self) -> Result<(), ScreenTimeError> {
        let delay = self.full_unlock_delay;
        if delay.is_finite() && (delay == 0.0 || (MINIMUM_DELAY..=MAXIMUM_DELAY).contains(&delay)) {
            Ok(())
        } else {
            Err(ScreenTimeError::InvalidRequest(
                "The Screen Time protection full unlock delay is invalid.",
            ))
        }
    }
}

/// An unfinished website sync. Its targets stay the goal until it is complete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebsiteSyncPermit {
    #[serde(rename = "operationID")]
    pub operation_id: Id,
    pub targets: WebsiteTargets,
}

/// Persisted Screen Time state, schema 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenTimeState {
    pub schema_version: i64,
    pub phase: StoredPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<Configuration>,
    #[serde(
        rename = "credentialID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub credential_id: Option<Id>,
    /// The new code while it replaces the current one. Screen Time can have either.
    #[serde(
        rename = "nextCredentialID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub next_credential_id: Option<Id>,
    /// A code that Screen Time does not use, until the vault forgets it.
    #[serde(
        rename = "replacedCredentialID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub replaced_credential_id: Option<Id>,
    /// When Screen Time last accepted the current code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_confirmed_at: Option<AppleDate>,
    #[serde(
        rename = "operationID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_id: Option<Id>,
    pub accumulated_elapsed: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_continuous_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_boot_identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_at_elapsed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_at_wall_time: Option<AppleDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_anchor: Option<SignedAnchor>,
    /// Websites that Hard Pause added to the Screen Time lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirrored_domains: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirrored_allowed_domains: Option<Vec<String>>,
    /// The targets that the app last confirmed in Screen Time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_website_targets: Option<WebsiteTargets>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_used_plan: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_website_sync: Option<WebsiteSyncPermit>,
}

impl Default for ScreenTimeState {
    fn default() -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            phase: StoredPhase::Inactive,
            configuration: None,
            credential_id: None,
            next_credential_id: None,
            replaced_credential_id: None,
            code_confirmed_at: None,
            operation_id: None,
            accumulated_elapsed: 0.0,
            anchor_continuous_time: None,
            anchor_boot_identifier: None,
            requested_at_elapsed: None,
            requested_at_wall_time: None,
            signed_anchor: None,
            mirrored_domains: None,
            mirrored_allowed_domains: None,
            confirmed_website_targets: None,
            has_used_plan: None,
            pending_website_sync: None,
        }
    }
}

impl ScreenTimeState {
    /// A new code: `provisioningSetup` for setup, or `active` for a code that Screen Time
    /// already uses.
    fn start(configuration: Configuration, phase: StoredPhase) -> Self {
        let restored = phase == StoredPhase::Active;
        Self {
            phase,
            configuration: Some(configuration),
            credential_id: Some(Id::new_random()),
            operation_id: (!restored).then(Id::new_random),
            has_used_plan: Some(restored),
            ..Self::default()
        }
    }

    fn request_end(&mut self, reading: &ClockReading) -> Result<(), ScreenTimeError> {
        match self.phase {
            StoredPhase::Active => {
                self.phase = StoredPhase::WaitingForFullUnlock;
                self.accumulated_elapsed = 0.0;
                self.requested_at_elapsed = Some(0.0);
                self.requested_at_wall_time = Some(reading.wall_time);
                self.anchor_continuous_time = Some(reading.continuous_time);
                self.anchor_boot_identifier = reading.boot_identifier.clone();
                self.signed_anchor = None;
                Ok(())
            }
            StoredPhase::WaitingForFullUnlock => {
                self.advance(reading);
                Ok(())
            }
            StoredPhase::ReleaseInProgress | StoredPhase::CompletingRelease => {
                Err(ScreenTimeError::ReleaseAlreadyRequested)
            }
            _ => Err(ScreenTimeError::ProtectionNotActive),
        }
    }

    /// Zero-delay protection ends once a plan used it and no dependent plan is left.
    fn reconcile_plan_use(&mut self, has_dependent_plans: bool, reading: &ClockReading) {
        if !self.ends_with_plans() || self.phase != StoredPhase::Active {
            return;
        }
        if has_dependent_plans {
            self.has_used_plan = Some(true);
        } else if self.has_used_plan == Some(true) {
            // Active always accepts the request.
            let _ = self.request_end(reading);
        }
    }

    fn advance(&mut self, reading: &ClockReading) {
        if self.phase != StoredPhase::WaitingForFullUnlock {
            return;
        }
        let projection = clock::project(
            &ClockCheckpoint {
                logical_time: self.accumulated_elapsed,
                elapsed_since_boot: self.anchor_continuous_time,
                boot_identifier: self.anchor_boot_identifier.clone(),
            },
            &clock::ClockReading {
                elapsed_since_boot: reading.continuous_time,
                boot_identifier: reading.boot_identifier.clone(),
            },
        );
        self.accumulated_elapsed = projection.logical_time;
        self.anchor_continuous_time = Some(reading.continuous_time);
        self.anchor_boot_identifier = reading.boot_identifier.clone();
    }

    pub fn remaining_delay(&self) -> Option<f64> {
        if self.phase != StoredPhase::WaitingForFullUnlock {
            return None;
        }
        let delay = self.configuration.as_ref()?.full_unlock_delay;
        Some((self.requested_at_elapsed? + delay - self.accumulated_elapsed).max(0.0))
    }

    fn ends_with_plans(&self) -> bool {
        self.configuration
            .as_ref()
            .is_some_and(|configuration| configuration.full_unlock_delay == 0.0)
    }

    fn filters_websites(&self) -> bool {
        self.configuration
            .as_ref()
            .is_some_and(|configuration| configuration.enables_adult_filter)
    }

    /// True while Screen Time must hold the code and the websites.
    fn expects_screen_time(&self) -> bool {
        matches!(
            self.phase,
            StoredPhase::Active | StoredPhase::WaitingForFullUnlock
        )
    }

    /// True while Screen Time can have the code.
    fn expects_code(&self) -> bool {
        self.expects_screen_time() || self.phase == StoredPhase::ReleaseInProgress
    }

    fn depends_on(&self, block: &BlockSnapshot) -> bool {
        self.configuration
            .as_ref()
            .is_some_and(|configuration| configuration.is_used_by(block))
    }

    /// The code may leave Screen Time: nothing uses it and normal protection is healthy.
    fn is_safe_for_release(&self, snapshot: &Snapshot) -> bool {
        let unused = if self.ends_with_plans() {
            !snapshot.blocks.iter().any(|block| self.depends_on(block))
        } else {
            snapshot
                .blocks
                .iter()
                .all(|block| matches!(block.phase, Phase::Inactive {}))
                && snapshot
                    .effective_restrictions
                    .contributing_block_ids
                    .is_empty()
        };
        unused
            && snapshot.protection.is_enforcing
            && snapshot.protection.last_applied_at.is_some()
            && snapshot.protection.issues.is_empty()
    }

    fn claim_websites(
        &mut self,
        claim: &WebsiteSyncClaim,
        current: WebsiteTargets,
    ) -> Result<(), ScreenTimeError> {
        let targets = self
            .pending_website_sync
            .take()
            .map_or(current, |permit| permit.targets);
        if claim.expected_domains != targets.restricted
            || claim.expected_allowed_domains != targets.allowed
        {
            return Err(ScreenTimeError::WebsiteSyncTargetsChanged);
        }
        if !is_domain_list(&claim.domains)
            || !is_domain_list(&claim.allowed_domains)
            || !is_subset(&claim.domains, &targets.restricted)
            || !is_subset(&claim.allowed_domains, &targets.allowed)
        {
            return Err(WEBSITE_SYNC_UNAVAILABLE);
        }
        let union = |mirrored: &Option<Vec<String>>, added: &[String]| {
            let all: BTreeSet<&String> = mirrored.iter().flatten().chain(added).collect();
            Some(all.into_iter().cloned().collect())
        };
        self.mirrored_domains = union(&self.mirrored_domains, &claim.domains);
        self.mirrored_allowed_domains =
            union(&self.mirrored_allowed_domains, &claim.allowed_domains);
        // A new ID for each claim: a late reply of an earlier app run cannot finish this one.
        self.pending_website_sync = Some(WebsiteSyncPermit {
            operation_id: Id::new_random(),
            targets,
        });
        Ok(())
    }

    fn complete_websites(
        &mut self,
        completion: &WebsiteSyncCompletion,
    ) -> Result<(), ScreenTimeError> {
        let targets = match self.pending_website_sync.take() {
            Some(permit) if permit.operation_id == completion.operation_id => permit.targets,
            _ => return Err(ScreenTimeError::OperationMismatch),
        };
        let lists = [
            &completion.verified_domains,
            &completion.verified_allowed_domains,
            &completion.mirrored_domains,
            &completion.mirrored_allowed_domains,
        ];
        let kept = |mirrored: &Option<Vec<String>>, required: &[String], now: &[String]| {
            mirrored
                .iter()
                .flatten()
                .all(|domain| !required.contains(domain) || now.contains(domain))
        };
        let releasing = self.phase == StoredPhase::ReleaseInProgress;
        let removed = |verified: &[String], mirrored: &Option<Vec<String>>| {
            !mirrored
                .iter()
                .flatten()
                .any(|domain| verified.contains(domain))
        };
        let verified = if releasing {
            targets == WebsiteTargets::default()
                && removed(&completion.verified_domains, &self.mirrored_domains)
                && removed(
                    &completion.verified_allowed_domains,
                    &self.mirrored_allowed_domains,
                )
        } else {
            completion.verified_domains == targets.restricted
                && completion.verified_allowed_domains == targets.allowed
        };
        if !verified
            || !lists.iter().all(|list| is_domain_list(list))
            || !is_subset(&completion.mirrored_domains, &targets.restricted)
            || !is_subset(&completion.mirrored_allowed_domains, &targets.allowed)
            || !kept(
                &self.mirrored_domains,
                &targets.restricted,
                &completion.mirrored_domains,
            )
            || !kept(
                &self.mirrored_allowed_domains,
                &targets.allowed,
                &completion.mirrored_allowed_domains,
            )
        {
            return Err(ScreenTimeError::InvalidRequest(
                "Screen Time website verification is incomplete.",
            ));
        }
        self.mirrored_domains = Some(completion.mirrored_domains.clone());
        self.mirrored_allowed_domains = Some(completion.mirrored_allowed_domains.clone());
        self.confirmed_website_targets = (!releasing).then_some(targets);
        Ok(())
    }

    fn snapshot(&self) -> ScreenTimeSnapshot {
        let phase = match self.phase {
            StoredPhase::Inactive => PublicPhase::Inactive,
            StoredPhase::ProvisioningSetup | StoredPhase::PendingSetup => PublicPhase::PendingSetup,
            StoredPhase::Active => PublicPhase::Active,
            StoredPhase::WaitingForFullUnlock if self.remaining_delay() == Some(0.0) => {
                PublicPhase::ReadyForRelease
            }
            StoredPhase::WaitingForFullUnlock => PublicPhase::WaitingForFullUnlock,
            StoredPhase::ReleaseInProgress | StoredPhase::CompletingRelease => {
                PublicPhase::ReleaseInProgress
            }
        };
        ScreenTimeSnapshot {
            phase,
            configuration: self.configuration.clone(),
            remaining_delay: self.remaining_delay(),
            operation_id: self.operation_id,
            website_sync_pending: self.pending_website_sync.is_some(),
            confirmed_website_targets: self.confirmed_website_targets.clone(),
            replacing_code: self.next_credential_id.is_some(),
            code_confirmed_at: self.code_confirmed_at,
            drift: None,
        }
    }

    pub fn validate(&self) -> Result<(), ScreenTimeError> {
        let time = |value: Option<f64>| value.is_none_or(|v| v.is_finite() && v >= 0.0);
        let targets = |value: &WebsiteTargets| {
            is_domain_list(&value.restricted)
                && is_domain_list(&value.allowed)
                && !value.restricted.iter().any(|d| value.allowed.contains(d))
        };
        let confirmed = !matches!(
            self.phase,
            StoredPhase::Inactive | StoredPhase::ProvisioningSetup | StoredPhase::PendingSetup
        );
        let common = self.schema_version == STATE_SCHEMA_VERSION
            && time(Some(self.accumulated_elapsed))
            && time(self.anchor_continuous_time)
            && time(self.requested_at_elapsed)
            && self
                .anchor_boot_identifier
                .as_ref()
                .is_none_or(|v| v.len() <= MAXIMUM_BOOT_IDENTIFIER_LENGTH)
            && self
                .requested_at_elapsed
                .is_none_or(|v| v <= self.accumulated_elapsed)
            && self.requested_at_wall_time.is_none_or(|v| v.0.is_finite())
            && self.code_confirmed_at.is_none_or(|v| v.0.is_finite())
            && (self.expects_code()
                || (self.next_credential_id.is_none() && self.replaced_credential_id.is_none()))
            && self.mirrored_domains.is_some() == self.mirrored_allowed_domains.is_some()
            && self
                .mirrored_domains
                .iter()
                .chain(&self.mirrored_allowed_domains)
                .all(|list| is_domain_list(list))
            && self
                .confirmed_website_targets
                .as_ref()
                .is_none_or(|v| confirmed && self.filters_websites() && targets(v))
            && self.pending_website_sync.as_ref().is_none_or(|permit| {
                self.expects_code()
                    && self.filters_websites()
                    && targets(&permit.targets)
                    && (self.phase != StoredPhase::ReleaseInProgress
                        || permit.targets == WebsiteTargets::default())
            });
        let requested = self.requested_at_elapsed.is_some();
        let consistent = requested == self.requested_at_wall_time.is_some()
            && match self.phase {
                StoredPhase::Inactive => {
                    self.configuration.is_none()
                        && self.credential_id.is_none()
                        && self.operation_id.is_none()
                        && !requested
                        && self.mirrored_domains.is_none()
                        && self.confirmed_website_targets.is_none()
                }
                phase => {
                    let waits = matches!(
                        phase,
                        StoredPhase::WaitingForFullUnlock
                            | StoredPhase::ReleaseInProgress
                            | StoredPhase::CompletingRelease
                    );
                    self.configuration
                        .as_ref()
                        .is_some_and(|value| value.validate().is_ok())
                        && self.credential_id.is_some()
                        && self.operation_id.is_some() != self.expects_screen_time()
                        && requested == waits
                        && (phase != StoredPhase::WaitingForFullUnlock
                            || self.anchor_continuous_time.is_some())
                }
            };
        if common && consistent {
            Ok(())
        } else {
            Err(ScreenTimeError::StateUnavailable)
        }
    }
}

/// Sorted, unique and normalized.
fn is_domain_list(domains: &[String]) -> bool {
    domains.windows(2).all(|pair| pair[0] < pair[1])
        && domains
            .iter()
            .all(|domain| normalize_domain(domain).as_ref() == Some(domain))
}

fn is_subset(domains: &[String], of: &[String]) -> bool {
    domains.iter().all(|domain| of.contains(domain))
}

// MARK: - Requests and replies

/// The Screen Time code. Its text never appears in logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Passcode(String);

impl Passcode {
    pub fn new(value: String) -> Result<Self, ScreenTimeError> {
        if value.len() == 4 && value.bytes().all(|byte| byte.is_ascii_digit()) {
            Ok(Self(value))
        } else {
            Err(ScreenTimeError::CredentialUnavailable)
        }
    }

    fn generate() -> Result<Self, ScreenTimeError> {
        let mut digits = String::new();
        while digits.len() < 4 {
            let mut byte = [0];
            getrandom::fill(&mut byte).map_err(|_| ScreenTimeError::CredentialStoreFailed)?;
            // Bytes from 250 up would make some digits more likely.
            if byte[0] < 250 {
                digits.push(char::from(b'0' + byte[0] % 10));
            }
        }
        Ok(Self(digits))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Passcode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PublicPhase {
    Inactive,
    PendingSetup,
    Active,
    WaitingForFullUnlock,
    ReadyForRelease,
    ReleaseInProgress,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenTimeSnapshot {
    pub phase: PublicPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<Configuration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_delay: Option<f64>,
    #[serde(
        rename = "operationID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_id: Option<Id>,
    pub website_sync_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_website_targets: Option<WebsiteTargets>,
    /// A new code is saved, but Screen Time did not confirm it yet.
    #[serde(default)]
    pub replacing_code: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_confirmed_at: Option<AppleDate>,
    /// Screen Time no longer matches: its web filter is off or misses a website. `None` when
    /// this is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<bool>,
}

/// The code with the operation it belongs to. Only the app receives it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credential {
    #[serde(rename = "operationID")]
    pub operation_id: Id,
    pub passcode: Passcode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationRequest {
    #[serde(rename = "operationID")]
    pub operation_id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_across_devices_verified: Option<bool>,
}

/// Starts protection for a code that Screen Time already uses, from its synced backup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RestoreRequest {
    pub passcode: Passcode,
    pub setup: Configuration,
}

/// The websites to bring into Screen Time and those that Hard Pause added before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebsiteSync {
    /// Set after a claim. `completeWebsiteSync` needs it.
    #[serde(
        rename = "operationID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_id: Option<Id>,
    pub passcode: Passcode,
    pub targets: WebsiteTargets,
    pub mirrored: WebsiteTargets,
}

/// Records which websites the app will add before it adds them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebsiteSyncClaim {
    pub domains: Vec<String>,
    pub allowed_domains: Vec<String>,
    pub expected_domains: Vec<String>,
    pub expected_allowed_domains: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebsiteSyncCompletion {
    #[serde(rename = "operationID")]
    pub operation_id: Id,
    pub verified_domains: Vec<String>,
    pub verified_allowed_domains: Vec<String>,
    pub mirrored_domains: Vec<String>,
    pub mirrored_allowed_domains: Vec<String>,
}

/// Screen Time operations as they travel to the service: `{"op", "request"?}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", content = "request")]
pub enum ScreenTimeRequest {
    #[serde(rename = "screenTimeStatus")]
    Status,
    #[serde(rename = "beginScreenTimeSetup")]
    BeginSetup(Configuration),
    #[serde(rename = "resumeScreenTimeSetup")]
    ResumeSetup(OperationRequest),
    #[serde(rename = "completeScreenTimeSetup")]
    CompleteSetup(OperationRequest),
    #[serde(rename = "requestScreenTimeEnd")]
    RequestEnd,
    #[serde(rename = "beginScreenTimeRelease")]
    BeginRelease,
    #[serde(rename = "completeScreenTimeRelease")]
    CompleteRelease(OperationRequest),
    #[serde(rename = "restoreScreenTime")]
    Restore(RestoreRequest),
    /// The current code, for the iCloud Keychain backup and for repair.
    #[serde(rename = "currentScreenTimeCode")]
    CurrentCode,
    /// A new code to replace the current one. The same code until it is confirmed.
    #[serde(rename = "replaceScreenTimeCode")]
    ReplaceCode,
    /// Screen Time accepted this code, which another Mac set.
    #[serde(rename = "adoptScreenTimeCode")]
    AdoptCode(Passcode),
    /// Screen Time accepted the code of this credential.
    #[serde(rename = "confirmScreenTimeCode")]
    ConfirmCode(OperationRequest),
    /// The code removed at the last full unlock, for devices that still use it.
    #[serde(rename = "lastScreenTimeCode")]
    LastCode,
    #[serde(rename = "inspectWebsiteSync")]
    InspectWebsites,
    #[serde(rename = "claimWebsiteSync")]
    ClaimWebsites(WebsiteSyncClaim),
    #[serde(rename = "completeWebsiteSync")]
    CompleteWebsites(WebsiteSyncCompletion),
}

pub const SCREEN_TIME_OPS: [&str; 16] = [
    "screenTimeStatus",
    "beginScreenTimeSetup",
    "resumeScreenTimeSetup",
    "completeScreenTimeSetup",
    "requestScreenTimeEnd",
    "beginScreenTimeRelease",
    "completeScreenTimeRelease",
    "restoreScreenTime",
    "currentScreenTimeCode",
    "replaceScreenTimeCode",
    "adoptScreenTimeCode",
    "confirmScreenTimeCode",
    "lastScreenTimeCode",
    "inspectWebsiteSync",
    "claimWebsiteSync",
    "completeWebsiteSync",
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenTimeReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_time: Option<ScreenTimeSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<Credential>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_code: Option<Passcode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website_sync: Option<WebsiteSync>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorPayload>,
}

impl ScreenTimeReply {
    pub fn failure(error: &ScreenTimeError) -> Self {
        Self {
            error: Some(ErrorPayload {
                code: error.code().to_owned(),
                message: utf8_prefix(&error.to_string(), MAXIMUM_ERROR_MESSAGE_BYTES),
            }),
            ..Self::default()
        }
    }

    pub fn encode_for_wire(&self) -> Vec<u8> {
        ipc::encode(self).unwrap_or_else(|_| {
            ipc::encode(&Self::failure(&ScreenTimeError::StateUnavailable))
                .expect("an error reply is small")
        })
    }
}

const WEBSITE_SYNC_UNAVAILABLE: ScreenTimeError =
    ScreenTimeError::InvalidRequest("Screen Time website sync is not available.");

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenTimeError {
    InvalidRequest(&'static str),
    SetupAlreadyPending,
    SetupNotPending,
    OperationMismatch,
    ProtectionNotActive,
    ReleaseAlreadyRequested,
    ReleaseNotReady,
    NormalProtectionActiveOrUnhealthy,
    ReleaseInProgress,
    CredentialUnavailable,
    CredentialStoreFailed,
    StateUnavailable,
    WebsiteSyncPending,
    WebsiteSyncTargetsChanged,
    /// The state file could not be read or written.
    Storage(Error),
}

impl ScreenTimeError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::SetupAlreadyPending => "setup_pending",
            Self::SetupNotPending => "setup_not_pending",
            Self::OperationMismatch => "operation_mismatch",
            Self::ProtectionNotActive => "protection_inactive",
            Self::ReleaseAlreadyRequested => "release_pending",
            Self::ReleaseNotReady => "release_not_ready",
            Self::NormalProtectionActiveOrUnhealthy => "normal_protection_active",
            Self::ReleaseInProgress => "release_in_progress",
            Self::CredentialUnavailable => "credential_unavailable",
            Self::CredentialStoreFailed => "credential_store_failed",
            Self::StateUnavailable => "state_unavailable",
            Self::WebsiteSyncPending => "website_sync_pending",
            Self::WebsiteSyncTargetsChanged => "website_sync_targets_changed",
            Self::Storage(error) => error.code(),
        }
    }
}

impl fmt::Display for ScreenTimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidRequest(message) => message,
            Self::SetupAlreadyPending => "Screen Time setup is already in progress.",
            Self::SetupNotPending => "Screen Time setup is not in progress.",
            Self::OperationMismatch => "The Screen Time change is out of date. Try again.",
            Self::ProtectionNotActive => "Screen Time protection is not on.",
            Self::ReleaseAlreadyRequested => "Screen Time protection is already ending.",
            Self::ReleaseNotReady => "The wait to remove the Screen Time code is not over.",
            Self::NormalProtectionActiveOrUnhealthy => {
                "A plan still needs Screen Time, or protection has a problem."
            }
            Self::ReleaseInProgress => "Remove the Screen Time code first.",
            Self::CredentialUnavailable => {
                "Hard Pause cannot read the Screen Time code. Nothing changed."
            }
            Self::CredentialStoreFailed => "Hard Pause cannot save the Screen Time code safely.",
            Self::StateUnavailable => "Hard Pause cannot read its Screen Time state.",
            Self::WebsiteSyncPending => "Update the websites in Screen Time first.",
            Self::WebsiteSyncTargetsChanged => {
                "Your plans changed during the Screen Time update. Update the websites again."
            }
            Self::Storage(error) => return error.fmt(f),
        })
    }
}

impl std::error::Error for ScreenTimeError {}

impl From<Error> for ScreenTimeError {
    fn from(error: Error) -> Self {
        Self::Storage(error)
    }
}

// MARK: - Storage

/// Where the code is kept, apart from the state file (the System Keychain).
pub trait PasscodeVault {
    fn save(&mut self, id: Id, passcode: &Passcode) -> Result<(), ScreenTimeError>;
    /// `None` when the vault does not hold this code.
    fn read(&self, id: Id) -> Result<Option<Passcode>, ScreenTimeError>;
    fn delete(&mut self, id: Id) -> Result<(), ScreenTimeError>;
    fn is_empty(&self) -> Result<bool, ScreenTimeError>;
    /// Replaces the code kept after the last full unlock. It is never removed.
    fn save_last_released(&mut self, passcode: &Passcode) -> Result<(), ScreenTimeError>;
    fn read_last_released(&self) -> Result<Option<Passcode>, ScreenTimeError>;
}

pub trait ScreenTimeStorage {
    /// The inactive default when nothing was ever saved; any doubt fails.
    fn load(&mut self) -> Result<ScreenTimeState, Error>;
    fn save(&mut self, state: &ScreenTimeState) -> Result<(), Error>;
}

/// The sealed state file. A marker in the secret store proves that the file existed, so a
/// missing file fails closed.
pub struct SealedScreenTimeStore<K, F> {
    secrets: K,
    file: F,
}

impl<K: SecretStore, F: StateFile> SealedScreenTimeStore<K, F> {
    pub fn new(secrets: K, file: F) -> Self {
        Self { secrets, file }
    }

    /// Reads without changing anything, for checks before an install or removal.
    pub fn load_read_only(&self) -> Result<ScreenTimeState, Error> {
        let Some(raw) = self.file.read(2 * MAXIMUM_STATE_BYTES + 4 * 1024)? else {
            return if store::has_committed_marker(&self.secrets)? {
                Err(Error::UnreadableState(
                    "the Screen Time state is missing".to_owned(),
                ))
            } else {
                Ok(ScreenTimeState::default())
            };
        };
        let payload = store::open(&self.secrets, &raw, STATE_PURPOSE)?;
        let state: ScreenTimeState = serde_json::from_slice(&payload)
            .map_err(|error| Error::UnreadableState(error.to_string()))?;
        state
            .validate()
            .map_err(|error| Error::UnreadableState(error.to_string()))?;
        Ok(state)
    }
}

impl<K: SecretStore, F: StateFile> ScreenTimeStorage for SealedScreenTimeStore<K, F> {
    fn load(&mut self) -> Result<ScreenTimeState, Error> {
        self.load_read_only()
    }

    fn save(&mut self, state: &ScreenTimeState) -> Result<(), Error> {
        // Never replace a state that cannot be read.
        self.load_read_only()?;
        state
            .validate()
            .map_err(|error| Error::StateWriteFailed(error.to_string()))?;
        let data = json::encode_sorted(state)?;
        if data.len() > MAXIMUM_STATE_BYTES {
            return Err(Error::StateWriteFailed(
                "the Screen Time state is too large".to_owned(),
            ));
        }
        let sealed = store::seal(&mut self.secrets, &data, STATE_PURPOSE)?;
        self.file.write_atomic(&sealed)?;
        store::mark_committed(&mut self.secrets)
    }
}

// MARK: - Engine

/// What macOS says about the Screen Time web filter: a hint, because only System Settings
/// can confirm the code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebFilter {
    pub enabled: bool,
    pub denied: BTreeSet<String>,
    pub allowed: BTreeSet<String>,
}

pub struct ScreenTimeEngine<S, V, C> {
    store: S,
    vault: V,
    clock: C,
    state: ScreenTimeState,
    filter: Option<WebFilter>,
    last_checkpoint: f64,
}

type ScreenTimeResult<T = ()> = Result<T, ScreenTimeError>;

impl<S: ScreenTimeStorage, V: PasscodeVault, C: Clock> ScreenTimeEngine<S, V, C> {
    pub fn new(mut store: S, vault: V, clock: C) -> Result<Self, Error> {
        let state = store.load()?;
        Ok(Self {
            store,
            vault,
            clock,
            state,
            filter: None,
            last_checkpoint: 0.0,
        })
    }

    pub fn handle(&mut self, request: &ScreenTimeRequest, snapshot: &Snapshot) -> ScreenTimeReply {
        let mut reply = match self.perform(request, snapshot) {
            Ok(reply) => reply,
            Err(error) => return ScreenTimeReply::failure(&error),
        };
        reply.screen_time = Some(self.snapshot());
        reply
    }

    fn perform(
        &mut self,
        request: &ScreenTimeRequest,
        snapshot: &Snapshot,
    ) -> ScreenTimeResult<ScreenTimeReply> {
        use ScreenTimeRequest as R;
        let mut reply = ScreenTimeReply::default();
        self.reconcile(snapshot)?;
        match request {
            R::Status => {
                if self.state.phase == StoredPhase::Inactive && !self.vault.is_empty()? {
                    return Err(ScreenTimeError::StateUnavailable);
                }
            }
            R::BeginSetup(configuration) => {
                self.require_no_code()?;
                configuration.validate()?;
                self.commit(ScreenTimeState::start(
                    configuration.clone(),
                    StoredPhase::ProvisioningSetup,
                ))?;
                reply.credential = Some(self.setup_credential()?);
            }
            R::ResumeSetup(request) => {
                if self.state.operation_id != Some(request.operation_id) {
                    return Err(ScreenTimeError::OperationMismatch);
                }
                reply.credential = Some(self.setup_credential()?);
            }
            R::CompleteSetup(request) => {
                self.complete_setup(request)?;
                self.reconcile(snapshot)?;
            }
            R::RequestEnd => {
                if self.state.ends_with_plans()
                    && self.state.phase == StoredPhase::Active
                    && !self.state.is_safe_for_release(snapshot)
                {
                    return Err(ScreenTimeError::InvalidRequest(
                        "Screen Time protection ends with its plans.",
                    ));
                }
                let reading = self.clock.read();
                self.change(|state| state.request_end(&reading))?;
            }
            R::BeginRelease => reply.credential = Some(self.begin_release(snapshot)?),
            R::CompleteRelease(request) => self.complete_release(request)?,
            R::Restore(request) => self.restore(request)?,
            R::CurrentCode => {
                self.require_protection()?;
                reply.credential = Some(Credential {
                    operation_id: self
                        .state
                        .credential_id
                        .ok_or(ScreenTimeError::StateUnavailable)?,
                    passcode: self.passcode()?,
                });
            }
            R::ReplaceCode => reply.credential = Some(self.replace_code()?),
            R::AdoptCode(passcode) => self.adopt_code(passcode)?,
            R::ConfirmCode(request) => self.confirm_code(request.operation_id)?,
            R::LastCode => {
                if self.state.phase != StoredPhase::Inactive {
                    return Err(ScreenTimeError::InvalidRequest(
                        "The last removed code shows only while Screen Time protection is off.",
                    ));
                }
                reply.last_code = self.vault.read_last_released()?;
            }
            R::InspectWebsites => {
                self.require_website_filter()?;
                reply.website_sync = Some(self.website_sync(self.website_targets(snapshot))?);
            }
            R::ClaimWebsites(claim) => {
                self.require_website_filter()?;
                // Read the code first: a sync that cannot use it must not be claimed.
                self.passcode()?;
                let targets = self.website_targets(snapshot);
                self.change(|state| state.claim_websites(claim, targets.clone()))?;
                reply.website_sync = Some(self.website_sync(targets)?);
            }
            R::CompleteWebsites(completion) => {
                self.change(|state| state.complete_websites(completion))?;
            }
        }
        Ok(reply)
    }

    /// Runs every second with the current plans: follows them, saves the wait every 30 s and
    /// finishes an interrupted release.
    pub fn tick(&mut self, snapshot: &Snapshot) {
        let _ = self.reconcile(snapshot);
        let now = self.clock.read().continuous_time;
        if now >= self.last_checkpoint && now - self.last_checkpoint < CHECKPOINT_INTERVAL {
            return;
        }
        self.last_checkpoint = now;
        match self.state.phase {
            StoredPhase::WaitingForFullUnlock => {
                let _ = self.commit(self.state.clone());
            }
            StoredPhase::CompletingRelease => {
                let _ = self.finish_release();
            }
            _ => {}
        }
    }

    pub fn state(&self) -> &ScreenTimeState {
        &self.state
    }

    /// `None` when macOS does not say. Returns true when the drift result changed.
    pub fn set_filter(&mut self, filter: Option<WebFilter>) -> bool {
        let before = self.drift();
        self.filter = filter;
        before != self.drift()
    }

    /// A Hard Pause (lockdown) plan can start only while this is true.
    pub fn is_active_for_lockdown(&self) -> bool {
        self.state.phase == StoredPhase::Active
            || (self.state.phase == StoredPhase::WaitingForFullUnlock
                && !self.state.ends_with_plans())
    }

    /// Why no plan may start or change now.
    pub fn require_no_transition(&self) -> ScreenTimeResult {
        if self.state.pending_website_sync.is_some() {
            return Err(ScreenTimeError::WebsiteSyncPending);
        }
        let releasing = matches!(
            self.state.phase,
            StoredPhase::ReleaseInProgress | StoredPhase::CompletingRelease
        ) || (self.state.phase == StoredPhase::WaitingForFullUnlock
            && self.state.ends_with_plans());
        if releasing {
            return Err(ScreenTimeError::ReleaseInProgress);
        }
        Ok(())
    }

    /// Hard Pause may be removed only when no code exists.
    pub fn require_safe_removal(&self) -> ScreenTimeResult {
        if self.state.phase != StoredPhase::Inactive {
            return Err(ScreenTimeError::ReleaseInProgress);
        }
        if !self.vault.is_empty()? {
            return Err(ScreenTimeError::StateUnavailable);
        }
        Ok(())
    }

    pub fn is_waiting(&self) -> bool {
        self.state.phase == StoredPhase::WaitingForFullUnlock
    }

    /// Adds the time that a signed sample proves to the running wait.
    pub fn credit(&mut self, sample: &SignedSample) {
        if !self.is_waiting() {
            return;
        }
        let reading = self.clock.read();
        let _ = self.change(|state| {
            state.advance(&reading);
            credit(
                &mut state.signed_anchor,
                &mut state.accumulated_elapsed,
                &reading,
                sample,
            );
            Ok(())
        });
    }

    fn snapshot(&self) -> ScreenTimeSnapshot {
        ScreenTimeSnapshot {
            drift: self.drift(),
            ..self.state.snapshot()
        }
    }

    fn drift(&self) -> Option<bool> {
        if !self.state.expects_screen_time() || !self.state.filters_websites() {
            return None;
        }
        let filter = self.filter.as_ref()?;
        let targets = self.state.confirmed_website_targets.as_ref();
        let covered = targets.is_none_or(|targets| {
            targets.restricted.iter().all(|d| filter.denied.contains(d))
                && targets.allowed.iter().all(|d| filter.allowed.contains(d))
        });
        Some(!filter.enabled || !covered)
    }

    fn commit(&mut self, candidate: ScreenTimeState) -> ScreenTimeResult {
        self.store.save(&candidate)?;
        self.state = candidate;
        Ok(())
    }

    fn change(
        &mut self,
        change: impl FnOnce(&mut ScreenTimeState) -> ScreenTimeResult,
    ) -> ScreenTimeResult {
        let mut candidate = self.state.clone();
        change(&mut candidate)?;
        if candidate == self.state {
            return Ok(());
        }
        self.commit(candidate)
    }

    fn reconcile(&mut self, snapshot: &Snapshot) -> ScreenTimeResult {
        let reading = self.clock.read();
        self.state.advance(&reading);
        let dependent = snapshot
            .blocks
            .iter()
            .any(|block| self.state.depends_on(block));
        self.change(|state| {
            state.reconcile_plan_use(dependent, &reading);
            Ok(())
        })
    }

    fn passcode(&self) -> ScreenTimeResult<Passcode> {
        let id = self
            .state
            .credential_id
            .ok_or(ScreenTimeError::CredentialUnavailable)?;
        self.vault
            .read(id)?
            .ok_or(ScreenTimeError::CredentialUnavailable)
    }

    fn require_no_code(&self) -> ScreenTimeResult {
        match self.state.phase {
            StoredPhase::Inactive if self.vault.is_empty()? => Ok(()),
            StoredPhase::Inactive => Err(ScreenTimeError::StateUnavailable),
            _ => Err(ScreenTimeError::SetupAlreadyPending),
        }
    }

    /// The code to set in Screen Time. The first call creates and saves it.
    fn setup_credential(&mut self) -> ScreenTimeResult<Credential> {
        let (Some(id), Some(operation_id)) = (self.state.credential_id, self.state.operation_id)
        else {
            return Err(ScreenTimeError::SetupNotPending);
        };
        let passcode = match self.state.phase {
            StoredPhase::PendingSetup => self.passcode()?,
            StoredPhase::ProvisioningSetup => {
                let passcode = match self.vault.read(id)? {
                    Some(passcode) => passcode,
                    None => {
                        let passcode = Passcode::generate()?;
                        self.save_code(id, &passcode)?;
                        passcode
                    }
                };
                self.change(|state| {
                    state.phase = StoredPhase::PendingSetup;
                    Ok(())
                })?;
                passcode
            }
            _ => return Err(ScreenTimeError::SetupNotPending),
        };
        Ok(Credential {
            operation_id,
            passcode,
        })
    }

    fn save_code(&mut self, id: Id, passcode: &Passcode) -> ScreenTimeResult {
        self.vault.save(id, passcode)?;
        if self.vault.read(id)?.as_ref() == Some(passcode) {
            Ok(())
        } else {
            Err(ScreenTimeError::CredentialStoreFailed)
        }
    }

    fn complete_setup(&mut self, request: &OperationRequest) -> ScreenTimeResult {
        self.require_operation(request, StoredPhase::PendingSetup)?;
        let shares = self
            .state
            .configuration
            .as_ref()
            .and_then(|value| value.share_across_devices_verified);
        if shares == Some(true) && request.share_across_devices_verified != Some(true) {
            return Err(ScreenTimeError::InvalidRequest(
                "Share Across Devices was not verified.",
            ));
        }
        self.passcode()?;
        let now = self.clock.read().wall_time;
        self.change(|state| {
            state.phase = StoredPhase::Active;
            state.code_confirmed_at = Some(now);
            state.operation_id = None;
            Ok(())
        })
    }

    fn require_protection(&self) -> ScreenTimeResult {
        if self.state.expects_code() {
            Ok(())
        } else {
            Err(ScreenTimeError::ProtectionNotActive)
        }
    }

    /// The ID of the next code. The state knows it before the vault has the code, so no code
    /// is ever unknown.
    fn next_credential_id(&mut self) -> ScreenTimeResult<Id> {
        self.require_protection()?;
        self.forget_replaced_code()?;
        self.change(|state| {
            state.next_credential_id.get_or_insert_with(Id::new_random);
            Ok(())
        })?;
        self.state
            .next_credential_id
            .ok_or(ScreenTimeError::StateUnavailable)
    }

    fn replace_code(&mut self) -> ScreenTimeResult<Credential> {
        if !self.state.expects_screen_time() {
            return Err(ScreenTimeError::ProtectionNotActive);
        }
        let id = self.next_credential_id()?;
        let passcode = match self.vault.read(id)? {
            Some(passcode) => passcode,
            None => {
                let current = self.passcode()?;
                let mut passcode = Passcode::generate()?;
                while passcode == current {
                    passcode = Passcode::generate()?;
                }
                self.save_code(id, &passcode)?;
                passcode
            }
        };
        Ok(Credential {
            operation_id: id,
            passcode,
        })
    }

    /// Screen Time accepted this code, so an unconfirmed next code is not in use.
    fn adopt_code(&mut self, passcode: &Passcode) -> ScreenTimeResult {
        let passcode = Passcode::new(passcode.0.clone())?;
        let id = self.next_credential_id()?;
        self.save_code(id, &passcode)?;
        self.confirm_code(id)
    }

    /// Screen Time accepted the current or the next code. The other one can go.
    fn confirm_code(&mut self, id: Id) -> ScreenTimeResult {
        self.require_protection()?;
        let now = self.clock.read().wall_time;
        let is_new = self.state.next_credential_id == Some(id);
        if is_new {
            if self.vault.read(id)?.is_none() {
                return Err(ScreenTimeError::CredentialUnavailable);
            }
            let current = self.passcode()?;
            self.vault.save_last_released(&current)?;
        } else if self.state.credential_id != Some(id) {
            return Err(ScreenTimeError::OperationMismatch);
        }
        self.change(|state| {
            let next = state.next_credential_id.take();
            if is_new {
                state.replaced_credential_id = state.credential_id.replace(id);
            } else if next.is_some() {
                state.replaced_credential_id = next;
            }
            state.code_confirmed_at = Some(now);
            Ok(())
        })?;
        // The confirmed code counts already. The next replacement or release tries this again.
        let _ = self.forget_replaced_code();
        Ok(())
    }

    fn forget_replaced_code(&mut self) -> ScreenTimeResult {
        let Some(id) = self.state.replaced_credential_id else {
            return Ok(());
        };
        if self.vault.read(id)?.is_some() {
            self.vault.delete(id)?;
        }
        self.change(|state| {
            state.replaced_credential_id = None;
            Ok(())
        })
    }

    fn begin_release(&mut self, snapshot: &Snapshot) -> ScreenTimeResult<Credential> {
        if self.state.next_credential_id.is_some() {
            return Err(ScreenTimeError::InvalidRequest(
                "Finish the new Screen Time code first.",
            ));
        }
        let started = self.state.phase == StoredPhase::ReleaseInProgress;
        if !started && self.state.pending_website_sync.is_some() {
            return Err(ScreenTimeError::WebsiteSyncPending);
        }
        if !self.state.is_safe_for_release(snapshot) {
            return Err(ScreenTimeError::NormalProtectionActiveOrUnhealthy);
        }
        if !started && self.state.remaining_delay() != Some(0.0) {
            return Err(ScreenTimeError::ReleaseNotReady);
        }
        let passcode = self.passcode()?;
        self.forget_replaced_code()?;
        self.change(|state| {
            state.phase = StoredPhase::ReleaseInProgress;
            state.operation_id.get_or_insert_with(Id::new_random);
            Ok(())
        })?;
        Ok(Credential {
            operation_id: self
                .state
                .operation_id
                .ok_or(ScreenTimeError::StateUnavailable)?,
            passcode,
        })
    }

    fn complete_release(&mut self, request: &OperationRequest) -> ScreenTimeResult {
        self.require_operation(request, StoredPhase::ReleaseInProgress)?;
        if self.state.pending_website_sync.is_some() {
            return Err(ScreenTimeError::WebsiteSyncPending);
        }
        self.forget_replaced_code()?;
        self.change(|state| {
            state.phase = StoredPhase::CompletingRelease;
            Ok(())
        })?;
        self.finish_release()
    }

    fn finish_release(&mut self) -> ScreenTimeResult {
        let id = self
            .state
            .credential_id
            .ok_or(ScreenTimeError::StateUnavailable)?;
        // Keep the removed code for a device that still uses it. An interrupted release may
        // have moved it already.
        match self.vault.read(id)? {
            Some(passcode) => self.vault.save_last_released(&passcode)?,
            None if self.vault.is_empty()? => {}
            None => return Err(ScreenTimeError::CredentialUnavailable),
        }
        self.vault.delete(id)?;
        self.commit(ScreenTimeState::default())
    }

    fn restore(&mut self, request: &RestoreRequest) -> ScreenTimeResult {
        self.require_no_code()?;
        request.setup.validate()?;
        if request.setup.full_unlock_delay < MINIMUM_RESTORED_WAIT {
            return Err(ScreenTimeError::InvalidRequest(
                "A restored Screen Time code needs a wait of at least one day.",
            ));
        }
        let passcode = Passcode::new(request.passcode.0.clone())?;
        let candidate = ScreenTimeState::start(request.setup.clone(), StoredPhase::Active);
        let id = candidate
            .credential_id
            .ok_or(ScreenTimeError::StateUnavailable)?;
        let result = self
            .save_code(id, &passcode)
            .and_then(|()| self.commit(candidate));
        if result.is_err() {
            // The backup still holds this code, so the unused local copy can go.
            let _ = self.vault.delete(id);
        }
        result
    }

    fn require_operation(
        &self,
        request: &OperationRequest,
        phase: StoredPhase,
    ) -> ScreenTimeResult {
        if self.state.phase != phase {
            return Err(if phase == StoredPhase::PendingSetup {
                ScreenTimeError::SetupNotPending
            } else {
                ScreenTimeError::ReleaseInProgress
            });
        }
        if self.state.operation_id != Some(request.operation_id) {
            return Err(ScreenTimeError::OperationMismatch);
        }
        Ok(())
    }

    fn require_website_filter(&self) -> ScreenTimeResult {
        if self.state.expects_code() && self.state.filters_websites() {
            Ok(())
        } else {
            Err(ScreenTimeError::ProtectionNotActive)
        }
    }

    /// A release removes every website that Hard Pause added.
    fn website_targets(&self, snapshot: &Snapshot) -> WebsiteTargets {
        if self.state.phase == StoredPhase::ReleaseInProgress {
            WebsiteTargets::default()
        } else {
            WebsiteTargets::from_snapshot(snapshot)
        }
    }

    fn website_sync(&self, targets: WebsiteTargets) -> ScreenTimeResult<WebsiteSync> {
        let permit = self.state.pending_website_sync.as_ref();
        Ok(WebsiteSync {
            operation_id: permit.map(|permit| permit.operation_id),
            passcode: self.passcode()?,
            targets: permit.map_or(targets, |permit| permit.targets.clone()),
            mirrored: WebsiteTargets {
                restricted: self.state.mirrored_domains.clone().unwrap_or_default(),
                allowed: self
                    .state
                    .mirrored_allowed_domains
                    .clone()
                    .unwrap_or_default(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;

    use super::*;
    use crate::model::{Draft, EffectiveRestrictions, ProtectionStatus};
    use crate::store::SecretItem;

    #[derive(Clone, Default)]
    struct Store(Rc<RefCell<ScreenTimeState>>);

    impl ScreenTimeStorage for Store {
        fn load(&mut self) -> Result<ScreenTimeState, Error> {
            Ok(self.0.borrow().clone())
        }

        fn save(&mut self, state: &ScreenTimeState) -> Result<(), Error> {
            state
                .validate()
                .map_err(|error| Error::StateWriteFailed(error.to_string()))?;
            *self.0.borrow_mut() = state.clone();
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct Vault(Rc<RefCell<Codes>>);

    type Codes = (HashMap<Id, Passcode>, Option<Passcode>);

    impl PasscodeVault for Vault {
        fn save(&mut self, id: Id, passcode: &Passcode) -> ScreenTimeResult {
            self.0.borrow_mut().0.insert(id, passcode.clone());
            Ok(())
        }
        fn read(&self, id: Id) -> ScreenTimeResult<Option<Passcode>> {
            Ok(self.0.borrow().0.get(&id).cloned())
        }
        fn delete(&mut self, id: Id) -> ScreenTimeResult {
            self.0.borrow_mut().0.remove(&id);
            Ok(())
        }
        fn is_empty(&self) -> ScreenTimeResult<bool> {
            Ok(self.0.borrow().0.is_empty())
        }
        fn save_last_released(&mut self, passcode: &Passcode) -> ScreenTimeResult {
            self.0.borrow_mut().1 = Some(passcode.clone());
            Ok(())
        }
        fn read_last_released(&self) -> ScreenTimeResult<Option<Passcode>> {
            Ok(self.0.borrow().1.clone())
        }
    }

    #[derive(Clone, Default)]
    struct TestClock(Rc<Cell<f64>>);

    impl Clock for TestClock {
        fn read(&self) -> ClockReading {
            ClockReading {
                wall_time: AppleDate(0.0),
                continuous_time: self.0.get(),
                boot_identifier: Some("boot".to_owned()),
            }
        }
    }

    type TestEngine = ScreenTimeEngine<Store, Vault, TestClock>;

    fn engine() -> (TestEngine, Store, Vault, TestClock) {
        let (store, vault, clock) = (Store::default(), Vault::default(), TestClock::default());
        let engine = ScreenTimeEngine::new(store.clone(), vault.clone(), clock.clone()).unwrap();
        (engine, store, vault, clock)
    }

    fn snapshot(domains: &[&str]) -> Snapshot {
        let blocks = if domains.is_empty() {
            Vec::new()
        } else {
            vec![BlockSnapshot {
                id: Id::new_random(),
                revision: 1,
                draft: Draft {
                    name: "Plan".to_owned(),
                    protection_mode: ProtectionMode::SoftLock,
                    rules: serde_json::from_value(serde_json::json!({
                        "blockedDomains": domains,
                        "blockedAdultDomains": [],
                        "blockedURLPatterns": [],
                        "blocksAdultWebsites": false,
                    }))
                    .unwrap(),
                    break_delay: 60.0,
                    break_duration: 60.0,
                    full_unlock_delay: 60.0,
                    elapsed_duration: None,
                },
                phase: Phase::Active {
                    natural_end_remaining: None,
                },
            }]
        };
        Snapshot {
            generated_at: None,
            blocks,
            effective_restrictions: EffectiveRestrictions::default(),
            protection: ProtectionStatus::new("19", true, Some(AppleDate(1.0)), &[], None, None),
        }
    }

    fn configuration(delay: f64) -> Configuration {
        Configuration {
            full_unlock_delay: delay,
            enables_adult_filter: true,
            filter_was_already_enabled: false,
            share_across_devices_verified: None,
            keeps_code_for_legacy_plans: None,
        }
    }

    fn operation(id: Id) -> OperationRequest {
        OperationRequest {
            operation_id: id,
            share_across_devices_verified: None,
        }
    }

    fn set_up(engine: &mut TestEngine, delay: f64, plans: &Snapshot) -> Passcode {
        let credential = engine
            .handle(
                &ScreenTimeRequest::BeginSetup(configuration(delay)),
                &snapshot(&[]),
            )
            .credential
            .unwrap();
        let resumed = engine.handle(
            &ScreenTimeRequest::ResumeSetup(operation(credential.operation_id)),
            &snapshot(&[]),
        );
        assert_eq!(resumed.credential.as_ref(), Some(&credential));
        let reply = engine.handle(
            &ScreenTimeRequest::CompleteSetup(operation(credential.operation_id)),
            plans,
        );
        assert_eq!(reply.screen_time.unwrap().phase, PublicPhase::Active);
        credential.passcode
    }

    fn error(reply: ScreenTimeReply) -> String {
        reply.error.unwrap().code
    }

    #[test]
    fn the_code_leaves_only_after_the_wait_and_is_kept() {
        let (mut engine, _, vault, clock) = engine();
        let plans = snapshot(&["example.com"]);
        let passcode = set_up(&mut engine, 3600.0, &plans);
        engine.handle(&ScreenTimeRequest::RequestEnd, &plans);
        clock.0.set(3599.0);
        let none = snapshot(&[]);
        let release = ScreenTimeRequest::BeginRelease;
        assert_eq!(error(engine.handle(&release, &none)), "release_not_ready");
        clock.0.set(3600.0);
        assert_eq!(
            error(engine.handle(&release, &plans)),
            "normal_protection_active"
        );
        let credential = engine.handle(&release, &none).credential.unwrap();
        assert_eq!(credential.passcode, passcode);
        assert!(engine.require_no_transition().is_err());
        // A crash after the vault moved the code must not strand the state.
        assert_eq!(
            error(engine.handle(
                &ScreenTimeRequest::CompleteRelease(operation(Id::new_random())),
                &none
            )),
            "operation_mismatch"
        );
        let done = engine.handle(
            &ScreenTimeRequest::CompleteRelease(operation(credential.operation_id)),
            &none,
        );
        assert_eq!(done.screen_time.unwrap().phase, PublicPhase::Inactive);
        assert!(vault.is_empty().unwrap());
        let last = engine.handle(&ScreenTimeRequest::LastCode, &none).last_code;
        assert_eq!(last, Some(passcode));
    }

    #[test]
    fn a_new_code_replaces_the_current_one_only_after_screen_time_accepts_it() {
        let (mut engine, store, vault, clock) = engine();
        let plans = snapshot(&["example.com"]);
        let old = set_up(&mut engine, 0.0, &plans);
        let current = ScreenTimeRequest::CurrentCode;
        let old_id = engine
            .handle(&current, &plans)
            .credential
            .unwrap()
            .operation_id;
        let new = engine
            .handle(&ScreenTimeRequest::ReplaceCode, &plans)
            .credential
            .unwrap();
        assert_ne!(new.passcode, old);

        // After a crash both codes are still there, and the new one is the same.
        let mut engine = ScreenTimeEngine::new(store, vault.clone(), clock).unwrap();
        let again = engine.handle(&ScreenTimeRequest::ReplaceCode, &plans);
        assert_eq!(again.credential.as_ref(), Some(&new));
        assert!(again.screen_time.unwrap().replacing_code);
        let kept = engine.handle(&current, &plans).credential.unwrap();
        assert_eq!(kept.passcode, old);
        let confirm = |id| ScreenTimeRequest::ConfirmCode(operation(id));
        assert_eq!(
            error(engine.handle(&confirm(Id::new_random()), &plans)),
            "operation_mismatch"
        );
        let none = snapshot(&[]);
        assert_eq!(
            error(engine.handle(&ScreenTimeRequest::BeginRelease, &none)),
            "invalid_request"
        );

        let done = engine.handle(&confirm(new.operation_id), &none);
        let status = done.screen_time.unwrap();
        assert!(!status.replacing_code && status.code_confirmed_at.is_some());
        assert_eq!(engine.handle(&current, &none).credential.unwrap(), new);
        assert_eq!(vault.read(old_id).unwrap(), None);
        assert_eq!(vault.read_last_released().unwrap(), Some(old));

        // Screen Time still has the current code: a new code that did not get there goes.
        let unused = engine.handle(&ScreenTimeRequest::ReplaceCode, &none);
        let unused = unused.credential.unwrap().operation_id;
        let settled = engine.handle(&confirm(new.operation_id), &none);
        assert!(!settled.screen_time.unwrap().replacing_code);
        assert_eq!(vault.read(unused).unwrap(), None);
        // Another Mac replaced the code.
        let other = Passcode::new("0042".to_owned()).unwrap();
        engine.handle(&ScreenTimeRequest::AdoptCode(other.clone()), &none);
        let adopted = engine.handle(&current, &none).credential.unwrap();
        assert_eq!(adopted.passcode, other);

        // Nothing is left behind that blocks a later setup.
        let release = engine.handle(&ScreenTimeRequest::BeginRelease, &none);
        let complete = operation(release.credential.unwrap().operation_id);
        // Another Mac can replace the code during a release too.
        engine.handle(&ScreenTimeRequest::AdoptCode(new.passcode), &none);
        let release = engine.handle(&ScreenTimeRequest::BeginRelease, &none);
        assert_ne!(release.credential.unwrap().passcode, other);
        engine.handle(&ScreenTimeRequest::CompleteRelease(complete), &none);
        assert!(vault.is_empty().unwrap());
    }

    #[test]
    fn zero_delay_protection_ends_with_its_last_plan() {
        let (mut engine, _, _, _) = engine();
        let plans = snapshot(&["example.com"]);
        set_up(&mut engine, 0.0, &plans);
        assert_eq!(
            error(engine.handle(&ScreenTimeRequest::RequestEnd, &plans)),
            "invalid_request"
        );
        engine.tick(&plans);
        assert!(engine.is_active_for_lockdown());
        engine.tick(&snapshot(&[]));
        assert!(!engine.is_active_for_lockdown());
        let status = engine.handle(&ScreenTimeRequest::Status, &snapshot(&[]));
        assert_eq!(
            status.screen_time.unwrap().phase,
            PublicPhase::ReadyForRelease
        );
    }

    #[test]
    fn website_sync_claims_before_it_writes_and_rejects_late_replies() {
        let (mut engine, _, _, _) = engine();
        let plans = snapshot(&["a.example", "b.example"]);
        set_up(&mut engine, 0.0, &plans);
        let claim = |domains: &[&str]| {
            ScreenTimeRequest::ClaimWebsites(WebsiteSyncClaim {
                domains: domains.iter().map(|d| (*d).to_owned()).collect(),
                allowed_domains: Vec::new(),
                expected_domains: vec!["a.example".to_owned(), "b.example".to_owned()],
                expected_allowed_domains: Vec::new(),
            })
        };
        let first = engine
            .handle(&claim(&["b.example"]), &plans)
            .website_sync
            .unwrap();
        let second = engine
            .handle(&claim(&["b.example"]), &plans)
            .website_sync
            .unwrap();
        assert_ne!(first.operation_id, second.operation_id);
        assert_eq!(second.mirrored.restricted, ["b.example"]);
        assert_eq!(
            engine.require_no_transition(),
            Err(ScreenTimeError::WebsiteSyncPending)
        );
        let completion = |id: Option<Id>, verified: &[&str]| {
            ScreenTimeRequest::CompleteWebsites(WebsiteSyncCompletion {
                operation_id: id.unwrap(),
                verified_domains: verified.iter().map(|d| (*d).to_owned()).collect(),
                verified_allowed_domains: Vec::new(),
                mirrored_domains: vec!["b.example".to_owned()],
                mirrored_allowed_domains: Vec::new(),
            })
        };
        let all = ["a.example", "b.example"];
        let late = engine.handle(&completion(first.operation_id, &all), &plans);
        assert_eq!(error(late), "operation_mismatch");
        let partial = engine.handle(&completion(second.operation_id, &["b.example"]), &plans);
        assert_eq!(error(partial), "invalid_request");
        let done = engine.handle(&completion(second.operation_id, &all), &plans);
        assert!(!done.screen_time.unwrap().website_sync_pending);
        engine.set_filter(Some(WebFilter {
            enabled: true,
            denied: BTreeSet::from(["a.example".to_owned()]),
            allowed: BTreeSet::new(),
        }));
        let status = engine.handle(&ScreenTimeRequest::Status, &plans);
        assert_eq!(status.screen_time.unwrap().drift, Some(true));
        engine.set_filter(None);
        let status = engine.handle(&ScreenTimeRequest::Status, &plans);
        assert_eq!(status.screen_time.unwrap().drift, None);
    }

    /// The state that the Swift service of 0.2.41 saves.
    #[test]
    fn reads_the_state_of_installed_macs() {
        let state: ScreenTimeState = serde_json::from_str(
            r#"{"accumulatedElapsed":0,"configuration":{"enablesAdultFilter":true,"filterWasAlreadyEnabled":true,"fullUnlockDelay":0,"keepsCodeForLegacyPlans":true,"shareAcrossDevicesVerified":true},"confirmedWebsiteTargets":{"allowed":[],"restricted":["example.com"]},"credentialID":"6F9619FF-8B86-D011-B42D-00C04FC964FF","hasUsedPlan":true,"mirroredAllowedDomains":[],"mirroredDomains":["example.com"],"pendingWebsiteSync":{"operationID":"6F9619FF-8B86-D011-B42D-00C04FC964FE","targets":{"allowed":[],"restricted":["example.com"]},"writer":{"processID":1,"startedAtMicroseconds":2,"startedAtSeconds":3}},"phase":"active","schemaVersion":1}"#,
        )
        .unwrap();
        state.validate().unwrap();
        let mut plan = snapshot(&["example.com"]).blocks.remove(0);
        plan.draft.rules.blocked_domains.clear();
        assert!(state.depends_on(&plan));
    }

    #[derive(Default)]
    struct Secrets(HashMap<SecretItem, Vec<u8>>);

    impl SecretStore for Secrets {
        fn read(&self, item: SecretItem) -> Result<Option<Vec<u8>>, Error> {
            Ok(self.0.get(&item).cloned())
        }
        fn write(&mut self, item: SecretItem, value: &[u8]) -> Result<(), Error> {
            self.0.insert(item, value.to_vec());
            Ok(())
        }
    }

    #[derive(Default)]
    struct File(Option<Vec<u8>>);

    impl StateFile for File {
        fn read(&self, _: usize) -> Result<Option<Vec<u8>>, Error> {
            Ok(self.0.clone())
        }
        fn write_atomic(&mut self, data: &[u8]) -> Result<(), Error> {
            self.0 = Some(data.to_vec());
            Ok(())
        }
    }

    #[test]
    fn a_missing_state_file_fails_closed() {
        let mut store = SealedScreenTimeStore::new(Secrets::default(), File::default());
        assert_eq!(store.load().unwrap(), ScreenTimeState::default());
        let state = ScreenTimeState::start(configuration(0.0), StoredPhase::Active);
        store.save(&state).unwrap();
        assert_eq!(store.load().unwrap(), state);
        store.file.0 = None;
        assert!(store.load().is_err());
        assert!(store.save(&ScreenTimeState::default()).is_err());
    }
}
