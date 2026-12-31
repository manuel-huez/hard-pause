use std::collections::BTreeSet;

use super::{
    Credential, OperationRequest, Passcode, PasscodeVault, RestoreRequest, ScreenTimeError,
    ScreenTimeReply, ScreenTimeRequest, ScreenTimeSnapshot, ScreenTimeState, ScreenTimeStorage,
    StoredPhase, WebsiteSync, WebsiteTargets, CHECKPOINT_INTERVAL, MINIMUM_RESTORED_WAIT,
};
use crate::engine::Clock;
use crate::model::{Id, Snapshot};
use crate::signed_time::{credit, SignedSample};
use crate::Error;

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

pub(super) type ScreenTimeResult<T = ()> = Result<T, ScreenTimeError>;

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
                if !self.state.expects_screen_time() {
                    return Err(ScreenTimeError::ProtectionNotActive);
                }
                reply.credential = Some(Credential {
                    operation_id: Id::new_random(),
                    passcode: self.passcode()?,
                });
            }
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
    pub fn credit(&mut self, sample: &SignedSample) -> ScreenTimeResult {
        if !self.is_waiting() {
            return Ok(());
        }
        let reading = self.clock.read();
        self.change(|state| {
            state.advance(&reading);
            credit(
                &mut state.signed_anchor,
                &mut state.accumulated_elapsed,
                &reading,
                sample,
            );
            Ok(())
        })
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
        self.change(|state| {
            state.phase = StoredPhase::Active;
            state.operation_id = None;
            Ok(())
        })
    }

    fn begin_release(&mut self, snapshot: &Snapshot) -> ScreenTimeResult<Credential> {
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
        let passcode = Passcode::new(request.passcode.as_str().to_owned())?;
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
        let phase =
            self.state.expects_screen_time() || self.state.phase == StoredPhase::ReleaseInProgress;
        if phase && self.state.filters_websites() {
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
