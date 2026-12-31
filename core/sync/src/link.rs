//! One encrypted connection between two devices: Noise XX, then length-prefixed JSON.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use hard_pause_engine::replica::Replica;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use snow::{Builder, StatelessTransportState};

const PATTERN: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
const PROLOGUE: &[u8] = b"hard-pause sync 1";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// A link sends something at least this often, so a silent one is gone.
pub const PING_INTERVAL: Duration = Duration::from_secs(10);
const SILENCE_LIMIT: Duration = Duration::from_secs(35);
const MAXIMUM_NOISE_MESSAGE: usize = 65_535;
const TAG_BYTES: usize = 16;
/// Before a device is known, it may only send small messages.
pub const UNKNOWN_DEVICE_LIMIT: usize = 8 * 1024;
pub const PAIRED_DEVICE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Message {
    Hello {
        name: String,
        platform: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        purpose: Purpose,
    },
    /// The receiver does not sync with this device, or cannot pair now.
    Refused,
    PairCommit {
        commitment: String,
    },
    PairNonce {
        nonce: String,
    },
    PairReveal {
        nonce: String,
    },
    PairConfirm,
    PairCancel,
    State {
        version: u64,
        replica: Replica,
    },
    Received {
        version: u64,
    },
    /// The user removed this device on the other side.
    Unpaired,
    Ping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Purpose {
    Pair,
    Sync,
}

pub struct Identity {
    pub secret: Vec<u8>,
    pub public: [u8; 32],
}

impl Identity {
    pub fn generate() -> Result<Self, String> {
        let pair = builder()?
            .generate_keypair()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            secret: pair.private.to_vec(),
            public: key(&pair.public)?,
        })
    }
}

/// The public name of a device key: the first 16 bytes of its SHA-256, in hex.
pub fn device_id(public: &[u8; 32]) -> String {
    hex(&Sha256::digest(public)[..16])
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn builder() -> Result<Builder<'static>, String> {
    Ok(Builder::new(PATTERN.parse().map_err(|_| "bad pattern")?))
}

fn key(bytes: &[u8]) -> Result<[u8; 32], String> {
    bytes.try_into().map_err(|_| "bad key length".to_owned())
}

pub struct Connection {
    pub reader: LinkReader,
    pub writer: LinkWriter,
    /// The other device's key. The handshake proves that it owns it.
    pub remote: [u8; 32],
    /// The same on both sides only when nobody sits between them.
    pub transcript: Vec<u8>,
}

pub struct LinkReader {
    stream: TcpStream,
    transport: Arc<StatelessTransportState>,
    counter: u64,
}

pub struct LinkWriter {
    stream: TcpStream,
    transport: Arc<StatelessTransportState>,
    counter: u64,
}

fn failed(error: impl ToString) -> io::Error {
    io::Error::other(error.to_string())
}

pub fn connect(
    mut stream: TcpStream,
    identity: &Identity,
    initiator: bool,
) -> io::Result<Connection> {
    // An accepted socket can inherit the listener's non-blocking mode.
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let builder = builder()
        .map_err(failed)?
        .prologue(PROLOGUE)
        .and_then(|builder| builder.local_private_key(&identity.secret))
        .map_err(failed)?;
    let mut handshake = if initiator {
        builder.build_initiator()
    } else {
        builder.build_responder()
    }
    .map_err(failed)?;
    let mut buffer = vec![0; MAXIMUM_NOISE_MESSAGE];
    while !handshake.is_handshake_finished() {
        if handshake.is_my_turn() {
            let length = handshake.write_message(&[], &mut buffer).map_err(failed)?;
            write_frame(&mut stream, &buffer[..length])?;
        } else {
            let frame = read_frame(&mut stream)?;
            handshake
                .read_message(&frame, &mut buffer)
                .map_err(failed)?;
        }
    }
    let remote = key(handshake.get_remote_static().unwrap_or_default()).map_err(failed)?;
    let transcript = handshake.get_handshake_hash().to_vec();
    let transport = Arc::new(handshake.into_stateless_transport_mode().map_err(failed)?);
    stream.set_read_timeout(Some(SILENCE_LIMIT))?;
    Ok(Connection {
        reader: LinkReader {
            stream: stream.try_clone()?,
            transport: transport.clone(),
            counter: 0,
        },
        writer: LinkWriter {
            stream,
            transport,
            counter: 0,
        },
        remote,
        transcript,
    })
}

fn write_frame(stream: &mut TcpStream, frame: &[u8]) -> io::Result<()> {
    let length = u16::try_from(frame.len()).map_err(failed)?;
    stream.write_all(&[&length.to_be_bytes(), frame].concat())
}

fn read_frame(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut length = [0; 2];
    stream.read_exact(&mut length)?;
    let mut frame = vec![0; u16::from_be_bytes(length).into()];
    stream.read_exact(&mut frame)?;
    Ok(frame)
}

impl LinkWriter {
    pub fn send(&mut self, message: &Message) -> io::Result<()> {
        let body = serde_json::to_vec(message)?;
        let length = u32::try_from(body.len()).map_err(failed)?;
        let plain = [&length.to_be_bytes()[..], &body].concat();
        let mut buffer = vec![0; MAXIMUM_NOISE_MESSAGE];
        for part in plain.chunks(MAXIMUM_NOISE_MESSAGE - TAG_BYTES) {
            let length = self
                .transport
                .write_message(self.counter, part, &mut buffer)
                .map_err(failed)?;
            self.counter += 1;
            write_frame(&mut self.stream, &buffer[..length])?;
        }
        Ok(())
    }
}

impl Drop for LinkWriter {
    /// Also ends the reader of this connection.
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl LinkReader {
    pub fn receive(&mut self, limit: usize) -> io::Result<Message> {
        let mut plain = Vec::new();
        loop {
            let frame = read_frame(&mut self.stream)?;
            let mut part = vec![0; frame.len()];
            let length = self
                .transport
                .read_message(self.counter, &frame, &mut part)
                .map_err(failed)?;
            self.counter += 1;
            plain.extend_from_slice(&part[..length]);
            let Some((header, body)) = plain.split_first_chunk::<4>() else {
                return Err(failed("short message"));
            };
            let expected = u32::from_be_bytes(*header) as usize;
            if expected > limit || body.len() > expected {
                return Err(failed("the message is too large"));
            }
            if body.len() == expected {
                return Ok(serde_json::from_slice(body)?);
            }
        }
    }
}
