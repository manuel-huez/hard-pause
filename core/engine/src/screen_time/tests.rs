use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use super::engine::ScreenTimeResult;
use super::*;
use crate::engine::Clock;
use crate::model::{
    AppleDate, BlockSnapshot, ClockReading, Draft, EffectiveRestrictions, Id, Phase,
    ProtectionMode, ProtectionStatus, Snapshot,
};
use crate::store::{SecretItem, SecretStore, StateFile};
use crate::Error;

#[derive(Clone, Default)]
struct Store(Rc<RefCell<ScreenTimeState>>);

impl ScreenTimeStorage for Store {
    fn load(&mut self) -> Result<ScreenTimeState, Error> {
        Ok(self.0.borrow().clone())
    }

    fn save(&mut self, state: &ScreenTimeState) -> Result<(), Error> {
        state
            .validate()
            .map_err(|error| Error::StateWriteFailed(error.to_string()))?;
        *self.0.borrow_mut() = state.clone();
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Vault(Rc<RefCell<Codes>>);

type Codes = (HashMap<Id, Passcode>, Option<Passcode>);

impl PasscodeVault for Vault {
    fn save(&mut self, id: Id, passcode: &Passcode) -> ScreenTimeResult {
        self.0.borrow_mut().0.insert(id, passcode.clone());
        Ok(())
    }
    fn read(&self, id: Id) -> ScreenTimeResult<Option<Passcode>> {
        Ok(self.0.borrow().0.get(&id).cloned())
    }
    fn delete(&mut self, id: Id) -> ScreenTimeResult {
        self.0.borrow_mut().0.remove(&id);
        Ok(())
    }
    fn is_empty(&self) -> ScreenTimeResult<bool> {
        Ok(self.0.borrow().0.is_empty())
    }
    fn save_last_released(&mut self, passcode: &Passcode) -> ScreenTimeResult {
        self.0.borrow_mut().1 = Some(passcode.clone());
        Ok(())
    }
    fn read_last_released(&self) -> ScreenTimeResult<Option<Passcode>> {
        Ok(self.0.borrow().1.clone())
    }
}

#[derive(Clone, Default)]
struct TestClock(Rc<Cell<f64>>);

impl Clock for TestClock {
    fn read(&self) -> ClockReading {
        ClockReading {
            wall_time: AppleDate(0.0),
            continuous_time: self.0.get(),
            boot_identifier: Some("boot".to_owned()),
        }
    }
}

type TestEngine = ScreenTimeEngine<Store, Vault, TestClock>;

fn engine() -> (TestEngine, Store, Vault, TestClock) {
    let (store, vault, clock) = (Store::default(), Vault::default(), TestClock::default());
    let engine = ScreenTimeEngine::new(store.clone(), vault.clone(), clock.clone()).unwrap();
    (engine, store, vault, clock)
}

fn snapshot(domains: &[&str]) -> Snapshot {
    let blocks = if domains.is_empty() {
        Vec::new()
    } else {
        vec![BlockSnapshot {
            id: Id::new_random(),
            revision: 1,
            draft: Draft {
                name: "Plan".to_owned(),
                protection_mode: ProtectionMode::SoftLock,
                rules: serde_json::from_value(serde_json::json!({
                    "blockedDomains": domains,
                    "blockedAdultDomains": [],
                    "blockedURLPatterns": [],
                    "blocksAdultWebsites": false,
                }))
                .unwrap(),
                break_delay: 60.0,
                break_duration: 60.0,
                full_unlock_delay: 60.0,
                elapsed_duration: None,
            },
            phase: Phase::Active {
                natural_end_remaining: None,
            },
        }]
    };
    Snapshot {
        generated_at: None,
        blocks,
        effective_restrictions: EffectiveRestrictions::default(),
        protection: ProtectionStatus::new("19", true, Some(AppleDate(1.0)), &[], None, None),
    }
}

fn configuration(delay: f64) -> Configuration {
    Configuration {
        full_unlock_delay: delay,
        enables_adult_filter: true,
        filter_was_already_enabled: false,
        share_across_devices_verified: None,
        keeps_code_for_legacy_plans: None,
    }
}

fn operation(id: Id) -> OperationRequest {
    OperationRequest {
        operation_id: id,
        share_across_devices_verified: None,
    }
}

fn set_up(engine: &mut TestEngine, delay: f64, plans: &Snapshot) -> Passcode {
    let credential = engine
        .handle(
            &ScreenTimeRequest::BeginSetup(configuration(delay)),
            &snapshot(&[]),
        )
        .credential
        .unwrap();
    let resumed = engine.handle(
        &ScreenTimeRequest::ResumeSetup(operation(credential.operation_id)),
        &snapshot(&[]),
    );
    assert_eq!(resumed.credential.as_ref(), Some(&credential));
    let reply = engine.handle(
        &ScreenTimeRequest::CompleteSetup(operation(credential.operation_id)),
        plans,
    );
    assert_eq!(reply.screen_time.unwrap().phase, PublicPhase::Active);
    credential.passcode
}

fn error(reply: ScreenTimeReply) -> String {
    reply.error.unwrap().code
}

#[test]
fn the_code_leaves_only_after_the_wait_and_is_kept() {
    let (mut engine, _, vault, clock) = engine();
    let plans = snapshot(&["example.com"]);
    let passcode = set_up(&mut engine, 3600.0, &plans);
    engine.handle(&ScreenTimeRequest::RequestEnd, &plans);
    clock.0.set(3599.0);
    let none = snapshot(&[]);
    let release = ScreenTimeRequest::BeginRelease;
    assert_eq!(error(engine.handle(&release, &none)), "release_not_ready");
    clock.0.set(3600.0);
    assert_eq!(
        error(engine.handle(&release, &plans)),
        "normal_protection_active"
    );
    let credential = engine.handle(&release, &none).credential.unwrap();
    assert_eq!(credential.passcode, passcode);
    assert!(engine.require_no_transition().is_err());
    // A crash after the vault moved the code must not strand the state.
    assert_eq!(
        error(engine.handle(
            &ScreenTimeRequest::CompleteRelease(operation(Id::new_random())),
            &none
        )),
        "operation_mismatch"
    );
    let done = engine.handle(
        &ScreenTimeRequest::CompleteRelease(operation(credential.operation_id)),
        &none,
    );
    assert_eq!(done.screen_time.unwrap().phase, PublicPhase::Inactive);
    assert!(vault.is_empty().unwrap());
    let last = engine.handle(&ScreenTimeRequest::LastCode, &none).last_code;
    assert_eq!(last, Some(passcode));
}

#[test]
fn zero_delay_protection_ends_with_its_last_plan() {
    let (mut engine, _, _, _) = engine();
    let plans = snapshot(&["example.com"]);
    set_up(&mut engine, 0.0, &plans);
    assert_eq!(
        error(engine.handle(&ScreenTimeRequest::RequestEnd, &plans)),
        "invalid_request"
    );
    engine.tick(&plans);
    assert!(engine.is_active_for_lockdown());
    engine.tick(&snapshot(&[]));
    assert!(!engine.is_active_for_lockdown());
    let status = engine.handle(&ScreenTimeRequest::Status, &snapshot(&[]));
    assert_eq!(
        status.screen_time.unwrap().phase,
        PublicPhase::ReadyForRelease
    );
}

#[test]
fn website_sync_claims_before_it_writes_and_rejects_late_replies() {
    let (mut engine, _, _, _) = engine();
    let plans = snapshot(&["a.example", "b.example"]);
    set_up(&mut engine, 0.0, &plans);
    let claim = |domains: &[&str]| {
        ScreenTimeRequest::ClaimWebsites(WebsiteSyncClaim {
            domains: domains.iter().map(|d| (*d).to_owned()).collect(),
            allowed_domains: Vec::new(),
            expected_domains: vec!["a.example".to_owned(), "b.example".to_owned()],
            expected_allowed_domains: Vec::new(),
        })
    };
    let first = engine
        .handle(&claim(&["b.example"]), &plans)
        .website_sync
        .unwrap();
    let second = engine
        .handle(&claim(&["b.example"]), &plans)
        .website_sync
        .unwrap();
    assert_ne!(first.operation_id, second.operation_id);
    assert_eq!(second.mirrored.restricted, ["b.example"]);
    assert_eq!(
        engine.require_no_transition(),
        Err(ScreenTimeError::WebsiteSyncPending)
    );
    let completion = |id: Option<Id>, verified: &[&str]| {
        ScreenTimeRequest::CompleteWebsites(WebsiteSyncCompletion {
            operation_id: id.unwrap(),
            verified_domains: verified.iter().map(|d| (*d).to_owned()).collect(),
            verified_allowed_domains: Vec::new(),
            mirrored_domains: vec!["b.example".to_owned()],
            mirrored_allowed_domains: Vec::new(),
        })
    };
    let all = ["a.example", "b.example"];
    let late = engine.handle(&completion(first.operation_id, &all), &plans);
    assert_eq!(error(late), "operation_mismatch");
    let partial = engine.handle(&completion(second.operation_id, &["b.example"]), &plans);
    assert_eq!(error(partial), "invalid_request");
    let done = engine.handle(&completion(second.operation_id, &all), &plans);
    assert!(!done.screen_time.unwrap().website_sync_pending);
    engine.set_filter(Some(WebFilter {
        enabled: true,
        denied: BTreeSet::from(["a.example".to_owned()]),
        allowed: BTreeSet::new(),
    }));
    let status = engine.handle(&ScreenTimeRequest::Status, &plans);
    assert_eq!(status.screen_time.unwrap().drift, Some(true));
    engine.set_filter(None);
    let status = engine.handle(&ScreenTimeRequest::Status, &plans);
    assert_eq!(status.screen_time.unwrap().drift, None);
}

#[test]
fn targets_drop_covered_subdomains_and_keep_only_needed_exceptions() {
    let mut snap = snapshot(&["example.com", "www.example.com", "news.org"]);
    let mut video = snapshot(&["video.net", "a.video.net"]).blocks.remove(0);
    video.draft.rules.allowed_domains = vec!["a.video.net".to_owned()];
    let mut ignored = snapshot(&["ignored.com"]).blocks.remove(0);
    ignored.phase = Phase::Inactive {};
    snap.blocks.extend([video, ignored]);
    let targets = WebsiteTargets::from_snapshot(&snap);
    assert_eq!(targets.restricted, ["example.com", "news.org", "video.net"]);
    // a.video.net overlaps the restricted parent, so Apple's rule drops it.
    assert!(targets.allowed.is_empty());

    // b.y.com is allowed but blocked by nothing, so it is not an exception.
    let mut snap = snapshot(&["x.com", "a.y.com"]);
    snap.blocks[0].draft.rules.allowed_domains = vec!["b.y.com".to_owned()];
    assert!(WebsiteTargets::from_snapshot(&snap).allowed.is_empty());
}

/// The state that the Swift service of 0.2.41 saves.
#[test]
fn reads_the_state_of_installed_macs() {
    let state: ScreenTimeState = serde_json::from_str(
            r#"{"accumulatedElapsed":0,"configuration":{"enablesAdultFilter":true,"filterWasAlreadyEnabled":true,"fullUnlockDelay":0,"keepsCodeForLegacyPlans":true,"shareAcrossDevicesVerified":true},"confirmedWebsiteTargets":{"allowed":[],"restricted":["example.com"]},"credentialID":"6F9619FF-8B86-D011-B42D-00C04FC964FF","hasUsedPlan":true,"mirroredAllowedDomains":[],"mirroredDomains":["example.com"],"pendingWebsiteSync":{"operationID":"6F9619FF-8B86-D011-B42D-00C04FC964FE","targets":{"allowed":[],"restricted":["example.com"]},"writer":{"processID":1,"startedAtMicroseconds":2,"startedAtSeconds":3}},"phase":"active","schemaVersion":1}"#,
        )
        .unwrap();
    state.validate().unwrap();
    let mut plan = snapshot(&["example.com"]).blocks.remove(0);
    plan.draft.rules.blocked_domains.clear();
    assert!(state.depends_on(&plan));
}

#[derive(Default)]
struct Secrets(HashMap<SecretItem, Vec<u8>>);

impl SecretStore for Secrets {
    fn read(&self, item: SecretItem) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.0.get(&item).cloned())
    }
    fn write(&mut self, item: SecretItem, value: &[u8]) -> Result<(), Error> {
        self.0.insert(item, value.to_vec());
        Ok(())
    }
}

#[derive(Default)]
struct File(Option<Vec<u8>>);

impl StateFile for File {
    fn read(&self, _: usize) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.0.clone())
    }
    fn write_atomic(&mut self, data: &[u8]) -> Result<(), Error> {
        self.0 = Some(data.to_vec());
        Ok(())
    }
}

#[test]
fn a_missing_state_file_fails_closed() {
    let mut store = SealedScreenTimeStore::new(Secrets::default(), File::default());
    assert_eq!(store.load().unwrap(), ScreenTimeState::default());
    let state = ScreenTimeState::start(configuration(0.0), StoredPhase::Active);
    store.save(&state).unwrap();
    assert_eq!(store.load().unwrap(), state);
    store.file.0 = None;
    assert!(store.load().is_err());
    assert!(store.save(&ScreenTimeState::default()).is_err());
}
