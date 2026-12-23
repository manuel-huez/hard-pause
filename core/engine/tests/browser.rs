mod support;

use std::collections::BTreeSet;

use hard_pause_core::domains::PortableDomainList;
use hard_pause_engine::browser::{matches, rules_from};
use hard_pause_engine::{
    AppleDate, BlockSnapshot, EffectiveRestrictions, Id, Phase, ProtectionStatus, Rules, Snapshot,
};
use support::draft;

fn rules() -> Rules {
    Rules::normalized(
        vec!["example.com".to_owned()],
        Vec::new(),
        true,
        vec!["reddit.com/r/example".to_owned(), "*.xxx".to_owned()],
        false,
    )
}

fn blocked(url: &str, rules: &[&Rules]) -> bool {
    matches(url, rules, None, || false)
}

#[test]
fn exact_rules_and_patterns_match_but_never_local_pages() {
    let rules = rules();
    for url in [
        "https://example.com/path",
        "https://reddit.com/r/example/new",
        "https://reddit.com/r/%65xample/new",
        "https://site.xxx/",
        "https://www.pornhub.com/",
        "http://EXAMPLE.com./",
        // Hosts the rules cannot interpret fail closed.
        "https://a_b.unrelated.test/",
    ] {
        assert!(blocked(url, &[&rules]), "{url}");
    }
    for url in [
        "https://example.com.evil.test/",
        "https://sub.example.com/",
        "https://reddit.com/r/examples",
        "file:///tmp/BlockedPage/index.html",
        "chrome://settings",
        "https://allowed.test/",
        "not a url",
    ] {
        assert!(!blocked(url, &[&rules]), "{url}");
    }
}

#[test]
fn international_domain_matches_the_ascii_host() {
    let rule = Rules::normalized(
        vec!["bücher.example".to_owned()],
        Vec::new(),
        false,
        Vec::new(),
        false,
    );
    assert!(blocked("https://xn--bcher-kva.example/path", &[&rule]));
    let pattern = Rules::normalized(
        Vec::new(),
        Vec::new(),
        false,
        vec!["bücher.example/read".to_owned()],
        false,
    );
    assert!(blocked("https://xn--bcher-kva.example/read", &[&pattern]));
}

#[test]
fn allowed_domain_applies_only_within_its_plan() {
    let allowed = Rules::normalized(
        vec!["example.com".to_owned()],
        vec!["example.com".to_owned()],
        false,
        Vec::new(),
        false,
    );
    let other = Rules::normalized(
        vec!["example.com".to_owned()],
        Vec::new(),
        false,
        Vec::new(),
        false,
    );
    assert!(!blocked("https://example.com/", &[&allowed]));
    assert!(blocked("https://example.com/", &[&allowed, &other]));
}

#[test]
fn adult_filter_uses_the_index_then_the_rating() {
    let rule = Rules::normalized(
        vec!["example.com".to_owned()],
        Vec::new(),
        false,
        Vec::new(),
        true,
    );
    let index = PortableDomainList {
        domains: BTreeSet::from(["adult.test".to_owned()]),
        skipped_entries: 0,
        metadata: Default::default(),
    };
    assert!(matches(
        "https://adult.test/",
        &[&rule],
        Some(&index),
        || false
    ));
    assert!(matches(
        "https://unknown.test/",
        &[&rule],
        Some(&index),
        || true
    ));
    assert!(!matches(
        "https://unknown.test/",
        &[&rule],
        Some(&index),
        || false
    ));
    let mut rated = false;
    assert!(matches("https://example.com/", &[&rule], None, || {
        rated = true;
        false
    }));
    assert!(!rated, "a direct match never needs the rating");
}

#[test]
fn only_enforcing_phases_contribute_rules() {
    let phases = [
        (Phase::Inactive {}, false),
        (
            Phase::Active {
                natural_end_remaining: None,
            },
            true,
        ),
        (
            Phase::WaitingForBreak {
                remaining: 60.0,
                natural_end_remaining: None,
            },
            true,
        ),
        (
            Phase::WaitingForFullUnlock {
                remaining: 60.0,
                natural_end_remaining: None,
            },
            true,
        ),
        (
            Phase::BreakActive {
                remaining: 60.0,
                full_unlock_remaining: None,
                natural_end_remaining: None,
            },
            false,
        ),
    ];
    for (phase, applies) in phases {
        let snapshot = Snapshot {
            generated_at: Some(AppleDate(0.0)),
            blocks: vec![BlockSnapshot {
                id: Id::new_random(),
                revision: 1,
                draft: draft(),
                phase,
            }],
            effective_restrictions: EffectiveRestrictions::default(),
            protection: ProtectionStatus::unavailable(),
        };
        assert_eq!(!rules_from(&snapshot).is_empty(), applies);
    }
}
