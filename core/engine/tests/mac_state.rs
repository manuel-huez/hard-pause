//! State saved by the Mac service 0.2.41, the last one that was written in Swift. An update
//! must keep its plans, its waits and its Screen Time protection.

use std::collections::HashMap;

use hard_pause_engine::engine::StateStorage as _;
use hard_pause_engine::screen_time::{ScreenTimeStorage as _, SealedScreenTimeStore, StoredPhase};
use hard_pause_engine::store::memory::{MemoryFiles, MemorySecrets};
use hard_pause_engine::store::{ProtectedFile, SecretItem, StateFile, StateStore};
use hard_pause_engine::{AppleDate, ClockReading, Error, Phase, ProtectionStatus};

const KEY: [u8; 32] = [7; 32];

struct File(Vec<u8>);

impl StateFile for File {
    fn read(&self, _: usize) -> Result<Option<Vec<u8>>, Error> {
        Ok(Some(self.0.clone()))
    }

    fn write_atomic(&mut self, data: &[u8]) -> Result<(), Error> {
        self.0 = data.to_vec();
        Ok(())
    }
}

fn secrets(anchor: Option<&[u8]>) -> MemorySecrets {
    let secrets = MemorySecrets::default();
    let mut items = secrets.items.borrow_mut();
    items.insert(SecretItem::MasterKey, KEY.to_vec());
    items.insert(SecretItem::CommittedMarker, vec![1]);
    if let Some(anchor) = anchor {
        items.insert(SecretItem::Anchor, anchor.to_vec());
    }
    drop(items);
    secrets
}

/// The clock `elapsed` seconds after the plans started, in the same start of the Mac. The
/// state was saved after 30 s.
fn at(elapsed: f64) -> ClockReading {
    ClockReading {
        wall_time: AppleDate::from_unix_seconds(1_700_000_000.0 + elapsed),
        continuous_time: elapsed,
        boot_identifier: Some("boot-a".to_owned()),
    }
}

#[test]
fn keeps_plans_and_their_waits() {
    let files = MemoryFiles::default();
    files.contents.borrow_mut().files = HashMap::from([(
        ProtectedFile::Primary,
        include_bytes!("fixtures/mac-0.2.41/state-v2.json").to_vec(),
    )]);
    let secrets = secrets(Some(include_bytes!("fixtures/mac-0.2.41/anchor.json")));
    let mut store = StateStore::new(secrets, files);
    let mut state = store.load().unwrap();
    state.advance(&at(40.0));
    // Saved in the format of this version, and read once more.
    store.save(&state).unwrap();
    let state = store.load().unwrap();
    let snapshot = state.snapshot(None, ProtectionStatus::unavailable());
    let phase = |name: &str| {
        let block = snapshot.blocks.iter().find(|it| it.draft.name == name);
        block.unwrap().phase.clone()
    };
    let active = Phase::Active {
        natural_end_remaining: None,
    };
    assert_eq!(phase("Active"), active);
    assert_eq!(phase("Strict"), active);
    assert_eq!(phase("Inactive"), Phase::Inactive {});
    assert_eq!(
        phase("Break"),
        Phase::WaitingForBreak {
            remaining: 20.0,
            natural_end_remaining: None
        }
    );
    assert_eq!(
        phase("Unlock"),
        Phase::WaitingForFullUnlock {
            remaining: 140.0,
            natural_end_remaining: None
        }
    );
    assert_eq!(
        snapshot.effective_restrictions.blocked_domains,
        [
            "active.example",
            "break.example",
            "strict.example",
            "unlock.example"
        ]
    );
}

#[test]
fn keeps_screen_time_protection_and_its_wait() {
    let load = |data: &[u8]| {
        let mut store = SealedScreenTimeStore::new(secrets(None), File(data.to_vec()));
        let state = store.load().unwrap();
        store.save(&state).unwrap();
        assert_eq!(store.load().unwrap(), state);
        state
    };
    let active = load(include_bytes!(
        "fixtures/mac-0.2.41/screen-time-active.json"
    ));
    assert_eq!(active.phase, StoredPhase::Active);
    assert_eq!(
        active.credential_id.unwrap().to_string().to_lowercase(),
        "0a1b2c3d-0000-4000-8000-000000000001"
    );
    let waiting = load(include_bytes!(
        "fixtures/mac-0.2.41/screen-time-waiting.json"
    ));
    assert_eq!(waiting.phase, StoredPhase::WaitingForFullUnlock);
    assert_eq!(waiting.remaining_delay(), Some(3_000.0));
}
