use std::collections::BTreeSet;

use hard_pause_core::policy::normalize_domain;
use serde::{Deserialize, Serialize};

use super::{
    has_website_rules, PublicPhase, ScreenTimeError, ScreenTimeSnapshot, WebsiteSyncClaim,
    WebsiteSyncCompletion, WebsiteTargets, MAXIMUM_DELAY, MINIMUM_DELAY, STATE_SCHEMA_VERSION,
    WEBSITE_SYNC_UNAVAILABLE,
};
use crate::model::{
    AppleDate, BlockSnapshot, ClockReading, Id, Phase, ProtectionMode, Snapshot,
    MAXIMUM_BOOT_IDENTIFIER_LENGTH,
};
use crate::signed_time::SignedAnchor;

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

    pub(super) fn validate(&self) -> Result<(), ScreenTimeError> {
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
    pub(super) fn start(configuration: Configuration, phase: StoredPhase) -> Self {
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

    pub(super) fn request_end(&mut self, reading: &ClockReading) -> Result<(), ScreenTimeError> {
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
    pub(super) fn reconcile_plan_use(&mut self, has_dependent_plans: bool, reading: &ClockReading) {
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

    pub(super) fn advance(&mut self, reading: &ClockReading) {
        if self.phase != StoredPhase::WaitingForFullUnlock {
            return;
        }
        self.accumulated_elapsed = reading.project(
            self.accumulated_elapsed,
            self.anchor_continuous_time,
            &self.anchor_boot_identifier,
        );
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

    pub(super) fn ends_with_plans(&self) -> bool {
        self.configuration
            .as_ref()
            .is_some_and(|configuration| configuration.full_unlock_delay == 0.0)
    }

    pub(super) fn filters_websites(&self) -> bool {
        self.configuration
            .as_ref()
            .is_some_and(|configuration| configuration.enables_adult_filter)
    }

    /// True while Screen Time must hold the code and the websites.
    pub(super) fn expects_screen_time(&self) -> bool {
        matches!(
            self.phase,
            StoredPhase::Active | StoredPhase::WaitingForFullUnlock
        )
    }

    pub(super) fn depends_on(&self, block: &BlockSnapshot) -> bool {
        self.configuration
            .as_ref()
            .is_some_and(|configuration| configuration.is_used_by(block))
    }

    /// The code may leave Screen Time: nothing uses it and normal protection is healthy.
    pub(super) fn is_safe_for_release(&self, snapshot: &Snapshot) -> bool {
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

    pub(super) fn claim_websites(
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

    pub(super) fn complete_websites(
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

    pub(super) fn snapshot(&self) -> ScreenTimeSnapshot {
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
                (self.expects_screen_time() || self.phase == StoredPhase::ReleaseInProgress)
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

fn is_domain_list(domains: &[String]) -> bool {
    domains.windows(2).all(|pair| pair[0] < pair[1])
        && domains
            .iter()
            .all(|domain| normalize_domain(domain).as_ref() == Some(domain))
}

fn is_subset(domains: &[String], of: &[String]) -> bool {
    domains.iter().all(|domain| of.contains(domain))
}
