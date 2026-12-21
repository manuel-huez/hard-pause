mod support;

use std::collections::BTreeSet;

use hard_pause_engine::ipc::{BlockRequest, CreateRequest, ProtectedRequest, RevisionRequest};
use hard_pause_engine::{
    Draft, Engine, EngineConfig, Error, Id, Phase, ProtectionMode, RequestKind, State,
};
use support::{
    draft, named, reading, CountingNotifier, Events, FakeClock, FakeEnforcer, FakeStore,
};

type TestEngine = Engine<FakeStore, FakeEnforcer, FakeClock, CountingNotifier>;

struct Harness {
    store: FakeStore,
    enforcer: FakeEnforcer,
    clock: FakeClock,
    notifier: CountingNotifier,
    events: Events,
}

impl Harness {
    fn new(state: State, elapsed: f64) -> Self {
        let events = Events::default();
        Self {
            store: FakeStore::with(state, &events),
            enforcer: FakeEnforcer::with(&events),
            clock: FakeClock::at(elapsed),
            notifier: CountingNotifier::default(),
            events,
        }
    }

    fn engine(&self) -> Result<TestEngine, Error> {
        Engine::new(
            self.store.clone(),
            self.enforcer.clone(),
            self.clock.clone(),
            self.notifier.clone(),
            EngineConfig {
                release_version: Some("0.3.0".to_owned()),
                release_build: Some("300".to_owned()),
            },
        )
    }
}

fn create(engine: &mut TestEngine, draft: Draft) -> (Id, i64) {
    let snapshot = engine.create(&CreateRequest { draft }).unwrap();
    let block = snapshot.blocks.last().unwrap();
    (block.id, block.revision)
}

fn active_state() -> (State, Id) {
    let mut state = State::default();
    let block = state.create(&named("A", &["a.example"])).unwrap();
    state
        .activate(block.id, block.revision, &reading(0.0))
        .unwrap();
    (state, block.id)
}

/// Block A (a.example) on a break from 60 to 120; optional block B (b.example)
/// waiting for a break that opens at 120.
fn break_state(second: bool) -> State {
    let mut state = State::default();
    let first = state.create(&named("A", &["a.example"])).unwrap();
    state
        .activate(first.id, first.revision, &reading(0.0))
        .unwrap();
    state
        .request(RequestKind::BreakAccess, first.id, &reading(0.0))
        .unwrap();
    if second {
        let block = state
            .create(&Draft {
                break_delay: 120.0,
                ..named("B", &["b.example"])
            })
            .unwrap();
        state
            .activate(block.id, block.revision, &reading(0.0))
            .unwrap();
        state
            .request(RequestKind::BreakAccess, block.id, &reading(0.0))
            .unwrap();
    }
    state.advance(&reading(60.0));
    state
}

fn domains(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn rule_changes_signal_browsers_but_checkpoints_do_not() {
    let harness = Harness::new(State::default(), 0.0);
    let mut engine = harness.engine().unwrap();
    let (id, revision) = create(&mut engine, draft());
    assert_eq!(harness.notifier.count(), 1);
    engine
        .activate(
            &RevisionRequest {
                id,
                expected_revision: revision,
            },
            false,
        )
        .unwrap();
    assert_eq!(harness.notifier.count(), 2);

    harness.clock.set(31.0);
    engine.tick();
    assert_eq!(harness.notifier.count(), 2);
    assert_eq!(
        harness.store.persisted().blocks[0]
            .activation
            .as_ref()
            .unwrap()
            .accumulated_elapsed,
        31.0,
        "a 30-second checkpoint saves the elapsed time"
    );
}

#[test]
fn activation_journals_intent_before_applying_and_acknowledging() {
    let harness = Harness::new(State::default(), 0.0);
    let mut engine = harness.engine().unwrap();
    let (id, revision) = create(&mut engine, draft());
    harness.events.borrow_mut().clear();

    let snapshot = engine
        .activate(
            &RevisionRequest {
                id,
                expected_revision: revision,
            },
            false,
        )
        .unwrap();

    assert_eq!(
        *harness.events.borrow(),
        [
            "save-pending",
            "apply:example.com",
            "save-main",
            "clear-pending"
        ]
    );
    assert!(harness.store.pending().is_none());
    assert_eq!(
        snapshot.effective_restrictions.blocked_domains,
        ["example.com"]
    );
    assert!(snapshot.protection.is_enforcing);
    assert_eq!(snapshot.protection.release_build.as_deref(), Some("300"));
}

#[test]
fn activation_does_not_apply_when_durable_intent_cannot_be_saved() {
    let harness = Harness::new(State::default(), 0.0);
    let mut engine = harness.engine().unwrap();
    let (id, revision) = create(&mut engine, draft());
    harness.events.borrow_mut().clear();
    harness.store.inner.borrow_mut().pending_save_failures = 1;

    let error = engine
        .activate(
            &RevisionRequest {
                id,
                expected_revision: revision,
            },
            false,
        )
        .unwrap_err();

    assert!(matches!(error, Error::StateWriteFailed(_)));
    assert_eq!(*harness.events.borrow(), ["save-pending"]);
    assert!(harness
        .store
        .persisted()
        .effective_restrictions()
        .blocked_domains
        .is_empty());
    let status = engine.protection_status();
    assert_eq!(status.issues[0].code, "state_write_failed");
}

#[test]
fn lockdown_plan_needs_browser_protection() {
    let harness = Harness::new(State::default(), 0.0);
    let mut engine = harness.engine().unwrap();
    let (id, revision) = create(
        &mut engine,
        Draft {
            protection_mode: ProtectionMode::Lockdown,
            ..draft()
        },
    );
    let request = ProtectedRequest::Activate(RevisionRequest {
        id,
        expected_revision: revision,
    });
    let error = engine.perform(&request, false).unwrap_err();
    assert_eq!(error, Error::ProtectionNotActive);
    assert_eq!(error.code(), "service_error");
    engine.perform(&request, true).unwrap();
}

#[test]
fn expired_break_relocks_before_a_failed_request_returns() {
    let harness = Harness::new(break_state(false), 60.0);
    let mut engine = harness.engine().unwrap();
    harness.enforcer.clear();
    harness.clock.set(121.0);

    assert_eq!(
        engine
            .request_break(&BlockRequest {
                id: Id::new_random()
            })
            .unwrap_err(),
        Error::BlockNotFound
    );
    assert_eq!(
        harness
            .store
            .persisted()
            .effective_restrictions()
            .blocked_domains,
        ["a.example"]
    );
    assert_eq!(
        harness.enforcer.applied_domains().last().unwrap(),
        &["a.example"]
    );
}

#[test]
fn cancel_break_keeps_protection_and_another_blocks_unlock_deadline() {
    let mut state = State::default();
    let breaking = state.create(&named("Break", &["break.example"])).unwrap();
    let unlocking = state.create(&named("Unlock", &["unlock.example"])).unwrap();
    for block in [&breaking, &unlocking] {
        state
            .activate(block.id, block.revision, &reading(0.0))
            .unwrap();
    }
    state
        .request(RequestKind::BreakAccess, breaking.id, &reading(0.0))
        .unwrap();
    state
        .request(RequestKind::FullUnlock, unlocking.id, &reading(0.0))
        .unwrap();
    let harness = Harness::new(state, 30.0);
    let mut engine = harness.engine().unwrap();

    let snapshot = engine
        .cancel_break(&BlockRequest { id: breaking.id })
        .unwrap();

    let phase = |id: Id| {
        snapshot
            .blocks
            .iter()
            .find(|b| b.id == id)
            .unwrap()
            .phase
            .clone()
    };
    assert_eq!(
        phase(breaking.id),
        Phase::Active {
            natural_end_remaining: None
        }
    );
    assert_eq!(
        phase(unlocking.id),
        Phase::WaitingForFullUnlock {
            remaining: 150.0,
            natural_end_remaining: None
        }
    );
    assert_eq!(
        harness
            .store
            .persisted()
            .effective_restrictions()
            .blocked_domains,
        ["break.example", "unlock.example"]
    );
}

#[test]
fn cancel_at_break_deadline_persists_the_opened_break_before_the_error() {
    let mut state = State::default();
    let block = state.create(&draft()).unwrap();
    state
        .activate(block.id, block.revision, &reading(0.0))
        .unwrap();
    state
        .request(RequestKind::BreakAccess, block.id, &reading(0.0))
        .unwrap();
    let harness = Harness::new(state, 0.0);
    let mut engine = harness.engine().unwrap();
    harness.clock.set(60.0);

    assert_eq!(
        engine
            .cancel_break(&BlockRequest { id: block.id })
            .unwrap_err(),
        Error::NoPendingBreakRequest
    );
    assert!(harness
        .store
        .persisted()
        .effective_restrictions()
        .blocked_domains
        .is_empty());
    assert_eq!(
        engine.list().blocks[0].phase,
        Phase::BreakActive {
            remaining: 60.0,
            full_unlock_remaining: None,
            natural_end_remaining: None
        }
    );
    assert!(harness
        .enforcer
        .applied_domains()
        .last()
        .unwrap()
        .is_empty());
}

#[test]
fn relock_write_failure_keeps_tightening_applied() {
    let harness = Harness::new(break_state(false), 60.0);
    let mut engine = harness.engine().unwrap();
    harness.enforcer.clear();
    harness.store.inner.borrow_mut().main_save_failures = 1;
    harness.clock.set(121.0);

    engine.tick();

    assert_eq!(
        harness.enforcer.applied_domains(),
        [domains(&["a.example"])]
    );
    assert!(harness
        .store
        .persisted()
        .effective_restrictions()
        .blocked_domains
        .is_empty());
    assert_eq!(
        harness
            .store
            .pending()
            .unwrap()
            .effective_restrictions()
            .blocked_domains,
        ["a.example"]
    );
    // The next refresh finishes the journaled commit.
    assert!(engine.protection_status().is_enforcing);
    assert_eq!(
        harness
            .store
            .persisted()
            .effective_restrictions()
            .blocked_domains,
        ["a.example"]
    );
    assert!(harness.store.pending().is_none());
}

#[test]
fn mixed_relock_and_break_opening_keeps_the_union_when_the_write_fails() {
    let harness = Harness::new(break_state(true), 60.0);
    let mut engine = harness.engine().unwrap();
    harness.enforcer.clear();
    harness.store.inner.borrow_mut().main_save_failures = 1;
    harness.clock.set(121.0);

    engine.tick();

    assert_eq!(
        harness.enforcer.applied_domains().last().unwrap(),
        &["a.example", "b.example"]
    );
    assert_eq!(
        harness
            .store
            .persisted()
            .effective_restrictions()
            .blocked_domains,
        ["b.example"]
    );
    assert_eq!(
        harness
            .store
            .pending()
            .unwrap()
            .effective_restrictions()
            .blocked_domains,
        ["a.example"]
    );
    assert!(
        !harness
            .enforcer
            .applied_domains()
            .contains(&domains(&["a.example"])),
        "B must not relax until the candidate state is durable"
    );
}

#[test]
fn pending_candidate_advances_before_retry_so_an_expired_break_never_reopens() {
    let harness = Harness::new(break_state(true), 60.0);
    let mut engine = harness.engine().unwrap();
    harness.store.inner.borrow_mut().main_save_failures = 1;
    harness.clock.set(121.0);
    engine.tick();
    harness.enforcer.clear();

    harness.clock.set(181.0);
    engine.tick();

    assert_eq!(
        harness
            .store
            .persisted()
            .effective_restrictions()
            .blocked_domains,
        ["a.example", "b.example"]
    );
    assert!(!harness
        .enforcer
        .applied_domains()
        .contains(&domains(&["a.example"])));
    assert!(engine.protection_status().is_enforcing);
}

#[test]
fn restart_relocks_an_expired_break_before_first_enforcement_even_if_save_fails() {
    for save_fails in [false, true] {
        let harness = Harness::new(break_state(false), 121.0);
        harness.store.inner.borrow_mut().main_save_failures = usize::from(save_fails);

        harness.engine().unwrap();

        let applied = harness.enforcer.applied_domains();
        assert!(!applied.is_empty());
        assert!(applied.iter().all(|value| value == &["a.example"]));
        let persisted = harness
            .store
            .persisted()
            .effective_restrictions()
            .blocked_domains;
        if save_fails {
            assert!(persisted.is_empty());
            assert_eq!(
                harness
                    .store
                    .pending()
                    .unwrap()
                    .effective_restrictions()
                    .blocked_domains,
                ["a.example"]
            );
        } else {
            assert_eq!(persisted, ["a.example"]);
        }
    }
}

#[test]
fn journal_cleanup_failure_blocks_later_commits_and_cannot_replay_after_unlock() {
    let harness = Harness::new(State::default(), 0.0);
    let mut engine = harness.engine().unwrap();
    let (id, revision) = create(&mut engine, draft());
    harness.store.inner.borrow_mut().clear_failures = 1;

    assert!(engine
        .activate(
            &RevisionRequest {
                id,
                expected_revision: revision
            },
            false
        )
        .is_err());
    assert!(harness.store.pending().is_some());
    assert_eq!(
        harness
            .store
            .persisted()
            .effective_restrictions()
            .blocked_domains,
        ["example.com"]
    );

    engine.request_end(&BlockRequest { id }).unwrap();
    assert!(harness.store.pending().is_none());
    harness.clock.set(180.0);
    engine.tick();
    assert!(harness
        .store
        .persisted()
        .effective_restrictions()
        .blocked_domains
        .is_empty());

    let restarted_enforcer = FakeEnforcer::default();
    let mut restarted = Engine::new(
        harness.store.clone(),
        restarted_enforcer.clone(),
        harness.clock.clone(),
        CountingNotifier::default(),
        EngineConfig::default(),
    )
    .unwrap();
    assert!(restarted
        .list()
        .effective_restrictions
        .blocked_domains
        .is_empty());
    assert!(restarted_enforcer
        .applied_domains()
        .iter()
        .all(Vec::is_empty));
}

#[test]
fn repeated_lists_do_not_write_or_reapply_unchanged_active_state() {
    let (state, _) = active_state();
    let harness = Harness::new(state, 0.0);
    let mut engine = harness.engine().unwrap();
    harness.store.inner.borrow_mut().main_save_count = 0;
    harness.enforcer.clear();

    for _ in 0..20 {
        engine.list();
    }

    assert_eq!(harness.store.inner.borrow().main_save_count, 0);
    assert!(harness.enforcer.applied_domains().is_empty());
}

#[test]
fn backwards_clock_forces_a_checkpoint() {
    let (state, _) = active_state();
    let harness = Harness::new(state, 100.0);
    let mut engine = harness.engine().unwrap();
    harness.store.inner.borrow_mut().main_save_count = 0;

    harness.clock.set(110.0);
    engine.tick();
    assert_eq!(harness.store.inner.borrow().main_save_count, 0);
    harness.clock.set(50.0);
    engine.tick();
    assert_eq!(harness.store.inner.borrow().main_save_count, 1);
}

#[test]
fn failed_enforcement_is_retried_every_five_seconds() {
    let (state, _) = active_state();
    let harness = Harness::new(state, 0.0);
    harness.enforcer.inner.borrow_mut().apply_failures = 1;
    let mut engine = harness.engine().unwrap();
    let status = engine.protection_status();
    assert_eq!(status.issues[0].code, "enforcement_apply_failed");
    assert!(status.last_applied_at.is_none());

    harness.clock.set(4.0);
    engine.tick();
    assert!(harness.enforcer.applied_domains().is_empty());
    harness.clock.set(5.0);
    engine.tick();
    assert_eq!(
        harness.enforcer.applied_domains(),
        [domains(&["a.example"])]
    );
    let status = engine.protection_status();
    assert!(status.is_enforcing);
    assert!(status.issues.is_empty());
}

#[test]
fn hosts_repair_uses_current_restrictions() {
    let (state, _) = active_state();
    let harness = Harness::new(state, 0.0);
    let mut engine = harness.engine().unwrap();
    engine.repair_hosts();
    assert_eq!(
        harness
            .enforcer
            .inner
            .borrow()
            .hosts_repairs
            .last()
            .unwrap()
            .blocked_domains,
        ["a.example"]
    );
}

#[test]
fn natural_end_relaxes_only_after_the_state_is_saved() {
    let mut state = State::default();
    let block = state
        .create(&Draft {
            elapsed_duration: Some(120.0),
            ..draft()
        })
        .unwrap();
    state
        .activate(block.id, block.revision, &reading(0.0))
        .unwrap();
    let harness = Harness::new(state, 0.0);
    let mut engine = harness.engine().unwrap();
    harness.events.borrow_mut().clear();

    harness.clock.set(120.0);
    engine.tick();

    assert_eq!(*harness.events.borrow(), ["save-main", "apply:"]);
    let ended: BTreeSet<_> = engine
        .list()
        .blocks
        .iter()
        .map(|b| b.phase.kind())
        .collect();
    assert_eq!(ended, BTreeSet::from([0]));
    assert_eq!(harness.notifier.count(), 1);
}
