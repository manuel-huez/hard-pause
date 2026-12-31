use std::collections::BTreeSet;

use hard_pause_core::policy::parse_pattern;
use serde::{Deserialize, Serialize};

use crate::model::{BlockSnapshot, Phase, Rules, Snapshot};

/// The domains mirrored into Screen Time. The lists stay in force during plan breaks.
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

pub(super) fn has_website_rules(rules: &Rules) -> bool {
    rules.blocks_adult_websites
        || rules.all_blocked_domains().next().is_some()
        || !rules.blocked_url_patterns.is_empty()
}
