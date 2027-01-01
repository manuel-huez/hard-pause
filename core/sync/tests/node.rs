//! Two nodes on this computer: pairing, sync and removal over the real encrypted link.

use std::net::SocketAddr;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use hard_pause_engine::signed_time::{Proof, SignedSample, Stamp};
use hard_pause_engine::sync::{PairingStage, PeerState, SyncRequest, SyncStatus};
use hard_pause_engine::{
    AppleDate, ClockReading, Draft, Id, ProtectionMode, RequestKind, Rules, State,
};
use hard_pause_sync::node::{Node, NodeConfig, CONFIRMED_THERE};
use hard_pause_sync::time::TimeSource;

/// Signs with a fixed time, and knows only stamps over the same nonce.
struct FixedTime(f64);

impl TimeSource for FixedTime {
    fn sample(&self, sent: ClockReading) -> Option<SignedSample> {
        Some(SignedSample {
            sent,
            lower: self.0,
            upper: self.0,
        })
    }

    fn stamp(&self, nonce: &[u8; 32]) -> Option<Stamp> {
        Some(Stamp {
            proofs: vec![Proof {
                server: format!("{nonce:?}"),
                response: self.0.to_string(),
            }],
        })
    }

    fn verify(&self, stamp: &Stamp, nonce: &[u8; 32]) -> Option<f64> {
        let proof = stamp.proofs.first()?;
        (proof.server == format!("{nonce:?}")).then(|| proof.response.parse().ok())?
    }
}

struct Device {
    node: Node,
    state: State,
    saved: Option<Vec<u8>>,
    disk_fails: bool,
    logs: Receiver<String>,
}

fn reading() -> ClockReading {
    ClockReading {
        wall_time: AppleDate(1_000.0),
        continuous_time: 1.0,
        boot_identifier: Some("boot".to_owned()),
    }
}

fn status(looking: bool) -> SyncRequest {
    SyncRequest::SyncStatus { looking }
}

impl Device {
    fn start(
        name: &str,
        platform: &str,
        unix: f64,
        saved: Option<Vec<u8>>,
        changes: &SyncSender<()>,
    ) -> Self {
        let (log, logs) = mpsc::channel();
        let config = NodeConfig {
            name: name.to_owned(),
            platform: platform.to_owned(),
            version: format!("{platform} version"),
            saved: saved.clone(),
            discovery: false,
            log: Box::new(move |message| {
                println!("{message}");
                let _ = log.send(message.to_owned());
            }),
        };
        let node = Node::start(config, FixedTime(unix)).unwrap();
        node.watch(changes.clone());
        Self {
            node,
            state: State::default(),
            saved,
            disk_fails: false,
            logs,
        }
    }

    fn logs(&self, line: &str) {
        while self.logs.recv_timeout(LIMIT).expect(line) != line {}
    }

    fn tick(&mut self) {
        self.state.advance(&reading());
        let result = self.node.exchange(&self.state, &reading(), false);
        if let Some(state) = result.state.filter(|_| !self.disk_fails) {
            state.validate_for_persistence().unwrap();
            self.state = state;
        }
        if let Some(save) = result.save {
            self.saved = Some(save);
            self.node.saved();
        }
    }

    fn status(&self) -> SyncStatus {
        self.node.handle(&status(true)).unwrap()
    }

    fn address(&self) -> Option<SocketAddr> {
        Some(SocketAddr::from(([127, 0, 0, 1], self.node.port()?)))
    }
}

const LIMIT: Duration = Duration::from_secs(20);

/// Ticks the devices after each change of a node until `done`.
fn until(
    changes: &Receiver<()>,
    devices: &mut [&mut Device],
    what: &str,
    done: impl Fn(&[&mut Device]) -> bool,
) {
    let deadline = Instant::now() + LIMIT;
    while !done(devices) {
        for device in devices.iter_mut() {
            device.tick();
        }
        if done(devices) {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(changes.recv_timeout(left).is_ok(), "timed out: {what}");
    }
}

fn introduce(left: &Device, right: &Device) {
    left.node
        .found(right.status().device, right.address().unwrap());
    right
        .node
        .found(left.status().device, left.address().unwrap());
}

fn stage(device: &Device) -> Option<PairingStage> {
    device.status().pairing.map(|pairing| pairing.stage)
}

fn draft(name: &str) -> Draft {
    Draft {
        name: name.to_owned(),
        rules: Rules::normalized(
            vec!["example.com".to_owned()],
            Vec::new(),
            false,
            Vec::new(),
            false,
        ),
        protection_mode: ProtectionMode::SoftLock,
        break_delay: 60.0,
        full_unlock_delay: 180.0,
        break_duration: 60.0,
        elapsed_duration: None,
    }
}

fn is_active(device: &Device, id: Id) -> bool {
    device
        .state
        .record(id)
        .is_some_and(|block| block.activation.is_some())
}

#[test]
fn devices_pair_sync_reconnect_and_part() {
    const START: f64 = 1_800_000_000.0;
    let (changed, changes) = mpsc::sync_channel(1);
    let mut mac = Device::start("Mac\n", "mac", START, None, &changed);
    let mut windows = Device::start("DESKTOP", "windows", START, None, &changed);
    let mac_plan = mac.state.create(&draft("Mac plan")).unwrap().id;
    let windows_plan = windows.state.create(&draft("Windows plan")).unwrap().id;
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "listeners",
        |devices| devices.iter().all(|device| device.address().is_some()),
    );
    introduce(&mac, &windows);
    assert_eq!(windows.status().nearby[0].name, "Mac");

    // A cancelled pairing leaves nothing behind.
    let windows_id = windows.status().device.id;
    let begin = SyncRequest::BeginPairing {
        id: windows_id.clone(),
    };
    mac.node.handle(&begin).unwrap();
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "codes",
        |devices| {
            devices
                .iter()
                .all(|device| stage(device) == Some(PairingStage::Compare))
        },
    );
    windows.node.handle(&SyncRequest::CancelPairing).unwrap();
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "cancel",
        |devices| stage(devices[0]) == Some(PairingStage::Failed) && stage(devices[1]).is_none(),
    );
    mac.node.handle(&SyncRequest::CancelPairing).unwrap();

    mac.node.handle(&begin).unwrap();
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "codes again",
        |devices| {
            devices
                .iter()
                .all(|device| stage(device) == Some(PairingStage::Compare))
        },
    );
    let code = mac.status().pairing.unwrap().code.unwrap();
    assert_eq!(code.len(), 6);
    assert_eq!(windows.status().pairing.unwrap().code.unwrap(), code);
    mac.node.handle(&SyncRequest::ConfirmPairing).unwrap();
    // One confirmation is not enough.
    windows.logs(CONFIRMED_THERE);
    assert_eq!(stage(&mac), Some(PairingStage::Confirmed));
    assert_eq!(stage(&windows), Some(PairingStage::Compare));
    assert!(mac.status().peers.is_empty() && windows.status().peers.is_empty());
    windows.node.handle(&SyncRequest::ConfirmPairing).unwrap();
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "first sync",
        |devices| {
            devices.iter().all(|device| {
                device.state.blocks.len() == 2
                    && device.status().peers[0].state == PeerState::Synced
            })
        },
    );
    assert!(mac.status().nearby.is_empty());
    let version = windows.status().peers[0].device.version.clone();
    assert_eq!(version.as_deref(), Some("mac version"));

    // A change that arrives while the disk fails is saved when the disk works again.
    let revision = mac.state.record(mac_plan).unwrap().revision;
    mac.state
        .update(mac_plan, revision, &draft("New name"))
        .unwrap();
    let has_new_name =
        |device: &Device| device.state.record(mac_plan).unwrap().draft.name == "New name";
    windows.disk_fails = true;
    mac.tick();
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "received change",
        |devices| devices[0].status().peers[0].state == PeerState::Synced,
    );
    windows.tick();
    assert!(!has_new_name(&windows));
    windows.disk_fails = false;
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "saved change",
        |devices| has_new_name(devices[1]),
    );

    let revision = mac.state.record(mac_plan).unwrap().revision;
    mac.state.activate(mac_plan, revision, &reading()).unwrap();
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "start",
        |devices| is_active(devices[1], mac_plan),
    );
    mac.state
        .request(RequestKind::FullUnlock, mac_plan, &reading())
        .unwrap();
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "request",
        |devices| {
            devices[1].status().peers[0].waiting_block_ids == [mac_plan]
                && devices[1].state.record(mac_plan).unwrap().phase().kind() == 3
        },
    );

    // Windows was off and comes back 200 signed seconds later: the 180 second wait is over.
    let (saved, state) = (windows.saved.take(), windows.state.clone());
    until(&changes, &mut [&mut mac], "stamps", |devices| {
        devices[0].state.missing_stamps().is_empty()
    });
    drop(windows);
    until(&changes, &mut [&mut mac], "away", |devices| {
        devices[0].status().peers[0].state == PeerState::Away
    });
    let mut windows = Device::start("DESKTOP", "windows", START + 200.0, saved, &changed);
    windows.state = state;
    assert_eq!(windows.status().device.id, windows_id);
    assert!(is_active(&windows, mac_plan));
    until(&changes, &mut [&mut windows], "listener", |devices| {
        devices[0].address().is_some()
    });
    introduce(&mac, &windows);
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "proven end",
        |devices| {
            !is_active(devices[1], mac_plan)
                && devices[1].status().peers[0].state == PeerState::Synced
        },
    );
    // The Mac's own signed time says that no time passed, so it still waits.
    assert!(is_active(&mac, mac_plan));

    // The plan is active only on the Mac, and neither device can remove the other.
    let remove_mac = SyncRequest::RemoveDevice {
        id: mac.status().device.id,
    };
    let remove_windows = SyncRequest::RemoveDevice { id: windows_id };
    assert!(mac.node.handle(&remove_windows).is_err());
    assert!(windows.node.handle(&remove_mac).is_err());
    assert_eq!(windows.status().peers.len(), 1);

    // Removing the device after the end keeps every plan.
    mac.state = windows.state.clone();
    until(&changes, &mut [&mut mac, &mut windows], "end", |devices| {
        devices
            .iter()
            .all(|device| device.status().peers[0].removable)
    });
    windows.node.handle(&remove_mac).unwrap();
    until(
        &changes,
        &mut [&mut mac, &mut windows],
        "removal",
        |devices| {
            devices
                .iter()
                .all(|device| device.status().peers.is_empty())
        },
    );
    assert!(mac.state.record(mac_plan).is_some());
    assert!(mac.state.record(windows_plan).is_some());
}
