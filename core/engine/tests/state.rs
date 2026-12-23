mod support;

use std::collections::BTreeSet;

use hard_pause_engine::ipc::{self, Reply};
use hard_pause_engine::{
    json, Draft, Error, Id, Phase, ProtectionMode, ProtectionStatus, RequestKind, State,
    STARTER_ADULT_DOMAINS,
};
use serde_json::{json, Value};
use support::{draft, named, reading, reading_on, rules};

fn active(state: &mut State, draft: &Draft) -> Id {
    let block = state.create(draft).unwrap();
    state
        .activate(block.id, block.revision, &reading(0.0))
        .unwrap();
    block.id
}

#[test]
fn inactive_block_can_be_updated_and_deleted_with_current_revision() {
    let mut state = State::default();
    let created = state
        .create(&named(" Study ", &["www.example.com"]))
        .unwrap();
    assert_eq!(created.draft.name, "Study");

    state
        .update(
            created.id,
            created.revision,
            &named("Deep work", &["docs.example.com"]),
        )
        .unwrap();
    let updated = state.blocks[0].clone();
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.draft.name, "Deep work");
    assert_eq!(
        state.update(
            created.id,
            created.revision,
            &named("Stale", &["x.example"])
        ),
        Err(Error::RevisionConflict)
    );
    state.delete(updated.id, updated.revision).unwrap();
    assert!(state.blocks.is_empty());
}

#[test]
fn active_block_can_only_gain_rules() {
    let mut state = State::default();
    let original = draft();
    let id = active(&mut state, &original);
    let revision = state.blocks[0].revision;

    assert_eq!(
        state.update(id, revision, &named("Changed", &["other.example"])),
        Err(Error::ActiveBlockImmutable)
    );
    assert_eq!(state.delete(id, revision), Err(Error::ActiveBlockImmutable));

    let strengthened = Draft {
        rules: original.rules.adding(
            &["new.example".to_owned()],
            &["*.new.example".to_owned()],
            true,
        ),
        ..original.clone()
    };
    state.update(id, revision, &strengthened).unwrap();
    let updated = state.blocks[0].clone();
    assert_eq!(
        updated.activation.as_ref().unwrap().frozen_draft,
        strengthened
    );
    assert_eq!(updated.revision, revision + 1);
    assert_eq!(
        state.effective_restrictions().blocked_domains,
        ["example.com", "new.example", "www.new.example"]
    );
    state.validate_for_persistence().unwrap();

    assert_eq!(
        state.update(id, updated.revision, &original),
        Err(Error::ActiveBlockImmutable)
    );
    let shorter_wait = Draft {
        full_unlock_delay: 60.0,
        ..strengthened
    };
    assert_eq!(
        state.update(id, updated.revision, &shorter_wait),
        Err(Error::ActiveBlockImmutable)
    );
    assert_eq!(state.blocks[0], updated);
}

#[test]
fn lockdown_rejects_fixed_duration_and_breaks_but_unlocks_after_its_delay() {
    let fixed = Draft {
        protection_mode: ProtectionMode::Lockdown,
        elapsed_duration: Some(3_600.0),
        ..draft()
    };
    assert_eq!(
        fixed.validated_for_mutation(),
        Err(Error::Invalid(
            "A Hard Pause plan cannot end automatically.".to_owned()
        ))
    );

    let mut state = State::default();
    let id = active(
        &mut state,
        &Draft {
            protection_mode: ProtectionMode::Lockdown,
            ..draft()
        },
    );
    assert_eq!(
        state.request(RequestKind::BreakAccess, id, &reading(0.0)),
        Err(Error::Invalid(
            "Hard Pause plans do not allow breaks.".to_owned()
        ))
    );
    state
        .request(RequestKind::FullUnlock, id, &reading(0.0))
        .unwrap();
    assert!(state.advance(&reading(179.0)).is_empty());
    assert_eq!(state.advance(&reading(180.0)), BTreeSet::from([id]));
    assert!(state.blocks[0].activation.is_none());
}

#[test]
fn persistence_rejects_lockdown_with_pending_or_active_break() {
    let mut state = State::default();
    let id = active(&mut state, &draft());
    state
        .request(RequestKind::BreakAccess, id, &reading(0.0))
        .unwrap();
    let as_lockdown = |state: &State| {
        let mut changed = state.clone();
        changed.blocks[0].draft.protection_mode = ProtectionMode::Lockdown;
        let activation = changed.blocks[0].activation.as_mut().unwrap();
        activation.frozen_draft.protection_mode = ProtectionMode::Lockdown;
        changed
    };
    assert_eq!(
        as_lockdown(&state).validate_for_persistence(),
        Err(Error::Invalid(
            "A Hard Pause plan contains a pending break request.".to_owned()
        ))
    );
    state.advance(&reading(60.0));
    assert_eq!(
        as_lockdown(&state).validate_for_persistence(),
        Err(Error::Invalid(
            "A Hard Pause plan contains an active break.".to_owned()
        ))
    );
}

#[test]
fn overlapping_blocks_keep_shared_rules_during_one_break() {
    let mut state = State::default();
    let first = active(
        &mut state,
        &Draft {
            break_duration: 180.0,
            ..named("First", &["shared.example", "first.example"])
        },
    );
    let second = active(
        &mut state,
        &named("Second", &["shared.example", "second.example"]),
    );
    assert_eq!(
        state.effective_restrictions().blocked_domains,
        ["first.example", "second.example", "shared.example"]
    );

    state
        .request(RequestKind::BreakAccess, first, &reading(0.0))
        .unwrap();
    state.advance(&reading(60.0));
    let restrictions = state.effective_restrictions();
    assert_eq!(
        restrictions.blocked_domains,
        ["second.example", "shared.example"]
    );
    assert_eq!(restrictions.contributing_block_ids, [second]);
}

#[test]
fn natural_end_wins_over_pending_unlock_and_open_break() {
    let mut state = State::default();
    let id = active(
        &mut state,
        &Draft {
            full_unlock_delay: 300.0,
            elapsed_duration: Some(120.0),
            ..draft()
        },
    );
    state
        .request(RequestKind::FullUnlock, id, &reading(0.0))
        .unwrap();
    assert!(state.advance(&reading(119.0)).is_empty());
    assert_eq!(state.advance(&reading(120.0)), BTreeSet::from([id]));
    assert!(state.effective_restrictions().blocked_domains.is_empty());

    let mut state = State::default();
    let id = active(
        &mut state,
        &Draft {
            break_duration: 300.0,
            elapsed_duration: Some(120.0),
            ..draft()
        },
    );
    state
        .request(RequestKind::BreakAccess, id, &reading(0.0))
        .unwrap();
    state.advance(&reading(60.0));
    assert!(state.effective_restrictions().blocked_domains.is_empty());
    assert_eq!(state.advance(&reading(120.0)), BTreeSet::from([id]));
    let revision = state.blocks[0].revision;
    assert_eq!(revision, 4, "create 1, activate 2, request 3, end 4");
}

#[test]
fn full_unlock_request_keeps_the_current_break_open() {
    let mut state = State::default();
    let id = active(
        &mut state,
        &Draft {
            break_duration: 300.0,
            ..draft()
        },
    );
    state
        .request(RequestKind::BreakAccess, id, &reading(0.0))
        .unwrap();
    state.advance(&reading(60.0));
    state
        .request(RequestKind::FullUnlock, id, &reading(90.0))
        .unwrap();

    assert_eq!(
        state.blocks[0].phase(),
        Phase::BreakActive {
            remaining: 270.0,
            full_unlock_remaining: Some(180.0),
            natural_end_remaining: None
        }
    );
    assert!(state.effective_restrictions().blocked_domains.is_empty());
    assert_eq!(state.advance(&reading(270.0)), BTreeSet::from([id]));
}

#[test]
fn pending_requests_cannot_be_replaced_and_only_breaks_can_be_cancelled() {
    let mut state = State::default();
    let id = active(
        &mut state,
        &Draft {
            elapsed_duration: Some(300.0),
            ..draft()
        },
    );
    assert_eq!(
        state.cancel_break_request(id, &reading(10.0)),
        Err(Error::NoPendingBreakRequest)
    );
    state
        .request(RequestKind::BreakAccess, id, &reading(0.0))
        .unwrap();
    let pending = state.blocks[0].activation.clone().unwrap().pending_request;
    assert_eq!(
        state.request(RequestKind::FullUnlock, id, &reading(30.0)),
        Err(Error::PendingRequestExists)
    );
    assert_eq!(
        state.blocks[0].activation.clone().unwrap().pending_request,
        pending
    );

    state.cancel_break_request(id, &reading(30.0)).unwrap();
    assert_eq!(state.blocks[0].revision, 4);
    assert_eq!(
        state.blocks[0].phase(),
        Phase::Active {
            natural_end_remaining: Some(270.0)
        }
    );
    assert_eq!(state.effective_restrictions().contributing_block_ids, [id]);

    state
        .request(RequestKind::FullUnlock, id, &reading(30.0))
        .unwrap();
    assert_eq!(
        state.cancel_break_request(id, &reading(40.0)),
        Err(Error::NoPendingBreakRequest)
    );
    assert_eq!(
        state.blocks[0].phase(),
        Phase::WaitingForFullUnlock {
            remaining: 180.0,
            natural_end_remaining: Some(270.0)
        }
    );
    assert!(Phase::WaitingForBreak {
        remaining: 1.0,
        natural_end_remaining: None
    }
    .can_cancel_break());
    assert!(!state.blocks[0].phase().can_cancel_break());
}

#[test]
fn reboot_does_not_add_unverified_elapsed_time() {
    let mut state = State::default();
    let id = active(&mut state, &draft());
    state
        .request(RequestKind::FullUnlock, id, &reading(0.0))
        .unwrap();
    state.advance(&reading(60.0));

    state.advance(&reading_on(10_000.0, 20.0, "boot-b"));
    assert_eq!(
        state.blocks[0]
            .activation
            .as_ref()
            .unwrap()
            .accumulated_elapsed,
        60.0
    );
    // Time going backwards in the same boot also pauses.
    state.advance(&reading_on(10_010.0, 10.0, "boot-b"));
    assert_eq!(
        state.blocks[0]
            .activation
            .as_ref()
            .unwrap()
            .accumulated_elapsed,
        60.0
    );
    assert_eq!(
        state.advance(&reading_on(10_130.0, 130.0, "boot-b")),
        BTreeSet::from([id])
    );
}

#[test]
fn state_round_trips_with_mac_shapes() {
    let mut state = State::default();
    let first = active(&mut state, &named("First", &["one.example"]));
    active(&mut state, &named("Second", &["two.example"]));
    state
        .request(RequestKind::BreakAccess, first, &reading(0.0))
        .unwrap();
    state.advance(&reading(45.0));

    let encoded = json::encode_sorted(&state).unwrap();
    let restored: State = serde_json::from_slice(&encoded).unwrap();
    restored.validate_for_persistence().unwrap();
    assert_eq!(restored, state);

    let value: Value = serde_json::from_slice(&encoded).unwrap();
    let block = &value["blocks"][0];
    assert_eq!(block["id"], json!(first.to_string()));
    assert!(first.to_string().chars().all(|c| !c.is_ascii_lowercase()));
    assert_eq!(block["activation"]["activatedAt"], json!(1_000.0));
    assert_eq!(
        block["activation"]["pendingRequest"]["kind"],
        json!("breakAccess")
    );
    assert_eq!(block["draft"]["protectionMode"], json!("softLock"));
    let rules = block["draft"]["rules"].as_object().unwrap();
    assert!(rules.contains_key("blockedURLPatterns"));
    assert!(!rules.contains_key("allowedDomains"));
    assert!(!rules.contains_key("adultRulesVersion"));
    assert!(!rules.contains_key("blocksAdultWebsites"));
    assert!(!rules.contains_key("blockedApplications"));
    assert!(!block["draft"]
        .as_object()
        .unwrap()
        .contains_key("elapsedDuration"));
    let text = String::from_utf8(encoded).unwrap();
    assert!(text.find("\"blocks\"").unwrap() < text.find("\"schemaVersion\"").unwrap());

    assert!(serde_json::from_value::<Draft>(json!({
        "name": "x", "rules": rules, "protectionMode": "strict",
        "breakDelay": 60, "fullUnlockDelay": 60, "breakDuration": 60
    }))
    .is_err());
}

#[test]
fn phases_use_swift_enum_shape() {
    assert_eq!(
        serde_json::to_value(Phase::Inactive {}).unwrap(),
        json!({"inactive": {}})
    );
    assert_eq!(
        serde_json::to_value(Phase::Active {
            natural_end_remaining: None
        })
        .unwrap(),
        json!({"active": {}})
    );
    let phase = Phase::BreakActive {
        remaining: 5.0,
        full_unlock_remaining: Some(7.0),
        natural_end_remaining: None,
    };
    let value = serde_json::to_value(&phase).unwrap();
    assert_eq!(
        value,
        json!({"breakActive": {"remaining": 5.0, "fullUnlockRemaining": 7.0}})
    );
    assert_eq!(serde_json::from_value::<Phase>(value).unwrap(), phase);
}

#[test]
fn ipc_snapshot_adds_blocked_applications_and_truncates_status() {
    let mut state = State::default();
    active(&mut state, &draft());
    let issue = hard_pause_engine::ProtectionIssue::new(
        "c".repeat(100),
        "é".repeat(200),
        (0..10).map(|_| Id::new_random()).collect(),
    );
    let status = ProtectionStatus::new("1", false, None, &vec![issue; 20], Some("v"), None);
    assert_eq!(status.issues.len(), 16);
    assert_eq!(status.issues[0].code.len(), 64);
    assert_eq!(status.issues[0].message.len(), 256);
    assert_eq!(status.issues[0].block_ids.len(), 8);

    let reply = Reply::success(state.snapshot(None, status));
    let value: Value = serde_json::from_slice(&ipc::encode(&reply).unwrap()).unwrap();
    let snapshot = &value["snapshot"];
    assert_eq!(
        snapshot["blocks"][0]["draft"]["rules"]["blockedApplications"],
        json!([])
    );
    assert_eq!(
        snapshot["effectiveRestrictions"]["blockedApplications"],
        json!([])
    );
    assert_eq!(snapshot["blocks"][0]["phase"], json!({"active": {}}));
    assert!(!snapshot.as_object().unwrap().contains_key("generatedAt"));
    assert_eq!(snapshot["protection"]["releaseVersion"], json!("v"));
    assert!(!snapshot["protection"]
        .as_object()
        .unwrap()
        .contains_key("releaseBuild"));
}

#[test]
fn url_patterns_merge_and_wildcards_add_www_hosts() {
    let mut state = State::default();
    let with_patterns = |name: &str, domain: &str, patterns: &[&str]| Draft {
        name: name.to_owned(),
        rules: hard_pause_engine::Rules::normalized(
            vec![domain.to_owned()],
            Vec::new(),
            false,
            patterns.iter().map(|value| value.to_string()).collect(),
            false,
        ),
        ..draft()
    };
    active(
        &mut state,
        &with_patterns(
            "First",
            "one.example",
            &["*.example.com", "example.com/r/focus"],
        ),
    );
    active(
        &mut state,
        &with_patterns("Second", "two.example", &["*.example.com", "*.xxx"]),
    );
    let restrictions = state.effective_restrictions();
    assert_eq!(
        restrictions.blocked_domains,
        ["one.example", "two.example", "www.example.com"]
    );
    assert_eq!(
        restrictions.blocked_url_patterns,
        ["*.example.com", "*.xxx", "example.com/r/focus"]
    );
}

#[test]
fn starter_adult_rules_hold_bare_and_www_hosts() {
    for bare in [
        "pornhub.com",
        "xvideos.com",
        "xnxx.com",
        "redtube.com",
        "youporn.com",
    ] {
        assert!(STARTER_ADULT_DOMAINS.contains(&bare));
        assert!(STARTER_ADULT_DOMAINS.contains(&format!("www.{bare}").as_str()));
    }
    let adult =
        hard_pause_engine::Rules::normalized(Vec::new(), Vec::new(), true, Vec::new(), false);
    assert_eq!(adult.adult_rules_version, Some(1));
    adult.validate().unwrap();
}

#[test]
fn block_limit_and_aggregate_reply_limit_leave_state_unchanged() {
    let mut state = State::default();
    for index in 0..128 {
        state
            .create(&named(&format!("B{index}"), &["example.com"]))
            .unwrap();
    }
    assert_eq!(
        state.create(&draft()).unwrap_err(),
        Error::BlockLimitReached
    );

    let domains: Vec<String> = (0..9_000)
        .map(|index| format!("site{index:05}{}.example", "a".repeat(44)))
        .collect();
    let first = Draft {
        name: "First".to_owned(),
        rules: hard_pause_engine::Rules::normalized(
            domains.clone(),
            Vec::new(),
            false,
            Vec::new(),
            false,
        ),
        ..draft()
    };
    let second = Draft {
        name: "Second".to_owned(),
        rules: hard_pause_engine::Rules::normalized(
            domains
                .iter()
                .map(|value| format!("b{}", &value[1..]))
                .collect(),
            Vec::new(),
            false,
            Vec::new(),
            false,
        ),
        ..draft()
    };
    let mut state = State::default();
    state.create(&first).unwrap();
    let accepted = state.clone();
    assert_eq!(
        state.create(&second).unwrap_err(),
        Error::AggregateLimitReached
    );
    assert_eq!(state, accepted);
}

#[test]
fn draft_validation_reports_policy_messages() {
    let cases = [
        (
            Draft {
                name: "  ".to_owned(),
                ..draft()
            },
            "Enter a block name with 120 characters or fewer.",
        ),
        (
            Draft {
                rules: rules(&[]),
                ..draft()
            },
            "Add a website or turn on the adult website filter.",
        ),
        (
            Draft {
                break_delay: 59.0,
                ..draft()
            },
            "The break delay is outside the supported range.",
        ),
        (
            Draft {
                elapsed_duration: Some(366.0 * 86_400.0 + 1.0),
                ..draft()
            },
            "The fixed duration is outside the supported range.",
        ),
    ];
    for (draft, message) in cases {
        assert_eq!(
            draft.validated_for_mutation(),
            Err(Error::Invalid(message.to_owned()))
        );
    }
    let mut state = State::default();
    let id = active(&mut state, &draft());
    state.blocks[0].draft.name = " Focus".to_owned();
    assert!(state.validate_for_persistence().is_err());
    assert!(state.record(id).is_some());
}
