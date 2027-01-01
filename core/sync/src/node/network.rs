//! The listener, discovery and the calls to paired devices.

use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use hard_pause_engine::sync::Device;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

use super::{clean_name, Nearby, Shared, CONNECT_TIMEOUT, LOOP_INTERVAL, REDIAL_AFTER};
use crate::link::{self, device_id, Connection};

const SERVICE_TYPE: &str = "_hardpause._tcp.local.";
const NETWORK_RETRY: Duration = Duration::from_secs(30);
const MAXIMUM_INCOMING: usize = 16;
const MAXIMUM_NEARBY: usize = 64;

impl Shared {
    pub(super) fn run_network(self: Arc<Self>) {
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
                self.change().nearby.clear();
            }
            if wanted && network.is_none() && Instant::now() >= next_try {
                match Network::start(&self) {
                    Ok(started) => {
                        self.change().issue = None;
                        network = Some(started);
                    }
                    Err(error) => {
                        (self.log)(&format!("local network sync cannot start: {error}"));
                        self.change().issue = Some(error);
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

    pub(super) fn found(&self, device: Device, addresses: Vec<SocketAddr>) {
        if device.id == self.device.id || addresses.is_empty() {
            return;
        }
        let mut inner = self.change();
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
    pub(super) fn call(&self, id: &str, addresses: &[SocketAddr]) -> Option<Connection> {
        addresses.iter().find_map(|address| {
            let stream = TcpStream::connect_timeout(address, CONNECT_TIMEOUT).ok()?;
            let connection = link::connect(stream, &self.identity, true).ok()?;
            (device_id(&connection.remote) == id).then_some(connection)
        })
    }
}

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
                        shared.change().nearby.remove(id);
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
