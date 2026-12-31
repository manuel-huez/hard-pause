//! The protected-service engine. The service owns one `Engine` behind a lock, calls
//! [`Engine::tick`] every second, [`Engine::repair_hosts`] when the hosts file
//! changes, and [`Engine::perform`] for each request.

use std::collections::BTreeMap;

use hard_pause_core::lifecycle::RequestKind;
use hard_pause_core::policy::is_literal_ip_address;
use hard_pause_core::transaction::{IntentFailurePolicy, TransactionPlan, TransactionStage};

use crate::ipc::{
    BlockRequest, CreateRequest, ProtectedRequest, RevisionRequest, UpdateRequest, SERVICE_VERSION,
};
use crate::model::{
    AppleDate, ClockReading, EffectiveRestrictions, Id, ProtectionIssue, ProtectionMode,
    ProtectionStatus, Snapshot, State,
};
use crate::Error;

/// Durable protected state with a transition journal. See [`crate::store::StateStore`].
pub trait StateStorage {
    /// Loads the state and finishes or discards an interrupted transition.
    fn load(&mut self) -> Result<State, Error>;
    /// Commits `state` as the primary state and clears the journal.
    fn save(&mut self, state: &State) -> Result<(), Error>;
    /// Writes the journal: the intent to commit `state`.
    fn save_pending(&mut self, state: &State) -> Result<(), Error>;
    fn clear_pending(&mut self) -> Result<(), Error>;
}

/// Applies restrictions to the operating system.
pub trait Enforcer {
    /// Applies the full set. Returned issues mean protection is partial but the call finished.
    fn apply(
        &mut self,
        restrictions: &EffectiveRestrictions,
    ) -> Result<Vec<ProtectionIssue>, Error>;
    /// Puts back the hosts entries only, after someone edited the hosts file.
    fn repair_hosts(&mut self, restrictions: &EffectiveRestrictions) -> Result<(), Error>;
}

/// Writes the owned hosts section. Domains are sorted, canonical and never literal IPs.
pub trait HostsRules {
    fn apply(&mut self, domains: &[String]) -> Result<(), Error>;
}

/// Blocks literal IP addresses (WFP on Windows).
pub trait AddressRules {
    fn apply(
        &mut self,
        addresses: &[String],
        block_ids: &[Id],
    ) -> Result<Vec<ProtectionIssue>, Error>;
}

/// Sends domains to hosts and literal IP addresses to the address filter.
pub struct CompositeEnforcer<H, A> {
    pub hosts: H,
    pub addresses: A,
}

impl<H: HostsRules, A: AddressRules> CompositeEnforcer<H, A> {
    /// Removes every owned rule. Use only after all blocks are inactive.
    pub fn remove_owned_rules(&mut self) -> Result<(), Error> {
        self.hosts.apply(&[])?;
        let issues = self.addresses.apply(&[], &[])?;
        if issues.is_empty() {
            Ok(())
        } else {
            Err(Error::EnforcementFailed(
                issues
                    .iter()
                    .map(|issue| issue.message.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            ))
        }
    }
}

impl<H: HostsRules, A: AddressRules> Enforcer for CompositeEnforcer<H, A> {
    fn apply(
        &mut self,
        restrictions: &EffectiveRestrictions,
    ) -> Result<Vec<ProtectionIssue>, Error> {
        let addresses: Vec<String> = restrictions
            .blocked_domains
            .iter()
            .filter(|domain| is_literal_ip_address(domain))
            .cloned()
            .collect();
        self.repair_hosts(restrictions)?;
        self.addresses
            .apply(&addresses, &restrictions.contributing_block_ids)
    }

    fn repair_hosts(&mut self, restrictions: &EffectiveRestrictions) -> Result<(), Error> {
        let domains: Vec<String> = restrictions
            .blocked_domains
            .iter()
            .filter(|domain| !is_literal_ip_address(domain))
            .cloned()
            .collect();
        self.hosts.apply(&domains)
    }
}

pub trait Clock {
    fn read(&self) -> ClockReading;
}

/// Tells browser checkers to fetch the rules again. Carries no data.
pub trait Notifier {
    fn rules_changed(&self);
}

#[derive(Clone, Debug, Default)]
pub struct EngineConfig {
    pub release_version: Option<String>,
    pub release_build: Option<String>,
}

pub const CHECKPOINT_INTERVAL: f64 = 30.0;
pub const ENFORCEMENT_RETRY_INTERVAL: f64 = 5.0;

const STATE_WRITE_FAILED: &str = "state_write_failed";
const STATE_CHECKPOINT_FAILED: &str = "state_checkpoint_failed";
const ENFORCEMENT_APPLY_FAILED: &str = "enforcement_apply_failed";
const ENFORCEMENT_RELAXATION_FAILED: &str = "enforcement_relaxation_failed";
const JOURNAL_CLEANUP_FAILED: &str = "transition_journal_cleanup_failed";

pub struct Engine<S, E, C, N> {
    store: S,
    enforcer: E,
    clock: C,
    notifier: N,
    config: EngineConfig,
    state: State,
    /// Restrictions applied ahead of a commit that did not finish.
    pending_restrictions: Option<EffectiveRestrictions>,
    /// A journaled candidate whose commit did not finish.
    pending_commit: Option<State>,
    journal_cleanup_pending: bool,
    enforcement_issues: Vec<ProtectionIssue>,
    runtime_issues: Vec<ProtectionIssue>,
    last_applied_at: Option<AppleDate>,
    last_checkpoint: f64,
    last_retry: f64,
    needs_enforcement_retry: bool,
}

impl<S: StateStorage, E: Enforcer, C: Clock, N: Notifier> Engine<S, E, C, N> {
    /// Loads the state, checkpoints it, and applies the current restrictions.
    /// Fails only when the state cannot be loaded; the caller must then exit and
    /// leave the existing OS rules in place.
    pub fn new(
        mut store: S,
        enforcer: E,
        clock: C,
        notifier: N,
        config: EngineConfig,
    ) -> Result<Self, Error> {
        let state = store.load()?;
        let reading = clock.read();
        let mut engine = Self {
            store,
            enforcer,
            clock,
            notifier,
            config,
            state,
            pending_restrictions: None,
            pending_commit: None,
            journal_cleanup_pending: false,
            enforcement_issues: Vec::new(),
            runtime_issues: Vec::new(),
            last_applied_at: None,
            last_checkpoint: reading.continuous_time,
            last_retry: reading.continuous_time,
            needs_enforcement_retry: false,
        };
        if let Err(error) = engine.reconcile(&reading, true) {
            engine.record_issue(STATE_CHECKPOINT_FAILED, &error, engine.contributing_ids());
        }
        engine.apply_current_restrictions(reading.wall_time);
        Ok(engine)
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn enforcer_mut(&mut self) -> &mut E {
        &mut self.enforcer
    }

    /// Runs one engine operation. `lockdown_allowed` is false while the
    /// protection that a Hard Pause (lockdown) plan needs before it can start is off.
    pub fn perform(
        &mut self,
        request: &ProtectedRequest,
        lockdown_allowed: bool,
    ) -> Result<Snapshot, Error> {
        use ProtectedRequest as P;
        match request {
            P::List => Ok(self.list()),
            P::Create(request) => self.create(request),
            P::Update(request) => self.update(request),
            P::Delete(request) => self.delete(request),
            P::Activate(request) => self.activate(request, lockdown_allowed),
            P::RequestBreak(request) => self.request_break(request),
            P::CancelBreak(request) => self.cancel_break(request),
            P::RequestEnd(request) => self.request_end(request),
        }
    }

    pub fn list(&mut self) -> Snapshot {
        let reading = self.refresh();
        self.snapshot(reading.wall_time)
    }

    pub fn protection_status(&mut self) -> ProtectionStatus {
        self.refresh();
        self.status()
    }

    pub fn create(&mut self, request: &CreateRequest) -> Result<Snapshot, Error> {
        self.mutate(|state, _| state.create(&request.draft).map(|_| ()))
    }

    pub fn update(&mut self, request: &UpdateRequest) -> Result<Snapshot, Error> {
        self.mutate(|state, _| state.update(request.id, request.expected_revision, &request.draft))
    }

    pub fn delete(&mut self, request: &RevisionRequest) -> Result<Snapshot, Error> {
        self.mutate(|state, _| state.delete(request.id, request.expected_revision))
    }

    pub fn activate(
        &mut self,
        request: &RevisionRequest,
        lockdown_allowed: bool,
    ) -> Result<Snapshot, Error> {
        self.mutate(|state, reading| {
            let lockdown = state
                .record(request.id)
                .is_some_and(|block| block.draft.protection_mode == ProtectionMode::Lockdown);
            if lockdown && !lockdown_allowed {
                return Err(Error::ProtectionNotActive);
            }
            state.activate(request.id, request.expected_revision, reading)
        })
    }

    pub fn request_break(&mut self, request: &BlockRequest) -> Result<Snapshot, Error> {
        self.mutate(|state, reading| state.request(RequestKind::BreakAccess, request.id, reading))
    }

    pub fn cancel_break(&mut self, request: &BlockRequest) -> Result<Snapshot, Error> {
        self.mutate(|state, reading| state.cancel_break_request(request.id, reading))
    }

    pub fn request_end(&mut self, request: &BlockRequest) -> Result<Snapshot, Error> {
        self.mutate(|state, reading| state.request(RequestKind::FullUnlock, request.id, reading))
    }

    /// Call every second: finish interrupted commits, apply due transitions,
    /// checkpoint time, and retry failed enforcement every 5 seconds.
    pub fn tick(&mut self) {
        let reading = self.refresh();
        if self.needs_enforcement_retry
            && reading.continuous_time - self.last_retry >= ENFORCEMENT_RETRY_INTERVAL
        {
            self.apply_current_restrictions(reading.wall_time);
            self.last_retry = reading.continuous_time;
        }
    }

    /// Someone with administrator access can edit the hosts file at any time; put the entries back.
    pub fn repair_hosts(&mut self) {
        let restrictions = self.current_restrictions();
        if let Err(error) = self.enforcer.repair_hosts(&restrictions) {
            self.record_issue(
                ENFORCEMENT_APPLY_FAILED,
                &error,
                restrictions.contributing_block_ids,
            );
            self.needs_enforcement_retry = true;
        }
    }

    /// Commits what `change` returns for the current state, such as a sync merge.
    pub fn synchronize(
        &mut self,
        change: impl FnOnce(&State, &ClockReading) -> Option<State>,
    ) -> Result<(), Error> {
        let reading = self.clock.read();
        self.resume_pending_commit(&reading)?;
        self.reconcile(&reading, false)?;
        match change(&self.state, &reading) {
            Some(candidate) => self.commit(candidate, &reading, IntentFailurePolicy::Stop),
            None => Ok(()),
        }
    }

    fn refresh(&mut self) -> ClockReading {
        let reading = self.clock.read();
        let result = self
            .resume_pending_commit(&reading)
            .and_then(|()| self.reconcile(&reading, false));
        if let Err(error) = result {
            self.record_issue(STATE_CHECKPOINT_FAILED, &error, self.contributing_ids());
        }
        reading
    }

    fn mutate(
        &mut self,
        operation: impl FnOnce(&mut State, &ClockReading) -> Result<(), Error>,
    ) -> Result<Snapshot, Error> {
        let reading = self.clock.read();
        self.resume_pending_commit(&reading)?;
        self.reconcile(&reading, false)?;
        let mut candidate = self.state.clone();
        operation(&mut candidate, &reading)?;
        self.commit(candidate, &reading, IntentFailurePolicy::Stop)?;
        Ok(self.snapshot(reading.wall_time))
    }

    /// Advances active blocks. Saves only when something visible changed, when forced,
    /// when the clock went backwards, or every 30 seconds; otherwise keeps it in memory.
    fn reconcile(&mut self, reading: &ClockReading, force_checkpoint: bool) -> Result<(), Error> {
        if !self.state.has_active_blocks() {
            return Ok(());
        }
        let mut candidate = self.state.clone();
        candidate.advance(reading);
        let restrictions_changed =
            candidate.effective_restrictions() != self.state.effective_restrictions();
        let phase_changed = phase_kinds(&candidate) != phase_kinds(&self.state);
        let checkpoint_due = force_checkpoint
            || reading.continuous_time < self.last_checkpoint
            || reading.continuous_time - self.last_checkpoint >= CHECKPOINT_INTERVAL;
        if restrictions_changed || phase_changed || checkpoint_due {
            self.commit(candidate, reading, IntentFailurePolicy::ContinueForSafety)
        } else {
            self.state = candidate;
            Ok(())
        }
    }

    /// Tightens before the commit and relaxes after it. `on_intent_failure` says whether
    /// a failed journal write stops the commit or lets tightening go ahead for safety.
    fn commit(
        &mut self,
        candidate: State,
        reading: &ClockReading,
        on_intent_failure: IntentFailurePolicy,
    ) -> Result<(), Error> {
        let old_restrictions = self.state.effective_restrictions();
        let candidate_restrictions = candidate.effective_restrictions();
        let staged = old_restrictions.union(&candidate_restrictions);
        let plan = TransactionPlan {
            requires_schedule_prerequisite: false,
            has_tightening: staged != old_restrictions,
            intent_failure_policy: on_intent_failure,
            saves_candidate: true,
            has_relaxation: candidate_restrictions != staged,
        };
        let stages = plan.ordered_stages();

        let mut intent_saved = false;
        let mut prepared = Ok(());
        if stages.contains(&TransactionStage::ApplyTightening) {
            let intent_required = plan.intent_failure_policy == IntentFailurePolicy::Stop;
            intent_saved = self.save_intent(&candidate, &staged, intent_required)?;
            prepared = self.tighten(&staged, reading.wall_time);
        }
        let saved = prepared.and_then(|()| {
            self.store.save(&candidate).inspect_err(|error| {
                self.record_issue(
                    STATE_WRITE_FAILED,
                    error,
                    staged.contributing_block_ids.clone(),
                );
            })
        });
        if let Err(error) = saved {
            self.pending_restrictions = Some(staged);
            if intent_saved {
                self.pending_commit = Some(candidate);
            }
            return Err(error);
        }

        self.adopt(candidate, reading);
        let has_relaxation = stages.contains(&TransactionStage::ApplyRelaxation);
        if intent_saved {
            let cleared = self.clear_intent(candidate_restrictions.contributing_block_ids.clone());
            if cleared.is_err() {
                // The commit is durable; a pending relaxation runs on the next retry.
                self.needs_enforcement_retry |= has_relaxation;
                return cleared;
            }
        }
        if has_relaxation {
            self.apply_or_retry(
                candidate_restrictions,
                reading.wall_time,
                ENFORCEMENT_RELAXATION_FAILED,
            );
        }
        Ok(())
    }

    /// Saves the journal before a tightening. Returns whether it is saved.
    fn save_intent(
        &mut self,
        candidate: &State,
        staged: &EffectiveRestrictions,
        required: bool,
    ) -> Result<bool, Error> {
        match self.store.save_pending(candidate) {
            Ok(()) => Ok(true),
            Err(error) => {
                self.record_issue(
                    STATE_WRITE_FAILED,
                    &error,
                    staged.contributing_block_ids.clone(),
                );
                if required {
                    Err(error)
                } else {
                    Ok(false)
                }
            }
        }
    }

    fn tighten(&mut self, staged: &EffectiveRestrictions, date: AppleDate) -> Result<(), Error> {
        if let Err(error) = self.apply(staged, date) {
            self.record_issue(
                ENFORCEMENT_APPLY_FAILED,
                &error,
                staged.contributing_block_ids.clone(),
            );
            self.needs_enforcement_retry = true;
            return Err(error);
        }
        self.clear_issues(&[ENFORCEMENT_APPLY_FAILED]);
        Ok(())
    }

    fn adopt(&mut self, candidate: State, reading: &ClockReading) {
        // A block that starts, ends or changes moves browser rules, even when hosts entries stay the same.
        let browser_rules_changed = phase_kinds(&self.state) != phase_kinds(&candidate)
            || self.state.blocks.len() != candidate.blocks.len()
            || self
                .state
                .blocks
                .iter()
                .zip(&candidate.blocks)
                .any(|(old, new)| old.draft != new.draft);
        self.state = candidate;
        if browser_rules_changed {
            self.notifier.rules_changed();
        }
        self.pending_commit = None;
        self.pending_restrictions = None;
        self.last_checkpoint = reading.continuous_time;
        self.clear_issues(&[STATE_WRITE_FAILED, STATE_CHECKPOINT_FAILED]);
    }

    fn clear_intent(&mut self, block_ids: Vec<Id>) -> Result<(), Error> {
        let cleared = self.store.clear_pending();
        self.journal_cleanup_pending = cleared.is_err();
        match &cleared {
            Ok(()) => self.clear_issues(&[JOURNAL_CLEANUP_FAILED]),
            Err(error) => self.record_issue(JOURNAL_CLEANUP_FAILED, error, block_ids),
        }
        cleared
    }

    /// Retries a failed journal cleanup, then finishes a journaled commit, advanced to now
    /// so that an expired break never reopens.
    fn resume_pending_commit(&mut self, reading: &ClockReading) -> Result<(), Error> {
        if self.journal_cleanup_pending {
            self.clear_intent(self.contributing_ids())?;
        }
        let Some(mut candidate) = self.pending_commit.take() else {
            return Ok(());
        };
        candidate.advance(reading);
        self.pending_commit = Some(candidate.clone());
        self.commit(candidate, reading, IntentFailurePolicy::Stop)
    }

    fn apply_current_restrictions(&mut self, date: AppleDate) {
        self.apply_or_retry(self.current_restrictions(), date, ENFORCEMENT_APPLY_FAILED);
    }

    /// Applies `restrictions`. A failure becomes the issue `code` and a retry by `tick`.
    fn apply_or_retry(&mut self, restrictions: EffectiveRestrictions, date: AppleDate, code: &str) {
        match self.apply(&restrictions, date) {
            Ok(()) => self.clear_issues(&[code]),
            Err(error) => {
                self.record_issue(code, &error, restrictions.contributing_block_ids);
                self.needs_enforcement_retry = true;
            }
        }
    }

    fn apply(
        &mut self,
        restrictions: &EffectiveRestrictions,
        date: AppleDate,
    ) -> Result<(), Error> {
        self.enforcement_issues = self.enforcer.apply(restrictions)?;
        self.last_applied_at = Some(date);
        self.needs_enforcement_retry = !self.enforcement_issues.is_empty();
        Ok(())
    }

    fn current_restrictions(&self) -> EffectiveRestrictions {
        self.pending_restrictions
            .clone()
            .unwrap_or_else(|| self.state.effective_restrictions())
    }

    fn contributing_ids(&self) -> Vec<Id> {
        self.current_restrictions().contributing_block_ids
    }

    /// Keeps one issue per code, newest first, at most 16.
    fn record_issue(&mut self, code: &str, error: &Error, block_ids: Vec<Id>) {
        self.runtime_issues.retain(|issue| issue.code != code);
        self.runtime_issues
            .insert(0, ProtectionIssue::new(code, error.to_string(), block_ids));
        self.runtime_issues
            .truncate(ProtectionStatus::MAXIMUM_ISSUES);
    }

    fn clear_issues(&mut self, codes: &[&str]) {
        self.runtime_issues
            .retain(|issue| !codes.contains(&issue.code.as_str()));
    }

    fn status(&self) -> ProtectionStatus {
        let issues: Vec<ProtectionIssue> = self
            .runtime_issues
            .iter()
            .chain(&self.enforcement_issues)
            .take(ProtectionStatus::MAXIMUM_ISSUES)
            .cloned()
            .collect();
        ProtectionStatus::new(
            SERVICE_VERSION,
            issues.is_empty(),
            self.last_applied_at,
            &issues,
            self.config.release_version.as_deref(),
            self.config.release_build.as_deref(),
        )
    }

    fn snapshot(&self, date: AppleDate) -> Snapshot {
        self.state.snapshot(Some(date), self.status())
    }
}

fn phase_kinds(state: &State) -> BTreeMap<Id, u8> {
    state
        .blocks
        .iter()
        .map(|block| (block.id, block.phase().kind()))
        .collect()
}
