//! Protected-state types. Serde shapes match the Mac service JSON: camelCase keys,
//! Apple reference-date dates, uppercase UUIDs and omitted nil values.

use std::fmt;
use std::str::FromStr;

use hard_pause_core::lifecycle::{LifecyclePhase, RequestKind};
use hard_pause_core::policy;
pub use hard_pause_core::protection::ProtectionMode;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::signed_time::{SignedAnchor, Stamp};

pub const MAXIMUM_BLOCKS: usize = 128;
pub const MAXIMUM_DELETED_BLOCKS: usize = 256;
/// Activation and request IDs kept per block, for each list.
pub const MAXIMUM_REMEMBERED_IDS: usize = 32;
pub const SCHEMA_VERSION: i64 = 2;
pub const MAXIMUM_BOOT_IDENTIFIER_LENGTH: usize = 256;

/// The starter adult set. Version 1 is a small bundled list, not a classifier.
pub const STARTER_ADULT_RULES_VERSION: i64 = 1;
pub const STARTER_ADULT_DOMAINS: [&str; 10] = [
    "pornhub.com",
    "www.pornhub.com",
    "xvideos.com",
    "www.xvideos.com",
    "xnxx.com",
    "www.xnxx.com",
    "redtube.com",
    "www.redtube.com",
    "youporn.com",
    "www.youporn.com",
];

/// A block or update-gate identifier. Encoded as an uppercase hyphenated UUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(pub Uuid);

impl Id {
    pub fn new_random() -> Self {
        Self(Uuid::new_v4())
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buffer = Uuid::encode_buffer();
        f.write_str(self.0.hyphenated().encode_upper(&mut buffer))
    }
}

/// The value is not a 36-character hyphenated UUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidId;

impl fmt::Display for InvalidId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid UUID")
    }
}

impl std::error::Error for InvalidId {}

impl FromStr for Id {
    type Err = InvalidId;

    /// Accepts only the 36-character hyphenated form, in either case, like Swift `UUID`.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() != 36 {
            return Err(InvalidId);
        }
        Uuid::parse_str(value).map(Self).map_err(|_| InvalidId)
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(serde::de::Error::custom)
    }
}

/// Seconds since 2001-01-01T00:00:00Z, the Swift `Date` encoding.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AppleDate(pub f64);

impl AppleDate {
    /// Seconds between the Unix epoch and the Apple reference date.
    pub const UNIX_OFFSET: f64 = 978_307_200.0;

    pub fn from_unix_seconds(seconds: f64) -> Self {
        Self(seconds - Self::UNIX_OFFSET)
    }

    pub fn unix_seconds(self) -> f64 {
        self.0 + Self::UNIX_OFFSET
    }
}

/// A clock sample. `continuous_time` must stay monotonic within one boot and must never
/// run ahead of real time. A clock that a user can move during sleep must leave sleep out;
/// signed time then adds it (see [`crate::signed_time`]). Without a boot identifier,
/// protected time pauses.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockReading {
    pub wall_time: AppleDate,
    pub continuous_time: f64,
    pub boot_identifier: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
    pub blocked_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
    pub blocked_adult_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adult_rules_version: Option<i64>,
    #[serde(rename = "blockedURLPatterns")]
    pub blocked_url_patterns: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub blocks_adult_websites: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Rules {
    /// Builds normalized rules the way a client does before it sends them.
    pub fn normalized(
        blocked_domains: Vec<String>,
        allowed_domains: Vec<String>,
        blocks_starter_adult_sites: bool,
        blocked_url_patterns: Vec<String>,
        blocks_adult_websites: bool,
    ) -> Self {
        let (adult, version) = if blocks_starter_adult_sites {
            (
                STARTER_ADULT_DOMAINS.map(str::to_owned).to_vec(),
                Some(STARTER_ADULT_RULES_VERSION),
            )
        } else {
            (Vec::new(), None)
        };
        Self::from_core(policy::normalize_rules(
            Self {
                blocked_domains,
                allowed_domains,
                blocked_adult_domains: adult,
                adult_rules_version: version,
                blocked_url_patterns,
                blocks_adult_websites,
            }
            .to_core(),
        ))
    }

    /// Adds rules without removing any. Used to strengthen an active block.
    pub fn adding(
        &self,
        domains: &[String],
        url_patterns: &[String],
        adult_websites: bool,
    ) -> Self {
        Self::from_core(policy::add_rules(policy::RuleAdditions {
            rules: self.to_core(),
            domains: domains.to_vec(),
            url_patterns: url_patterns.to_vec(),
            adult_websites,
        }))
    }

    pub fn all_blocked_domains(&self) -> impl Iterator<Item = &String> {
        self.blocked_domains
            .iter()
            .chain(&self.blocked_adult_domains)
    }

    pub fn includes_all_rules(&self, previous: &Rules) -> bool {
        policy::includes_all_rules(&self.to_core(), &previous.to_core())
    }

    pub fn validate(&self) -> Result<(), crate::Error> {
        policy::validate_rules(&self.to_core()).map_err(crate::error::policy_error)
    }

    pub(crate) fn to_core(&self) -> policy::Rules {
        policy::Rules {
            blocked_domains: self.blocked_domains.clone(),
            allowed_domains: self.allowed_domains.clone(),
            blocked_adult_domains: self.blocked_adult_domains.clone(),
            adult_rules_version: self.adult_rules_version,
            blocked_url_patterns: self.blocked_url_patterns.clone(),
            blocks_adult_websites: self.blocks_adult_websites,
        }
    }

    fn from_core(rules: policy::Rules) -> Self {
        Self {
            blocked_domains: rules.blocked_domains,
            allowed_domains: rules.allowed_domains,
            blocked_adult_domains: rules.blocked_adult_domains,
            adult_rules_version: rules.adult_rules_version,
            blocked_url_patterns: rules.blocked_url_patterns,
            blocks_adult_websites: rules.blocks_adult_websites,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub name: String,
    pub rules: Rules,
    /// Only `softLock` allows breaks.
    pub protection_mode: ProtectionMode,
    pub break_delay: f64,
    pub full_unlock_delay: f64,
    pub break_duration: f64,
    /// A fixed natural end, in protected seconds. Not allowed for `lockdown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_duration: Option<f64>,
}

impl Draft {
    /// Validates a draft from a client and returns it with the trimmed name.
    pub fn validated_for_mutation(&self) -> Result<Draft, crate::Error> {
        let name = self.validate(true)?;
        Ok(Draft {
            name,
            ..self.clone()
        })
    }

    pub fn validate_for_persistence(&self) -> Result<(), crate::Error> {
        self.validate(false).map(|_| ())
    }

    fn validate(&self, mutation: bool) -> Result<String, crate::Error> {
        policy::validate_draft(
            &policy::Draft {
                name: self.name.clone(),
                rules: self.rules.to_core(),
                protection_mode: self.protection_mode,
                break_delay: self.break_delay.to_string(),
                full_unlock_delay: self.full_unlock_delay.to_string(),
                break_duration: self.break_duration.to_string(),
                elapsed_duration: self.elapsed_duration.map(|value| value.to_string()),
            },
            mutation,
        )
        .map_err(crate::error::policy_error)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRequest {
    /// Names the request on every synced device. Missing in state from before sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Id>,
    pub kind: RequestKind,
    pub requested_at_elapsed: f64,
    pub requested_at_wall_time: AppleDate,
    /// Signed proof that this request existed at a given time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
}

/// The fixed commitment of an active block. Time is counted in protected seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activation {
    /// Names the activation on every synced device. Missing in state from before sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Id>,
    pub frozen_draft: Draft,
    pub activated_at: AppleDate,
    pub accumulated_elapsed: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_continuous_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_boot_identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_request: Option<PendingRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub break_ends_at_elapsed: Option<f64>,
    /// Signed proof that this activation existed at a given time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_anchor: Option<SignedAnchor>,
    /// Requests this device already took, newest last, so that none runs twice.
    #[serde(default, rename = "requestIDs", skip_serializing_if = "Vec::is_empty")]
    pub request_ids: Vec<Id>,
    /// Break requests the user cancelled, newest last.
    #[serde(
        default,
        rename = "cancelledRequestIDs",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub cancelled_request_ids: Vec<Id>,
}

/// Swift's synthesized enum shape: `{"active":{"naturalEndRemaining":12}}`, `{"inactive":{}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Phase {
    Inactive {},
    Active {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        natural_end_remaining: Option<f64>,
    },
    WaitingForBreak {
        remaining: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        natural_end_remaining: Option<f64>,
    },
    WaitingForFullUnlock {
        remaining: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        natural_end_remaining: Option<f64>,
    },
    BreakActive {
        remaining: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_unlock_remaining: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        natural_end_remaining: Option<f64>,
    },
}

impl Phase {
    /// 0 inactive, 1 active, 2 waiting for break, 3 waiting for full unlock, 4 break active.
    pub fn kind(&self) -> u8 {
        match self {
            Self::Inactive {} => 0,
            Self::Active { .. } => 1,
            Self::WaitingForBreak { .. } => 2,
            Self::WaitingForFullUnlock { .. } => 3,
            Self::BreakActive { .. } => 4,
        }
    }

    pub fn can_cancel_break(&self) -> bool {
        matches!(self, Self::WaitingForBreak { .. })
    }

    /// Phases whose rules the browser enforces.
    pub fn enforces_rules(&self) -> bool {
        matches!(
            self,
            Self::Active { .. } | Self::WaitingForBreak { .. } | Self::WaitingForFullUnlock { .. }
        )
    }
}

impl From<LifecyclePhase> for Phase {
    fn from(phase: LifecyclePhase) -> Self {
        match phase {
            LifecyclePhase::Inactive => Self::Inactive {},
            LifecyclePhase::Active {
                natural_end_remaining,
            } => Self::Active {
                natural_end_remaining,
            },
            LifecyclePhase::WaitingForBreak {
                remaining,
                natural_end_remaining,
            } => Self::WaitingForBreak {
                remaining,
                natural_end_remaining,
            },
            LifecyclePhase::WaitingForFullUnlock {
                remaining,
                natural_end_remaining,
            } => Self::WaitingForFullUnlock {
                remaining,
                natural_end_remaining,
            },
            LifecyclePhase::BreakActive {
                remaining,
                full_unlock_remaining,
                natural_end_remaining,
            } => Self::BreakActive {
                remaining,
                full_unlock_remaining,
                natural_end_remaining,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: Id,
    /// Starts at 1. Bumps on update, activate, request, cancel and when an activation ends.
    pub revision: i64,
    pub draft: Draft,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<Activation>,
    /// Activations that ended here, newest last. A device that is behind cannot start them again.
    #[serde(
        default,
        rename = "endedActivationIDs",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub ended_activation_ids: Vec<Id>,
}

/// A deleted block, kept so that a synced device that is behind does not bring it back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedBlock {
    pub id: Id,
    pub revision: i64,
    #[serde(
        default,
        rename = "endedActivationIDs",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub ended_activation_ids: Vec<Id>,
}

/// Persisted protected state, schema 2.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub schema_version: i64,
    pub blocks: Vec<Record>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_blocks: Vec<DeletedBlock>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            blocks: Vec::new(),
            deleted_blocks: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveRestrictions {
    /// Sorted. Literal IP addresses go to the IP filter, the rest to hosts.
    pub blocked_domains: Vec<String>,
    /// Sorted by uppercase UUID string.
    #[serde(rename = "contributingBlockIDs")]
    pub contributing_block_ids: Vec<Id>,
    /// Sorted. Enforced only by the browser.
    #[serde(rename = "blockedURLPatterns")]
    pub blocked_url_patterns: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtectionIssue {
    #[serde(default = "unknown_issue_code")]
    pub code: String,
    #[serde(default = "default_issue_message")]
    pub message: String,
    #[serde(default, rename = "blockIDs")]
    pub block_ids: Vec<Id>,
}

fn unknown_issue_code() -> String {
    "unknown".to_owned()
}

fn default_issue_message() -> String {
    "Protection needs attention.".to_owned()
}

impl ProtectionIssue {
    pub fn new(code: impl Into<String>, message: impl Into<String>, block_ids: Vec<Id>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            block_ids,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtectionStatus {
    pub service_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_build: Option<String>,
    pub is_enforcing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_applied_at: Option<AppleDate>,
    pub issues: Vec<ProtectionIssue>,
}

impl ProtectionStatus {
    pub const MAXIMUM_ISSUES: usize = 16;

    /// Truncates like the Mac service: versions 64 bytes, at most 16 issues,
    /// code 64 bytes, message 256 bytes, 8 block IDs per issue.
    pub fn new(
        service_version: &str,
        is_enforcing: bool,
        last_applied_at: Option<AppleDate>,
        issues: &[ProtectionIssue],
        release_version: Option<&str>,
        release_build: Option<&str>,
    ) -> Self {
        Self {
            service_version: utf8_prefix(service_version, 64),
            release_version: release_version.map(|value| utf8_prefix(value, 64)),
            release_build: release_build.map(|value| utf8_prefix(value, 64)),
            is_enforcing,
            last_applied_at,
            issues: issues
                .iter()
                .take(Self::MAXIMUM_ISSUES)
                .map(|issue| ProtectionIssue {
                    code: utf8_prefix(&issue.code, 64),
                    message: utf8_prefix(&issue.message, 256),
                    block_ids: issue.block_ids.iter().take(8).copied().collect(),
                })
                .collect(),
        }
    }

    pub fn unavailable() -> Self {
        Self::new("unavailable", false, None, &[], None, None)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockSnapshot {
    pub id: Id,
    pub revision: i64,
    pub draft: Draft,
    pub phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at: Option<AppleDate>,
    pub blocks: Vec<BlockSnapshot>,
    pub effective_restrictions: EffectiveRestrictions,
    pub protection: ProtectionStatus,
}

/// The longest prefix of `value` that fits in `max_bytes` without splitting a character.
pub fn utf8_prefix(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}
