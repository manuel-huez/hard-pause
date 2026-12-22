//! Calls to the Hard Pause service over its pipes, and the errors the UI reads.

use std::time::Duration;

use hard_pause_engine::ipc::{self, Request};
use serde::Serialize;
use serde_json::Value;

/// A rejected command: `{ code, message }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HostError {
    pub code: String,
    pub message: String,
}

impl HostError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new("service_unavailable", message)
    }
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The ops the UI sends (`ui/src/app/commands.ts`). Others never reach the service.
const UI_OPS: [&str; 17] = [
    "list",
    "create",
    "update",
    "delete",
    "activate",
    "requestBreak",
    "cancelBreak",
    "requestEnd",
    "browserProtectionStatus",
    "beginBrowserProtectionSetup",
    "requestBrowserProtectionEnd",
    "releaseBrowserProtection",
    "syncStatus",
    "beginPairing",
    "confirmPairing",
    "cancelPairing",
    "removeDevice",
];

/// `{op, payload}` from the UI as the service request `{"op", "request"}`. Only
/// [`UI_OPS`] pass. The request is decoded and encoded again with the shared contract,
/// so ops without a body omit it.
pub fn encode_ui_request(op: &str, payload: Option<Value>) -> Result<Vec<u8>, Value> {
    if !UI_OPS.contains(&op) {
        return Err(failure_reply(&hard_pause_engine::Error::InvalidRequest(
            "The app cannot send this request.".to_owned(),
        )));
    }
    let mut envelope = serde_json::Map::new();
    envelope.insert("op".to_owned(), Value::String(op.to_owned()));
    if let Some(payload) = payload.filter(|payload| !payload.is_null()) {
        envelope.insert("request".to_owned(), payload);
    }
    let bytes = serde_json::to_vec(&envelope).unwrap_or_default();
    Request::decode(&bytes)
        .and_then(|request| request.encode())
        .map_err(|error| failure_reply(&error))
}

/// An `{error:{code,message}}` reply, as the service sends it.
fn failure_reply(error: &hard_pause_engine::Error) -> Value {
    serde_json::to_value(ipc::Reply::failure(error)).unwrap_or(Value::Null)
}

/// Sends one main-pipe request and returns the service's JSON reply.
pub fn call(request: &[u8]) -> Result<Value, HostError> {
    let reply = imp::call(
        hard_pause_desktop::names::SERVICE_ENDPOINT,
        request,
        hard_pause_desktop::names::CALL_TIMEOUT,
    )?;
    serde_json::from_slice(&reply)
        .map_err(|_| HostError::unavailable("The Hard Pause service returned an invalid response."))
}

/// Sends one update-pipe request and returns the reply bytes.
pub fn call_updates(request: &[u8]) -> Result<Vec<u8>, HostError> {
    imp::call(
        hard_pause_desktop::names::APP_ENDPOINT,
        request,
        hard_pause_desktop::names::UPDATE_CALL_TIMEOUT,
    )
}

/// The `list` request.
pub fn list_request() -> Vec<u8> {
    Request::Protected(ipc::ProtectedRequest::List)
        .encode()
        .unwrap_or_default()
}

#[cfg(windows)]
mod imp {
    use super::*;
    use hard_pause_desktop::pipe::{self, PipeError};

    pub fn call(name: &str, request: &[u8], timeout: Duration) -> Result<Vec<u8>, HostError> {
        pipe::call(name, request, timeout).map_err(|error| match error {
            PipeError::Unavailable(_) if !crate::win::service_installed() => HostError::new(
                "service_not_installed",
                "Hard Pause protection is not installed.",
            ),
            error => HostError::unavailable(error.to_string()),
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn call(_: &str, _: &[u8], _: Duration) -> Result<Vec<u8>, HostError> {
        Err(HostError::unavailable(
            "The Hard Pause service runs only on Windows.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sends_the_body_only_for_ops_that_have_one() {
        let encoded = |op, payload| -> Value {
            serde_json::from_slice(&encode_ui_request(op, payload).unwrap()).unwrap()
        };
        assert_eq!(encoded("list", Some(json!({}))), json!({ "op": "list" }));
        assert_eq!(
            encoded("browserProtectionStatus", Some(json!({}))),
            json!({ "op": "browserProtectionStatus" })
        );
        for op in ["confirmPairing", "cancelPairing"] {
            assert_eq!(encoded(op, Some(json!({}))), json!({ "op": op }));
        }
        assert_eq!(
            encoded(
                "beginBrowserProtectionSetup",
                Some(json!({ "replaceForeign": false, "safeSearch": true }))
            )["request"]["safeSearch"],
            json!(true)
        );
        let id = "6F9619FF-8B86-D011-B42D-00C04FC964FF";
        assert_eq!(
            encoded("requestBreak", Some(json!({ "id": id }))),
            json!({ "op": "requestBreak", "request": { "id": id } })
        );
    }

    #[test]
    fn rejects_unknown_ops_and_bad_bodies_as_replies() {
        for op in [
            "format",
            "closeUnreadableBrowser",
            "prepareUpdate",
            "repairBrowserProtection",
        ] {
            let error = encode_ui_request(op, Some(json!({}))).unwrap_err();
            assert_eq!(error["error"]["code"], "invalid_request", "{op}");
        }
        let error = encode_ui_request("activate", Some(json!({}))).unwrap_err();
        assert!(error["error"]["code"].is_string());
    }
}
