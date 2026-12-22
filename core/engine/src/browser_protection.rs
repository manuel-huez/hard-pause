//! Browser protection policies: the Windows replacement for Mac Screen Time protection.
//!
//! While protection is set up, the service owns machine browser policies under
//! `HKLM\SOFTWARE\Policies` for Chrome, Edge, Brave and Firefox: private windows off,
//! guest mode off, DNS over HTTPS off (so the hosts file applies), optional SafeSearch,
//! and website lists that mirror the active plans. It records each value it writes and
//! the value it replaced, never removes foreign entries, and restores the replaced
//! values on release.
//!
//! The state machine matches Mac Screen Time protection without the passcode steps:
//! `inactive` → `active` (setup) → `waitingForFullUnlock` (request end) →
//! `readyForRelease` → release → `inactive`. A zero full-unlock delay means protection
//! ends with its plans. Elapsed time uses the continuous clock and boot ID, so a
//! reboot never shortens the wait.
//!
//! Everything here is portable. The Windows registry adapter implements
//! [`PolicyRegistry`]; [`MemoryRegistry`] is the in-memory version for tests.

use std::collections::{BTreeMap, BTreeSet};

use hard_pause_core::clock::{self, ClockCheckpoint};
use hard_pause_core::encrypted_state::{self, Envelope};
use hard_pause_core::policy::{is_literal_ip_address, parse_pattern};
use serde::{Deserialize, Serialize};

use crate::engine::Clock;
use crate::ipc::{BrowserProtectionRequest, ErrorPayload, MAXIMUM_ERROR_MESSAGE_BYTES};
use crate::json;
use crate::model::{
    utf8_prefix, AppleDate, BlockSnapshot, ClockReading, Phase, ProtectionIssue, ProtectionMode,
    Rules, Snapshot,
};
use crate::signed_time::{credit, SignedAnchor, SignedSample};
use crate::store::{Anchor, SecretItem, SecretStore};
use crate::Error;

/// Envelope purpose of the sealed state. The master key is the engine's
/// [`SecretItem::MasterKey`]; the purpose keeps the two states apart.
pub const STATE_PURPOSE: &str = "browser-protection";
/// The sealed state file in the protected data folder.
pub const STATE_FILE_NAME: &str = "browser-protection-v1.json";
/// The secret item that anchors the state digest, kept apart from the file.
pub const ANCHOR_SECRET_NAME: &str = "browser-protection-anchor-v1";
pub const STATE_SCHEMA_VERSION: i64 = 1;
pub const MINIMUM_DELAY: f64 = 60.0;
pub const MAXIMUM_DELAY: f64 = 366.0 * 24.0 * 60.0 * 60.0;
/// Chrome and Firefox read at most 1000 entries from a website list.
pub const LIST_LIMIT: usize = 1000;
/// Seconds between clock checkpoints and full policy checks.
pub const CHECKPOINT_INTERVAL: f64 = 30.0;
pub const MAXIMUM_STATE_BYTES: usize = 4 * 1024 * 1024;
/// The largest sealed file the store reads (base64 and envelope overhead).
pub const MAXIMUM_FILE_BYTES: usize = 6 * 1024 * 1024;

const ISSUE_APPLY_FAILED: &str = "browser_policy_apply_failed";
const ISSUE_CONFLICT: &str = "browser_policy_conflict";
const ISSUE_LIST_LIMIT: &str = "browser_policy_list_limit";
const ISSUE_RELEASE_FAILED: &str = "browser_policy_release_failed";
const ISSUE_STATE_WRITE_FAILED: &str = "browser_protection_state_write_failed";
const ISSUE_STATE_UNAVAILABLE: &str = "browser_protection_state_unavailable";
const ISSUE_WATCH_FAILED: &str = "browser_policy_watch_failed";

// MARK: - Registry values and browsers

/// A registry value. `Raw` keeps any other type byte for byte so it can be restored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PolicyValue {
    Dword(u32),
    String(String),
    Raw { kind: u32, data: Vec<u8> },
}

impl std::fmt::Display for PolicyValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dword(value) => write!(f, "{value}"),
            Self::String(value) => write!(f, "\"{value}\""),
            Self::Raw { kind, .. } => write!(f, "registry data of type {kind}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Browser {
    Chrome,
    Edge,
    Brave,
    Firefox,
}

impl Browser {
    pub const ALL: [Browser; 4] = [Self::Chrome, Self::Edge, Self::Brave, Self::Firefox];

    pub fn id(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Edge => "edge",
            Self::Brave => "brave",
            Self::Firefox => "firefox",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Chrome => "Google Chrome",
            Self::Edge => "Microsoft Edge",
            Self::Brave => "Brave",
            Self::Firefox => "Mozilla Firefox",
        }
    }

    /// The policy key, relative to `HKEY_LOCAL_MACHINE`.
    pub fn policy_key(self) -> &'static str {
        match self {
            Self::Chrome => r"SOFTWARE\Policies\Google\Chrome",
            Self::Edge => r"SOFTWARE\Policies\Microsoft\Edge",
            Self::Brave => r"SOFTWARE\Policies\BraveSoftware\Brave",
            Self::Firefox => r"SOFTWARE\Policies\Mozilla\Firefox",
        }
    }

    fn vendor_key(self) -> &'static str {
        match self {
            Self::Chrome => r"SOFTWARE\Policies\Google",
            Self::Edge => r"SOFTWARE\Policies\Microsoft",
            Self::Brave => r"SOFTWARE\Policies\BraveSoftware",
            Self::Firefox => r"SOFTWARE\Policies\Mozilla",
        }
    }

    pub fn block_list_key(self) -> String {
        match self {
            Self::Firefox => format!(r"{}\WebsiteFilter\Block", self.policy_key()),
            _ => format!(r"{}\URLBlocklist", self.policy_key()),
        }
    }

    pub fn allow_list_key(self) -> String {
        match self {
            Self::Firefox => format!(r"{}\WebsiteFilter\Exceptions", self.policy_key()),
            _ => format!(r"{}\URLAllowlist", self.policy_key()),
        }
    }

    /// A blocked domain covers its subdomains, like Apple's restricted list.
    fn block_entry(self, domain: &str) -> String {
        match self {
            Self::Firefox => format!("*://*.{domain}/*"),
            _ => domain.to_owned(),
        }
    }

    /// An allowed domain is an exact host, like the rule matcher.
    fn allow_entry(self, domain: &str) -> String {
        match self {
            Self::Firefox => format!("*://{domain}/*"),
            _ => format!(".{domain}"),
        }
    }

    fn keys(self) -> Vec<String> {
        let mut keys = vec![
            self.vendor_key().to_owned(),
            self.policy_key().to_owned(),
            self.block_list_key(),
            self.allow_list_key(),
        ];
        if self == Self::Firefox {
            keys.push(format!(r"{}\DNSOverHTTPS", self.policy_key()));
            keys.push(format!(r"{}\WebsiteFilter", self.policy_key()));
        }
        keys
    }
}

/// Every key Hard Pause reads or writes, ancestors included. Watch these for drift.
pub fn policy_keys() -> Vec<String> {
    let keys: BTreeSet<String> = Browser::ALL.iter().flat_map(|b| b.keys()).collect();
    keys.into_iter().collect()
}

// MARK: - Website targets

/// The domains mirrored into the browser lists, computed like Apple's
/// `AppleWebsiteSyncTargets`. The lists stay in force during plan breaks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebsiteTargets {
    pub restricted: Vec<String>,
    pub allowed: Vec<String>,
}

impl WebsiteTargets {
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        let mut restricted = BTreeSet::new();
        let mut allowed = BTreeSet::new();
        let mut active_rules: Vec<&Rules> = Vec::new();
        for block in snapshot
            .blocks
            .iter()
            .filter(|block| is_non_inactive(block))
        {
            let rules = &block.draft.rules;
            active_rules.push(rules);
            restricted.extend(
                rules
                    .blocked_domains
                    .iter()
                    .filter(|domain| !rules.allowed_domains.contains(domain))
                    .cloned(),
            );
            allowed.extend(
                rules
                    .allowed_domains
                    .iter()
                    .filter(|domain| rule_blocks(domain, rules))
                    .cloned(),
            );
        }
        // A parent entry also covers its subdomains.
        let restricted: Vec<String> = restricted
            .iter()
            .filter(|domain| !restricted.iter().any(|parent| is_subdomain(domain, parent)))
            .cloned()
            .collect();
        let allowed = allowed
            .into_iter()
            .filter(|domain| {
                !restricted.iter().any(|entry| {
                    entry == domain || is_subdomain(entry, domain) || is_subdomain(domain, entry)
                }) && !active_rules.iter().any(|rules| {
                    !rules.allowed_domains.contains(domain) && rule_blocks(domain, rules)
                })
            })
            .collect();
        Self {
            restricted,
            allowed,
        }
    }
}

fn is_non_inactive(block: &BlockSnapshot) -> bool {
    !matches!(block.phase, Phase::Inactive {})
}

fn is_subdomain(domain: &str, parent: &str) -> bool {
    domain.len() > parent.len() + 1
        && domain.ends_with(parent)
        && domain.as_bytes()[domain.len() - parent.len() - 1] == b'.'
}

fn rule_blocks(domain: &str, rules: &Rules) -> bool {
    if rules.blocks_adult_websites || rules.all_blocked_domains().any(|value| value == domain) {
        return true;
    }
    rules
        .blocked_url_patterns
        .iter()
        .any(|pattern| match parse_pattern(pattern) {
            None => true,
            Some(parsed) => {
                domain == parsed.host || (parsed.subdomains && is_subdomain(domain, &parsed.host))
            }
        })
}

/// A plan that relies on browser protection: lockdown mode or any website rule.
/// Windows always mirrors website lists, so Apple's `websitesEnabled` is always true.
pub fn depends_on_protection(block: &BlockSnapshot) -> bool {
    if !is_non_inactive(block) {
        return false;
    }
    let rules = &block.draft.rules;
    block.draft.protection_mode == ProtectionMode::Lockdown
        || rules.blocks_adult_websites
        || rules.all_blocked_domains().next().is_some()
        || !rules.blocked_url_patterns.is_empty()
}

// MARK: - Policy plan

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesiredValue {
    /// Stable ID such as `chrome.IncognitoModeAvailability`, used to approve a replacement.
    pub id: String,
    pub browser: Browser,
    pub key: String,
    pub name: String,
    pub value: PolicyValue,
    /// A larger DWORD is stricter and also satisfies the policy.
    pub at_least: bool,
}

impl DesiredValue {
    fn accepts(&self, observed: &PolicyValue) -> bool {
        match (&self.value, observed) {
            (PolicyValue::Dword(wanted), PolicyValue::Dword(found)) if self.at_least => {
                found >= wanted
            }
            _ => &self.value == observed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesiredList {
    pub browser: Browser,
    pub key: String,
    pub entries: Vec<String>,
}

/// The policies Hard Pause wants. Lists are present for every browser, empty when
/// nothing is targeted, so owned entries that are no longer targeted get removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyPlan {
    pub values: Vec<DesiredValue>,
    pub lists: Vec<DesiredList>,
}

pub fn policy_plan(enables_adult_filter: bool, targets: &WebsiteTargets) -> PolicyPlan {
    let mut values = Vec::new();
    let mut add = |browser: Browser, key: String, name: &str, value: PolicyValue, at_least| {
        let prefix = key
            .strip_prefix(browser.policy_key())
            .unwrap_or_default()
            .trim_start_matches('\\')
            .replace('\\', ".");
        let id = if prefix.is_empty() {
            format!("{}.{name}", browser.id())
        } else {
            format!("{}.{prefix}.{name}", browser.id())
        };
        values.push(DesiredValue {
            id,
            browser,
            key,
            name: name.to_owned(),
            value,
            at_least,
        });
    };
    let dword = PolicyValue::Dword;
    for browser in [Browser::Chrome, Browser::Edge, Browser::Brave] {
        let key = || browser.policy_key().to_owned();
        let private = if browser == Browser::Edge {
            "InPrivateModeAvailability"
        } else {
            "IncognitoModeAvailability"
        };
        add(browser, key(), private, dword(1), false);
        add(browser, key(), "BrowserGuestModeEnabled", dword(0), false);
        add(
            browser,
            key(),
            "DnsOverHttpsMode",
            PolicyValue::String("off".to_owned()),
            false,
        );
        if browser == Browser::Brave {
            add(browser, key(), "TorDisabled", dword(1), false);
        }
        if enables_adult_filter {
            add(browser, key(), "ForceGoogleSafeSearch", dword(1), false);
            add(browser, key(), "ForceYouTubeRestrict", dword(1), true);
            if browser == Browser::Edge {
                add(browser, key(), "ForceBingSafeSearch", dword(2), false);
            }
        }
    }
    let firefox = Browser::Firefox;
    add(
        firefox,
        firefox.policy_key().to_owned(),
        "DisablePrivateBrowsing",
        dword(1),
        false,
    );
    let doh = format!(r"{}\DNSOverHTTPS", firefox.policy_key());
    add(firefox, doh.clone(), "Enabled", dword(0), false);
    add(firefox, doh, "Locked", dword(1), false);

    let domains = |values: &[String]| -> Vec<String> {
        values
            .iter()
            .filter(|domain| !is_literal_ip_address(domain))
            .cloned()
            .collect()
    };
    let restricted = domains(&targets.restricted);
    let allowed = domains(&targets.allowed);
    let mut lists = Vec::new();
    for browser in Browser::ALL {
        lists.push(DesiredList {
            browser,
            key: browser.block_list_key(),
            entries: restricted.iter().map(|d| browser.block_entry(d)).collect(),
        });
        lists.push(DesiredList {
            browser,
            key: browser.allow_list_key(),
            entries: allowed.iter().map(|d| browser.allow_entry(d)).collect(),
        });
    }
    PolicyPlan { values, lists }
}

// MARK: - Registry observation and actions

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyAction {
    /// Creates the key and its parents when needed.
    SetValue {
        key: String,
        name: String,
        value: PolicyValue,
    },
    /// Succeeds when the value or key does not exist.
    DeleteValue { key: String, name: String },
    /// Deletes the key only when it has no values and no subkeys.
    DeleteKeyIfEmpty { key: String },
}

impl PolicyAction {
    fn changes_value(&self) -> bool {
        !matches!(self, Self::DeleteKeyIfEmpty { .. })
    }
}

/// `HKEY_LOCAL_MACHINE` policy keys. Paths are relative to the hive.
pub trait PolicyRegistry {
    /// The values of `path`, or `None` when the key does not exist.
    fn read_key(&self, path: &str) -> Result<Option<BTreeMap<String, PolicyValue>>, Error>;
    fn apply(&mut self, action: &PolicyAction) -> Result<(), Error>;
}

/// A registry read of every policy key. Value names are compared case-insensitively.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Observed {
    keys: BTreeMap<String, Option<BTreeMap<String, PolicyValue>>>,
}

impl Observed {
    pub fn read(registry: &impl PolicyRegistry) -> Result<Self, Error> {
        let mut keys = BTreeMap::new();
        for key in policy_keys() {
            let values = registry.read_key(&key)?.map(|values| {
                values
                    .into_iter()
                    .map(|(name, value)| (name.to_ascii_lowercase(), value))
                    .collect()
            });
            keys.insert(key, values);
        }
        Ok(Self { keys })
    }

    pub fn value(&self, key: &str, name: &str) -> Option<&PolicyValue> {
        self.keys
            .get(key)?
            .as_ref()?
            .get(&name.to_ascii_lowercase())
    }

    fn exists(&self, key: &str) -> bool {
        self.keys.get(key).is_some_and(Option::is_some)
    }

    /// Values with canonical positive numeric names, in numeric order.
    fn list(&self, key: &str) -> Vec<(usize, PolicyValue)> {
        let mut items: Vec<(usize, PolicyValue)> = self
            .keys
            .get(key)
            .and_then(Option::as_ref)
            .into_iter()
            .flatten()
            .filter_map(|(name, value)| {
                let index: usize = name.parse().ok()?;
                (index > 0 && index.to_string() == *name).then(|| (index, value.clone()))
            })
            .collect();
        items.sort_by_key(|(index, _)| *index);
        items
    }
}

// MARK: - Ownership and synchronization

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedValue {
    pub id: String,
    pub browser: Browser,
    pub key: String,
    pub name: String,
    /// The value Hard Pause keeps in place.
    pub value: PolicyValue,
    /// The value found before setup, restored on release. `None`: the value was absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior: Option<PolicyValue>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedListEntry {
    pub key: String,
    pub entry: String,
}

/// Exactly what Hard Pause wrote. Anything else in the policy keys is foreign.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ownership {
    #[serde(default)]
    pub values: Vec<OwnedValue>,
    #[serde(default)]
    pub list_entries: Vec<OwnedListEntry>,
    /// Keys that did not exist before Hard Pause wrote them. Deleted on release if empty.
    #[serde(default)]
    pub created_keys: Vec<String>,
}

impl Ownership {
    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.list_entries.is_empty() && self.created_keys.is_empty()
    }

    fn owned_value(&self, key: &str, name: &str) -> Option<&OwnedValue> {
        self.values
            .iter()
            .find(|owned| owned.key == key && owned.name.eq_ignore_ascii_case(name))
    }

    fn list_counts(&self, key: &str) -> BTreeMap<&str, usize> {
        let mut counts = BTreeMap::new();
        for owned in self.list_entries.iter().filter(|owned| owned.key == key) {
            *counts.entry(owned.entry.as_str()).or_insert(0) += 1;
        }
        counts
    }

    /// Both ownerships: recorded before writing, so a crash never loses an owned entry.
    fn union(&self, other: &Ownership) -> Ownership {
        let mut values = self.values.clone();
        for value in &other.values {
            if self.owned_value(&value.key, &value.name).is_none() {
                values.push(value.clone());
            }
        }
        let list_entries: BTreeSet<OwnedListEntry> = self
            .list_entries
            .iter()
            .chain(&other.list_entries)
            .cloned()
            .collect();
        let created_keys: BTreeSet<String> = self
            .created_keys
            .iter()
            .chain(&other.created_keys)
            .cloned()
            .collect();
        Ownership {
            values,
            list_entries: list_entries.into_iter().collect(),
            created_keys: created_keys.into_iter().collect(),
        }
    }
}

/// A foreign value that Hard Pause would have to replace. Setup needs the user's approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyConflict {
    pub id: String,
    pub browser: Browser,
    pub key: String,
    pub name: String,
    pub current: PolicyValue,
    pub desired: PolicyValue,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub actions: Vec<PolicyAction>,
    /// Ownership once the actions are applied.
    pub ownership: Ownership,
    pub conflicts: Vec<PolicyConflict>,
    /// List keys whose targets did not fit under [`LIST_LIMIT`].
    pub limited_lists: Vec<String>,
}

/// Brings the registry to `plan`. Owned values are rewritten when they drift; a
/// foreign value that already satisfies the plan is adopted and kept; any other
/// foreign value is a conflict unless its ID is in `approved`.
pub fn plan_sync(
    plan: &PolicyPlan,
    owned: &Ownership,
    observed: &Observed,
    approved: &[String],
) -> SyncOutcome {
    let mut outcome = SyncOutcome::default();
    for desired in &plan.values {
        let found = observed.value(&desired.key, &desired.name);
        if let Some(owned_value) = owned.owned_value(&desired.key, &desired.name) {
            if found != Some(&owned_value.value) {
                outcome
                    .actions
                    .push(set(&desired.key, &desired.name, &owned_value.value));
            }
            outcome.ownership.values.push(owned_value.clone());
            continue;
        }
        let (value, prior) = match found {
            None => (desired.value.clone(), None),
            Some(current) if desired.accepts(current) => (current.clone(), Some(current.clone())),
            Some(current) if approved.contains(&desired.id) => {
                (desired.value.clone(), Some(current.clone()))
            }
            Some(current) => {
                outcome.conflicts.push(PolicyConflict {
                    id: desired.id.clone(),
                    browser: desired.browser,
                    key: desired.key.clone(),
                    name: desired.name.clone(),
                    current: current.clone(),
                    desired: desired.value.clone(),
                });
                continue;
            }
        };
        if found != Some(&value) {
            outcome
                .actions
                .push(set(&desired.key, &desired.name, &value));
        }
        outcome.ownership.values.push(OwnedValue {
            id: desired.id.clone(),
            browser: desired.browser,
            key: desired.key.clone(),
            name: desired.name.clone(),
            value,
            prior,
        });
    }
    // Owned values outside the plan go back to their prior value.
    for stale in owned.values.iter().filter(|owned_value| {
        !plan
            .values
            .iter()
            .any(|d| d.key == owned_value.key && d.name.eq_ignore_ascii_case(&owned_value.name))
    }) {
        outcome.actions.extend(restore_value(stale, observed));
    }
    for list in &plan.lists {
        let (actions, kept, limited) = sync_list(&list.key, &list.entries, owned, observed);
        outcome.actions.extend(actions);
        if limited {
            outcome.limited_lists.push(list.key.clone());
        }
        outcome
            .ownership
            .list_entries
            .extend(kept.into_iter().map(|entry| OwnedListEntry {
                key: list.key.clone(),
                entry,
            }));
    }
    outcome.ownership.list_entries.sort();
    let mut created: BTreeSet<String> = owned.created_keys.iter().cloned().collect();
    for action in &outcome.actions {
        if let PolicyAction::SetValue { key, .. } = action {
            created.extend(
                key_chain(key)
                    .into_iter()
                    .filter(|ancestor| !observed.exists(ancestor)),
            );
        }
    }
    outcome.ownership.created_keys = created.into_iter().collect();
    outcome
}

/// Restores every replaced value, removes owned list entries, and deletes keys
/// Hard Pause created once they are empty. Foreign entries stay.
pub fn plan_release(owned: &Ownership, observed: &Observed) -> Vec<PolicyAction> {
    let mut actions: Vec<PolicyAction> = owned
        .values
        .iter()
        .flat_map(|value| restore_value(value, observed))
        .collect();
    let list_keys: BTreeSet<&str> = owned
        .list_entries
        .iter()
        .map(|entry| entry.key.as_str())
        .collect();
    for key in list_keys {
        actions.extend(sync_list(key, &[], owned, observed).0);
    }
    let mut created = owned.created_keys.clone();
    created.sort_by_key(|key| std::cmp::Reverse(key.len()));
    actions.extend(
        created
            .into_iter()
            .map(|key| PolicyAction::DeleteKeyIfEmpty { key }),
    );
    actions
}

/// True when nothing Hard Pause owned is left and every replaced value is back.
pub fn is_released(owned: &Ownership, observed: &Observed) -> bool {
    !plan_release(owned, observed)
        .iter()
        .any(PolicyAction::changes_value)
}

fn restore_value(owned: &OwnedValue, observed: &Observed) -> Option<PolicyAction> {
    let found = observed.value(&owned.key, &owned.name);
    match &owned.prior {
        None => found.map(|_| PolicyAction::DeleteValue {
            key: owned.key.clone(),
            name: owned.name.clone(),
        }),
        Some(prior) if found != Some(prior) => Some(set(&owned.key, &owned.name, prior)),
        Some(_) => None,
    }
}

/// Rewrites a numbered list as foreign entries followed by `targets`, numbered from 1
/// without gaps. Returns the actions, the targets Hard Pause now owns, and whether
/// the targets were cut to fit the limit.
fn sync_list(
    key: &str,
    targets: &[String],
    owned: &Ownership,
    observed: &Observed,
) -> (Vec<PolicyAction>, Vec<String>, bool) {
    let items = observed.list(key);
    let mut counts = owned.list_counts(key);
    let mut foreign = Vec::new();
    for (_, value) in &items {
        if let PolicyValue::String(entry) = value {
            if let Some(count) = counts.get_mut(entry.as_str()).filter(|count| **count > 0) {
                *count -= 1;
                continue;
            }
        }
        foreign.push(value.clone());
    }
    let room = LIST_LIMIT.saturating_sub(foreign.len());
    let mut wanted: Vec<String> = targets
        .iter()
        .filter(|entry| !foreign.contains(&PolicyValue::String((*entry).clone())))
        .cloned()
        .collect();
    let limited = wanted.len() > room;
    wanted.truncate(room);
    let layout: Vec<PolicyValue> = foreign
        .into_iter()
        .chain(wanted.iter().cloned().map(PolicyValue::String))
        .collect();
    let mut actions = Vec::new();
    for (offset, value) in layout.iter().enumerate() {
        let name = (offset + 1).to_string();
        if observed.value(key, &name) != Some(value) {
            actions.push(set(key, &name, value));
        }
    }
    for (index, _) in items.iter().filter(|(index, _)| *index > layout.len()) {
        actions.push(PolicyAction::DeleteValue {
            key: key.to_owned(),
            name: index.to_string(),
        });
    }
    (actions, wanted, limited)
}

fn set(key: &str, name: &str, value: &PolicyValue) -> PolicyAction {
    PolicyAction::SetValue {
        key: key.to_owned(),
        name: name.to_owned(),
        value: value.clone(),
    }
}

/// The watched keys that are `key` or one of its ancestors.
fn key_chain(key: &str) -> Vec<String> {
    policy_keys()
        .into_iter()
        .filter(|candidate| {
            key == candidate
                || (key.len() > candidate.len()
                    && key.starts_with(candidate.as_str())
                    && key.as_bytes()[candidate.len()] == b'\\')
        })
        .collect()
}

// MARK: - State

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StoredPhase {
    Inactive,
    Active,
    WaitingForFullUnlock,
    ReleaseInProgress,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Configuration {
    /// 0: protection ends with its plans. Otherwise 60 s to 366 days.
    pub full_unlock_delay: f64,
    pub enables_adult_filter: bool,
}

impl Configuration {
    fn validate(&self) -> Result<(), BrowserProtectionError> {
        let delay = self.full_unlock_delay;
        if delay.is_finite() && (delay == 0.0 || (MINIMUM_DELAY..=MAXIMUM_DELAY).contains(&delay)) {
            Ok(())
        } else {
            Err(BrowserProtectionError::InvalidRequest(
                "The browser protection full unlock delay is invalid.".to_owned(),
            ))
        }
    }

    fn ends_with_plans(&self) -> bool {
        self.full_unlock_delay == 0.0
    }
}

/// Persisted browser-protection state, schema 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProtectionState {
    pub schema_version: i64,
    pub phase: StoredPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<Configuration>,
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
    #[serde(default)]
    pub has_used_plan: bool,
    #[serde(default)]
    pub ownership: Ownership,
    /// The targets the lists were last synchronized to.
    #[serde(default)]
    pub website_targets: WebsiteTargets,
}

impl Default for BrowserProtectionState {
    fn default() -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            phase: StoredPhase::Inactive,
            configuration: None,
            accumulated_elapsed: 0.0,
            anchor_continuous_time: None,
            anchor_boot_identifier: None,
            requested_at_elapsed: None,
            requested_at_wall_time: None,
            signed_anchor: None,
            has_used_plan: false,
            ownership: Ownership::default(),
            website_targets: WebsiteTargets::default(),
        }
    }
}

impl BrowserProtectionState {
    fn begin_setup(
        &mut self,
        configuration: Configuration,
        ownership: Ownership,
        targets: WebsiteTargets,
    ) -> Result<(), BrowserProtectionError> {
        configuration.validate()?;
        match self.phase {
            StoredPhase::Inactive => {}
            StoredPhase::ReleaseInProgress => {
                return Err(BrowserProtectionError::ReleaseInProgress)
            }
            _ => return Err(BrowserProtectionError::AlreadyActive),
        }
        *self = Self {
            phase: StoredPhase::Active,
            configuration: Some(configuration),
            ownership,
            website_targets: targets,
            ..Self::default()
        };
        Ok(())
    }

    fn request_end(&mut self, reading: &ClockReading) -> Result<(), BrowserProtectionError> {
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
            StoredPhase::ReleaseInProgress => Err(BrowserProtectionError::ReleaseAlreadyRequested),
            StoredPhase::Inactive => Err(BrowserProtectionError::NotActive),
        }
    }

    /// Zero-delay protection ends once a plan used it and no dependent plan is left.
    fn reconcile_plan_use(&mut self, has_dependent_plans: bool, reading: &ClockReading) {
        let ends_with_plans = self
            .configuration
            .is_some_and(|configuration| configuration.ends_with_plans());
        if !ends_with_plans || self.phase != StoredPhase::Active {
            return;
        }
        if has_dependent_plans {
            self.has_used_plan = true;
        } else if self.has_used_plan {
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
        let configuration = self.configuration?;
        let requested = self.requested_at_elapsed?;
        Some((requested + configuration.full_unlock_delay - self.accumulated_elapsed).max(0.0))
    }

    fn ends_with_plans(&self) -> bool {
        self.configuration
            .is_some_and(|configuration| configuration.ends_with_plans())
    }

    pub fn public_phase(&self) -> PublicPhase {
        match self.phase {
            StoredPhase::Inactive => PublicPhase::Inactive,
            StoredPhase::Active => PublicPhase::Active,
            StoredPhase::WaitingForFullUnlock if self.remaining_delay() == Some(0.0) => {
                PublicPhase::ReadyForRelease
            }
            StoredPhase::WaitingForFullUnlock => PublicPhase::WaitingForFullUnlock,
            StoredPhase::ReleaseInProgress => PublicPhase::ReleaseInProgress,
        }
    }

    /// True while Hard Pause keeps the policies in place.
    fn enforces(&self) -> bool {
        matches!(
            self.phase,
            StoredPhase::Active | StoredPhase::WaitingForFullUnlock
        )
    }

    pub fn validate(&self) -> Result<(), BrowserProtectionError> {
        let invalid = || {
            Err(BrowserProtectionError::StateUnavailable(
                "the browser protection state is invalid".to_owned(),
            ))
        };
        let valid_time = |value: f64| value.is_finite() && value >= 0.0;
        if self.schema_version != STATE_SCHEMA_VERSION
            || !valid_time(self.accumulated_elapsed)
            || self.anchor_continuous_time.is_some_and(|v| !valid_time(v))
            || self
                .anchor_boot_identifier
                .as_ref()
                .is_some_and(|v| v.len() > crate::model::MAXIMUM_BOOT_IDENTIFIER_LENGTH)
            || self
                .requested_at_elapsed
                .is_some_and(|v| !valid_time(v) || v > self.accumulated_elapsed)
            || self
                .requested_at_wall_time
                .is_some_and(|v| !v.0.is_finite())
        {
            return invalid();
        }
        let keys = policy_keys();
        let known = |key: &String| keys.contains(key);
        let mut names = BTreeSet::new();
        if !self.ownership.values.iter().all(|value| {
            known(&value.key) && names.insert((value.key.clone(), value.name.to_ascii_lowercase()))
        }) || !self
            .ownership
            .list_entries
            .iter()
            .all(|entry| known(&entry.key))
            || !self.ownership.created_keys.iter().all(known)
        {
            return invalid();
        }
        let requested = self.requested_at_elapsed.is_some();
        match self.phase {
            StoredPhase::Inactive => {
                if self.configuration.is_some()
                    || requested
                    || self.requested_at_wall_time.is_some()
                    || !self.ownership.is_empty()
                    || self.website_targets != WebsiteTargets::default()
                {
                    return invalid();
                }
                return Ok(());
            }
            StoredPhase::Active => {
                if requested || self.requested_at_wall_time.is_some() {
                    return invalid();
                }
            }
            StoredPhase::WaitingForFullUnlock => {
                if !requested
                    || self.requested_at_wall_time.is_none()
                    || self.anchor_continuous_time.is_none()
                {
                    return invalid();
                }
            }
            StoredPhase::ReleaseInProgress => {
                if !requested || self.requested_at_wall_time.is_none() {
                    return invalid();
                }
            }
        }
        match &self.configuration {
            Some(configuration) if configuration.validate().is_ok() => Ok(()),
            _ => invalid(),
        }
    }
}

// MARK: - Snapshot, requests and replies

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PublicPhase {
    Inactive,
    Active,
    WaitingForFullUnlock,
    ReadyForRelease,
    ReleaseInProgress,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedPolicySummary {
    pub id: String,
    pub browser: Browser,
    pub key: String,
    pub name: String,
    pub value: PolicyValue,
    /// The foreign value Hard Pause replaced and restores on release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_value: Option<PolicyValue>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProtectionSnapshot {
    pub phase: PublicPhase,
    /// 0: protection ends with its last dependent plan (also shown while inactive).
    pub full_unlock_delay: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_delay: Option<f64>,
    /// The adult filter option: SafeSearch and YouTube restrictions.
    pub enforces_safe_search: bool,
    pub browsers: Vec<BrowserStatus>,
    pub issues: Vec<ProtectionIssue>,
    pub owned_policies: Vec<OwnedPolicySummary>,
    /// Domains mirrored into every browser block list.
    pub mirrored_domains: Vec<String>,
    /// Domains mirrored into every browser allow list.
    pub mirrored_allowed_domains: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStatus {
    pub id: Browser,
    pub name: String,
    /// Every owned policy of this browser was in place at the last check.
    pub applied: bool,
}

/// A foreign value listed in a `foreign_policies` error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignPolicy {
    /// Display name, such as `Microsoft Edge`.
    pub browser: String,
    /// The value name, with its subkey for Firefox `DNSOverHTTPS.Enabled`.
    pub policy: String,
    /// The current value, as text.
    pub value: String,
}

impl From<&PolicyConflict> for ForeignPolicy {
    fn from(conflict: &PolicyConflict) -> Self {
        let policy = conflict
            .id
            .strip_prefix(conflict.browser.id())
            .unwrap_or(&conflict.id)
            .trim_start_matches('.');
        Self {
            browser: conflict.browser.name().to_owned(),
            policy: policy.to_owned(),
            value: conflict.current.to_string(),
        }
    }
}

/// Body of `beginBrowserProtectionSetup`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupRequest {
    /// The user approved replacing every foreign policy that conflicts. Hard Pause
    /// records the replaced values and restores them on release.
    #[serde(default)]
    pub replace_foreign: bool,
    /// The adult filter option.
    pub safe_search: bool,
    /// 0 (the default) ends protection with its plans; otherwise 60 s to 366 days.
    #[serde(default)]
    pub full_unlock_delay: f64,
}

/// The error of a reply. `foreignPolicies` is set only for `foreign_policies`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProtectionErrorPayload {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreign_policies: Option<Vec<ForeignPolicy>>,
}

/// `{"browserProtection":{...}}` or `{"error":{...}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProtectionReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_protection: Option<BrowserProtectionSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<BrowserProtectionErrorPayload>,
}

impl BrowserProtectionReply {
    pub fn success(snapshot: BrowserProtectionSnapshot) -> Self {
        Self {
            browser_protection: Some(snapshot),
            error: None,
        }
    }

    pub fn failure(error: &BrowserProtectionError) -> Self {
        let payload = error.payload();
        Self {
            browser_protection: None,
            error: Some(BrowserProtectionErrorPayload {
                code: payload.code,
                message: payload.message,
                foreign_policies: None,
            }),
        }
    }

    fn foreign_policies(conflicts: &[PolicyConflict]) -> Self {
        let mut reply = Self::failure(&BrowserProtectionError::ForeignPolicies);
        if let Some(error) = reply.error.as_mut() {
            error.foreign_policies = Some(conflicts.iter().map(ForeignPolicy::from).collect());
        }
        reply
    }

    /// Sorted-keys JSON, at most 1 MiB; a larger reply becomes `response_too_large`.
    pub fn encode_for_wire(&self) -> Vec<u8> {
        crate::ipc::encode(self).unwrap_or_else(|_| {
            crate::ipc::encode(&Self {
                browser_protection: None,
                error: Some(BrowserProtectionErrorPayload {
                    code: "response_too_large".to_owned(),
                    message: "The browser protection state is too large to return safely."
                        .to_owned(),
                    foreign_policies: None,
                }),
            })
            .expect("the fallback reply is small")
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserProtectionError {
    InvalidRequest(String),
    AlreadyActive,
    NotActive,
    ReleaseAlreadyRequested,
    ReleaseNotReady,
    PlansStillDepend,
    ReleaseInProgress,
    ForeignPolicies,
    StateUnavailable(String),
    StateWriteFailed(String),
    Registry(String),
}

impl BrowserProtectionError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::AlreadyActive => "protection_active",
            Self::NotActive => "protection_inactive",
            Self::ReleaseAlreadyRequested => "release_pending",
            Self::ReleaseNotReady => "release_not_ready",
            Self::PlansStillDepend => "normal_protection_active",
            Self::ReleaseInProgress => "release_in_progress",
            Self::ForeignPolicies => "foreign_policies",
            Self::StateUnavailable(_) => "state_unavailable",
            Self::StateWriteFailed(_) | Self::Registry(_) => "service_error",
        }
    }

    pub fn payload(&self) -> ErrorPayload {
        ErrorPayload {
            code: self.code().to_owned(),
            message: utf8_prefix(&self.to_string(), MAXIMUM_ERROR_MESSAGE_BYTES),
        }
    }
}

impl std::fmt::Display for BrowserProtectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRequest(message) => f.write_str(message),
            Self::AlreadyActive => f.write_str("Browser protection is already set up."),
            Self::NotActive => f.write_str("Browser protection is not active."),
            Self::ReleaseAlreadyRequested => {
                f.write_str("Browser protection release is already in progress.")
            }
            Self::ReleaseNotReady => {
                f.write_str("The browser protection full unlock delay has not finished.")
            }
            Self::PlansStillDepend => f.write_str(
                "A plan still uses browser protection or protection is not healthy.",
            ),
            Self::ReleaseInProgress => f.write_str(
                "Browser protection release must finish before protection can change.",
            ),
            Self::ForeignPolicies => f.write_str(
                "Other software already set browser policies that Hard Pause needs. Approve replacing them to continue. Hard Pause puts them back when protection ends.",
            ),
            Self::StateUnavailable(detail) => {
                write!(f, "The browser protection state is unavailable: {detail}")
            }
            Self::StateWriteFailed(detail) => {
                write!(f, "The browser protection state cannot be saved: {detail}")
            }
            Self::Registry(detail) => {
                write!(f, "Hard Pause cannot change browser policies: {detail}")
            }
        }
    }
}

impl std::error::Error for BrowserProtectionError {}

// MARK: - Storage

/// Durable browser-protection state.
pub trait BrowserProtectionStorage {
    /// The inactive default when nothing was ever saved. Any doubt fails as
    /// [`BrowserProtectionError::StateUnavailable`].
    fn load(&mut self) -> Result<BrowserProtectionState, BrowserProtectionError>;
    fn save(&mut self, state: &BrowserProtectionState) -> Result<(), BrowserProtectionError>;
}

/// The SYSTEM-only state file [`STATE_FILE_NAME`]. Same rules as
/// [`crate::store::ProtectedFiles`]: no links, size-capped reads, atomic durable writes.
pub trait BrowserProtectionFile {
    /// `None` when the file does not exist.
    fn read(&self, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error>;
    fn write_atomic(&mut self, data: &[u8]) -> Result<(), Error>;
}

/// The secret store of the engine, extended with the [`ANCHOR_SECRET_NAME`] item.
pub trait BrowserProtectionSecrets: SecretStore {
    fn read_anchor(&self) -> Result<Option<Vec<u8>>, Error>;
    fn write_anchor(&mut self, value: &[u8]) -> Result<(), Error>;
}

/// Sealed with the engine's master key (purpose [`STATE_PURPOSE`]) and anchored by a
/// SHA-256 digest in a separate secret, so a rolled-back or missing file fails closed.
pub struct SealedBrowserProtectionStore<K, F> {
    secrets: K,
    file: F,
}

impl<K: BrowserProtectionSecrets, F: BrowserProtectionFile> SealedBrowserProtectionStore<K, F> {
    pub fn new(secrets: K, file: F) -> Self {
        Self { secrets, file }
    }

    pub fn secrets(&self) -> &K {
        &self.secrets
    }

    pub fn file(&self) -> &F {
        &self.file
    }

    pub fn file_mut(&mut self) -> &mut F {
        &mut self.file
    }

    fn read_anchor(&self) -> Result<Option<Anchor>, Error> {
        let Some(data) = self.secrets.read_anchor()? else {
            return Ok(None);
        };
        match serde_json::from_slice::<Anchor>(&data) {
            Ok(anchor) if anchor.current_digest.is_some() || anchor.pending_digest.is_some() => {
                Ok(Some(anchor))
            }
            _ => Err(unreadable("the browser protection anchor is invalid")),
        }
    }

    fn write_anchor(&mut self, anchor: &Anchor) -> Result<(), Error> {
        let data =
            serde_json::to_vec(anchor).map_err(|e| Error::StateWriteFailed(e.to_string()))?;
        self.secrets.write_anchor(&data)
    }

    fn key(&self) -> Result<Option<Vec<u8>>, Error> {
        match self.secrets.read(SecretItem::MasterKey)? {
            Some(key) if key.len() != 32 => Err(unreadable("the protected state key is invalid")),
            key => Ok(key),
        }
    }

    /// Loads the state. When the file matches the anchor's pending digest (a crash after the
    /// file write), the anchor settles on it, so a later save cannot strand the file.
    fn load_inner(&mut self) -> Result<BrowserProtectionState, Error> {
        let anchor = self.read_anchor()?;
        let Some(raw) = self.file.read(MAXIMUM_FILE_BYTES)? else {
            return match anchor {
                Some(_) => Err(unreadable("the browser protection state is missing")),
                None => Ok(BrowserProtectionState::default()),
            };
        };
        let key = self
            .key()?
            .ok_or_else(|| unreadable("the protected state key is missing"))?;
        let envelope: Envelope =
            serde_json::from_slice(&raw).map_err(|e| Error::UnreadableState(e.to_string()))?;
        let payload = encrypted_state::open(&envelope, &key, STATE_PURPOSE)
            .map_err(|e| Error::UnreadableState(e.code().to_owned()))?;
        if payload.len() > MAXIMUM_STATE_BYTES {
            return Err(unreadable("the browser protection state is too large"));
        }
        let digest = json::sha256_hex(&payload);
        let state: BrowserProtectionState =
            serde_json::from_slice(&payload).map_err(|e| Error::UnreadableState(e.to_string()))?;
        state
            .validate()
            .map_err(|e| Error::UnreadableState(e.to_string()))?;
        match anchor {
            Some(anchor) if anchor.current_digest.as_ref() == Some(&digest) => {}
            Some(anchor) if anchor.pending_digest.as_ref() == Some(&digest) => {
                self.write_anchor(&Anchor {
                    current_digest: Some(digest),
                    pending_digest: None,
                })?;
            }
            Some(_) => {
                return Err(unreadable(
                    "the browser protection state does not match its anchor",
                ))
            }
            None if state.phase != StoredPhase::Inactive => {
                return Err(unreadable("active browser protection has no anchor"))
            }
            None => {}
        }
        Ok(state)
    }

    fn save_inner(&mut self, state: &BrowserProtectionState) -> Result<(), Error> {
        state
            .validate()
            .map_err(|e| Error::StateWriteFailed(e.to_string()))?;
        let data = json::encode_sorted(state)?;
        if data.len() > MAXIMUM_STATE_BYTES {
            return Err(Error::StateWriteFailed(
                "the browser protection state is too large".to_owned(),
            ));
        }
        let digest = json::sha256_hex(&data);
        let current = self.read_anchor()?.and_then(|anchor| anchor.current_digest);
        self.write_anchor(&Anchor {
            current_digest: current,
            pending_digest: Some(digest.clone()),
        })?;
        let key = match self.key()? {
            Some(key) => key,
            None => {
                let mut key = vec![0; 32];
                getrandom::fill(&mut key).map_err(|_| {
                    Error::StateWriteFailed("the protected state key could not be created".into())
                })?;
                self.secrets.write(SecretItem::MasterKey, &key)?;
                key
            }
        };
        let mut nonce = [0; 12];
        getrandom::fill(&mut nonce)
            .map_err(|_| Error::StateWriteFailed("no random nonce is available".to_owned()))?;
        let envelope = encrypted_state::seal(&data, &key, STATE_PURPOSE, &nonce)
            .map_err(|e| Error::StateWriteFailed(e.code().to_owned()))?;
        let sealed =
            serde_json::to_vec(&envelope).map_err(|e| Error::StateWriteFailed(e.to_string()))?;
        self.file.write_atomic(&sealed)?;
        self.write_anchor(&Anchor {
            current_digest: Some(digest),
            pending_digest: None,
        })
    }
}

impl<K: BrowserProtectionSecrets, F: BrowserProtectionFile> BrowserProtectionStorage
    for SealedBrowserProtectionStore<K, F>
{
    fn load(&mut self) -> Result<BrowserProtectionState, BrowserProtectionError> {
        self.load_inner()
            .map_err(|e| BrowserProtectionError::StateUnavailable(e.to_string()))
    }

    fn save(&mut self, state: &BrowserProtectionState) -> Result<(), BrowserProtectionError> {
        self.save_inner(state)
            .map_err(|e| BrowserProtectionError::StateWriteFailed(e.to_string()))
    }
}

fn unreadable(message: &str) -> Error {
    Error::UnreadableState(message.to_owned())
}

// MARK: - Engine

/// Owns browser protection. The service holds it behind the same lock as the
/// protected engine, calls [`Self::tick`] every second with the current protected
/// snapshot, [`Self::rules_changed`] after each rule change, and
/// [`Self::policies_changed`] when a policy key changes.
pub struct BrowserProtectionEngine<S, C, R> {
    store: S,
    clock: C,
    registry: R,
    /// `Err` holds why the saved state cannot be read. Nothing is released then.
    state: Result<BrowserProtectionState, String>,
    issues: BTreeMap<&'static str, ProtectionIssue>,
    /// Browsers whose owned policies were not all in place at the last check.
    unapplied: BTreeSet<Browser>,
    policies_dirty: bool,
    last_checkpoint: Option<f64>,
}

impl<S: BrowserProtectionStorage, C: Clock, R: PolicyRegistry> BrowserProtectionEngine<S, C, R> {
    /// Loads the state and puts owned policies back. An unreadable state is kept as
    /// an issue: the policies stay as they are and nothing can be released.
    pub fn new(mut store: S, clock: C, registry: R) -> Self {
        let state = store.load().map_err(|error| error.to_string());
        let mut engine = Self {
            store,
            clock,
            registry,
            state,
            issues: BTreeMap::new(),
            unapplied: BTreeSet::new(),
            policies_dirty: true,
            last_checkpoint: None,
        };
        engine.record_state_issue();
        engine.maintain(None);
        engine
    }

    pub fn registry(&self) -> &R {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut R {
        &mut self.registry
    }

    pub fn state(&self) -> Result<&BrowserProtectionState, BrowserProtectionError> {
        self.state
            .as_ref()
            .map_err(|detail| BrowserProtectionError::StateUnavailable(detail.clone()))
    }

    pub fn handle(
        &mut self,
        request: &BrowserProtectionRequest,
        snapshot: &Snapshot,
    ) -> BrowserProtectionReply {
        let result = match request {
            BrowserProtectionRequest::Status => {
                self.reconcile(snapshot, true);
                self.snapshot()
            }
            BrowserProtectionRequest::BeginSetup(setup) => {
                return self.begin_setup(setup, snapshot)
            }
            BrowserProtectionRequest::RequestEnd => self.request_end(snapshot),
            BrowserProtectionRequest::Release => self.release(snapshot),
            BrowserProtectionRequest::Repair => self.repair(snapshot),
        };
        match result {
            Ok(snapshot) => BrowserProtectionReply::success(snapshot),
            Err(error) => BrowserProtectionReply::failure(&error),
        }
    }

    /// Runs every second: checkpoints the wait every 30 s, follows plan changes,
    /// repairs drift, retries an interrupted release, and releases zero-delay
    /// protection once its last plan has ended.
    pub fn tick(&mut self, snapshot: &Snapshot) {
        self.maintain(Some(snapshot));
    }

    /// Resynchronizes the website lists right away.
    pub fn rules_changed(&mut self, snapshot: &Snapshot) {
        self.policies_dirty = true;
        self.maintain(Some(snapshot));
    }

    /// A watched policy key changed. The next tick checks and repairs it.
    pub fn policies_changed(&mut self) {
        self.policies_dirty = true;
    }

    /// Records a problem found outside the engine, such as a failed key watch.
    pub fn record_watch_issue(&mut self, message: Option<&str>) {
        match message {
            Some(message) => self.set_issue(ISSUE_WATCH_FAILED, message.to_owned()),
            None => {
                self.issues.remove(ISSUE_WATCH_FAILED);
            }
        }
    }

    /// A Hard Pause (lockdown) plan can start only while this is true: protection is
    /// active, or waiting for a full unlock that does not end with its plans.
    pub fn is_active_for_lockdown(&self) -> bool {
        match &self.state {
            Ok(state) => {
                state.phase == StoredPhase::Active
                    || (state.phase == StoredPhase::WaitingForFullUnlock
                        && !state.ends_with_plans())
            }
            Err(_) => false,
        }
    }

    /// True while no plan may start: release is running, or zero-delay protection is
    /// ending with its plans.
    pub fn blocks_activation(&self) -> bool {
        match &self.state {
            Ok(state) => {
                state.phase == StoredPhase::ReleaseInProgress
                    || (state.phase == StoredPhase::WaitingForFullUnlock && state.ends_with_plans())
            }
            Err(_) => false,
        }
    }

    /// Service update and uninstall are refused until protection is inactive.
    pub fn require_safe_maintenance(&self) -> Result<(), Error> {
        match &self.state {
            Ok(state) if state.phase == StoredPhase::Inactive => Ok(()),
            Ok(_) => Err(Error::Invalid(
                "Browser protection is still set up. Remove it before you update or remove Hard Pause."
                    .to_owned(),
            )),
            Err(detail) => Err(Error::UnreadableState(detail.clone())),
        }
    }

    pub fn snapshot(&self) -> Result<BrowserProtectionSnapshot, BrowserProtectionError> {
        let state = self.state()?;
        let phase = state.public_phase();
        let issues = self
            .issues
            .values()
            .take(crate::model::ProtectionStatus::MAXIMUM_ISSUES)
            .cloned()
            .collect();
        let enforced: BTreeSet<Browser> =
            state.ownership.values.iter().map(|v| v.browser).collect();
        let browsers = Browser::ALL
            .iter()
            .map(|browser| BrowserStatus {
                id: *browser,
                name: browser.name().to_owned(),
                applied: state.enforces()
                    && enforced.contains(browser)
                    && !self.unapplied.contains(browser),
            })
            .collect();
        Ok(BrowserProtectionSnapshot {
            phase,
            full_unlock_delay: state.configuration.map_or(0.0, |c| c.full_unlock_delay),
            remaining_delay: state.remaining_delay(),
            enforces_safe_search: state.configuration.is_some_and(|c| c.enables_adult_filter),
            browsers,
            issues,
            owned_policies: state
                .ownership
                .values
                .iter()
                .map(|owned| OwnedPolicySummary {
                    id: owned.id.clone(),
                    browser: owned.browser,
                    key: owned.key.clone(),
                    name: owned.name.clone(),
                    value: owned.value.clone(),
                    replaced_value: owned.prior.clone().filter(|prior| *prior != owned.value),
                })
                .collect(),
            mirrored_domains: state.website_targets.restricted.clone(),
            mirrored_allowed_domains: state.website_targets.allowed.clone(),
        })
    }

    fn begin_setup(
        &mut self,
        request: &SetupRequest,
        snapshot: &Snapshot,
    ) -> BrowserProtectionReply {
        let result = (|| {
            let configuration = Configuration {
                full_unlock_delay: request.full_unlock_delay,
                enables_adult_filter: request.safe_search,
            };
            configuration.validate()?;
            let state = self.state()?;
            let targets = WebsiteTargets::from_snapshot(snapshot);
            let plan = policy_plan(configuration.enables_adult_filter, &targets);
            let observed = Observed::read(&self.registry)
                .map_err(|e| BrowserProtectionError::Registry(e.to_string()))?;
            let approved: Vec<String> = if request.replace_foreign {
                plan.values.iter().map(|value| value.id.clone()).collect()
            } else {
                Vec::new()
            };
            let outcome = plan_sync(&plan, &Ownership::default(), &observed, &approved);
            let mut candidate = state.clone();
            candidate.begin_setup(configuration, outcome.ownership.clone(), targets)?;
            if !outcome.conflicts.is_empty() {
                return Ok(Err(outcome.conflicts));
            }
            self.store.save(&candidate)?;
            self.state = Ok(candidate);
            self.apply(&outcome.actions);
            self.verify(&plan);
            self.record_limits(&outcome.limited_lists);
            self.reconcile(snapshot, false);
            Ok(Ok(()))
        })();
        match result {
            Ok(Ok(())) => match self.snapshot() {
                Ok(snapshot) => BrowserProtectionReply::success(snapshot),
                Err(error) => BrowserProtectionReply::failure(&error),
            },
            Ok(Err(conflicts)) => BrowserProtectionReply::foreign_policies(&conflicts),
            Err(error) => BrowserProtectionReply::failure(&error),
        }
    }

    fn request_end(
        &mut self,
        snapshot: &Snapshot,
    ) -> Result<BrowserProtectionSnapshot, BrowserProtectionError> {
        self.reconcile(snapshot, false);
        let state = self.state()?;
        if state.ends_with_plans()
            && state.phase == StoredPhase::Active
            && !is_safe_for_release(snapshot, state)
        {
            return Err(BrowserProtectionError::InvalidRequest(
                "Browser protection ends with its plans.".to_owned(),
            ));
        }
        let mut candidate = state.clone();
        candidate.request_end(&self.clock.read())?;
        self.store.save(&candidate)?;
        self.state = Ok(candidate);
        self.snapshot()
    }

    fn release(
        &mut self,
        snapshot: &Snapshot,
    ) -> Result<BrowserProtectionSnapshot, BrowserProtectionError> {
        self.reconcile(snapshot, false);
        let state = self.state()?;
        match state.phase {
            StoredPhase::ReleaseInProgress => {}
            StoredPhase::WaitingForFullUnlock if state.remaining_delay() == Some(0.0) => {
                if !is_safe_for_release(snapshot, state) {
                    return Err(BrowserProtectionError::PlansStillDepend);
                }
                let mut candidate = state.clone();
                candidate.phase = StoredPhase::ReleaseInProgress;
                self.store.save(&candidate)?;
                self.state = Ok(candidate);
            }
            StoredPhase::Inactive => return Err(BrowserProtectionError::NotActive),
            _ => return Err(BrowserProtectionError::ReleaseNotReady),
        }
        self.finish_release()?;
        self.snapshot()
    }

    fn repair(
        &mut self,
        snapshot: &Snapshot,
    ) -> Result<BrowserProtectionSnapshot, BrowserProtectionError> {
        let state = self.state()?;
        match state.phase {
            StoredPhase::Inactive => Err(BrowserProtectionError::NotActive),
            StoredPhase::ReleaseInProgress => {
                self.finish_release()?;
                self.snapshot()
            }
            _ => {
                self.reconcile(snapshot, false);
                self.sync_policies(Some(snapshot));
                self.snapshot()
            }
        }
    }

    /// Removes owned policies and restores replaced ones. Protection becomes inactive
    /// only after a fresh read confirms it; otherwise it stays in release.
    fn finish_release(&mut self) -> Result<(), BrowserProtectionError> {
        let owned = self.state()?.ownership.clone();
        let result = (|| {
            let observed = Observed::read(&self.registry)?;
            let failures = self.apply_actions(&plan_release(&owned, &observed));
            let observed = Observed::read(&self.registry)?;
            if is_released(&owned, &observed) {
                Ok(())
            } else {
                Err(Error::EnforcementFailed(
                    failures
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "a browser policy is still in place".to_owned()),
                ))
            }
        })();
        if let Err(error) = result {
            self.set_issue(ISSUE_RELEASE_FAILED, error.to_string());
            return Err(BrowserProtectionError::Registry(error.to_string()));
        }
        let inactive = BrowserProtectionState::default();
        self.store.save(&inactive)?;
        self.state = Ok(inactive);
        self.issues.clear();
        self.unapplied.clear();
        Ok(())
    }

    fn maintain(&mut self, snapshot: Option<&Snapshot>) {
        let reading = self.clock.read();
        let due = self.last_checkpoint.is_none_or(|last| {
            reading.continuous_time < last || reading.continuous_time - last >= CHECKPOINT_INTERVAL
        });
        if self.state.is_err() {
            if due {
                self.last_checkpoint = Some(reading.continuous_time);
                self.state = self.store.load().map_err(|error| error.to_string());
                self.record_state_issue();
                self.policies_dirty = true;
            }
            if self.state.is_err() {
                return;
            }
        }
        if due {
            self.last_checkpoint = Some(reading.continuous_time);
            self.policies_dirty = true;
        }
        if let Some(snapshot) = snapshot {
            self.reconcile(snapshot, due);
        } else if due {
            self.checkpoint(&reading);
        }
        let Ok(state) = &self.state else { return };
        match state.phase {
            StoredPhase::Inactive => {}
            StoredPhase::ReleaseInProgress => {
                if due {
                    let _ = self.finish_release();
                }
            }
            StoredPhase::Active | StoredPhase::WaitingForFullUnlock => {
                let auto_release = state.ends_with_plans()
                    && state.public_phase() == PublicPhase::ReadyForRelease
                    && snapshot.is_some_and(|snapshot| is_safe_for_release(snapshot, state));
                if auto_release {
                    if let Some(snapshot) = snapshot {
                        let _ = self.release(snapshot);
                    }
                } else if self.policies_dirty {
                    self.sync_policies(snapshot);
                }
            }
        }
    }

    /// Advances the wait (saved when `checkpoint` is set) and applies plan use.
    fn reconcile(&mut self, snapshot: &Snapshot, checkpoint: bool) {
        let Ok(state) = &self.state else { return };
        let reading = self.clock.read();
        let mut candidate = state.clone();
        let advanced_before = candidate.accumulated_elapsed;
        candidate.advance(&reading);
        let has_dependent = snapshot.blocks.iter().any(depends_on_protection);
        candidate.reconcile_plan_use(has_dependent, &reading);
        let changed_phase =
            candidate.phase != state.phase || candidate.has_used_plan != state.has_used_plan;
        if changed_phase || (checkpoint && candidate != *state) {
            if let Err(error) = self.store.save(&candidate) {
                self.set_issue(ISSUE_STATE_WRITE_FAILED, error.to_string());
                if changed_phase {
                    return;
                }
            } else {
                self.issues.remove(ISSUE_STATE_WRITE_FAILED);
            }
        } else if candidate.accumulated_elapsed == advanced_before {
            return;
        }
        // An unsaved advance is still kept in memory; it never shortens the wait.
        self.state = Ok(candidate);
    }

    /// True while a wait runs that signed time can move.
    pub fn is_waiting(&self) -> bool {
        self.state
            .as_ref()
            .is_ok_and(|state| state.phase == StoredPhase::WaitingForFullUnlock)
    }

    /// Adds the time that a signed sample proves to the running wait.
    pub fn credit(&mut self, sample: &SignedSample) {
        let reading = self.clock.read();
        self.checkpoint_with(&reading, |state| {
            credit(
                &mut state.signed_anchor,
                &mut state.accumulated_elapsed,
                &reading,
                sample,
            );
        });
    }

    fn checkpoint(&mut self, reading: &ClockReading) {
        self.checkpoint_with(reading, |_| {});
    }

    fn checkpoint_with(
        &mut self,
        reading: &ClockReading,
        change: impl FnOnce(&mut BrowserProtectionState),
    ) {
        let Ok(state) = &self.state else { return };
        if state.phase != StoredPhase::WaitingForFullUnlock {
            return;
        }
        let mut candidate = state.clone();
        candidate.advance(reading);
        change(&mut candidate);
        match self.store.save(&candidate) {
            Ok(()) => {
                self.issues.remove(ISSUE_STATE_WRITE_FAILED);
            }
            Err(error) => self.set_issue(ISSUE_STATE_WRITE_FAILED, error.to_string()),
        }
        self.state = Ok(candidate);
    }

    /// Brings owned policies and lists back to the plan. Needs no user consent.
    fn sync_policies(&mut self, snapshot: Option<&Snapshot>) {
        let Ok(state) = self.state.clone() else {
            return;
        };
        if !state.enforces() {
            return;
        }
        let Some(configuration) = state.configuration else {
            return;
        };
        self.policies_dirty = false;
        let targets = snapshot
            .map(WebsiteTargets::from_snapshot)
            .unwrap_or_else(|| state.website_targets.clone());
        let plan = policy_plan(configuration.enables_adult_filter, &targets);
        let observed = match Observed::read(&self.registry) {
            Ok(observed) => observed,
            Err(error) => {
                self.set_issue(ISSUE_APPLY_FAILED, error.to_string());
                self.policies_dirty = true;
                return;
            }
        };
        let outcome = plan_sync(&plan, &state.ownership, &observed, &[]);
        if outcome.conflicts.is_empty() {
            self.issues.remove(ISSUE_CONFLICT);
        } else {
            let names: Vec<&str> = outcome.conflicts.iter().map(|c| c.id.as_str()).collect();
            self.set_issue(
                ISSUE_CONFLICT,
                format!(
                    "Other software changed browser policies: {}.",
                    names.join(", ")
                ),
            );
        }
        if outcome.actions.is_empty() && targets == state.website_targets {
            self.issues.remove(ISSUE_APPLY_FAILED);
            self.record_limits(&outcome.limited_lists);
            return;
        }
        // Record new ownership before writing, and drop old ownership only afterwards.
        let mut candidate = state.clone();
        candidate.ownership = state.ownership.union(&outcome.ownership);
        candidate.website_targets = targets;
        if candidate != state {
            if let Err(error) = self.store.save(&candidate) {
                self.set_issue(ISSUE_STATE_WRITE_FAILED, error.to_string());
                self.policies_dirty = true;
                return;
            }
            self.state = Ok(candidate.clone());
        }
        self.apply(&outcome.actions);
        if self.verify(&plan) {
            candidate.ownership = outcome.ownership;
            if self.state.as_ref().ok() != Some(&candidate) {
                match self.store.save(&candidate) {
                    Ok(()) => self.state = Ok(candidate),
                    Err(error) => self.set_issue(ISSUE_STATE_WRITE_FAILED, error.to_string()),
                }
            }
        }
        self.record_limits(&outcome.limited_lists);
    }

    fn apply(&mut self, actions: &[PolicyAction]) {
        let failures = self.apply_actions(actions);
        if let Some(first) = failures.first() {
            self.set_issue(ISSUE_APPLY_FAILED, first.clone());
            self.policies_dirty = true;
        }
    }

    fn apply_actions(&mut self, actions: &[PolicyAction]) -> Vec<String> {
        actions
            .iter()
            .filter_map(|action| self.registry.apply(action).err().map(|e| e.to_string()))
            .collect()
    }

    /// Reads the policies again. True when they match the plan.
    fn verify(&mut self, plan: &PolicyPlan) -> bool {
        let Ok(state) = &self.state else { return false };
        let ownership = state.ownership.clone();
        let result = Observed::read(&self.registry).map(|observed| {
            let outcome = plan_sync(plan, &ownership, &observed, &[]);
            let mut unapplied: BTreeSet<Browser> =
                outcome.conflicts.iter().map(|c| c.browser).collect();
            for action in outcome.actions.iter().filter(|a| a.changes_value()) {
                let (PolicyAction::SetValue { key, .. } | PolicyAction::DeleteValue { key, .. }) =
                    action
                else {
                    continue;
                };
                unapplied.extend(
                    Browser::ALL
                        .iter()
                        .filter(|b| key.starts_with(b.policy_key())),
                );
            }
            unapplied
        });
        let result = result.map(|unapplied| {
            let healthy = unapplied.is_empty();
            self.unapplied = unapplied;
            healthy
        });
        match result {
            Ok(true) => {
                self.issues.remove(ISSUE_APPLY_FAILED);
                true
            }
            Ok(false) => {
                self.issues.entry(ISSUE_APPLY_FAILED).or_insert_with(|| {
                    ProtectionIssue::new(
                        ISSUE_APPLY_FAILED,
                        "Some browser policies could not be applied. Hard Pause keeps retrying.",
                        Vec::new(),
                    )
                });
                self.policies_dirty = true;
                false
            }
            Err(error) => {
                self.unapplied = Browser::ALL.into_iter().collect();
                self.set_issue(ISSUE_APPLY_FAILED, error.to_string());
                self.policies_dirty = true;
                false
            }
        }
    }

    fn record_limits(&mut self, limited: &[String]) {
        if limited.is_empty() {
            self.issues.remove(ISSUE_LIST_LIMIT);
        } else {
            self.set_issue(
                ISSUE_LIST_LIMIT,
                format!(
                    "Browser website lists hold at most {LIST_LIMIT} entries. The other websites stay blocked by the hosts file and browser checks."
                ),
            );
        }
    }

    fn record_state_issue(&mut self) {
        match &self.state {
            Ok(_) => {
                self.issues.remove(ISSUE_STATE_UNAVAILABLE);
            }
            Err(detail) => {
                let message = format!("The browser protection state is unavailable: {detail}");
                self.set_issue(ISSUE_STATE_UNAVAILABLE, message);
            }
        }
    }

    fn set_issue(&mut self, code: &'static str, message: String) {
        self.issues
            .insert(code, ProtectionIssue::new(code, message, Vec::new()));
    }
}

/// Mirrors the Mac `isSafeForAppleRelease`: no plan depends on protection (zero
/// delay), or no plan is active at all (other delays), and normal protection is
/// enforcing and healthy.
pub fn is_safe_for_release(snapshot: &Snapshot, state: &BrowserProtectionState) -> bool {
    let no_dependent_plans = if state.ends_with_plans() {
        !snapshot.blocks.iter().any(depends_on_protection)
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
    no_dependent_plans
        && snapshot.protection.is_enforcing
        && snapshot.protection.last_applied_at.is_some()
        && snapshot.protection.issues.is_empty()
}

impl From<Error> for BrowserProtectionError {
    fn from(error: Error) -> Self {
        Self::Registry(error.to_string())
    }
}

// MARK: - In-memory registry

/// A case-insensitive in-memory registry for tests and non-Windows builds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryRegistry {
    keys: BTreeMap<String, BTreeMap<String, PolicyValue>>,
    /// While set, every write fails.
    pub fail_writes: bool,
}

impl MemoryRegistry {
    pub fn set(&mut self, key: &str, name: &str, value: PolicyValue) {
        self.create_key(key);
        self.keys
            .get_mut(&key.to_ascii_lowercase())
            .expect("the key was created")
            .insert(name.to_ascii_lowercase(), value);
    }

    pub fn get(&self, key: &str, name: &str) -> Option<&PolicyValue> {
        self.keys
            .get(&key.to_ascii_lowercase())?
            .get(&name.to_ascii_lowercase())
    }

    pub fn remove(&mut self, key: &str, name: &str) {
        if let Some(values) = self.keys.get_mut(&key.to_ascii_lowercase()) {
            values.remove(&name.to_ascii_lowercase());
        }
    }

    pub fn has_key(&self, key: &str) -> bool {
        self.keys.contains_key(&key.to_ascii_lowercase())
    }

    /// Creates the key and its parents.
    pub fn create_key(&mut self, key: &str) {
        let lower = key.to_ascii_lowercase();
        for (index, _) in lower.match_indices('\\') {
            self.keys.entry(lower[..index].to_owned()).or_default();
        }
        self.keys.entry(lower).or_default();
    }
}

impl PolicyRegistry for MemoryRegistry {
    fn read_key(&self, path: &str) -> Result<Option<BTreeMap<String, PolicyValue>>, Error> {
        Ok(self.keys.get(&path.to_ascii_lowercase()).cloned())
    }

    fn apply(&mut self, action: &PolicyAction) -> Result<(), Error> {
        if self.fail_writes {
            return Err(Error::EnforcementFailed(
                "the registry is not writable".to_owned(),
            ));
        }
        match action {
            PolicyAction::SetValue { key, name, value } => self.set(key, name, value.clone()),
            PolicyAction::DeleteValue { key, name } => self.remove(key, name),
            PolicyAction::DeleteKeyIfEmpty { key } => {
                let lower = key.to_ascii_lowercase();
                let prefix = format!("{lower}\\");
                let empty = self.keys.get(&lower).is_some_and(BTreeMap::is_empty)
                    && !self.keys.keys().any(|other| other.starts_with(&prefix));
                if empty {
                    self.keys.remove(&lower);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use super::*;
    use crate::ipc::Request;
    use crate::model::{Draft, EffectiveRestrictions, Id, ProtectionStatus};

    const CHROME: &str = r"SOFTWARE\Policies\Google\Chrome";
    const EDGE: &str = r"SOFTWARE\Policies\Microsoft\Edge";
    const FIREFOX: &str = r"SOFTWARE\Policies\Mozilla\Firefox";

    #[derive(Clone)]
    struct TestClock(Rc<RefCell<ClockReading>>);

    impl TestClock {
        fn new() -> Self {
            Self(Rc::new(RefCell::new(reading(0.0, "boot-a"))))
        }

        fn set(&self, continuous: f64, boot: &str) {
            *self.0.borrow_mut() = reading(continuous, boot);
        }
    }

    impl Clock for TestClock {
        fn read(&self) -> ClockReading {
            self.0.borrow().clone()
        }
    }

    fn reading(continuous: f64, boot: &str) -> ClockReading {
        ClockReading {
            wall_time: AppleDate(1_000.0 + continuous),
            continuous_time: continuous,
            boot_identifier: Some(boot.to_owned()),
        }
    }

    #[derive(Clone, Default)]
    struct MemoryStore(Rc<RefCell<(BrowserProtectionState, usize)>>);

    impl BrowserProtectionStorage for MemoryStore {
        fn load(&mut self) -> Result<BrowserProtectionState, BrowserProtectionError> {
            Ok(self.0.borrow().0.clone())
        }

        fn save(&mut self, state: &BrowserProtectionState) -> Result<(), BrowserProtectionError> {
            state.validate()?;
            let mut inner = self.0.borrow_mut();
            inner.0 = state.clone();
            inner.1 += 1;
            Ok(())
        }
    }

    fn block(
        domains: &[&str],
        allowed: &[&str],
        phase: Phase,
        mode: ProtectionMode,
    ) -> BlockSnapshot {
        let rules = Rules::normalized(
            domains.iter().map(|d| d.to_string()).collect(),
            allowed.iter().map(|d| d.to_string()).collect(),
            false,
            Vec::new(),
            false,
        );
        BlockSnapshot {
            id: Id::new_random(),
            revision: 1,
            draft: Draft {
                name: "Focus".to_owned(),
                rules,
                protection_mode: mode,
                break_delay: 60.0,
                full_unlock_delay: 180.0,
                break_duration: 60.0,
                elapsed_duration: None,
            },
            phase,
        }
    }

    fn active() -> Phase {
        Phase::Active {
            natural_end_remaining: None,
        }
    }

    fn snapshot(blocks: Vec<BlockSnapshot>) -> Snapshot {
        let contributing = blocks
            .iter()
            .filter(|b| b.phase.enforces_rules())
            .map(|b| b.id)
            .collect();
        Snapshot {
            generated_at: None,
            blocks,
            effective_restrictions: EffectiveRestrictions {
                contributing_block_ids: contributing,
                ..EffectiveRestrictions::default()
            },
            protection: ProtectionStatus::new("18", true, Some(AppleDate(1.0)), &[], None, None),
        }
    }

    /// `SOFTWARE\Policies` always exists on Windows.
    fn base() -> MemoryRegistry {
        let mut registry = MemoryRegistry::default();
        registry.create_key(r"SOFTWARE\Policies");
        registry
    }

    type TestEngine = BrowserProtectionEngine<MemoryStore, TestClock, MemoryRegistry>;

    fn new_engine(registry: MemoryRegistry) -> (TestEngine, MemoryStore, TestClock) {
        let store = MemoryStore::default();
        let clock = TestClock::new();
        let engine = BrowserProtectionEngine::new(store.clone(), clock.clone(), registry);
        (engine, store, clock)
    }

    fn setup(delay: f64, safe_search: bool, replace_foreign: bool) -> BrowserProtectionRequest {
        BrowserProtectionRequest::BeginSetup(SetupRequest {
            replace_foreign,
            safe_search,
            full_unlock_delay: delay,
        })
    }

    fn phase_of(reply: &BrowserProtectionReply) -> PublicPhase {
        reply.browser_protection.as_ref().expect("a snapshot").phase
    }

    fn dword(value: u32) -> PolicyValue {
        PolicyValue::Dword(value)
    }

    fn text(value: &str) -> PolicyValue {
        PolicyValue::String(value.to_owned())
    }

    #[test]
    fn targets_drop_covered_subdomains_and_keep_only_needed_exceptions() {
        let snap = snapshot(vec![
            block(
                &["example.com", "www.example.com", "news.org"],
                &[],
                active(),
                ProtectionMode::SoftLock,
            ),
            block(
                &["video.net", "a.video.net"],
                &["a.video.net"],
                Phase::BreakActive {
                    remaining: 5.0,
                    full_unlock_remaining: None,
                    natural_end_remaining: None,
                },
                ProtectionMode::SoftLock,
            ),
            block(
                &["ignored.com"],
                &[],
                Phase::Inactive {},
                ProtectionMode::SoftLock,
            ),
        ]);
        let targets = WebsiteTargets::from_snapshot(&snap);
        assert_eq!(targets.restricted, ["example.com", "news.org", "video.net"]);
        // a.video.net overlaps the restricted parent, so Apple's rule drops it.
        assert!(targets.allowed.is_empty());

        let snap = snapshot(vec![block(
            &["x.com", "a.y.com"],
            &["b.y.com"],
            active(),
            ProtectionMode::SoftLock,
        )]);
        // b.y.com is allowed but blocked by nothing, so it is not an exception.
        assert!(WebsiteTargets::from_snapshot(&snap).allowed.is_empty());
    }

    #[test]
    fn plan_lists_exact_policies_and_adult_filter_options() {
        let targets = WebsiteTargets {
            restricted: vec!["example.com".into(), "10.0.0.1".into()],
            allowed: vec!["ok.example.org".into()],
        };
        let plan = policy_plan(false, &targets);
        let ids: Vec<&str> = plan.values.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "chrome.IncognitoModeAvailability",
                "chrome.BrowserGuestModeEnabled",
                "chrome.DnsOverHttpsMode",
                "edge.InPrivateModeAvailability",
                "edge.BrowserGuestModeEnabled",
                "edge.DnsOverHttpsMode",
                "brave.IncognitoModeAvailability",
                "brave.BrowserGuestModeEnabled",
                "brave.DnsOverHttpsMode",
                "brave.TorDisabled",
                "firefox.DisablePrivateBrowsing",
                "firefox.DNSOverHTTPS.Enabled",
                "firefox.DNSOverHTTPS.Locked",
            ]
        );
        let adult = policy_plan(true, &targets);
        assert!(adult
            .values
            .iter()
            .any(|v| v.id == "edge.ForceBingSafeSearch" && v.value == dword(2)));
        assert!(adult
            .values
            .iter()
            .any(|v| v.id == "chrome.ForceGoogleSafeSearch"));
        assert!(adult
            .values
            .iter()
            .any(|v| v.id == "brave.ForceYouTubeRestrict" && v.at_least));

        let list = |key: String| {
            plan.lists
                .iter()
                .find(|l| l.key == key)
                .unwrap()
                .entries
                .clone()
        };
        assert_eq!(list(Browser::Chrome.block_list_key()), ["example.com"]);
        assert_eq!(list(Browser::Chrome.allow_list_key()), [".ok.example.org"]);
        assert_eq!(
            list(Browser::Firefox.block_list_key()),
            ["*://*.example.com/*"]
        );
        assert_eq!(
            list(Browser::Firefox.allow_list_key()),
            ["*://ok.example.org/*"]
        );
    }

    #[test]
    fn sync_adopts_satisfying_values_and_reports_conflicts() {
        let mut registry = MemoryRegistry::default();
        registry.set(CHROME, "incognitomodeavailability", dword(1));
        registry.set(EDGE, "InPrivateModeAvailability", dword(0));
        registry.set(CHROME, "ForceYouTubeRestrict", dword(2));
        let observed = Observed::read(&registry).unwrap();
        let plan = policy_plan(true, &WebsiteTargets::default());
        let outcome = plan_sync(&plan, &Ownership::default(), &observed, &[]);
        assert_eq!(outcome.conflicts.len(), 1);
        assert_eq!(outcome.conflicts[0].id, "edge.InPrivateModeAvailability");
        assert_eq!(outcome.conflicts[0].current, dword(0));
        let incognito = outcome
            .ownership
            .owned_value(CHROME, "IncognitoModeAvailability")
            .unwrap();
        assert_eq!(incognito.prior, Some(dword(1)));
        let youtube = outcome
            .ownership
            .owned_value(CHROME, "ForceYouTubeRestrict")
            .unwrap();
        assert_eq!(youtube.value, dword(2), "a stricter foreign value is kept");
        assert!(!outcome.actions.iter().any(|a| matches!(a,
            PolicyAction::SetValue { key, name, .. } if key == CHROME && name == "IncognitoModeAvailability")));

        let approved = vec!["edge.InPrivateModeAvailability".to_owned()];
        let outcome = plan_sync(&plan, &Ownership::default(), &observed, &approved);
        assert!(outcome.conflicts.is_empty());
        let edge = outcome
            .ownership
            .owned_value(EDGE, "InPrivateModeAvailability")
            .unwrap();
        assert_eq!(
            (edge.value.clone(), edge.prior.clone()),
            (dword(1), Some(dword(0)))
        );
    }

    #[test]
    fn lists_keep_foreign_entries_and_respect_the_limit() {
        let key = Browser::Chrome.block_list_key();
        let mut registry = MemoryRegistry::default();
        registry.set(&key, "1", text("foreign.com"));
        registry.set(&key, "2", text("shared.com"));
        let targets = WebsiteTargets {
            restricted: vec!["mine.com".into(), "shared.com".into()],
            allowed: Vec::new(),
        };
        let plan = policy_plan(false, &targets);
        let observed = Observed::read(&registry).unwrap();
        let outcome = plan_sync(&plan, &Ownership::default(), &observed, &[]);
        for action in &outcome.actions {
            registry.apply(action).unwrap();
        }
        assert_eq!(registry.get(&key, "3"), Some(&text("mine.com")));
        let owned: Vec<&str> = outcome
            .ownership
            .list_entries
            .iter()
            .filter(|e| e.key == key)
            .map(|e| e.entry.as_str())
            .collect();
        assert_eq!(owned, ["mine.com"], "a domain already listed stays foreign");

        // Someone appends after Hard Pause; release compacts and keeps their entry.
        registry.set(&key, "4", text("later.com"));
        let observed = Observed::read(&registry).unwrap();
        for action in plan_release(&outcome.ownership, &observed) {
            registry.apply(&action).unwrap();
        }
        assert_eq!(registry.get(&key, "1"), Some(&text("foreign.com")));
        assert_eq!(registry.get(&key, "2"), Some(&text("shared.com")));
        assert_eq!(registry.get(&key, "3"), Some(&text("later.com")));
        assert_eq!(registry.get(&key, "4"), None);

        let many = WebsiteTargets {
            restricted: (0..1200).map(|i| format!("site{i:04}.com")).collect(),
            allowed: Vec::new(),
        };
        let outcome = plan_sync(
            &policy_plan(false, &many),
            &Ownership::default(),
            &Observed::read(&registry).unwrap(),
            &[],
        );
        assert!(outcome.limited_lists.contains(&key));
        let owned = outcome
            .ownership
            .list_entries
            .iter()
            .filter(|e| e.key == key)
            .count();
        assert_eq!(owned, LIST_LIMIT - 3);
    }

    #[test]
    fn setup_drift_and_release_restore_the_original_registry() {
        let mut registry = MemoryRegistry::default();
        registry.set(r"SOFTWARE\Policies\Microsoft", "Other", dword(7));
        registry.set(EDGE, "InPrivateModeAvailability", dword(0));
        registry.set(CHROME, "HomepageLocation", text("https://example.org"));
        let original = registry.clone();
        let (mut engine, store, clock) = new_engine(registry);
        let plans = snapshot(vec![block(
            &["example.com"],
            &[],
            active(),
            ProtectionMode::SoftLock,
        )]);

        let reply = engine.handle(&setup(120.0, true, false), &plans);
        let error = reply.error.as_ref().unwrap();
        assert_eq!(error.code, "foreign_policies");
        assert_eq!(
            error.foreign_policies.as_deref().unwrap(),
            [ForeignPolicy {
                browser: "Microsoft Edge".to_owned(),
                policy: "InPrivateModeAvailability".to_owned(),
                value: "0".to_owned(),
            }]
        );
        assert_eq!(
            engine.registry(),
            &original,
            "nothing is written before approval"
        );

        let reply = engine.handle(&setup(120.0, true, true), &plans);
        assert_eq!(phase_of(&reply), PublicPhase::Active, "{reply:?}");
        let snap = reply.browser_protection.unwrap();
        assert!(
            snap.browsers.iter().all(|b| b.applied),
            "{:?}",
            snap.browsers
        );
        assert!(snap.issues.is_empty(), "{:?}", snap.issues);
        assert_eq!(snap.mirrored_domains, ["example.com"]);
        let edge = snap
            .owned_policies
            .iter()
            .find(|p| p.id == "edge.InPrivateModeAvailability")
            .unwrap();
        assert_eq!(edge.replaced_value, Some(dword(0)));
        assert_eq!(
            engine.registry().get(EDGE, "InPrivateModeAvailability"),
            Some(&dword(1))
        );
        assert_eq!(
            engine.registry().get(FIREFOX, "DisablePrivateBrowsing"),
            Some(&dword(1))
        );
        assert_eq!(
            engine.registry().get(&Browser::Brave.block_list_key(), "1"),
            Some(&text("example.com"))
        );
        assert!(engine.is_active_for_lockdown());
        assert!(engine.require_safe_maintenance().is_err());

        // Drift is repaired on the next tick.
        engine
            .registry_mut()
            .remove(CHROME, "IncognitoModeAvailability");
        engine
            .registry_mut()
            .set(EDGE, "InPrivateModeAvailability", dword(0));
        engine.policies_changed();
        engine.tick(&plans);
        assert!(engine
            .snapshot()
            .unwrap()
            .browsers
            .iter()
            .all(|b| b.applied));
        assert_eq!(
            engine.registry().get(CHROME, "IncognitoModeAvailability"),
            Some(&dword(1))
        );
        assert_eq!(
            engine.registry().get(EDGE, "InPrivateModeAvailability"),
            Some(&dword(1))
        );

        // A new plan domain reaches the lists.
        let more = snapshot(vec![block(
            &["example.com", "news.org"],
            &[],
            active(),
            ProtectionMode::SoftLock,
        )]);
        engine.rules_changed(&more);
        assert_eq!(
            engine
                .registry()
                .get(&Browser::Chrome.block_list_key(), "2"),
            Some(&text("news.org"))
        );

        // Ending waits for the delay; a reboot does not shorten it.
        let reply = engine.handle(&BrowserProtectionRequest::Release, &more);
        assert_eq!(reply.error.unwrap().code, "release_not_ready");
        let reply = engine.handle(&BrowserProtectionRequest::RequestEnd, &more);
        assert_eq!(phase_of(&reply), PublicPhase::WaitingForFullUnlock);
        clock.set(100.0, "boot-a");
        engine.tick(&more);
        clock.set(5.0, "boot-b");
        let reply = engine.handle(&BrowserProtectionRequest::Status, &more);
        assert_eq!(
            reply.browser_protection.unwrap().remaining_delay,
            Some(20.0)
        );
        assert!(
            engine.is_active_for_lockdown(),
            "a timed wait still allows Hard Pause plans"
        );
        clock.set(30.0, "boot-b");
        let reply = engine.handle(&BrowserProtectionRequest::Status, &more);
        assert_eq!(phase_of(&reply), PublicPhase::ReadyForRelease);

        let reply = engine.handle(&BrowserProtectionRequest::Release, &more);
        assert_eq!(reply.error.unwrap().code, "normal_protection_active");
        let done = snapshot(vec![block(
            &["example.com"],
            &[],
            Phase::Inactive {},
            ProtectionMode::SoftLock,
        )]);
        let reply = engine.handle(&BrowserProtectionRequest::Release, &done);
        assert_eq!(phase_of(&reply), PublicPhase::Inactive, "{reply:?}");
        assert_eq!(engine.registry(), &original);
        assert_eq!(store.0.borrow().0, BrowserProtectionState::default());
        assert!(engine.require_safe_maintenance().is_ok());
    }

    #[test]
    fn zero_delay_ends_with_its_plans() {
        let (mut engine, _, _) = new_engine(base());
        let plans = snapshot(vec![block(
            &["example.com"],
            &[],
            active(),
            ProtectionMode::Lockdown,
        )]);
        engine.handle(&setup(0.0, false, false), &plans);
        assert!(engine.is_active_for_lockdown());
        let reply = engine.handle(&BrowserProtectionRequest::RequestEnd, &plans);
        assert_eq!(reply.error.unwrap().code, "invalid_request");

        let ended = snapshot(vec![block(
            &["example.com"],
            &[],
            Phase::Inactive {},
            ProtectionMode::Lockdown,
        )]);
        engine.tick(&ended);
        assert_eq!(engine.state().unwrap().phase, StoredPhase::Inactive);
        assert_eq!(engine.registry(), &base());
        assert!(!engine.blocks_activation());
    }

    #[test]
    fn zero_delay_without_plans_can_end_by_request() {
        let (mut engine, _, _) = new_engine(MemoryRegistry::default());
        let none = snapshot(Vec::new());
        engine.handle(&setup(0.0, false, false), &none);
        let reply = engine.handle(&BrowserProtectionRequest::RequestEnd, &none);
        assert_eq!(phase_of(&reply), PublicPhase::ReadyForRelease);
        assert!(!engine.is_active_for_lockdown());
        assert!(engine.blocks_activation());
        let reply = engine.handle(&BrowserProtectionRequest::Release, &none);
        assert_eq!(phase_of(&reply), PublicPhase::Inactive);
    }

    #[test]
    fn failed_writes_stay_active_and_release_waits_for_verification() {
        let (mut engine, _, clock) = new_engine(base());
        let none = snapshot(Vec::new());
        engine.registry_mut().fail_writes = true;
        let reply = engine.handle(&setup(60.0, false, false), &none);
        let snap = reply.browser_protection.unwrap();
        assert_eq!(snap.phase, PublicPhase::Active);
        assert!(snap.issues.iter().any(|i| i.code == ISSUE_APPLY_FAILED));
        assert!(snap.browsers.iter().all(|b| !b.applied));

        engine.registry_mut().fail_writes = false;
        engine.tick(&none);
        let snap = engine.snapshot().unwrap();
        assert!(snap.issues.is_empty(), "{:?}", snap.issues);

        engine.handle(&BrowserProtectionRequest::RequestEnd, &none);
        clock.set(60.0, "boot-a");
        engine.registry_mut().fail_writes = true;
        let reply = engine.handle(&BrowserProtectionRequest::Release, &none);
        assert_eq!(reply.error.unwrap().code, "service_error");
        assert_eq!(
            engine.state().unwrap().phase,
            StoredPhase::ReleaseInProgress
        );
        assert!(!engine.is_active_for_lockdown());
        assert!(engine.blocks_activation());

        engine.registry_mut().fail_writes = false;
        clock.set(120.0, "boot-a");
        engine.tick(&none);
        assert_eq!(engine.state().unwrap().phase, StoredPhase::Inactive);
        assert_eq!(engine.registry(), &base());
    }

    #[test]
    fn invalid_delays_are_rejected() {
        let (mut engine, _, _) = new_engine(MemoryRegistry::default());
        for delay in [30.0, f64::NAN, MAXIMUM_DELAY + 1.0] {
            let reply = engine.handle(&setup(delay, false, false), &snapshot(Vec::new()));
            assert_eq!(reply.error.unwrap().code, "invalid_request");
        }
    }

    // MARK: Sealed store

    #[derive(Clone, Default)]
    struct Secrets(Rc<RefCell<HashMap<String, Vec<u8>>>>);

    impl SecretStore for Secrets {
        fn read(&self, item: SecretItem) -> Result<Option<Vec<u8>>, Error> {
            Ok(self.0.borrow().get(item.name()).cloned())
        }

        fn write(&mut self, item: SecretItem, value: &[u8]) -> Result<(), Error> {
            self.0
                .borrow_mut()
                .insert(item.name().to_owned(), value.to_vec());
            Ok(())
        }
    }

    impl BrowserProtectionSecrets for Secrets {
        fn read_anchor(&self) -> Result<Option<Vec<u8>>, Error> {
            Ok(self.0.borrow().get(ANCHOR_SECRET_NAME).cloned())
        }

        fn write_anchor(&mut self, value: &[u8]) -> Result<(), Error> {
            self.0
                .borrow_mut()
                .insert(ANCHOR_SECRET_NAME.to_owned(), value.to_vec());
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct File(Rc<RefCell<Option<Vec<u8>>>>);

    impl BrowserProtectionFile for File {
        fn read(&self, _maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
            Ok(self.0.borrow().clone())
        }

        fn write_atomic(&mut self, data: &[u8]) -> Result<(), Error> {
            *self.0.borrow_mut() = Some(data.to_vec());
            Ok(())
        }
    }

    fn active_state() -> BrowserProtectionState {
        let mut state = BrowserProtectionState::default();
        state
            .begin_setup(
                Configuration {
                    full_unlock_delay: 60.0,
                    enables_adult_filter: false,
                },
                Ownership::default(),
                WebsiteTargets::default(),
            )
            .unwrap();
        state
    }

    #[test]
    fn sealed_store_round_trips_and_fails_closed() {
        let secrets = Secrets::default();
        let file = File::default();
        let mut store = SealedBrowserProtectionStore::new(secrets.clone(), file.clone());
        assert_eq!(store.load().unwrap(), BrowserProtectionState::default());

        let state = active_state();
        store.save(&state).unwrap();
        assert_eq!(store.load().unwrap(), state);
        let sealed = String::from_utf8(file.0.borrow().clone().unwrap()).unwrap();
        assert!(sealed.contains(STATE_PURPOSE) && !sealed.contains("waitingForFullUnlock"));

        // Rolling the file back to an older state fails closed.
        let old = file.0.borrow().clone();
        let mut waiting = state.clone();
        waiting.request_end(&reading(0.0, "boot-a")).unwrap();
        store.save(&waiting).unwrap();
        *file.0.borrow_mut() = old;
        assert_eq!(store.load().unwrap_err().code(), "state_unavailable");

        // A missing file after a save fails closed.
        *file.0.borrow_mut() = None;
        assert!(store.load().is_err());

        // The engine keeps an unreadable state: no status, no release, no maintenance.
        let mut engine =
            BrowserProtectionEngine::new(store, TestClock::new(), MemoryRegistry::default());
        let reply = engine.handle(&BrowserProtectionRequest::Status, &snapshot(Vec::new()));
        assert_eq!(reply.error.unwrap().code, "state_unavailable");
        let reply = engine.handle(&BrowserProtectionRequest::Release, &snapshot(Vec::new()));
        assert_eq!(reply.error.unwrap().code, "state_unavailable");
        assert!(engine.require_safe_maintenance().is_err());
        assert!(!engine.is_active_for_lockdown());
    }

    #[test]
    fn sealed_store_settles_the_anchor_after_a_crash_before_the_anchor_update() {
        let secrets = Secrets::default();
        let mut store = SealedBrowserProtectionStore::new(secrets.clone(), File::default());
        let first = active_state();
        store.save(&first).unwrap();
        let first_anchor = store.read_anchor().unwrap().unwrap();

        // The second save wrote its file but crashed before the final anchor update.
        let mut second = first.clone();
        second.request_end(&reading(0.0, "boot-a")).unwrap();
        store.save(&second).unwrap();
        let second_digest = store.read_anchor().unwrap().unwrap().current_digest;
        store
            .write_anchor(&Anchor {
                current_digest: first_anchor.current_digest,
                pending_digest: second_digest.clone(),
            })
            .unwrap();

        // Loading settles on the file, so a later crash cannot strand it.
        assert_eq!(store.load().unwrap(), second);
        let settled = store.read_anchor().unwrap().unwrap();
        assert_eq!(settled.current_digest, second_digest);
        assert_eq!(settled.pending_digest, None);
    }

    // MARK: IPC

    #[test]
    fn ipc_round_trips_browser_protection_requests() {
        let requests = [
            (
                BrowserProtectionRequest::Status,
                r#"{"op":"browserProtectionStatus"}"#,
            ),
            (
                setup(60.0, true, true),
                r#"{"op":"beginBrowserProtectionSetup","request":{"fullUnlockDelay":60.0,"replaceForeign":true,"safeSearch":true}}"#,
            ),
            (
                BrowserProtectionRequest::RequestEnd,
                r#"{"op":"requestBrowserProtectionEnd"}"#,
            ),
            (
                BrowserProtectionRequest::Release,
                r#"{"op":"releaseBrowserProtection"}"#,
            ),
            (
                BrowserProtectionRequest::Repair,
                r#"{"op":"repairBrowserProtection"}"#,
            ),
        ];
        for (request, wire) in requests {
            let wrapped = Request::BrowserProtection(request);
            assert_eq!(String::from_utf8(wrapped.encode().unwrap()).unwrap(), wire);
            assert_eq!(Request::decode(wire.as_bytes()).unwrap(), wrapped);
        }
        // The GUI omits the delay (ends with its plans) and sends `{}` to body-less ops.
        let minimal = br#"{"op":"beginBrowserProtectionSetup","request":{"replaceForeign":false,"safeSearch":false}}"#;
        assert_eq!(
            Request::decode(minimal).unwrap(),
            Request::BrowserProtection(setup(0.0, false, false))
        );
        let empty_body = br#"{"op":"releaseBrowserProtection","request":{}}"#;
        assert_eq!(
            Request::decode(empty_body).unwrap(),
            Request::BrowserProtection(BrowserProtectionRequest::Release)
        );
        let missing = br#"{"op":"beginBrowserProtectionSetup"}"#;
        assert_eq!(
            Request::decode(missing).unwrap_err().code(),
            "service_error"
        );
        let unknown = br#"{"op":"browserProtectionUnknown"}"#;
        assert_eq!(
            Request::decode(unknown).unwrap_err().code(),
            "invalid_request"
        );
    }

    #[test]
    fn snapshot_json_uses_the_mac_shape() {
        let (mut engine, _, _) = new_engine(MemoryRegistry::default());
        let reply = engine.handle(&setup(60.0, false, false), &snapshot(Vec::new()));
        let json: serde_json::Value = serde_json::from_slice(&reply.encode_for_wire()).unwrap();
        let snap = &json["browserProtection"];
        assert_eq!(snap["phase"], "active");
        assert_eq!(snap["fullUnlockDelay"], 60.0);
        assert_eq!(snap["enforcesSafeSearch"], false);
        assert!(snap.get("remainingDelay").is_none());
        assert_eq!(
            snap["browsers"][1],
            serde_json::json!({"id": "edge", "name": "Microsoft Edge", "applied": true})
        );
        assert_eq!(snap["issues"], serde_json::json!([]));
        assert_eq!(
            snap["ownedPolicies"][0]["id"],
            "chrome.IncognitoModeAvailability"
        );
        assert_eq!(
            snap["ownedPolicies"][0]["value"],
            serde_json::json!({"dword": 1})
        );

        let (mut idle, _, _) = new_engine(MemoryRegistry::default());
        let json: serde_json::Value = serde_json::from_slice(
            &idle
                .handle(&BrowserProtectionRequest::Status, &snapshot(Vec::new()))
                .encode_for_wire(),
        )
        .unwrap();
        assert_eq!(json["browserProtection"]["phase"], "inactive");
        assert_eq!(json["browserProtection"]["fullUnlockDelay"], 0.0);
    }
}
