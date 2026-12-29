mod support;

use hard_pause_engine::store::memory::{MemoryFiles, MemorySecrets};
use hard_pause_engine::store::{
    require_safe_uninstall, Anchor, ProtectedFile, SecretItem, SecretStore, StateStore,
};
use hard_pause_engine::{json, Engine, EngineConfig, Error, RequestKind, State, StateStorage};
use support::{draft, named, reading, CountingNotifier, FakeClock, FakeEnforcer};

type Store = StateStore<MemorySecrets, MemoryFiles>;

fn store() -> (Store, MemorySecrets, MemoryFiles) {
    let secrets = MemorySecrets::default();
    let files = MemoryFiles::default();
    (
        StateStore::new(secrets.clone(), files.clone()),
        secrets,
        files,
    )
}

fn file(files: &MemoryFiles, file: ProtectedFile) -> Option<Vec<u8>> {
    files.contents.borrow().files.get(&file).cloned()
}

fn set_file(files: &MemoryFiles, file: ProtectedFile, data: Option<Vec<u8>>) {
    let mut contents = files.contents.borrow_mut();
    match data {
        Some(data) => contents.files.insert(file, data),
        None => contents.files.remove(&file),
    };
}

fn anchor(secrets: &MemorySecrets) -> Option<Anchor> {
    secrets
        .read(SecretItem::Anchor)
        .unwrap()
        .map(|data| serde_json::from_slice(&data).unwrap())
}

fn unreadable_message(error: Error) -> String {
    match error {
        Error::UnreadableState(message) => message,
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn round_trip_encrypts_and_rotates_backups() {
    let secrets = MemorySecrets::default();
    let files = MemoryFiles::default();
    let mut store = StateStore::with_maximum_backups(secrets.clone(), files.clone(), 2);
    let mut state = State::default();
    for name in ["One", "Two", "Three", "Four"] {
        state
            .create(&named(name, &[&format!("{}.example", name.to_lowercase())]))
            .unwrap();
        store.save(&state).unwrap();
    }

    assert_eq!(store.load().unwrap(), state);
    let primary = file(&files, ProtectedFile::Primary).unwrap();
    assert!(!String::from_utf8_lossy(&primary).contains("one.example"));
    assert!(String::from_utf8_lossy(&primary).contains("hard-pause-aes-256-gcm-v1"));
    assert_eq!(files.contents.borrow().backups.len(), 2);
    assert!(file(&files, ProtectedFile::Pending).is_none());
    assert_eq!(
        anchor(&secrets),
        Some(Anchor {
            current_digest: Some(json::digest(&state).unwrap()),
            pending_digest: None
        })
    );
    assert_eq!(
        secrets.read(SecretItem::CommittedMarker).unwrap(),
        Some(vec![1])
    );
}

#[test]
fn never_committed_store_loads_empty_state() {
    let (mut store, _, _) = store();
    assert_eq!(store.load().unwrap(), State::default());
    assert_eq!(store.load_read_only().unwrap(), State::default());
}

#[test]
fn pending_candidate_without_primary_is_promoted_and_cleared() {
    let (mut store, _, files) = store();
    let mut pending = State::default();
    pending.create(&draft()).unwrap();
    store.save_pending(&pending).unwrap();

    assert_eq!(store.load().unwrap(), pending);
    assert!(file(&files, ProtectedFile::Primary).is_some());
    assert!(file(&files, ProtectedFile::Pending).is_none());
}

#[test]
fn matching_pending_candidate_is_cleared_without_overwriting_primary() {
    let (mut store, _, files) = store();
    let mut state = State::default();
    state.create(&draft()).unwrap();
    store.save(&state).unwrap();
    store.save_pending(&state).unwrap();

    assert_eq!(store.load().unwrap(), state);
    assert!(file(&files, ProtectedFile::Pending).is_none());
    assert!(files.contents.borrow().backups.is_empty());
}

#[test]
fn pending_candidate_replays_after_a_crash_before_the_primary_save() {
    let (mut store, _, files) = store();
    let mut base = State::default();
    let block = base.create(&named("Base", &["base.example"])).unwrap();
    base.activate(block.id, block.revision, &reading(0.0))
        .unwrap();
    store.save(&base).unwrap();

    let mut candidate = base.clone();
    candidate.advance(&reading(10.0));
    candidate
        .request(RequestKind::FullUnlock, block.id, &reading(10.0))
        .unwrap();
    store.save_pending(&candidate).unwrap();

    assert_eq!(store.load().unwrap(), candidate);
    assert!(file(&files, ProtectedFile::Pending).is_none());
    assert_eq!(store.load().unwrap(), candidate);
}

#[test]
fn journal_without_anchor_update_is_discarded() {
    let (mut store, secrets, files) = store();
    let mut state = State::default();
    state.create(&draft()).unwrap();
    store.save(&state).unwrap();
    let committed_anchor = secrets.read(SecretItem::Anchor).unwrap().unwrap();
    let mut candidate = state.clone();
    candidate
        .create(&named("Other", &["other.example"]))
        .unwrap();
    store.save_pending(&candidate).unwrap();
    // The journal reached disk, but the anchor write was lost.
    let mut secrets_handle = secrets.clone();
    secrets_handle
        .write(SecretItem::Anchor, &committed_anchor)
        .unwrap();

    assert_eq!(store.load().unwrap(), state);
    assert!(file(&files, ProtectedFile::Pending).is_none());
}

#[test]
fn rolled_back_primary_is_rejected() {
    let (mut store, _, files) = store();
    let mut old = State::default();
    old.create(&named("Old", &["old.example"])).unwrap();
    store.save(&old).unwrap();
    let old_file = file(&files, ProtectedFile::Primary);
    let mut newer = old.clone();
    newer.create(&named("New", &["new.example"])).unwrap();
    store.save(&newer).unwrap();
    set_file(&files, ProtectedFile::Primary, old_file);

    let message = unreadable_message(store.load().unwrap_err());
    assert!(message.contains("anchor"), "{message}");
}

#[test]
fn missing_anchored_pending_state_is_rejected_without_changes() {
    let (mut store, secrets, files) = store();
    let mut state = State::default();
    state.create(&draft()).unwrap();
    store.save(&state).unwrap();
    let mut candidate = state.clone();
    candidate
        .create(&named("Additional", &["more.example"]))
        .unwrap();
    store.save_pending(&candidate).unwrap();
    set_file(&files, ProtectedFile::Pending, None);
    let primary = file(&files, ProtectedFile::Primary);
    let saved_anchor = anchor(&secrets);

    let message = unreadable_message(store.load_read_only().unwrap_err());
    assert!(message.contains("pending protected state is missing"));
    assert_eq!(file(&files, ProtectedFile::Primary), primary);
    assert_eq!(anchor(&secrets), saved_anchor);
    let message = unreadable_message(store.load().unwrap_err());
    assert!(message.contains("pending protected state is missing"));
}

#[test]
fn read_only_load_rejects_a_journal_that_needs_recovery() {
    let (mut store, _, files) = store();
    let mut state = State::default();
    state.create(&draft()).unwrap();
    store.save_pending(&state).unwrap();
    let before = file(&files, ProtectedFile::Pending);

    assert!(store.load_read_only().is_err());
    assert_eq!(file(&files, ProtectedFile::Pending), before);
}

#[test]
fn changed_payload_and_missing_state_are_rejected_after_commit() {
    let (mut store, _, files) = store();
    let mut state = State::default();
    state.create(&draft()).unwrap();
    store.save(&state).unwrap();

    let mut envelope: serde_json::Value =
        serde_json::from_slice(&file(&files, ProtectedFile::Primary).unwrap()).unwrap();
    envelope["ciphertext"] = serde_json::json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
    set_file(
        &files,
        ProtectedFile::Primary,
        Some(serde_json::to_vec(&envelope).unwrap()),
    );
    unreadable_message(store.load().unwrap_err());

    set_file(&files, ProtectedFile::Primary, None);
    let message = unreadable_message(store.load().unwrap_err());
    assert!(message.contains("missing"));
}

#[test]
fn active_state_without_anchor_is_rejected() {
    let (mut store, secrets, _) = store();
    let mut state = State::default();
    let block = state.create(&draft()).unwrap();
    state
        .activate(block.id, block.revision, &reading(0.0))
        .unwrap();
    store.save(&state).unwrap();
    secrets.items.borrow_mut().remove(&SecretItem::Anchor);

    let message = unreadable_message(store.load().unwrap_err());
    assert!(message.contains("no secret anchor"));
}

#[test]
fn inactive_state_without_anchor_is_anchored_again() {
    let (mut store, secrets, _) = store();
    let mut state = State::default();
    state.create(&draft()).unwrap();
    store.save(&state).unwrap();
    secrets.items.borrow_mut().remove(&SecretItem::Anchor);

    assert_eq!(store.load_read_only().unwrap(), state);
    assert_eq!(anchor(&secrets), None, "read-only loads change nothing");
    assert_eq!(store.load().unwrap(), state);
    assert_eq!(
        anchor(&secrets).unwrap().current_digest,
        Some(json::digest(&state).unwrap())
    );
}

#[test]
fn lost_key_fails_closed() {
    let (mut store, secrets, _) = store();
    let mut state = State::default();
    state.create(&draft()).unwrap();
    store.save(&state).unwrap();
    secrets.items.borrow_mut().remove(&SecretItem::MasterKey);

    let message = unreadable_message(store.load().unwrap_err());
    assert!(message.contains("key is missing"));
}

#[test]
fn failed_primary_write_keeps_the_journal_for_recovery() {
    let (mut store, _, files) = store();
    let mut state = State::default();
    state.create(&draft()).unwrap();
    store.save(&state).unwrap();
    let mut candidate = state.clone();
    candidate.create(&named("Next", &["next.example"])).unwrap();
    store.save_pending(&candidate).unwrap();
    // The backup write, before the primary write, fails.
    files.contents.borrow_mut().write_failures = 1;

    assert!(matches!(
        store.save(&candidate),
        Err(Error::StateWriteFailed(_))
    ));
    assert!(file(&files, ProtectedFile::Pending).is_some());
    assert_eq!(store.load().unwrap(), candidate);
}

/// The first plan of a new installation, such as one from a paired device, when the hosts
/// file cannot be changed at that moment.
#[test]
fn first_commit_finishes_after_enforcement_failed_once() {
    let (store, _, files) = store();
    let mut plans = State::default();
    let block = plans.create(&named("Base", &["base.example"])).unwrap();
    plans
        .activate(block.id, block.revision, &reading(0.0))
        .unwrap();
    let enforcer = FakeEnforcer::default();
    let clock = FakeClock::at(0.0);
    let mut engine = Engine::new(
        store,
        enforcer.clone(),
        clock.clone(),
        CountingNotifier::default(),
        EngineConfig::default(),
    )
    .unwrap();
    enforcer.inner.borrow_mut().apply_failures = 1;
    engine
        .synchronize(|_, _| Some(plans.clone()))
        .unwrap_err();

    clock.set(1.0);
    let status = engine.protection_status();
    assert_eq!(status.issues, []);
    assert!(engine.state().has_active_blocks());
    assert!(file(&files, ProtectedFile::Primary).is_some());
}

#[test]
fn uninstall_requires_inactive_state() {
    let mut state = State::default();
    let block = state.create(&named("Work", &["example.com"])).unwrap();
    require_safe_uninstall(&state).unwrap();
    state
        .activate(block.id, block.revision, &reading(0.0))
        .unwrap();
    assert_eq!(
        require_safe_uninstall(&state),
        Err(Error::Invalid("protection is active for: Work".to_owned()))
    );
}

/// Floats that need the exact parser: the journal digest must survive a re-parse.
#[test]
fn pending_candidate_with_inexact_floats_saves_and_replays() {
    let (mut store, _, _) = store();
    let mut base = State::default();
    let block = base.create(&named("Base", &["base.example"])).unwrap();
    base.activate(block.id, block.revision, &reading(103_593.246_271_968_95))
        .unwrap();
    store.save(&base).unwrap();

    let mut candidate = base.clone();
    candidate.advance(&reading(103_603.246_271_968_95));
    candidate
        .request(
            RequestKind::FullUnlock,
            block.id,
            &reading(103_603.246_271_968_95),
        )
        .unwrap();
    store.save_pending(&candidate).unwrap();
    assert_eq!(store.load().unwrap(), candidate);
    store.save(&candidate).unwrap();
    assert_eq!(store.load().unwrap(), candidate);
}
