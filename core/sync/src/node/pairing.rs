//! Pairing with a device: both users compare one code and confirm it.

use std::net::SocketAddr;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hard_pause_engine::sync::{Device, PairingStage};
use sha2::{Digest, Sha256};

use super::{read_into, Event, Inner, Pairing, Peer, Shared, LOOP_INTERVAL, REDIAL_AFTER};
use crate::link::{hex, Connection, Message, Purpose, PING_INTERVAL, UNKNOWN_DEVICE_LIMIT};

const PAIRING_LIMIT: Duration = Duration::from_secs(120);
/// The log line of a device that still waits for its own user.
pub const CONFIRMED_THERE: &str = "the other device confirmed the pairing; this one has not yet";

impl Shared {
    pub(super) fn pair_with(self: &Arc<Self>, device: &Device, addresses: &[SocketAddr]) {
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

    pub(super) fn finish_pairing(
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
            let mut inner = self.change();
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
        let mut waits_for_user = false;
        while !(here && there) {
            if there && !waits_for_user {
                waits_for_user = true;
                (self.log)(CONFIRMED_THERE);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let _ = writer.send(&Message::PairCancel);
                return self.pairing_failed(device, "Pairing took too long. Try again.");
            }
            match events.recv_timeout(left.min(PING_INTERVAL)) {
                Ok(Event::Confirm) => {
                    here = true;
                    if writer.send(&Message::PairConfirm).is_err() {
                        return self
                            .pairing_failed(device, "The connection to the other device failed.");
                    }
                }
                Ok(Event::Cancel) => {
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
        self.paired(device, initiator);
    }

    fn paired(&self, device: &Device, initiator: bool) {
        let mut inner = self.change();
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

    pub(super) fn pairing_failed(&self, device: &Device, message: &str) {
        if let Some(pairing) = self.change().pairing_of(device) {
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
