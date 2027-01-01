//! The sync node of one device. The protected service calls [`Node::exchange`] every
//! second with its state and commits what comes back. All network and time-server work
//! runs on this node's own threads, so a call never waits for them.

use std::collections::{HashMap, HashSet};
use std::net::{SocketAddr, TcpStream};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use hard_pause_engine::replica::{Replica, StampTarget};
use hard_pause_engine::signed_time::{SignedSample, Stamp};
use hard_pause_engine::{ClockReading, State};
use serde::{Deserialize, Serialize};

use crate::link::{
    self, device_id, Connection, Identity, LinkReader, Message, Purpose, PAIRED_DEVICE_LIMIT,
    PING_INTERVAL, UNKNOWN_DEVICE_LIMIT,
};
use crate::time::TimeSource;
use hard_pause_engine::sync::{
    Device, PairingStage, PairingStatus, PeerState, PeerStatus, SyncReply, SyncRequest, SyncStatus,
};

mod network;
mod pairing;
mod signed_time;

pub use pairing::CONFIRMED_THERE;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const LOOP_INTERVAL: Duration = Duration::from_millis(500);
/// How long one status call keeps this device visible for pairing.
const LOOKING_FOR: Duration = Duration::from_secs(10);
const REDIAL_AFTER: Duration = Duration::from_secs(5);
const MAXIMUM_NAME_BYTES: usize = 64;

pub struct NodeConfig {
    pub name: String,
    pub platform: String,
    pub version: String,
    /// What [`Exchange::save`] returned last.
    pub saved: Option<Vec<u8>>,
    /// Off in tests that connect nodes themselves.
    pub discovery: bool,
    pub log: Box<dyn Fn(&str) + Send + Sync>,
}

#[derive(Default)]
pub struct Exchange {
    /// Commit this state when it is present.
    pub state: Option<State>,
    /// Credit this sample to other waits of the service.
    pub sample: Option<SignedSample>,
    /// Write this to private storage, then call [`Node::saved`].
    pub save: Option<Vec<u8>>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    secret_key: String,
    public_key: String,
    peers: Vec<Peer>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Peer {
    #[serde(flatten)]
    device: Device,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_synced_at: Option<f64>,
}

struct Nearby {
    device: Device,
    addresses: Vec<SocketAddr>,
    next_dial: Instant,
}

struct Local {
    version: u64,
    replica: Replica,
}

struct Link {
    /// Tells a new link of the same device from the one it replaced.
    number: u64,
    events: Sender<Event>,
    acknowledged: u64,
}

struct Pairing {
    status: PairingStatus,
    events: Option<Sender<Event>>,
}

enum Event {
    Remote(Message),
    Closed,
    Publish,
    Unpair,
    Confirm,
    Cancel,
}

#[derive(Default)]
struct TimeWork {
    sampling: bool,
    last_attempt: Option<Instant>,
    last_success: Option<Instant>,
    sample: Option<SignedSample>,
    stamping: HashSet<StampTarget>,
    stamps: Vec<(StampTarget, Stamp)>,
    last_stamp_attempt: Option<Instant>,
    /// The wall clock and the counter at the last call, to notice sleep.
    last_call: Option<(f64, Instant)>,
    was_waiting: bool,
}

struct Inner {
    peers: Vec<Peer>,
    save_due: bool,
    nearby: HashMap<String, Nearby>,
    links: HashMap<String, Link>,
    replicas: HashMap<String, Replica>,
    pairing: Option<Pairing>,
    looking_until: Instant,
    local: Option<Arc<Local>>,
    merge_due: bool,
    needs_signed_time: bool,
    time: TimeWork,
    issue: Option<String>,
    next_link: u64,
    watchers: Vec<SyncSender<()>>,
}

struct Change<'a>(MutexGuard<'a, Inner>);

impl Deref for Change<'_> {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl DerefMut for Change<'_> {
    fn deref_mut(&mut self) -> &mut Inner {
        &mut self.0
    }
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        self.0
            .watchers
            .retain(|watcher| !matches!(watcher.try_send(()), Err(TrySendError::Disconnected(()))));
    }
}

struct Shared {
    identity: Identity,
    device: Device,
    discovery: bool,
    log: Box<dyn Fn(&str) + Send + Sync>,
    time: Box<dyn TimeSource>,
    inner: Mutex<Inner>,
    stopped: AtomicBool,
    incoming: AtomicUsize,
    port: AtomicUsize,
}

pub struct Node {
    shared: Arc<Shared>,
}

impl Drop for Node {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        self.shared.lock().links.clear();
    }
}

impl Node {
    pub fn start(config: NodeConfig, time: impl TimeSource) -> Result<Self, String> {
        let saved = config.saved.as_deref().and_then(|bytes| {
            let saved = Saved::read(bytes);
            if saved.is_none() {
                (config.log)("the saved devices are unreadable; pair them again");
            }
            saved
        });
        let save_due = saved.is_none();
        let (identity, peers) = match saved {
            Some(saved) => saved,
            None => (Identity::generate()?, Vec::new()),
        };
        let shared = Arc::new(Shared {
            device: Device {
                id: device_id(&identity.public),
                name: clean_name(&config.name),
                platform: config.platform,
                version: Some(config.version),
            },
            identity,
            discovery: config.discovery,
            log: config.log,
            time: Box::new(time),
            inner: Mutex::new(Inner {
                peers,
                save_due,
                nearby: HashMap::new(),
                links: HashMap::new(),
                replicas: HashMap::new(),
                pairing: None,
                looking_until: Instant::now(),
                local: None,
                merge_due: false,
                needs_signed_time: false,
                time: TimeWork::default(),
                issue: None,
                next_link: 0,
                watchers: Vec::new(),
            }),
            stopped: AtomicBool::new(false),
            incoming: AtomicUsize::new(0),
            port: AtomicUsize::new(0),
        });
        let worker = shared.clone();
        std::thread::spawn(move || worker.run_network());
        Ok(Self { shared })
    }

    /// Gives the committed state to the paired devices, and returns the state with their
    /// changes and any signed time. `state` must be advanced to `reading`.
    /// `other_wait` is true while the service runs a wait outside `state`.
    pub fn exchange(&self, state: &State, reading: &ClockReading, other_wait: bool) -> Exchange {
        let mut inner = self.shared.lock();
        inner.publish(state);
        let sample = inner.time.sample.take();
        let stamps = std::mem::take(&mut inner.time.stamps);

        let mut candidate = state.clone();
        candidate.assign_missing_ids();
        if let Some(sample) = &sample {
            candidate.credit(reading, sample);
        }
        for (target, stamp) in stamps {
            candidate.attach_stamp(&target, stamp);
        }
        if inner.merge_due || (sample.is_some() && inner.needs_signed_time) {
            inner.merge_due = false;
            let now = sample.as_ref().map(|sample| sample.lower);
            let verify = |stamp: &Stamp, nonce: &[u8; 32]| self.shared.time.verify(stamp, nonce);
            inner.needs_signed_time = false;
            let mut needs_signed_time = false;
            for peer in &inner.peers {
                if let Some(replica) = inner.replicas.get(&peer.device.id) {
                    needs_signed_time |= candidate.merge(replica, reading, now, &verify);
                }
            }
            inner.needs_signed_time = needs_signed_time;
        }
        candidate.advance(reading);
        let changed = candidate != *state;
        // The caller can fail to save the changes, so merge again until `state` has them.
        inner.merge_due |= changed;

        self.shared
            .ask_for_time(&mut inner, &candidate, reading, other_wait);
        Exchange {
            state: changed.then_some(candidate),
            sample,
            save: inner
                .save_due
                .then(|| self.shared.saved(&inner.peers))
                .flatten(),
        }
    }

    /// The last [`Exchange::save`] is on disk.
    pub fn saved(&self) {
        self.shared.lock().save_due = false;
    }

    pub fn handle(&self, request: &SyncRequest) -> Result<SyncStatus, String> {
        let mut inner = self.shared.lock();
        match request {
            SyncRequest::SyncStatus { looking } => {
                if *looking {
                    inner.looking_until = Instant::now() + LOOKING_FOR;
                }
            }
            SyncRequest::BeginPairing { id } => {
                if inner.is_pairing() {
                    return Err("Another device is being paired. Finish that first.".to_owned());
                }
                let nearby = inner
                    .nearby
                    .get(id)
                    .ok_or("That device is no longer on this network.")?;
                let (device, addresses) = (nearby.device.clone(), nearby.addresses.clone());
                inner.pairing = Some(Pairing::connecting(device.clone()));
                let shared = self.shared.clone();
                std::thread::spawn(move || shared.pair_with(&device, &addresses));
            }
            SyncRequest::ConfirmPairing => {
                let pairing = inner
                    .pairing
                    .as_mut()
                    .filter(|pairing| pairing.status.stage == PairingStage::Compare)
                    .ok_or("There is no pairing to confirm.")?;
                pairing.status.stage = PairingStage::Confirmed;
                pairing.send(Event::Confirm);
            }
            SyncRequest::CancelPairing => {
                if let Some(pairing) = inner.pairing.take() {
                    pairing.send(Event::Cancel);
                }
            }
            SyncRequest::RemoveDevice { id } => {
                if !inner.can_remove(id) {
                    return Err(
                        "You can remove a device after the active plans end on both.".to_owned(),
                    );
                }
                if let Some(link) = inner.links.get(id) {
                    let _ = link.events.send(Event::Unpair);
                }
                inner.forget(id);
            }
        }
        Ok(self.shared.status(&inner))
    }

    pub fn reply(&self, request: &SyncRequest) -> SyncReply {
        match self.handle(request) {
            Ok(status) => SyncReply {
                sync: Some(status),
                error: None,
            },
            Err(message) => SyncReply::failure(&message),
        }
    }

    /// Sends to `watcher` when one of this node's threads changed what [`Node::exchange`]
    /// or the status returns, so that the caller can wait for it. A full channel already
    /// holds the news. Ends when the receiver is dropped.
    pub fn watch(&self, watcher: SyncSender<()>) {
        self.shared.lock().watchers.push(watcher);
    }

    /// The port that accepts other devices, once the network is up.
    pub fn port(&self) -> Option<u16> {
        u16::try_from(self.shared.port.load(Ordering::Acquire))
            .ok()
            .filter(|port| *port != 0)
    }

    /// Adds a device as if discovery found it at `address`.
    pub fn found(&self, device: Device, address: SocketAddr) {
        self.shared.found(device, vec![address]);
    }
}

impl Saved {
    fn read(bytes: &[u8]) -> Option<(Identity, Vec<Peer>)> {
        let saved: Self = serde_json::from_slice(bytes).ok()?;
        let identity = Identity {
            secret: BASE64_STANDARD.decode(saved.secret_key).ok()?,
            public: BASE64_STANDARD
                .decode(saved.public_key)
                .ok()?
                .try_into()
                .ok()?,
        };
        (identity.secret.len() == 32).then_some((identity, saved.peers))
    }
}

impl Pairing {
    fn connecting(device: Device) -> Self {
        Self {
            status: PairingStatus {
                device,
                stage: PairingStage::Connecting,
                code: None,
                message: None,
            },
            events: None,
        }
    }

    /// Tells the pairing thread what the user chose.
    fn send(&self, event: Event) {
        if let Some(events) = &self.events {
            let _ = events.send(event);
        }
    }
}

impl Inner {
    /// Makes the committed state the one that links send.
    fn publish(&mut self, state: &State) {
        let replica = Replica::of(state);
        if self
            .local
            .as_ref()
            .is_some_and(|local| local.replica == replica)
        {
            return;
        }
        let version = self.local.as_ref().map_or(1, |local| local.version + 1);
        self.local = Some(Arc::new(Local { version, replica }));
        self.merge_due = true;
        for link in self.links.values() {
            let _ = link.events.send(Event::Publish);
        }
    }

    fn is_pairing(&self) -> bool {
        self.pairing
            .as_ref()
            .is_some_and(|pairing| pairing.status.stage != PairingStage::Failed)
    }

    fn peer_mut(&mut self, id: &str) -> Option<&mut Peer> {
        self.peers.iter_mut().find(|peer| peer.device.id == id)
    }

    /// New rules must keep reaching both devices while a block is active. The last state of
    /// a device that is away can be old, so it does not count.
    fn can_remove(&self, id: &str) -> bool {
        let linked = self.links.contains_key(id);
        let remote = self.replicas.get(id).filter(|_| linked);
        self.local
            .as_ref()
            .is_some_and(|local| !local.replica.has_active_block())
            && !remote.is_some_and(Replica::has_active_block)
    }

    fn forget(&mut self, id: &str) {
        self.peers.retain(|peer| peer.device.id != id);
        self.replicas.remove(id);
        self.save_due = true;
    }

    /// Registers a link to the paired `device` and returns its number. A newer link
    /// replaces an old one, whose device may be gone.
    fn open_link(&mut self, device: Device, events: Sender<Event>) -> Option<u64> {
        let id = device.id.clone();
        let peer = self.peer_mut(&id)?;
        if peer.device != device {
            peer.device = device;
            self.save_due = true;
        }
        self.next_link += 1;
        let number = self.next_link;
        self.links.insert(
            id,
            Link {
                number,
                events,
                acknowledged: 0,
            },
        );
        Some(number)
    }

    fn is_link(&self, id: &str, number: u64) -> bool {
        self.links.get(id).map(|link| link.number) == Some(number)
    }

    fn keep_replica(&mut self, id: &str, replica: Replica) {
        if self.peer_mut(id).is_some() {
            self.replicas.insert(id.to_owned(), replica);
            self.merge_due = true;
        }
    }

    /// Removes the link `number`, unless a newer one replaced it, and notes when it was
    /// last in sync.
    fn close_link(&mut self, id: &str, number: u64) {
        if !self.is_link(id, number) {
            return;
        }
        let was_synced = self.links.remove(id).is_some_and(|link| {
            self.local
                .as_ref()
                .is_some_and(|local| link.acknowledged >= local.version)
        });
        if let Some(peer) = self.peer_mut(id).filter(|_| was_synced) {
            peer.last_synced_at = Some(unix_now());
            self.save_due = true;
        }
    }
}

impl Shared {
    /// A poisoned lock is still used: a panic in one link thread must not stop the service
    /// from exchanging state with the other devices.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The lock for a change on one of the node's own threads: it tells the watchers.
    fn change(&self) -> Change<'_> {
        Change(self.lock())
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn saved(&self, peers: &[Peer]) -> Option<Vec<u8>> {
        serde_json::to_vec(&Saved {
            secret_key: BASE64_STANDARD.encode(&self.identity.secret),
            public_key: BASE64_STANDARD.encode(self.identity.public),
            peers: peers.to_vec(),
        })
        .ok()
    }

    fn status(&self, inner: &Inner) -> SyncStatus {
        let version = inner.local.as_ref().map_or(0, |local| local.version);
        let mut nearby: Vec<Device> = inner
            .nearby
            .values()
            .map(|nearby| nearby.device.clone())
            .filter(|device| inner.peers.iter().all(|peer| peer.device.id != device.id))
            .collect();
        nearby.sort_by(|left, right| (&left.name, &left.id).cmp(&(&right.name, &right.id)));
        SyncStatus {
            device: self.device.clone(),
            peers: inner
                .peers
                .iter()
                .map(|peer| {
                    let id = &peer.device.id;
                    let state = match inner.links.get(id) {
                        Some(link) if link.acknowledged >= version => PeerState::Synced,
                        Some(_) => PeerState::Syncing,
                        None => PeerState::Away,
                    };
                    PeerStatus {
                        device: peer.device.clone(),
                        state,
                        last_synced_at: if state == PeerState::Synced {
                            Some(unix_now())
                        } else {
                            peer.last_synced_at
                        },
                        waiting_block_ids: inner
                            .replicas
                            .get(id)
                            .map(Replica::blocks_waiting_for_unlock)
                            .unwrap_or_default(),
                        removable: inner.can_remove(id),
                    }
                })
                .collect(),
            nearby,
            pairing: inner.pairing.as_ref().map(|pairing| pairing.status.clone()),
            issue: inner.issue.clone(),
        }
    }

    fn hello(&self, purpose: Purpose) -> Message {
        Message::Hello {
            name: self.device.name.clone(),
            platform: self.device.platform.clone(),
            version: self.device.version.clone(),
            purpose,
        }
    }

    fn sync_as_caller(self: &Arc<Self>, mut connection: Connection) {
        if connection.writer.send(&self.hello(Purpose::Sync)).is_err() {
            return;
        }
        if let Ok(Message::Hello {
            name,
            platform,
            version,
            ..
        }) = connection.reader.receive(UNKNOWN_DEVICE_LIMIT)
        {
            let device = Device {
                id: device_id(&connection.remote),
                name: clean_name(&name),
                platform: clean_name(&platform),
                version: version.as_deref().map(clean_name),
            };
            self.run_link(device, connection);
        }
    }

    fn answer(self: &Arc<Self>, stream: TcpStream) {
        let Ok(mut connection) = link::connect(stream, &self.identity, false) else {
            return;
        };
        let Ok(Message::Hello {
            name,
            platform,
            version,
            purpose,
        }) = connection.reader.receive(UNKNOWN_DEVICE_LIMIT)
        else {
            return;
        };
        let device = Device {
            id: device_id(&connection.remote),
            name: clean_name(&name),
            platform: clean_name(&platform),
            version: version.as_deref().map(clean_name),
        };
        let accepted = {
            let mut inner = self.change();
            match purpose {
                Purpose::Sync => inner.peer_mut(&device.id).is_some(),
                Purpose::Pair if inner.is_pairing() => false,
                Purpose::Pair if Instant::now() >= inner.looking_until => false,
                Purpose::Pair => {
                    inner.pairing = Some(Pairing::connecting(device.clone()));
                    true
                }
            }
        };
        if !accepted {
            let _ = connection.writer.send(&Message::Refused);
            return;
        }
        if connection.writer.send(&self.hello(purpose)).is_err() {
            if purpose == Purpose::Pair {
                self.pairing_failed(&device, "The other device did not answer.");
            }
            return;
        }
        match purpose {
            Purpose::Sync => self.run_link(device, connection),
            Purpose::Pair => self.finish_pairing(&device, connection, false),
        }
    }

    fn run_link(self: &Arc<Self>, device: Device, connection: Connection) {
        let id = device.id.clone();
        let Connection {
            reader, mut writer, ..
        } = connection;
        let (sender, events) = mpsc::channel();
        let Some(number) = self.change().open_link(device, sender.clone()) else {
            return;
        };
        read_into(reader, sender, PAIRED_DEVICE_LIMIT);
        let mut sent = 0;
        let mut next_ping = Instant::now() + PING_INTERVAL;
        loop {
            let local = {
                let inner = self.lock();
                if !inner.is_link(&id, number) || self.is_stopped() {
                    return;
                }
                inner.local.clone()
            };
            if let Some(local) = local.filter(|local| local.version != sent) {
                sent = local.version;
                let message = Message::State {
                    version: local.version,
                    replica: local.replica.clone(),
                };
                if writer.send(&message).is_err() {
                    break;
                }
            }
            // Messages that arrive must not delay the ping: the other device needs to hear it.
            let wait = next_ping.saturating_duration_since(Instant::now());
            let sends = match events.recv_timeout(wait) {
                Ok(Event::Remote(Message::State { version, replica })) => {
                    self.change().keep_replica(&id, replica);
                    writer.send(&Message::Received { version })
                }
                Ok(Event::Remote(Message::Received { version })) => {
                    if let Some(link) = self.change().links.get_mut(&id) {
                        link.acknowledged = version;
                    }
                    Ok(())
                }
                Ok(Event::Remote(Message::Unpaired)) => {
                    self.change().forget(&id);
                    break;
                }
                Ok(Event::Unpair) => {
                    if writer.send(&Message::Unpaired).is_err() {
                        (self.log)("the removed device was not reached; remove this device there");
                    }
                    break;
                }
                Ok(Event::Remote(_) | Event::Publish | Event::Confirm | Event::Cancel) => Ok(()),
                Err(RecvTimeoutError::Timeout) => {
                    next_ping = Instant::now() + PING_INTERVAL;
                    writer.send(&Message::Ping)
                }
                Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => break,
            };
            if sends.is_err() {
                break;
            }
        }
        self.change().close_link(&id, number);
    }
}

fn read_into(mut reader: LinkReader, events: Sender<Event>, limit: usize) {
    std::thread::spawn(move || loop {
        let event = match reader.receive(limit) {
            Ok(message) => Event::Remote(message),
            Err(_) => Event::Closed,
        };
        let ended = matches!(event, Event::Closed);
        if events.send(event).is_err() || ended {
            return;
        }
    });
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

/// A name from the network, safe to show: no control characters, at most 64 bytes.
fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|value| !value.is_control()).collect();
    hard_pause_engine::utf8_prefix(name.trim(), MAXIMUM_NAME_BYTES)
}
