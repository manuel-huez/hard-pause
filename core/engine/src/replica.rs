//! What synced devices tell each other, and the merge of it into protected state.
//!
//! The merge never trusts another device to weaken an active block. A device may add
//! blocks, start them and add rules. It may start an unlock or break request, but this
//! device counts the whole wait: with its own clock, or with signed time that proves when
//! the request was made. Elapsed times are therefore not part of a [`Replica`].

use std::collections::HashSet;

use hard_pause_core::lifecycle::RequestKind;
use serde::{Deserialize, Serialize};

use crate::json;
use crate::model::{
    Activation, ClockReading, DeletedBlock, Draft, Id, PendingRequest, Record, Rules, State,
    MAXIMUM_BLOCKS,
};
use crate::mutations::remember;
use crate::signed_time::{credit, stamp_nonce, SignedAnchor, SignedSample, Stamp};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Replica {
    pub blocks: Vec<ReplicaBlock>,
    #[serde(default)]
    pub deleted_blocks: Vec<DeletedBlock>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplicaBlock {
    pub id: Id,
    pub revision: i64,
    pub draft: Draft,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<ReplicaActivation>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplicaActivation {
    pub id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ReplicaRequest>,
    #[serde(default, rename = "cancelledRequestIDs")]
    pub cancelled_request_ids: Vec<Id>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplicaRequest {
    pub id: Id,
    pub kind: RequestKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
}

/// Verifies a stamp over a value and returns the latest time at which the value existed.
pub type VerifyStamp<'a> = &'a dyn Fn(&Stamp, &[u8; 32]) -> Option<f64>;

/// Something that needs a stamp so that other devices can credit its wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StampTarget {
    pub block: Id,
    pub activation: Id,
    pub request: Option<Id>,
}

impl StampTarget {
    pub fn nonce(&self) -> [u8; 32] {
        stamp_nonce(self.block, self.activation, self.request)
    }
}

impl Replica {
    /// Activations and requests without an ID are from before sync; see
    /// [`State::assign_missing_ids`].
    pub fn of(state: &State) -> Self {
        let request = |request: &PendingRequest| {
            Some(ReplicaRequest {
                id: request.id?,
                kind: request.kind,
                stamp: request.stamp.clone(),
            })
        };
        let activation = |activation: &Activation| {
            Some(ReplicaActivation {
                id: activation.id?,
                stamp: activation.stamp.clone(),
                request: activation.pending_request.as_ref().and_then(request),
                cancelled_request_ids: activation.cancelled_request_ids.clone(),
            })
        };
        Self {
            blocks: state
                .blocks
                .iter()
                .map(|block| ReplicaBlock {
                    id: block.id,
                    revision: block.revision,
                    draft: block.draft.clone(),
                    activation: block.activation.as_ref().and_then(activation),
                })
                .collect(),
            deleted_blocks: state.deleted_blocks.clone(),
        }
    }

    pub fn has_active_block(&self) -> bool {
        self.blocks.iter().any(|block| block.activation.is_some())
    }

    /// Blocks that wait for a full unlock on that device.
    pub fn blocks_waiting_for_unlock(&self) -> Vec<Id> {
        self.blocks
            .iter()
            .filter(|block| {
                block
                    .activation
                    .as_ref()
                    .and_then(|activation| activation.request.as_ref())
                    .is_some_and(|request| request.kind == RequestKind::FullUnlock)
            })
            .map(|block| block.id)
            .collect()
    }
}

impl State {
    pub fn assign_missing_ids(&mut self) {
        for activation in self
            .blocks
            .iter_mut()
            .filter_map(|block| block.activation.as_mut())
        {
            activation.id.get_or_insert_with(Id::new_random);
            if let Some(request) = &mut activation.pending_request {
                if request.id.is_none() {
                    let id = Id::new_random();
                    request.id = Some(id);
                    remember(&mut activation.request_ids, id);
                }
            }
        }
    }

    pub fn missing_stamps(&self) -> Vec<StampTarget> {
        let mut targets = Vec::new();
        for block in &self.blocks {
            let Some(activation) = &block.activation else {
                continue;
            };
            let Some(activation_id) = activation.id else {
                continue;
            };
            let mut add = |request| {
                targets.push(StampTarget {
                    block: block.id,
                    activation: activation_id,
                    request,
                })
            };
            if activation.stamp.is_none() {
                add(None);
            }
            if let Some(request) = &activation.pending_request {
                if request.stamp.is_none() && request.id.is_some() {
                    add(request.id);
                }
            }
        }
        targets
    }

    /// Keeps a stamp for this device's own activation or request, when it still exists.
    pub fn attach_stamp(&mut self, target: &StampTarget, stamp: Stamp) {
        let Some(activation) = self
            .blocks
            .iter_mut()
            .find(|block| block.id == target.block)
            .and_then(|block| block.activation.as_mut())
            .filter(|activation| activation.id == Some(target.activation))
        else {
            return;
        };
        if target.request.is_none() {
            activation.stamp.get_or_insert(stamp);
        } else if let Some(request) = &mut activation.pending_request {
            if request.id == target.request {
                request.stamp.get_or_insert(stamp);
            }
        }
    }

    /// Adds the time that a signed sample proves to every active block.
    pub fn credit(&mut self, reading: &ClockReading, sample: &SignedSample) {
        for activation in self
            .blocks
            .iter_mut()
            .filter_map(|block| block.activation.as_mut())
        {
            credit(
                &mut activation.signed_anchor,
                &mut activation.accumulated_elapsed,
                reading,
                sample,
            );
        }
    }

    /// Merges another device's replica. `now` is a signed lower bound of the current time.
    /// Returns true when a stamp could not be used yet because `now` is missing.
    /// Advance the state to `reading` before and after this call.
    pub fn merge(
        &mut self,
        remote: &Replica,
        reading: &ClockReading,
        now: Option<f64>,
        verify: VerifyStamp,
    ) -> bool {
        let mut needs_signed_time = false;
        for block in &remote.blocks {
            if block.revision < 1 || block.draft.validate_for_persistence().is_err() {
                continue;
            }
            // A block that no longer fits is left out; the others still merge.
            let _ = self.change_checked(|state| {
                let Some(index) = state.index_for(block) else {
                    return Ok(());
                };
                let clock = Merge {
                    reading,
                    now,
                    verify,
                };
                needs_signed_time |= clock.block(&mut state.blocks[index], block);
                state.blocks[index].validate_for_persistence()
            });
        }
        for deleted in &remote.deleted_blocks {
            let index = self.blocks.iter().position(|block| {
                block.id == deleted.id
                    && block.activation.is_none()
                    && block.revision < deleted.revision
            });
            if let Some(index) = index {
                self.remove(index, deleted.revision);
            }
        }
        needs_signed_time
    }

    /// The local copy of a remote block, added when it is new. `None` when it was deleted
    /// here or there is no room.
    fn index_for(&mut self, block: &ReplicaBlock) -> Option<usize> {
        if let Some(index) = self.blocks.iter().position(|local| local.id == block.id) {
            return Some(index);
        }
        let deleted = self
            .deleted_blocks
            .iter()
            .position(|deleted| deleted.id == block.id);
        let mut ended = Vec::new();
        if let Some(index) = deleted {
            let known = &self.deleted_blocks[index];
            let started_again = block
                .activation
                .as_ref()
                .is_some_and(|activation| !known.ended_activation_ids.contains(&activation.id));
            if !started_again && block.revision <= known.revision {
                return None;
            }
        }
        if self.blocks.len() >= MAXIMUM_BLOCKS {
            return None;
        }
        if let Some(index) = deleted {
            ended = self.deleted_blocks.remove(index).ended_activation_ids;
        }
        self.blocks.push(Record {
            id: block.id,
            revision: block.revision,
            draft: block.draft.clone(),
            activation: None,
            ended_activation_ids: ended,
        });
        Some(self.blocks.len() - 1)
    }
}

struct Merge<'a> {
    reading: &'a ClockReading,
    now: Option<f64>,
    verify: VerifyStamp<'a>,
}

impl Merge<'_> {
    fn block(&self, local: &mut Record, remote: &ReplicaBlock) -> bool {
        match (&mut local.activation, &remote.activation) {
            (None, None) => {
                if is_newer(remote, local) {
                    adopt_draft(local, remote);
                }
                false
            }
            (None, Some(activation)) => {
                if local.ended_activation_ids.contains(&activation.id) {
                    return false;
                }
                adopt_draft(local, remote);
                let mut started = Activation::new(remote.draft.clone(), self.reading);
                started.id = Some(activation.id);
                let needs_time = self.activation(&mut started, local.id, activation);
                local.activation = Some(started);
                needs_time
            }
            (Some(current), Some(activation)) if current.id == Some(activation.id) => {
                let rules = strengthened(&current.frozen_draft.rules, &remote.draft.rules);
                if rules != current.frozen_draft.rules && rules.validate().is_ok() {
                    current.frozen_draft.rules = rules.clone();
                    local.draft.rules = rules;
                    local.revision += 1;
                }
                local.revision = local.revision.max(remote.revision);
                self.activation(current, local.id, activation)
            }
            // The other device says that this block ended, or runs another activation of it.
            // This device finishes its own wait first.
            (Some(_), _) => false,
        }
    }

    fn activation(&self, local: &mut Activation, block: Id, remote: &ReplicaActivation) -> bool {
        let mut needs_time = false;
        if let (None, Some(stamp)) = (&local.stamp, &remote.stamp) {
            if let Some(now) = self.now {
                if let Some(latest) = (self.verify)(stamp, &stamp_nonce(block, remote.id, None)) {
                    let anchor = SignedAnchor {
                        elapsed: 0.0,
                        unix: latest,
                    };
                    local.accumulated_elapsed =
                        local.accumulated_elapsed.max(anchor.elapsed_at(now));
                    if local
                        .signed_anchor
                        .is_none_or(|current| current.elapsed_at(now) < anchor.elapsed_at(now))
                    {
                        local.signed_anchor = Some(anchor);
                    }
                    local.stamp = Some(stamp.clone());
                }
            } else {
                needs_time = true;
            }
        }
        for id in &remote.cancelled_request_ids {
            let cancels = local.pending_request.as_ref().is_some_and(|request| {
                request.id == Some(*id) && request.kind == RequestKind::BreakAccess
            });
            if cancels {
                local.pending_request = None;
                remember(&mut local.cancelled_request_ids, *id);
            }
        }
        if let Some(request) = &remote.request {
            needs_time |= self.request(local, block, remote.id, request);
        }
        needs_time
    }

    fn request(
        &self,
        local: &mut Activation,
        block: Id,
        activation: Id,
        remote: &ReplicaRequest,
    ) -> bool {
        let is_break = remote.kind == RequestKind::BreakAccess;
        if local.cancelled_request_ids.contains(&remote.id)
            || (is_break && !local.frozen_draft.protection_mode.allows_breaks())
        {
            return false;
        }
        let pending = local.pending_request.as_ref();
        let is_same = pending.is_some_and(|request| request.id == Some(remote.id));
        if is_same && pending.is_some_and(|request| request.stamp.is_some()) {
            return false;
        }
        if !is_same && local.request_ids.contains(&remote.id) {
            return false;
        }
        let age = match (&remote.stamp, self.now) {
            (Some(stamp), Some(now)) => {
                (self.verify)(stamp, &stamp_nonce(block, activation, Some(remote.id)))
                    .map(|latest| (now - latest).max(0.0))
            }
            _ => None,
        };
        let needs_time = remote.stamp.is_some() && self.now.is_none();
        // The request came after the start of this activation, so at least `age` passed.
        let elapsed = local.accumulated_elapsed.max(age.unwrap_or(0.0));
        let requested_at = elapsed - age.unwrap_or(0.0);
        let takes = match pending {
            None => !(is_break && local.is_on_break()),
            Some(_) if is_same => age.is_some(),
            // Two devices asked for the same thing: the older proven request counts.
            Some(request) if request.kind == remote.kind => {
                age.is_some() && requested_at < request.requested_at_elapsed
            }
            // An unlock request replaces a waiting break, never the other way round.
            Some(_) => !is_break,
        };
        if takes {
            let requested_at = match pending {
                Some(request) if is_same => requested_at.min(request.requested_at_elapsed),
                _ => requested_at,
            };
            local.accumulated_elapsed = elapsed;
            remember(&mut local.request_ids, remote.id);
            local.pending_request = Some(PendingRequest {
                id: Some(remote.id),
                kind: remote.kind,
                requested_at_elapsed: requested_at,
                requested_at_wall_time: self.reading.wall_time,
                stamp: age.and_then(|_| remote.stamp.clone()),
            });
        }
        needs_time
    }
}

/// Which copy of an inactive block wins. Both devices must reach the same answer.
fn is_newer(remote: &ReplicaBlock, local: &Record) -> bool {
    let order = |draft: &Draft| json::encode_sorted(draft).unwrap_or_default();
    remote.revision > local.revision
        || (remote.revision == local.revision
            && remote.draft != local.draft
            && order(&remote.draft) > order(&local.draft))
}

fn adopt_draft(local: &mut Record, remote: &ReplicaBlock) {
    if local.draft != remote.draft {
        local.draft = remote.draft.clone();
        // A client that read the old draft must see a conflict.
        local.revision += 1;
    }
    local.revision = local.revision.max(remote.revision);
}

/// Rules at least as strict as both.
fn strengthened(local: &Rules, remote: &Rules) -> Rules {
    let union = |local: &[String], remote: &[String]| {
        let known: HashSet<&String> = local.iter().collect();
        let mut added: Vec<String> = remote
            .iter()
            .filter(|value| !known.contains(value))
            .cloned()
            .collect();
        added.sort();
        [local, &added].concat()
    };
    let allowed: HashSet<&String> = remote.allowed_domains.iter().collect();
    let (adult, adult_version) = if local.blocked_adult_domains.is_empty() {
        (&remote.blocked_adult_domains, remote.adult_rules_version)
    } else {
        (&local.blocked_adult_domains, local.adult_rules_version)
    };
    Rules {
        blocked_domains: union(&local.blocked_domains, &remote.blocked_domains),
        allowed_domains: local
            .allowed_domains
            .iter()
            .filter(|domain| allowed.contains(domain))
            .cloned()
            .collect(),
        blocked_adult_domains: adult.clone(),
        adult_rules_version: adult_version,
        blocked_url_patterns: union(&local.blocked_url_patterns, &remote.blocked_url_patterns),
        blocks_adult_websites: local.blocks_adult_websites || remote.blocks_adult_websites,
    }
}
