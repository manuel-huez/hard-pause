//! The sync node of one device. The protected service calls [`Node::exchange`] every
//! second with its state and commits what comes back. All network and time-server work
//! runs on this node's own threads, so a call never waits for them.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use hard_pause_engine::replica::{Replica, StampTarget};
use hard_pause_engine::signed_time::{SignedSample, Stamp};
use hard_pause_engine::{ClockReading, State};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::link::{
    self, device_id, hex, Connection, Identity, LinkReader, Message, Purpose, PAIRED_DEVICE_LIMIT,
    PING_INTERVAL, UNKNOWN_DEVICE_LIMIT,
};
use crate::time::TimeSource;
use hard_pause_engine::sync::{
    Device, PairingStage, PairingStatus, PeerState, PeerStatus, SyncReply, SyncRequest, SyncStatus,
};

const SERVICE_TYPE: &str = "_hardpause._tcp.local.";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const LOOP_INTERVAL: Duration = Duration::from_millis(500);
/// How long one status call keeps this device visible for pairing.
const LOOKING_FOR: Duration = Duration::from_secs(10);
const PAIRING_LIMIT: Duration = Duration::from_secs(120);
const REDIAL_AFTER: Duration = Duration::from_secs(5);
const NETWORK_RETRY: Duration = Duration::from_secs(30);
const MAXIMUM_INCOMING: usize = 16;
const MAXIMUM_NEARBY: usize = 64;
const MAXIMUM_NAME_BYTES: usize = 64;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// The shortest time between two requests to the time servers.
const SAMPLE_RETRY: Duration = Duration::from_secs(30);
/// Between two calls, a larger jump of the wall clock means sleep or a changed clock.
const CLOCK_JUMP_SECONDS: f64 = 30.0;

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

/// Private storage: the device key and the paired devices.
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
    Decide(bool),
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
                pairing.decide(true);
            }
            SyncRequest::CancelPairing => {
                if let Some(pairing) = inner.pairing.take() {
                    pairing.decide(false);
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

    fn decide(&self, confirmed: bool) {
        if let Some(events) = &self.events {
            let _ = events.send(Event::Decide(confirmed));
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
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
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

    // Signed time

    fn ask_for_time(
        self: &Arc<Self>,
        inner: &mut Inner,
        state: &State,
        reading: &ClockReading,
        other_wait: bool,
    ) {
        let now = Instant::now();
        let wall = reading.wall_time.unix_seconds();
        let work = &mut inner.time;
        let jumped = work.last_call.is_some_and(|(last_wall, last)| {
            (wall - last_wall - (now - last).as_secs_f64()).abs() > CLOCK_JUMP_SECONDS
        });
        work.last_call = Some((wall, now));
        if jumped {
            work.last_success = None;
        }
        let waiting = other_wait || state.has_active_blocks();
        if waiting && !work.was_waiting {
            work.last_success = None;
        }
        work.was_waiting = waiting;
        let may_ask = |last: Option<Instant>| last.is_none_or(|last| now - last >= SAMPLE_RETRY);
        let due = waiting
            && (inner.needs_signed_time
                || work
                    .last_success
                    .is_none_or(|last| now - last >= SAMPLE_INTERVAL));
        if due && !work.sampling && may_ask(work.last_attempt) {
            work.sampling = true;
            work.last_attempt = Some(now);
            let (shared, sent) = (self.clone(), reading.clone());
            std::thread::spawn(move || {
                let sample = shared.time.sample(sent);
                let work = &mut shared.lock().time;
                work.sampling = false;
                if sample.is_some() {
                    work.last_success = Some(Instant::now());
                    work.sample = sample;
                }
            });
        }

        // Only another device needs a stamp, and the one that has it shares it.
        if inner.peers.is_empty() || !work.stamping.is_empty() {
            return;
        }
        let shared_stamps: HashSet<StampTarget> =
            inner.replicas.values().flat_map(stamped).collect();
        let targets: Vec<StampTarget> = state
            .missing_stamps()
            .into_iter()
            .filter(|target| !shared_stamps.contains(target))
            .collect();
        // A new request is stamped at once; a failed attempt waits.
        if targets.is_empty() || !may_ask(work.last_stamp_attempt) {
            return;
        }
        work.last_stamp_attempt = Some(now);
        work.stamping = targets.iter().copied().collect();
        let shared = self.clone();
        std::thread::spawn(move || {
            for target in targets {
                let stamp = shared.time.stamp(&target.nonce());
                let work = &mut shared.lock().time;
                if let Some(stamp) = stamp {
                    work.stamps.push((target, stamp));
                    work.last_stamp_attempt = None;
                }
                work.stamping.remove(&target);
            }
        });
    }

    // Network

    /// Keeps the listener and discovery running while something can use them, and dials
    /// paired devices.
    fn run_network(self: Arc<Self>) {
        let mut network: Option<Network> = None;
        let mut next_try = Instant::now();
        while !self.is_stopped() {
            let wanted = {
                let inner = self.lock();
                !self.discovery
                    || !inner.peers.is_empty()
                    || inner.is_pairing()
                    || Instant::now() < inner.looking_until
            };
            if !wanted && network.take().is_some() {
                self.port.store(0, Ordering::Release);
                self.lock().nearby.clear();
            }
            if wanted && network.is_none() && Instant::now() >= next_try {
                match Network::start(&self) {
                    Ok(started) => {
                        self.lock().issue = None;
                        network = Some(started);
                    }
                    Err(error) => {
                        (self.log)(&format!("local network sync cannot start: {error}"));
                        self.lock().issue = Some(error);
                        next_try = Instant::now() + NETWORK_RETRY;
                    }
                }
            }
            if let Some(network) = &network {
                network.accept(&self);
                self.dial();
            }
            std::thread::sleep(LOOP_INTERVAL);
        }
    }

    fn found(&self, device: Device, addresses: Vec<SocketAddr>) {
        if device.id == self.device.id || addresses.is_empty() {
            return;
        }
        let mut inner = self.lock();
        if let Some(known) = inner.nearby.get_mut(&device.id) {
            known.device = device;
            known.addresses = addresses;
            return;
        }
        if inner.nearby.len() >= MAXIMUM_NEARBY {
            return;
        }
        // The device with the smaller ID calls first, so that both do not call at once.
        let wait = if self.device.id < device.id {
            Duration::ZERO
        } else {
            REDIAL_AFTER
        };
        inner.nearby.insert(
            device.id.clone(),
            Nearby {
                device,
                addresses,
                next_dial: Instant::now() + wait,
            },
        );
    }

    fn dial(self: &Arc<Self>) {
        let now = Instant::now();
        let mut inner = self.lock();
        let inner = &mut *inner;
        for peer in &inner.peers {
            let id = &peer.device.id;
            let Some(nearby) = inner.nearby.get_mut(id) else {
                continue;
            };
            if inner.links.contains_key(id) || now < nearby.next_dial {
                continue;
            }
            nearby.next_dial = now + REDIAL_AFTER + CONNECT_TIMEOUT;
            let (shared, id, addresses) = (self.clone(), id.clone(), nearby.addresses.clone());
            std::thread::spawn(move || {
                let Some(connection) = shared.call(&id, &addresses) else {
                    return;
                };
                shared.sync_as_caller(connection);
            });
        }
    }

    /// Connects to `id` at the first address that answers with the right key.
    fn call(&self, id: &str, addresses: &[SocketAddr]) -> Option<Connection> {
        addresses.iter().find_map(|address| {
            let stream = TcpStream::connect_timeout(address, CONNECT_TIMEOUT).ok()?;
            let connection = link::connect(stream, &self.identity, true).ok()?;
            (device_id(&connection.remote) == id).then_some(connection)
        })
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
            let mut inner = self.lock();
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

    /// Sends the newest state and takes the other device's state until the link ends.
    fn run_link(self: &Arc<Self>, device: Device, connection: Connection) {
        let id = device.id.clone();
        let Connection {
            reader, mut writer, ..
        } = connection;
        let (sender, events) = mpsc::channel();
        let number = {
            let mut inner = self.lock();
            let Some(peer) = inner.peer_mut(&id) else {
                return;
            };
            if peer.device != device {
                peer.device = device;
                inner.save_due = true;
            }
            inner.next_link += 1;
            let number = inner.next_link;
            // A newer link replaces an old one, whose device may be gone.
            inner.links.insert(
                id.clone(),
                Link {
                    number,
                    events: sender.clone(),
                    acknowledged: 0,
                },
            );
            number
        };
        read_into(reader, sender, PAIRED_DEVICE_LIMIT);
        let mut sent = 0;
        let mut next_ping = Instant::now() + PING_INTERVAL;
        loop {
            let local = {
                let inner = self.lock();
                let current = inner.links.get(&id).map(|link| link.number) == Some(number);
                if !current || self.is_stopped() {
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
                    let mut inner = self.lock();
                    if inner.peer_mut(&id).is_some() {
                        inner.replicas.insert(id.clone(), replica);
                        inner.merge_due = true;
                    }
                    writer.send(&Message::Received { version })
                }
                Ok(Event::Remote(Message::Received { version })) => {
                    let mut inner = self.lock();
                    if let Some(link) = inner.links.get_mut(&id) {
                        link.acknowledged = version;
                    }
                    Ok(())
                }
                Ok(Event::Remote(Message::Unpaired)) => {
                    self.lock().forget(&id);
                    break;
                }
                Ok(Event::Unpair) => {
                    let _ = writer.send(&Message::Unpaired);
                    break;
                }
                Ok(Event::Remote(_) | Event::Publish | Event::Decide(_)) => Ok(()),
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
        let mut inner = self.lock();
        if inner.links.get(&id).map(|link| link.number) == Some(number) {
            let was_synced = inner.links.remove(&id).is_some_and(|link| {
                inner
                    .local
                    .as_ref()
                    .is_some_and(|local| link.acknowledged >= local.version)
            });
            if let Some(peer) = inner.peer_mut(&id).filter(|_| was_synced) {
                peer.last_synced_at = Some(unix_now());
                inner.save_due = true;
            }
        }
    }

    // Pairing

    fn pair_with(self: &Arc<Self>, device: &Device, addresses: &[SocketAddr]) {
        let Some(mut connection) = self.call(&device.id, addresses) else {
            return self.pairing_failed(device, "The other device cannot be reached.");
        };
        let greeted = connection.writer.send(&self.hello(Purpose::Pair)).is_ok()
            && matches!(
                connection.reader.receive(UNKNOWN_DEVICE_LIMIT),
                Ok(Message::Hello { .. })
            );
        if !greeted {
            return self.pairing_failed(
                device,
                "The other device is not ready. Open Settings in Hard Pause there, then try again.",
            );
        }
        self.finish_pairing(device, connection, true);
    }

    fn finish_pairing(
        self: &Arc<Self>,
        device: &Device,
        mut connection: Connection,
        initiator: bool,
    ) {
        let Some(code) = agree_on_code(&mut connection, initiator) else {
            return self.pairing_failed(device, "The connection to the other device failed.");
        };
        let Connection {
            reader, mut writer, ..
        } = connection;
        let (sender, events) = mpsc::channel();
        {
            let mut inner = self.lock();
            let Some(pairing) = inner.pairing_of(device) else {
                // Cancelled here before the code was ready.
                let _ = writer.send(&Message::PairCancel);
                return;
            };
            pairing.status.stage = PairingStage::Compare;
            pairing.status.code = Some(code);
            pairing.events = Some(sender.clone());
        }
        read_into(reader, sender, UNKNOWN_DEVICE_LIMIT);
        let deadline = Instant::now() + PAIRING_LIMIT;
        let (mut here, mut there) = (false, false);
        while !(here && there) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let _ = writer.send(&Message::PairCancel);
                return self.pairing_failed(device, "Pairing took too long. Try again.");
            }
            match events.recv_timeout(left.min(PING_INTERVAL)) {
                Ok(Event::Decide(true)) => {
                    here = true;
                    if writer.send(&Message::PairConfirm).is_err() {
                        return self
                            .pairing_failed(device, "The connection to the other device failed.");
                    }
                }
                Ok(Event::Decide(false)) => {
                    let _ = writer.send(&Message::PairCancel);
                    return;
                }
                Ok(Event::Remote(Message::PairConfirm)) => there = true,
                Ok(Event::Remote(Message::PairCancel)) => {
                    return self
                        .pairing_failed(device, "Pairing was cancelled on the other device.");
                }
                Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    return self
                        .pairing_failed(device, "The connection to the other device failed.");
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    let _ = writer.send(&Message::Ping);
                }
            }
        }
        let mut inner = self.lock();
        inner.pairing = None;
        inner.forget(&device.id);
        inner.peers.push(Peer {
            device: device.clone(),
            last_synced_at: None,
        });
        if let Some(nearby) = inner.nearby.get_mut(&device.id) {
            nearby.next_dial = Instant::now()
                + if initiator {
                    LOOP_INTERVAL * 2
                } else {
                    REDIAL_AFTER
                };
        }
    }

    fn pairing_failed(&self, device: &Device, message: &str) {
        if let Some(pairing) = self.lock().pairing_of(device) {
            pairing.status.stage = PairingStage::Failed;
            pairing.status.code = None;
            pairing.status.message = Some(message.to_owned());
            pairing.events = None;
        }
    }
}

impl Inner {
    fn pairing_of(&mut self, device: &Device) -> Option<&mut Pairing> {
        self.pairing
            .as_mut()
            .filter(|pairing| pairing.status.device.id == device.id)
    }
}

/// Numeric comparison, as in Bluetooth. The responder commits to its nonce before it sees
/// the other one, so a device in the middle cannot search for a matching code.
fn agree_on_code(connection: &mut Connection, initiator: bool) -> Option<String> {
    let mut own = [0u8; 32];
    getrandom::fill(&mut own).ok()?;
    let own = hex(&own);
    let commit = |nonce: &str| hex(&Sha256::digest(nonce.as_bytes()));
    let Connection {
        reader,
        writer,
        transcript,
        ..
    } = connection;
    let mut receive = || reader.receive(UNKNOWN_DEVICE_LIMIT).ok();
    let (first, second) = if initiator {
        let Some(Message::PairCommit { commitment }) = receive() else {
            return None;
        };
        writer
            .send(&Message::PairNonce { nonce: own.clone() })
            .ok()?;
        let Some(Message::PairReveal { nonce }) = receive() else {
            return None;
        };
        if commit(&nonce) != commitment {
            return None;
        }
        (own, nonce)
    } else {
        writer
            .send(&Message::PairCommit {
                commitment: commit(&own),
            })
            .ok()?;
        let Some(Message::PairNonce { nonce }) = receive() else {
            return None;
        };
        writer
            .send(&Message::PairReveal { nonce: own.clone() })
            .ok()?;
        (nonce, own)
    };
    let mut hash = Sha256::new();
    hash.update(b"hard-pause pairing code\0");
    hash.update(transcript);
    hash.update(first.as_bytes());
    hash.update(b"\0");
    hash.update(second.as_bytes());
    let digest = hash.finalize();
    let number = u64::from_be_bytes(digest[..8].try_into().ok()?) % 1_000_000;
    Some(format!("{number:06}"))
}

fn stamped(replica: &Replica) -> Vec<StampTarget> {
    let mut targets = Vec::new();
    for block in &replica.blocks {
        let Some(activation) = &block.activation else {
            continue;
        };
        let target = |request| StampTarget {
            block: block.id,
            activation: activation.id,
            request,
        };
        if activation.stamp.is_some() {
            targets.push(target(None));
        }
        if let Some(request) = &activation.request {
            if request.stamp.is_some() {
                targets.push(target(Some(request.id)));
            }
        }
    }
    targets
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

/// The listener and the mDNS service of a running node.
struct Network {
    listener: TcpListener,
    daemon: Option<ServiceDaemon>,
}

impl Drop for Network {
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            let _ = daemon.shutdown();
        }
    }
}

impl Network {
    fn start(shared: &Arc<Shared>) -> Result<Self, String> {
        let text = |error: &dyn std::fmt::Display| error.to_string();
        let listener = TcpListener::bind("0.0.0.0:0").map_err(|error| text(&error))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| text(&error))?;
        let port = listener.local_addr().map_err(|error| text(&error))?.port();
        let daemon = if shared.discovery {
            Some(Self::discover(shared, port).map_err(|error| text(&error))?)
        } else {
            None
        };
        shared.port.store(port.into(), Ordering::Release);
        Ok(Self { listener, daemon })
    }

    fn discover(shared: &Arc<Shared>, port: u16) -> Result<ServiceDaemon, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        let device = &shared.device;
        let properties = [
            ("id", device.id.as_str()),
            ("name", device.name.as_str()),
            ("platform", device.platform.as_str()),
        ];
        let host = format!("{}.local.", device.id);
        let service = ServiceInfo::new(SERVICE_TYPE, &device.id, &host, "", port, &properties[..])?
            .enable_addr_auto();
        daemon.register(service)?;
        let events = daemon.browse(SERVICE_TYPE)?;
        let shared: Weak<Shared> = Arc::downgrade(shared);
        std::thread::spawn(move || {
            while let Ok(event) = events.recv() {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                match event {
                    ServiceEvent::ServiceResolved(service) => {
                        let value =
                            |key| clean_name(service.get_property_val_str(key).unwrap_or_default());
                        let mut addresses: Vec<SocketAddr> = service
                            .get_addresses_v4()
                            .into_iter()
                            .map(|address| SocketAddr::new(IpAddr::V4(address), service.get_port()))
                            .collect();
                        addresses.sort();
                        let device = Device {
                            id: value("id"),
                            name: value("name"),
                            platform: value("platform"),
                            version: None,
                        };
                        shared.found(device, addresses);
                    }
                    ServiceEvent::ServiceRemoved(_, name) => {
                        let id = name.split('.').next().unwrap_or_default();
                        shared.lock().nearby.remove(id);
                    }
                    _ => {}
                }
            }
        });
        Ok(daemon)
    }

    fn accept(&self, shared: &Arc<Shared>) {
        while let Ok((stream, _)) = self.listener.accept() {
            if shared.incoming.fetch_add(1, Ordering::AcqRel) >= MAXIMUM_INCOMING {
                shared.incoming.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let shared = shared.clone();
            std::thread::spawn(move || {
                shared.answer(stream);
                shared.incoming.fetch_sub(1, Ordering::AcqRel);
            });
        }
    }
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
