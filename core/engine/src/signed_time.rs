//! Protected time from signed internet time.
//!
//! A device's own counter can miss time: the computer was off, or slept on a system whose
//! sleep clock a user can move. Time servers sign their time over a value the caller
//! chooses, so a sample proves how much real time passed. A sample can only add time that
//! really passed. Without internet the wait is longer, never shorter.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::model::{ClockReading, Id};

/// Signed proof that a value existed at a given time. `response` is the server's reply
/// in Base64; the request is rebuilt from the value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub proofs: Vec<Proof>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proof {
    pub server: String,
    pub response: String,
}

/// The current time, signed over a random value. Unix seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct SignedSample {
    /// This device's clock before it asked.
    pub sent: ClockReading,
    /// The real time is not earlier than this when the sample arrives.
    pub lower: f64,
    /// The real time was not later than this when the servers signed.
    pub upper: f64,
}

/// Links protected time to real time: at `elapsed`, the real time was at most `unix`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignedAnchor {
    pub elapsed: f64,
    pub unix: f64,
}

impl SignedAnchor {
    /// Protected time that has passed for certain when the real time is at least `lower`.
    pub fn elapsed_at(&self, lower: f64) -> f64 {
        self.elapsed + lower - self.unix
    }
}

/// Raises `elapsed` to the time that `sample` proves, or sets the first anchor.
/// `elapsed` must be advanced to `reading`.
pub fn credit(
    anchor: &mut Option<SignedAnchor>,
    elapsed: &mut f64,
    reading: &ClockReading,
    sample: &SignedSample,
) {
    if let Some(anchor) = anchor {
        *elapsed = elapsed.max(anchor.elapsed_at(sample.lower));
        return;
    }
    let same_boot =
        reading.boot_identifier.is_some() && reading.boot_identifier == sample.sent.boot_identifier;
    let since_sent = reading.continuous_time - sample.sent.continuous_time;
    if same_boot && since_sent >= 0.0 && since_sent <= *elapsed {
        *anchor = Some(SignedAnchor {
            elapsed: *elapsed - since_sent,
            unix: sample.upper,
        });
    }
}

/// The value that a stamp signs. It names one activation, or one request in it.
pub fn stamp_nonce(block: Id, activation: Id, request: Option<Id>) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"hard-pause stamp v1\0");
    hash.update(block.0.as_bytes());
    hash.update(activation.0.as_bytes());
    if let Some(request) = request {
        hash.update(request.0.as_bytes());
    }
    hash.finalize().into()
}
