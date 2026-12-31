//! State mutations, time accrual, restrictions, snapshots and persistence validation.

use std::collections::{BTreeSet, HashMap, HashSet};

use hard_pause_core::clock::{self, ClockCheckpoint};
use hard_pause_core::lifecycle::{self, LifecycleError, LifecycleState, RequestKind};
use hard_pause_core::restrictions;

use crate::ipc::{self, Reply, MAXIMUM_PAYLOAD_BYTES, STATUS_REPLY_RESERVE_BYTES};
use crate::json;
use crate::model::{
    Activation, AppleDate, BlockSnapshot, ClockReading, DeletedBlock, Draft, EffectiveRestrictions,
    Id, PendingRequest, Phase, ProtectionStatus, Record, Snapshot, State, MAXIMUM_BLOCKS,
    MAXIMUM_BOOT_IDENTIFIER_LENGTH, MAXIMUM_DELETED_BLOCKS, MAXIMUM_REMEMBERED_IDS, SCHEMA_VERSION,
};
use crate::Error;

impl ClockReading {
    /// The protected time now, for a count that stood at `logical_time` at the anchor.
    /// It stands still when the boot changed or a reading is missing.
    pub(crate) fn project(
        &self,
        logical_time: f64,
        anchor_continuous_time: Option<f64>,
        anchor_boot_identifier: &Option<String>,
    ) -> f64 {
        clock::project(
            &ClockCheckpoint {
                logical_time,
                elapsed_since_boot: anchor_continuous_time,
                boot_identifier: anchor_boot_identifier.clone(),
            },
            &clock::ClockReading {
                elapsed_since_boot: self.continuous_time,
                boot_identifier: self.boot_identifier.clone(),
            },
        )
        .logical_time
    }
}

impl Activation {
    pub fn new(draft: Draft, reading: &ClockReading) -> Self {
        Self {
            id: Some(Id::new_random()),
            frozen_draft: draft,
            activated_at: reading.wall_time,
            accumulated_elapsed: 0.0,
            anchor_continuous_time: Some(reading.continuous_time),
            anchor_boot_identifier: reading.boot_identifier.clone(),
            pending_request: None,
            break_ends_at_elapsed: None,
            stamp: None,
            signed_anchor: None,
            request_ids: Vec::new(),
            cancelled_request_ids: Vec::new(),
        }
    }

    /// Accrues verified time and applies due transitions. Returns `false` when the block ended.
    pub fn advance(&mut self, reading: &ClockReading) -> bool {
        self.accrue(reading);
        let mut state = self.lifecycle_state();
        lifecycle::reconcile(&mut state, self.accumulated_elapsed);
        if state.pending_request.is_none() {
            self.pending_request = None;
        }
        self.break_ends_at_elapsed = state.break_ends_at;
        state.is_active
    }

    pub fn request(&mut self, kind: RequestKind, reading: &ClockReading) -> Result<(), Error> {
        if !self.advance(reading) {
            return Err(Error::Inactive);
        }
        let draft = &self.frozen_draft;
        if kind == RequestKind::BreakAccess && !draft.protection_mode.allows_breaks() {
            return Err(Error::Invalid(
                "Hard Pause plans do not allow breaks.".to_owned(),
            ));
        }
        let mut state = self.lifecycle_state();
        let now = self.accumulated_elapsed;
        match kind {
            RequestKind::BreakAccess => {
                lifecycle::request_break(&mut state, now, draft.break_delay, draft.break_duration)
            }
            RequestKind::FullUnlock => {
                lifecycle::request_full_unlock(&mut state, now, draft.full_unlock_delay)
            }
        }
        .map_err(lifecycle_error)?;
        self.break_ends_at_elapsed = state.break_ends_at;
        let id = Id::new_random();
        remember(&mut self.request_ids, id);
        self.pending_request = Some(PendingRequest {
            id: Some(id),
            stamp: None,
            kind,
            requested_at_elapsed: now,
            requested_at_wall_time: reading.wall_time,
        });
        Ok(())
    }

    pub fn cancel_break_request(&mut self, reading: &ClockReading) -> Result<(), Error> {
        if !self.advance(reading) {
            return Err(Error::Inactive);
        }
        let mut state = self.lifecycle_state();
        lifecycle::cancel_break(&mut state).map_err(lifecycle_error)?;
        if let Some(id) = self.pending_request.take().and_then(|request| request.id) {
            remember(&mut self.cancelled_request_ids, id);
        }
        Ok(())
    }

    pub fn phase(&self) -> Phase {
        lifecycle::phase(&self.lifecycle_state(), self.accumulated_elapsed).into()
    }

    /// True while a break is open, so the block's rules are not enforced.
    pub fn is_on_break(&self) -> bool {
        self.break_ends_at_elapsed
            .is_some_and(|end| self.accumulated_elapsed < end)
    }

    pub fn validate_for_persistence(&self) -> Result<(), Error> {
        self.frozen_draft.validate_for_persistence()?;
        let invalid = |message: &str| Err(Error::Invalid(message.to_owned()));
        let valid_time = |value: f64| value.is_finite() && value >= 0.0;
        if !self.activated_at.0.is_finite() || !valid_time(self.accumulated_elapsed) {
            return invalid("An active block has an invalid elapsed time.");
        }
        if self
            .anchor_continuous_time
            .is_some_and(|value| !valid_time(value))
        {
            return invalid("An active block has an invalid clock checkpoint.");
        }
        if self
            .anchor_boot_identifier
            .as_ref()
            .is_some_and(|value| value.chars().count() > MAXIMUM_BOOT_IDENTIFIER_LENGTH)
        {
            return invalid("An active block has an invalid boot identifier.");
        }
        let allows_breaks = self.frozen_draft.protection_mode.allows_breaks();
        if let Some(request) = &self.pending_request {
            if !valid_time(request.requested_at_elapsed)
                || request.requested_at_elapsed > self.accumulated_elapsed
                || !request.requested_at_wall_time.0.is_finite()
            {
                return invalid("An active block has an invalid request.");
            }
            if !allows_breaks && request.kind == RequestKind::BreakAccess {
                return invalid("A Hard Pause plan contains a pending break request.");
            }
        }
        if let Some(end) = self.break_ends_at_elapsed {
            if !valid_time(end) {
                return invalid("An active block has an invalid break.");
            }
            if !allows_breaks {
                return invalid("A Hard Pause plan contains an active break.");
            }
        }
        Ok(())
    }

    fn accrue(&mut self, reading: &ClockReading) {
        self.accumulated_elapsed = reading.project(
            self.accumulated_elapsed,
            self.anchor_continuous_time,
            &self.anchor_boot_identifier,
        );
        self.anchor_boot_identifier = reading.boot_identifier.clone();
        self.anchor_continuous_time = Some(reading.continuous_time);
    }

    fn lifecycle_state(&self) -> LifecycleState {
        let draft = &self.frozen_draft;
        LifecycleState {
            is_active: true,
            natural_end_at: draft.elapsed_duration,
            pending_request: self.pending_request.as_ref().map(|request| {
                let is_break = request.kind == RequestKind::BreakAccess;
                let delay = if is_break {
                    draft.break_delay
                } else {
                    draft.full_unlock_delay
                };
                let ready_at = request.requested_at_elapsed + delay;
                lifecycle::PendingRequest {
                    kind: request.kind,
                    ready_at,
                    break_ends_at: is_break.then_some(ready_at + draft.break_duration),
                }
            }),
            break_ends_at: self.break_ends_at_elapsed,
        }
    }
}

/// Adds `id` as the newest one and drops the oldest over the limit.
pub(crate) fn remember(ids: &mut Vec<Id>, id: Id) {
    ids.retain(|known| *known != id);
    ids.push(id);
    let extra = ids.len().saturating_sub(MAXIMUM_REMEMBERED_IDS);
    ids.drain(..extra);
}

fn lifecycle_error(error: LifecycleError) -> Error {
    match error {
        LifecycleError::Inactive => Error::Inactive,
        LifecycleError::PendingRequestExists => Error::PendingRequestExists,
        LifecycleError::BreakAlreadyActive => Error::BreakAlreadyActive,
        LifecycleError::NoPendingBreakRequest => Error::NoPendingBreakRequest,
        LifecycleError::InvalidTime => Error::Invalid("The request time is invalid.".to_owned()),
    }
}

impl Record {
    pub fn new(draft: Draft) -> Self {
        Self {
            id: Id::new_random(),
            revision: 1,
            draft,
            activation: None,
            ended_activation_ids: Vec::new(),
        }
    }

    /// An inactive block takes any valid draft. An active block may only gain rules.
    pub fn update(&mut self, draft: &Draft) -> Result<(), Error> {
        let validated = draft.validated_for_mutation()?;
        if let Some(activation) = &mut self.activation {
            let current = &self.draft;
            let same_commitment = validated.name == current.name
                && validated.protection_mode == current.protection_mode
                && validated.break_delay == current.break_delay
                && validated.full_unlock_delay == current.full_unlock_delay
                && validated.break_duration == current.break_duration
                && validated.elapsed_duration == current.elapsed_duration;
            if !same_commitment || !validated.rules.includes_all_rules(&current.rules) {
                return Err(Error::ActiveBlockImmutable);
            }
            activation.frozen_draft = validated.clone();
        }
        self.draft = validated;
        self.revision += 1;
        Ok(())
    }

    pub fn activate(&mut self, reading: &ClockReading) -> Result<(), Error> {
        if self.activation.is_some() {
            return Err(Error::ActiveBlockImmutable);
        }
        let validated = self.draft.validated_for_mutation()?;
        self.activation = Some(Activation::new(validated.clone(), reading));
        self.draft = validated;
        self.revision += 1;
        Ok(())
    }

    pub fn request(&mut self, kind: RequestKind, reading: &ClockReading) -> Result<(), Error> {
        self.change_activation(|activation| activation.request(kind, reading))
    }

    pub fn cancel_break_request(&mut self, reading: &ClockReading) -> Result<(), Error> {
        self.change_activation(|activation| activation.cancel_break_request(reading))
    }

    /// Returns `false` when the block is or became inactive.
    pub fn advance(&mut self, reading: &ClockReading) -> bool {
        let Some(activation) = &mut self.activation else {
            return false;
        };
        if activation.advance(reading) {
            return true;
        }
        self.end();
        false
    }

    fn end(&mut self) {
        if let Some(id) = self.activation.take().and_then(|activation| activation.id) {
            remember(&mut self.ended_activation_ids, id);
        }
        self.revision += 1;
    }

    pub fn phase(&self) -> Phase {
        self.activation
            .as_ref()
            .map_or(Phase::Inactive {}, Activation::phase)
    }

    pub fn validate_for_persistence(&self) -> Result<(), Error> {
        if self.revision < 1 {
            return Err(Error::Invalid("A block revision is invalid.".to_owned()));
        }
        self.draft.validate_for_persistence()?;
        if let Some(activation) = &self.activation {
            activation.validate_for_persistence()?;
            if activation.frozen_draft != self.draft {
                return Err(Error::Invalid(
                    "An active block does not match its fixed draft.".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// Runs `change` on a copy. A block that ended keeps that end; other failures change nothing.
    fn change_activation(
        &mut self,
        change: impl FnOnce(&mut Activation) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let Some(mut activation) = self.activation.clone() else {
            return Err(Error::Inactive);
        };
        match change(&mut activation) {
            Ok(()) => {
                self.activation = Some(activation);
                self.revision += 1;
                Ok(())
            }
            Err(Error::Inactive) => {
                self.end();
                Err(Error::Inactive)
            }
            Err(error) => Err(error),
        }
    }
}

impl State {
    pub fn record(&self, id: Id) -> Option<&Record> {
        self.blocks.iter().find(|block| block.id == id)
    }

    pub fn has_active_blocks(&self) -> bool {
        self.blocks.iter().any(|block| block.activation.is_some())
    }

    pub fn create(&mut self, draft: &Draft) -> Result<Record, Error> {
        if self.blocks.len() >= MAXIMUM_BLOCKS {
            return Err(Error::BlockLimitReached);
        }
        let record = Record::new(draft.validated_for_mutation()?);
        self.change_checked(|state| {
            state.blocks.push(record.clone());
            Ok(())
        })?;
        Ok(record)
    }

    pub fn update(&mut self, id: Id, expected_revision: i64, draft: &Draft) -> Result<(), Error> {
        let index = self.checked_index(id, expected_revision)?;
        self.change_checked(|state| state.blocks[index].update(draft))
    }

    pub fn delete(&mut self, id: Id, expected_revision: i64) -> Result<(), Error> {
        let index = self.checked_index(id, expected_revision)?;
        if self.blocks[index].activation.is_some() {
            return Err(Error::ActiveBlockImmutable);
        }
        let revision = self.blocks[index].revision + 1;
        self.remove(index, revision);
        Ok(())
    }

    /// Removes an inactive block and remembers the deletion for synced devices.
    pub(crate) fn remove(&mut self, index: usize, revision: i64) {
        let block = self.blocks.remove(index);
        self.deleted_blocks.push(DeletedBlock {
            id: block.id,
            revision,
            ended_activation_ids: block.ended_activation_ids,
        });
        let extra = self
            .deleted_blocks
            .len()
            .saturating_sub(MAXIMUM_DELETED_BLOCKS);
        self.deleted_blocks.drain(..extra);
    }

    pub fn activate(
        &mut self,
        id: Id,
        expected_revision: i64,
        reading: &ClockReading,
    ) -> Result<(), Error> {
        let index = self.checked_index(id, expected_revision)?;
        self.change_checked(|state| state.blocks[index].activate(reading))
    }

    pub fn request(
        &mut self,
        kind: RequestKind,
        id: Id,
        reading: &ClockReading,
    ) -> Result<(), Error> {
        self.record_mut(id)?.request(kind, reading)
    }

    pub fn cancel_break_request(&mut self, id: Id, reading: &ClockReading) -> Result<(), Error> {
        self.record_mut(id)?.cancel_break_request(reading)
    }

    /// Advances every active block. Returns the IDs of blocks that ended.
    pub fn advance(&mut self, reading: &ClockReading) -> BTreeSet<Id> {
        let mut ended = BTreeSet::new();
        for block in &mut self.blocks {
            if block.activation.is_some() && !block.advance(reading) {
                ended.insert(block.id);
            }
        }
        ended
    }

    /// Rules that apply now: active blocks that are not on a break.
    pub fn effective_restrictions(&self) -> EffectiveRestrictions {
        let ids: HashMap<String, Id> = self
            .blocks
            .iter()
            .map(|block| (block.id.to_string(), block.id))
            .collect();
        let composed = restrictions::compose(restrictions::Request {
            blocks: self
                .blocks
                .iter()
                .map(|block| restrictions::Block {
                    id: block.id.to_string(),
                    activation: block.activation.as_ref().map(|activation| {
                        restrictions::Activation {
                            accumulated_elapsed: activation.accumulated_elapsed,
                            break_ends_at_elapsed: activation.break_ends_at_elapsed,
                            rules: activation.frozen_draft.rules.to_core(),
                        }
                    }),
                })
                .collect(),
            including_breaks: false,
        });
        EffectiveRestrictions {
            blocked_domains: composed.blocked_domains,
            contributing_block_ids: composed
                .contributing_block_ids
                .iter()
                .map(|id| ids[id])
                .collect(),
            blocked_url_patterns: composed.blocked_url_patterns,
        }
    }

    pub fn snapshot(
        &self,
        generated_at: Option<AppleDate>,
        protection: ProtectionStatus,
    ) -> Snapshot {
        Snapshot {
            generated_at,
            blocks: self
                .blocks
                .iter()
                .map(|block| BlockSnapshot {
                    id: block.id,
                    revision: block.revision,
                    draft: block.draft.clone(),
                    phase: block.phase(),
                })
                .collect(),
            effective_restrictions: self.effective_restrictions(),
            protection,
        }
    }

    pub fn validate_for_persistence(&self) -> Result<(), Error> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(Error::Invalid(
                "The protected state format is not supported.".to_owned(),
            ));
        }
        let unique: HashSet<Id> = self.blocks.iter().map(|block| block.id).collect();
        if self.blocks.len() > MAXIMUM_BLOCKS || unique.len() != self.blocks.len() {
            return Err(Error::Invalid(
                "The protected state contains too many or duplicate blocks.".to_owned(),
            ));
        }
        if self.deleted_blocks.len() > MAXIMUM_DELETED_BLOCKS {
            return Err(Error::Invalid(
                "The protected state contains too many deleted blocks.".to_owned(),
            ));
        }
        for block in &self.blocks {
            block.validate_for_persistence()?;
        }
        if json::encode_sorted(self)?.len() > MAXIMUM_PAYLOAD_BYTES {
            return Err(Error::AggregateLimitReached);
        }
        self.validate_reply_size()
    }

    /// A list reply must leave room for the status part of the reply.
    pub fn validate_reply_size(&self) -> Result<(), Error> {
        let reply =
            Reply::success(self.snapshot(Some(AppleDate(0.0)), ProtectionStatus::unavailable()));
        let size = ipc::encode(&reply)
            .map_err(|_| Error::AggregateLimitReached)?
            .len();
        if size > MAXIMUM_PAYLOAD_BYTES - STATUS_REPLY_RESERVE_BYTES {
            return Err(Error::AggregateLimitReached);
        }
        Ok(())
    }

    fn checked_index(&self, id: Id, expected_revision: i64) -> Result<usize, Error> {
        let index = self
            .blocks
            .iter()
            .position(|block| block.id == id)
            .ok_or(Error::BlockNotFound)?;
        if self.blocks[index].revision != expected_revision {
            return Err(Error::RevisionConflict);
        }
        Ok(index)
    }

    fn record_mut(&mut self, id: Id) -> Result<&mut Record, Error> {
        self.blocks
            .iter_mut()
            .find(|block| block.id == id)
            .ok_or(Error::BlockNotFound)
    }

    /// Applies `change` to a copy and keeps it only if the reply still fits.
    pub(crate) fn change_checked(
        &mut self,
        change: impl FnOnce(&mut State) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut candidate = self.clone();
        change(&mut candidate)?;
        candidate.validate_reply_size()?;
        *self = candidate;
        Ok(())
    }
}

impl EffectiveRestrictions {
    /// Union of both sets, used while a change is staged.
    pub fn union(&self, other: &EffectiveRestrictions) -> EffectiveRestrictions {
        let set = |value: &EffectiveRestrictions| restrictions::RestrictionSet {
            blocked_domains: value.blocked_domains.clone(),
            contributing_ids: value
                .contributing_block_ids
                .iter()
                .map(Id::to_string)
                .collect(),
            blocked_url_patterns: value.blocked_url_patterns.clone(),
        };
        let union = restrictions::union(restrictions::UnionRequest {
            current: set(self),
            candidate: set(other),
        });
        EffectiveRestrictions {
            blocked_domains: union.blocked_domains,
            contributing_block_ids: union
                .contributing_block_ids
                .iter()
                .filter_map(|id| id.parse().ok())
                .collect(),
            blocked_url_patterns: union.blocked_url_patterns,
        }
    }
}
