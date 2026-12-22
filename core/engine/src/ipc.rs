//! IPC contract shared by the service, the app and the CLI.
//!
//! A request is one JSON object `{"op": <name>, "request": <body>}`; ops without a body
//! omit `request`. A reply is the Mac reply shape: `{"snapshot":{...}}` or
//! `{"error":{"code","message"}}`. On a pipe, each message is a u32 little-endian
//! length followed by that many JSON bytes, at most [`MAXIMUM_PAYLOAD_BYTES`].

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::browser_protection::SetupRequest;
use crate::model::{Draft, Id, Snapshot};
use crate::screen_time::{ScreenTimeRequest, SCREEN_TIME_OPS};
use crate::sync::{SyncRequest, SYNC_OPS};
use crate::Error;

/// The IPC contract version, shared with the Mac service.
pub const SERVICE_VERSION: &str = "19";
pub const MAXIMUM_PAYLOAD_BYTES: usize = 1_048_576;
/// Room kept in every reply for the protection status.
pub const STATUS_REPLY_RESERVE_BYTES: usize = 64 * 1024;
pub const MAXIMUM_ERROR_MESSAGE_BYTES: usize = 512;
/// The browser-protection ops. See [`BrowserProtectionRequest`].
pub const BROWSER_PROTECTION_OPS: [&str; 5] = [
    "browserProtectionStatus",
    "beginBrowserProtectionSetup",
    "requestBrowserProtectionEnd",
    "releaseBrowserProtection",
    "repairBrowserProtection",
];
pub const CLOSE_UNREADABLE_BROWSER_OP: &str = "closeUnreadableBrowser";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateRequest {
    pub draft: Draft,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRequest {
    pub id: Id,
    pub expected_revision: i64,
    pub draft: Draft,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionRequest {
    pub id: Id,
    pub expected_revision: i64,
}

/// A block ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockRequest {
    pub id: Id,
}

/// A browser process that the user agent could not close because it runs with more
/// rights. The service closes it only while browser rules apply, after it verifies the
/// same identity. The reply is a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProcessRequest {
    pub pid: u32,
    /// Creation time as a Windows FILETIME (100 ns intervals since 1601).
    pub created: u64,
    pub image_path: String,
}

/// Operations the engine performs. Each reply is a snapshot.
#[derive(Clone, Debug, PartialEq)]
pub enum ProtectedRequest {
    List,
    Create(CreateRequest),
    Update(UpdateRequest),
    Delete(RevisionRequest),
    Activate(RevisionRequest),
    RequestBreak(BlockRequest),
    CancelBreak(BlockRequest),
    /// Full-unlock request.
    RequestEnd(BlockRequest),
}

/// Browser-protection operations, handled by the service outside the engine.
///
/// Each op is listed in [`BROWSER_PROTECTION_OPS`]. Ops without a body ignore any
/// body they get. Replies are `{"browserProtection":{...}}` or `{"error":{...}}`; see
/// [`crate::browser_protection::BrowserProtectionReply`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum BrowserProtectionRequest {
    /// `browserProtectionStatus`, no body.
    Status,
    /// `beginBrowserProtectionSetup` `{replaceForeign, safeSearch, fullUnlockDelay?}`.
    BeginSetup(SetupRequest),
    /// `requestBrowserProtectionEnd`, no body.
    RequestEnd,
    /// `releaseBrowserProtection`, no body.
    Release,
    /// `repairBrowserProtection`, no body. Drift is also repaired automatically.
    Repair,
}

impl BrowserProtectionRequest {
    pub fn op(&self) -> &'static str {
        let index = match self {
            Self::Status => 0,
            Self::BeginSetup(_) => 1,
            Self::RequestEnd => 2,
            Self::Release => 3,
            Self::Repair => 4,
        };
        BROWSER_PROTECTION_OPS[index]
    }

    fn decode(op: &str, body: Option<Value>) -> Result<Self, Error> {
        match BROWSER_PROTECTION_OPS.iter().position(|name| *name == op) {
            Some(0) => Ok(Self::Status),
            Some(1) => body_of(body).map(Self::BeginSetup),
            Some(2) => Ok(Self::RequestEnd),
            Some(3) => Ok(Self::Release),
            Some(4) => Ok(Self::Repair),
            _ => Err(unknown_op(op)),
        }
    }

    fn body(&self) -> Result<Option<Value>, Error> {
        match self {
            Self::BeginSetup(request) => to_value(request).map(Some),
            _ => Ok(None),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "one short-lived value per message; boxing adds nothing"
)]
pub enum Request {
    Protected(ProtectedRequest),
    BrowserProtection(BrowserProtectionRequest),
    /// `closeUnreadableBrowser`, handled by the service outside the engine.
    CloseUnreadableBrowser(BrowserProcessRequest),
    /// Screen Time protection on Mac, handled by the service outside the engine. Replies are
    /// [`crate::screen_time::ScreenTimeReply`].
    ScreenTime(ScreenTimeRequest),
    /// Device sync, handled by the sync node. Replies are [`crate::sync::SyncReply`].
    Sync(SyncRequest),
}

#[derive(Deserialize)]
struct Envelope {
    op: String,
    #[serde(default)]
    request: Option<Value>,
}

impl Request {
    /// Decodes one request message. Oversized input fails with `request_too_large`,
    /// an unknown op with `invalid_request`, and malformed JSON with `service_error`.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        check_size(bytes.len(), Error::RequestTooLarge)?;
        let envelope: Envelope = serde_json::from_slice(bytes).map_err(malformed)?;
        let op = envelope.op.as_str();
        if BROWSER_PROTECTION_OPS.contains(&op) {
            return BrowserProtectionRequest::decode(op, envelope.request)
                .map(Self::BrowserProtection);
        }
        if SCREEN_TIME_OPS.contains(&op) {
            return serde_json::from_slice(bytes)
                .map(Self::ScreenTime)
                .map_err(malformed);
        }
        if SYNC_OPS.contains(&op) {
            // Ops without a body ignore any body they get.
            return match op {
                "confirmPairing" => Ok(SyncRequest::ConfirmPairing),
                "cancelPairing" => Ok(SyncRequest::CancelPairing),
                _ => serde_json::from_slice(bytes).map_err(malformed),
            }
            .map(Self::Sync);
        }
        let body = envelope.request;
        if op == CLOSE_UNREADABLE_BROWSER_OP {
            return body_of(body).map(Self::CloseUnreadableBrowser);
        }
        use ProtectedRequest as P;
        let request = match op {
            "list" => P::List,
            "create" => P::Create(body_of(body)?),
            "update" => P::Update(body_of(body)?),
            "delete" => P::Delete(body_of(body)?),
            "activate" => P::Activate(body_of(body)?),
            "requestBreak" => P::RequestBreak(body_of(body)?),
            "cancelBreak" => P::CancelBreak(body_of(body)?),
            "requestEnd" => P::RequestEnd(body_of(body)?),
            _ => return Err(unknown_op(op)),
        };
        Ok(Self::Protected(request))
    }

    /// Encodes the request the way clients send it.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let (op, body) = match self {
            Self::Sync(request) => return encode(request),
            Self::ScreenTime(request) => return encode(request),
            Self::Protected(request) => {
                use ProtectedRequest as P;
                let body = match request {
                    P::List => None,
                    P::Create(value) => Some(to_value(value)?),
                    P::Update(value) => Some(to_value(value)?),
                    P::Delete(value) | P::Activate(value) => Some(to_value(value)?),
                    P::RequestBreak(value) | P::CancelBreak(value) | P::RequestEnd(value) => {
                        Some(to_value(value)?)
                    }
                };
                (request.op(), body)
            }
            Self::BrowserProtection(request) => (request.op(), request.body()?),
            Self::CloseUnreadableBrowser(request) => {
                (CLOSE_UNREADABLE_BROWSER_OP, Some(to_value(request)?))
            }
        };
        let mut object = Map::new();
        object.insert("op".to_owned(), Value::String(op.to_owned()));
        if let Some(body) = body {
            object.insert("request".to_owned(), body);
        }
        encode(&Value::Object(object))
    }
}

impl ProtectedRequest {
    pub fn op(&self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Create(_) => "create",
            Self::Update(_) => "update",
            Self::Delete(_) => "delete",
            Self::Activate(_) => "activate",
            Self::RequestBreak(_) => "requestBreak",
            Self::CancelBreak(_) => "cancelBreak",
            Self::RequestEnd(_) => "requestEnd",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorPayload {
    #[serde(default = "unknown_code")]
    pub code: String,
    #[serde(default = "default_error_message")]
    pub message: String,
}

fn unknown_code() -> String {
    "unknown".to_owned()
}

fn default_error_message() -> String {
    "Protection could not complete the request.".to_owned()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorPayload>,
}

impl Reply {
    pub fn success(snapshot: Snapshot) -> Self {
        Self {
            snapshot: Some(snapshot),
            error: None,
        }
    }

    /// The error code and its message, cut to 512 UTF-8 bytes.
    pub fn failure(error: &Error) -> Self {
        Self {
            snapshot: None,
            error: Some(ErrorPayload {
                code: error.code().to_owned(),
                message: crate::model::utf8_prefix(&error.to_string(), MAXIMUM_ERROR_MESSAGE_BYTES),
            }),
        }
    }

    pub fn from_result(result: Result<Snapshot, Error>) -> Self {
        match result {
            Ok(snapshot) => Self::success(snapshot),
            Err(error) => Self::failure(&error),
        }
    }

    /// Encodes the reply for the wire. A reply over 1 MiB becomes `response_too_large`.
    pub fn encode_for_wire(&self) -> Vec<u8> {
        encode(self).unwrap_or_else(|_| {
            let fallback = Reply {
                snapshot: None,
                error: Some(ErrorPayload {
                    code: "response_too_large".to_owned(),
                    message: "The protected state is too large to return safely.".to_owned(),
                }),
            };
            encode(&fallback).expect("the fallback reply is small")
        })
    }
}

/// IPC encoding: sorted keys, `blockedApplications: []` beside every rules and
/// restrictions object (the Mac 0.2.26 app requires it), at most 1 MiB.
pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, Error> {
    let mut value =
        serde_json::to_value(value).map_err(|error| Error::Invalid(error.to_string()))?;
    add_blocked_applications(&mut value);
    let bytes = serde_json::to_vec(&value).map_err(|error| Error::Invalid(error.to_string()))?;
    check_size(
        bytes.len(),
        Error::Invalid("The service reply is too large.".to_owned()),
    )?;
    Ok(bytes)
}

/// Decodes an IPC message body, such as a reply on the client side.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    check_size(bytes.len(), Error::RequestTooLarge)?;
    serde_json::from_slice(bytes).map_err(malformed)
}

/// Prefixes a message with its u32 little-endian length.
pub fn frame(payload: &[u8]) -> Result<Vec<u8>, Error> {
    check_size(payload.len(), Error::RequestTooLarge)?;
    let length = u32::try_from(payload.len()).map_err(|_| Error::RequestTooLarge)?;
    let mut framed = Vec::with_capacity(payload.len() + 4);
    framed.extend_from_slice(&length.to_le_bytes());
    framed.extend_from_slice(payload);
    Ok(framed)
}

/// Reads a frame header. Fails before allocation when the message is too large.
pub fn frame_length(header: [u8; 4]) -> Result<usize, Error> {
    let length = u32::from_le_bytes(header) as usize;
    check_size(length, Error::RequestTooLarge)?;
    Ok(length)
}

fn add_blocked_applications(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(add_blocked_applications),
        Value::Object(object) => {
            for (key, child) in object.iter_mut() {
                if matches!(key.as_str(), "rules" | "effectiveRestrictions") {
                    if let Value::Object(fields) = child {
                        fields.insert("blockedApplications".to_owned(), Value::Array(Vec::new()));
                    }
                }
                add_blocked_applications(child);
            }
        }
        _ => {}
    }
}

fn check_size(length: usize, error: Error) -> Result<(), Error> {
    if length > MAXIMUM_PAYLOAD_BYTES {
        Err(error)
    } else {
        Ok(())
    }
}

fn body_of<T: DeserializeOwned>(body: Option<Value>) -> Result<T, Error> {
    serde_json::from_value(body.unwrap_or(Value::Null)).map_err(malformed)
}

fn to_value<T: Serialize>(value: &T) -> Result<Value, Error> {
    serde_json::to_value(value).map_err(|error| Error::Invalid(error.to_string()))
}

fn malformed(error: serde_json::Error) -> Error {
    Error::MalformedRequest(error.to_string())
}

fn unknown_op(op: &str) -> Error {
    Error::InvalidRequest(format!(
        "The service does not support the operation {}.",
        crate::model::utf8_prefix(op, 64)
    ))
}
