//! Signed internet time over Roughtime (RFC 10049).
//!
//! Every result needs two servers that agree, so one wrong server cannot move time.

use std::net::{ToSocketAddrs, UdpSocket};
use std::sync::mpsc;
use std::time::Duration;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use hard_pause_engine::signed_time::{Proof, SignedSample, Stamp};
use hard_pause_engine::ClockReading;
use roughenough_protocol::cursor::ParseCursor;
use roughenough_protocol::header::find_value_range;
use roughenough_protocol::request::Request;
use roughenough_protocol::response::Response;
use roughenough_protocol::tag::Tag;
use roughenough_protocol::tags::{Nonce, ProtocolVersion, SrvCommitment};
use roughenough_protocol::wire::{FromFrame, ToFrame, FRAME_OVERHEAD};
use sha2::{Digest, Sha512};

const QUERY_TIMEOUT: Duration = Duration::from_secs(4);
const MAXIMUM_RESPONSE_BYTES: usize = 4096;
/// The servers that must agree.
const QUORUM: usize = 2;

struct Server {
    /// Also names the server in a stamp.
    address: &'static str,
    /// The long-term Ed25519 key, in Base64.
    key: &'static str,
}

/// Public servers from the Roughtime ecosystem list. Change them only in an app update.
const SERVERS: [Server; 3] = [
    Server {
        address: "roughtime.int08h.com:2002",
        key: "AW5uAoTSTDfG5NfY1bTh08GUnOqlRb+HVhbJ3ODJvsE=",
    },
    Server {
        address: "roughtime.se:2002",
        key: "S3AzfZJ5CjSdkJ21ZJGbxqdYP/SoE8fXKY0+aicsehI=",
    },
    Server {
        address: "time.txryan.com:2002",
        key: "iBVjxg/1j7y1+kQUTBYdTabxCppesU/07D4PMDJk2WA=",
    },
];

/// The real time was within these bounds when the server signed. Unix seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bounds {
    lower: f64,
    upper: f64,
}

/// Where signed time comes from. Tests replace it.
pub trait TimeSource: Send + Sync + 'static {
    /// Asks for the current time. `sent` is this device's clock before the call.
    fn sample(&self, sent: ClockReading) -> Option<SignedSample>;
    /// Asks the servers to sign `nonce` with the current time.
    fn stamp(&self, nonce: &[u8; 32]) -> Option<Stamp>;
    /// The latest time at which `nonce` existed, when the stamp is valid.
    fn verify(&self, stamp: &Stamp, nonce: &[u8; 32]) -> Option<f64>;
}

pub struct Roughtime;

impl TimeSource for Roughtime {
    fn sample(&self, sent: ClockReading) -> Option<SignedSample> {
        let mut nonce = [0u8; 32];
        getrandom::fill(&mut nonce).ok()?;
        let answers = ask_all(&nonce);
        let bounds: Vec<Bounds> = answers.iter().map(|(_, bounds)| *bounds).collect();
        Some(SignedSample {
            sent,
            lower: agreed(bounds.iter().map(|value| -value.lower))
                .map(|value| -value)
                .filter(|value| *value > 0.0)?,
            upper: agreed(bounds.iter().map(|value| value.upper))?,
        })
    }

    fn stamp(&self, nonce: &[u8; 32]) -> Option<Stamp> {
        let mut answers = ask_all(nonce);
        // Only the earliest proofs that make a quorum matter.
        answers.sort_by(|left, right| left.1.upper.total_cmp(&right.1.upper));
        answers.truncate(QUORUM);
        (answers.len() == QUORUM).then(|| Stamp {
            proofs: answers.into_iter().map(|(proof, _)| proof).collect(),
        })
    }

    fn verify(&self, stamp: &Stamp, nonce: &[u8; 32]) -> Option<f64> {
        let mut uppers = Vec::new();
        for server in &SERVERS {
            let bounds = stamp
                .proofs
                .iter()
                .filter(|proof| proof.server == server.address)
                .filter_map(|proof| {
                    let response = BASE64_STANDARD.decode(&proof.response).ok()?;
                    check(server, nonce, &response)
                })
                .next();
            uppers.extend(bounds.map(|bounds| bounds.upper));
        }
        agreed(uppers.into_iter())
    }
}

/// The value that at least one honest server of any two confirms: the second smallest.
fn agreed(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut values: Vec<f64> = values.collect();
    values.sort_by(f64::total_cmp);
    values.get(QUORUM - 1).copied()
}

fn ask_all(nonce: &[u8; 32]) -> Vec<(Proof, Bounds)> {
    let (sender, answers) = mpsc::channel();
    for server in &SERVERS {
        let (sender, nonce) = (sender.clone(), *nonce);
        std::thread::spawn(move || {
            if let Some(answer) = ask(server, &nonce) {
                let _ = sender.send(answer);
            }
        });
    }
    drop(sender);
    answers.iter().collect()
}

fn ask(server: &Server, nonce: &[u8; 32]) -> Option<(Proof, Bounds)> {
    let address = server
        .address
        .to_socket_addrs()
        .ok()?
        .find(|address| address.is_ipv4())?;
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(address).ok()?;
    socket.set_read_timeout(Some(QUERY_TIMEOUT)).ok()?;
    socket.send(&request(server, nonce)?).ok()?;
    let mut buffer = [0u8; MAXIMUM_RESPONSE_BYTES];
    let length = socket.recv(&mut buffer).ok()?;
    let response = &buffer[..length];
    let bounds = check(server, nonce, response)?;
    let proof = Proof {
        server: server.address.to_owned(),
        response: BASE64_STANDARD.encode(response),
    };
    Some((proof, bounds))
}

fn public_key(server: &Server) -> Option<[u8; 32]> {
    BASE64_STANDARD.decode(server.key).ok()?.try_into().ok()
}

/// The request packet. A stamp is checked against the same bytes later, so this must
/// not change while stamps exist.
fn request(server: &Server, nonce: &[u8; 32]) -> Option<Vec<u8>> {
    let commitment = SrvCommitment::from(sha512_half(&[&[0xff], &public_key(server)?]));
    Request::new_with_server_and_versions(
        &Nonce::from(*nonce),
        &commitment,
        &[ProtocolVersion::RFC, ProtocolVersion::DRAFT],
    )
    .as_frame_bytes()
    .ok()
}

/// The validity checks of RFC 10049, section 5.4.
fn check(server: &Server, nonce: &[u8; 32], packet: &[u8]) -> Option<Bounds> {
    let request = request(server, nonce)?;
    let mut buffer = packet.to_vec();
    let response = Response::from_frame(&mut ParseCursor::new(&mut buffer)).ok()?;
    let version = *response.srep().ver();
    if version != ProtocolVersion::RFC && version != ProtocolVersion::DRAFT {
        return None;
    }
    let message = packet.get(FRAME_OVERHEAD..)?;
    let received = |path: &[Tag]| Some(&message[find_value_range(message, path).ok()?]);
    let delegation = response.cert().dele();
    let signed = |key: &[u8], context: &[u8], value: &[u8], signature: &[u8]| {
        let key = VerifyingKey::from_bytes(key.try_into().ok()?).ok()?;
        let signature = Signature::from_slice(signature).ok()?;
        key.verify_strict(&[context, value].concat(), &signature)
            .ok()
    };
    signed(
        &public_key(server)?,
        version.dele_prefix(),
        received(&[Tag::CERT, Tag::DELE])?,
        response.cert().sig().as_ref(),
    )?;
    signed(
        delegation.pubk().as_ref(),
        version.srep_prefix(),
        received(&[Tag::SREP])?,
        response.sig().as_ref(),
    )?;

    let mut index = response.indx();
    let mut hash = sha512_half(&[&[0], &request]);
    for sibling in response.path().elements() {
        hash = if index & 1 == 0 {
            sha512_half(&[&[1], &hash, sibling])
        } else {
            sha512_half(&[&[1], sibling, &hash])
        };
        index >>= 1;
    }
    let root: &[u8] = response.srep().root().as_ref();
    if index != 0 || hash[..] != *root {
        return None;
    }

    let middle = response.srep().midp();
    if middle < delegation.mint() || middle > delegation.maxt() {
        return None;
    }
    let radius = f64::from(response.srep().radi());
    Some(Bounds {
        lower: middle as f64 - radius,
        upper: middle as f64 + radius,
    })
}

fn sha512_half(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha512::new();
    for part in parts {
        hash.update(part);
    }
    let mut half = [0u8; 32];
    half.copy_from_slice(&hash.finalize()[..32]);
    half
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real answers of two servers over the nonce `[7; 32]`, on 22 December 2026.
    const STAMP: &str = include_str!("../tests/stamp.json");

    #[test]
    fn a_stamp_proves_only_its_own_nonce_and_needs_two_servers() {
        let stamp: Stamp = serde_json::from_str(STAMP).unwrap();
        assert_eq!(Roughtime.verify(&stamp, &[7; 32]), Some(1_797_945_734.0));
        assert_eq!(Roughtime.verify(&stamp, &[8; 32]), None);

        let mut one = stamp.clone();
        one.proofs[1] = one.proofs[0].clone();
        assert_eq!(Roughtime.verify(&one, &[7; 32]), None);

        // Any changed byte of the time, the signatures or the Merkle root breaks a proof.
        let packet = BASE64_STANDARD.decode(&stamp.proofs[0].response).unwrap();
        for index in 0..packet.len() {
            let mut changed = packet.clone();
            changed[index] ^= 1;
            let same_time = check(&SERVERS[1], &[7; 32], &changed)
                .is_none_or(|bounds| bounds.upper == 1_797_945_732.0);
            assert!(same_time, "byte {index} moved the time");
        }
    }
}
