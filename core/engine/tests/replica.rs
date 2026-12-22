//! Sync merges: devices converge, and no other device can shorten a wait.

mod support;

use hard_pause_engine::replica::{Replica, StampTarget};
use hard_pause_engine::signed_time::{Proof, SignedSample, Stamp};
use hard_pause_engine::{ClockReading, Id, Phase, RequestKind, State};
use support::{draft, named, reading, reading_on, rules};

/// Real time at protected second 0 of these tests.
const EPOCH: f64 = 1_800_000_000.0;

fn stamp(target: &StampTarget, unix: f64) -> Stamp {
    Stamp {
        proofs: vec![Proof {
            server: format!("{:?}", target.nonce()),
            response: unix.to_string(),
        }],
    }
}

fn verify(stamp: &Stamp, nonce: &[u8; 32]) -> Option<f64> {
    let proof = &stamp.proofs[0];
    (proof.server == format!("{nonce:?}")).then(|| proof.response.parse().unwrap())
}

fn receive(state: &mut State, remote: &State, reading: &ClockReading, now: Option<f64>) -> bool {
    state.advance(reading);
    let needs_time = state.merge(&Replica::of(remote), reading, now, &verify);
    state.advance(reading);
    state.validate_for_persistence().unwrap();
    needs_time
}

fn stamp_all(state: &mut State, unix: f64) {
    for target in state.missing_stamps() {
        state.attach_stamp(&target, stamp(&target, unix));
    }
}

fn active() -> (State, Id) {
    let mut state = State::default();
    let id = state.create(&draft()).unwrap().id;
    state.activate(id, 1, &reading(0.0)).unwrap();
    (state, id)
}

fn is_active(state: &State, id: Id) -> bool {
    state.record(id).unwrap().activation.is_some()
}

#[test]
fn plans_edits_starts_and_deletions_reach_the_other_device() {
    let (mut mac, mut windows) = (State::default(), State::default());
    let id = mac.create(&draft()).unwrap().id;
    receive(&mut windows, &mac, &reading(0.0), None);
    assert_eq!(windows.record(id), mac.record(id));

    let edited = named("Evenings", &["example.org"]);
    windows.update(id, 1, &edited).unwrap();
    receive(&mut mac, &windows, &reading(1.0), None);
    assert_eq!(mac.record(id).unwrap().draft, edited);

    let revision = mac.record(id).unwrap().revision;
    mac.activate(id, revision, &reading(2.0)).unwrap();
    receive(&mut windows, &mac, &reading(2.0), None);
    assert_eq!(
        windows.effective_restrictions().blocked_domains,
        ["example.org"]
    );

    mac.request(RequestKind::FullUnlock, id, &reading(3.0))
        .unwrap();
    receive(&mut windows, &mac, &reading(3.0), None);
    for state in [&mut mac, &mut windows] {
        state.advance(&reading(182.0));
        assert!(is_active(state, id));
        state.advance(&reading(183.0));
        assert!(!is_active(state, id));
    }
    let revision = mac.record(id).unwrap().revision;
    mac.delete(id, revision).unwrap();
    receive(&mut windows, &mac, &reading(184.0), None);
    assert!(windows.blocks.is_empty());
    // A device that is behind does not bring it back.
    let mut behind = State::default();
    behind.create(&draft()).unwrap();
    behind.blocks[0].id = id;
    receive(&mut windows, &behind, &reading(185.0), None);
    assert!(windows.blocks.is_empty());
}

#[test]
fn concurrent_edits_converge() {
    let mut mac = State::default();
    let id = mac.create(&draft()).unwrap().id;
    let mut windows = mac.clone();
    mac.update(id, 1, &named("A", &["a.example"])).unwrap();
    windows.update(id, 1, &named("B", &["b.example"])).unwrap();
    for _ in 0..3 {
        let sent = mac.clone();
        receive(&mut mac, &windows, &reading(0.0), None);
        receive(&mut windows, &sent, &reading(0.0), None);
    }
    assert_eq!(mac.record(id), windows.record(id));
}

#[test]
fn another_device_cannot_end_or_weaken_an_active_block() {
    let (mut state, id) = active();
    let before = state.clone();

    // It says that the block ended, was deleted or never started.
    let mut ended = state.clone();
    ended.blocks[0].activation = None;
    ended.blocks[0].revision = 99;
    receive(&mut state, &ended, &reading(0.0), Some(EPOCH));
    ended.delete(id, 99).unwrap();
    receive(&mut state, &ended, &reading(0.0), Some(EPOCH));
    assert_eq!(state, before);

    // It has shorter waits, fewer rules and a finished request.
    let mut weaker = before.clone();
    let mut draft = named("Focus", &["other.example"]);
    draft.full_unlock_delay = 60.0;
    draft.rules.allowed_domains = vec!["example.com".to_owned()];
    weaker.blocks[0].draft = draft.clone();
    let activation = weaker.blocks[0].activation.as_mut().unwrap();
    activation.frozen_draft = draft;
    activation.accumulated_elapsed = 1e6;
    weaker
        .request(RequestKind::FullUnlock, id, &reading(0.0))
        .unwrap();
    weaker.blocks[0]
        .activation
        .as_mut()
        .unwrap()
        .pending_request
        .as_mut()
        .unwrap()
        .requested_at_elapsed = 0.0;
    receive(&mut state, &weaker, &reading(0.0), Some(EPOCH));
    let record = state.record(id).unwrap();
    assert_eq!(record.draft.full_unlock_delay, 180.0);
    assert!(record.draft.rules.allowed_domains.is_empty());
    assert_eq!(
        state.effective_restrictions().blocked_domains,
        ["example.com", "other.example"]
    );
    assert_eq!(
        record.phase(),
        Phase::WaitingForFullUnlock {
            remaining: 180.0,
            natural_end_remaining: None
        }
    );

    // A stamp for another request proves nothing.
    let mut forged = weaker.clone();
    let wrong = StampTarget {
        block: id,
        activation: Id::new_random(),
        request: None,
    };
    let activation = forged.blocks[0].activation.as_mut().unwrap();
    activation.stamp = Some(stamp(&wrong, EPOCH - 1e6));
    activation.pending_request.as_mut().unwrap().stamp = activation.stamp.clone();
    receive(&mut state, &forged, &reading(0.0), Some(EPOCH));
    assert!(is_active(&state, id));
}

#[test]
fn a_device_that_was_away_uses_the_proven_time_of_the_request() {
    let (mut mac, id) = active();
    stamp_all(&mut mac, EPOCH);
    let mut windows = State::default();
    receive(&mut windows, &mac, &reading(0.0), Some(EPOCH));

    mac.request(RequestKind::FullUnlock, id, &reading(100.0))
        .unwrap();
    stamp_all(&mut mac, EPOCH + 101.0);

    // Windows was off, so its own counter moved only 5 seconds.
    let late = reading_on(200.0, 5.0, "boot-b");
    assert!(receive(&mut windows, &mac, &late, None));
    assert!(is_active(&windows, id));
    receive(&mut windows, &mac, &late, Some(EPOCH + 280.0));
    assert_eq!(
        windows.record(id).unwrap().phase(),
        Phase::WaitingForFullUnlock {
            remaining: 1.0,
            natural_end_remaining: None
        }
    );
    receive(&mut windows, &mac, &late, Some(EPOCH + 281.0));
    // The proven time was already used once; the local clock counts the rest.
    assert!(is_active(&windows, id));
    windows.advance(&reading_on(201.0, 6.0, "boot-b"));
    assert!(!is_active(&windows, id));

    // A device that is behind cannot start the ended activation again.
    receive(&mut windows, &mac, &reading_on(202.0, 7.0, "boot-b"), None);
    assert!(!is_active(&windows, id));
}

#[test]
fn break_requests_and_cancellations_sync_once() {
    let (mut mac, id) = active();
    let mut windows = State::default();
    receive(&mut windows, &mac, &reading(0.0), None);
    mac.request(RequestKind::BreakAccess, id, &reading(1.0))
        .unwrap();
    let waiting = mac.clone();
    receive(&mut windows, &mac, &reading(1.0), None);
    assert!(windows.record(id).unwrap().phase().can_cancel_break());

    windows.cancel_break_request(id, &reading(2.0)).unwrap();
    receive(&mut mac, &windows, &reading(2.0), None);
    assert_eq!(mac.record(id).unwrap().phase().kind(), 1);
    // An old copy does not ask for it again.
    receive(&mut windows, &waiting, &reading(3.0), None);
    assert_eq!(windows.record(id).unwrap().phase().kind(), 1);
}

#[test]
fn rules_added_on_both_devices_are_kept_on_both() {
    let (mut mac, id) = active();
    let mut windows = State::default();
    receive(&mut windows, &mac, &reading(0.0), None);
    let revision = mac.record(id).unwrap().revision;
    let mut more = draft();
    more.rules = rules(&["example.com", "mac.example"]);
    mac.update(id, revision, &more).unwrap();
    more.rules = rules(&["example.com", "windows.example"]);
    windows
        .update(id, windows.record(id).unwrap().revision, &more)
        .unwrap();
    let sent = mac.clone();
    receive(&mut mac, &windows, &reading(1.0), None);
    receive(&mut windows, &sent, &reading(1.0), None);
    for state in [&mac, &windows] {
        assert_eq!(
            state.effective_restrictions().blocked_domains,
            ["example.com", "mac.example", "windows.example"]
        );
    }
}

#[test]
fn signed_time_counts_time_when_the_computer_was_off() {
    let (mut state, id) = active();
    let sample = |sent: ClockReading, unix: f64| SignedSample {
        sent,
        lower: unix - 1.0,
        upper: unix + 1.0,
    };
    state.advance(&reading(10.0));
    state.credit(&reading(10.0), &sample(reading(9.0), EPOCH + 9.0));
    state
        .request(RequestKind::FullUnlock, id, &reading(10.0))
        .unwrap();

    // Off for 100 seconds. The restart itself adds nothing.
    let started = reading_on(110.0, 3.0, "boot-b");
    state.advance(&started);
    assert_eq!(
        state
            .record(id)
            .unwrap()
            .activation
            .as_ref()
            .unwrap()
            .accumulated_elapsed,
        10.0
    );
    state.credit(&started, &sample(started.clone(), EPOCH + 110.0));
    assert_eq!(
        state
            .record(id)
            .unwrap()
            .activation
            .as_ref()
            .unwrap()
            .accumulated_elapsed,
        108.0
    );
    // An older sample never takes time away.
    state.credit(&started, &sample(started.clone(), EPOCH));
    assert_eq!(
        state
            .record(id)
            .unwrap()
            .activation
            .as_ref()
            .unwrap()
            .accumulated_elapsed,
        108.0
    );
}
