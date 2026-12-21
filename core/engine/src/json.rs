//! Canonical JSON: sorted keys, used for state files, digests and IPC replies.

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::Error;

/// Encodes with sorted object keys (`serde_json::Map` is a `BTreeMap`).
pub fn encode_sorted<T: Serialize>(value: &T) -> Result<Vec<u8>, Error> {
    let value = serde_json::to_value(value).map_err(encoding_error)?;
    serde_json::to_vec(&value).map_err(encoding_error)
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// SHA-256 of the sorted-keys encoding.
pub fn digest<T: Serialize>(value: &T) -> Result<String, Error> {
    Ok(sha256_hex(&encode_sorted(value)?))
}

pub(crate) fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn encoding_error(error: serde_json::Error) -> Error {
    Error::Invalid(format!("The protected state cannot be encoded: {error}"))
}
