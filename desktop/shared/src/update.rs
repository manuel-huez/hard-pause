//! The update pipe contract between the app and the service.
//!
//! Requests use the main pipe envelope: `{"op":"installationStatus"}` or
//! `{"op":"requestUpdate","request":{"installerPath","signature"}}`. `signature` is the
//! `signature` field of the release `latest.json` (Tauri updater format: base64 of the
//! minisign signature file). Replies are `{"status":{..}}`, `{"ticket":".."}` or
//! `{"error":{"code","message"}}`.

use hard_pause_engine::ipc::{self, ErrorPayload};
use hard_pause_engine::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The end of a release file name: `HardPause_<version>` and this.
#[cfg(windows)]
pub const INSTALLER_SUFFIX: &str = "_x64-setup.exe";
#[cfg(target_os = "linux")]
pub const INSTALLER_SUFFIX: &str = "_amd64.deb";
#[cfg(target_os = "macos")]
pub const INSTALLER_SUFFIX: &str = "_macos.zip";

pub const INSTALLATION_STATUS_OP: &str = "installationStatus";
pub const REQUEST_UPDATE_OP: &str = "requestUpdate";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestUpdate {
    /// The downloaded installer (Windows), package (Linux) or zipped app (Mac).
    pub installer_path: String,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateRequest {
    InstallationStatus,
    RequestUpdate(RequestUpdate),
}

#[derive(Deserialize)]
struct Envelope {
    op: String,
    #[serde(default)]
    request: Option<Value>,
}

impl UpdateRequest {
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let envelope: Envelope = ipc::decode(bytes)?;
        match envelope.op.as_str() {
            INSTALLATION_STATUS_OP => Ok(Self::InstallationStatus),
            REQUEST_UPDATE_OP => serde_json::from_value(envelope.request.unwrap_or(Value::Null))
                .map(Self::RequestUpdate)
                .map_err(|error| Error::MalformedRequest(error.to_string())),
            _ => Err(Error::InvalidRequest(
                "The update service does not support this operation.".to_owned(),
            )),
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let value = match self {
            Self::InstallationStatus => serde_json::json!({ "op": INSTALLATION_STATUS_OP }),
            Self::RequestUpdate(request) => {
                serde_json::json!({ "op": REQUEST_UPDATE_OP, "request": request })
            }
        };
        ipc::encode(&value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationStatus {
    /// The IPC contract version.
    pub service_version: String,
    /// The installed release, such as `0.3.0`.
    pub release_version: String,
    /// False when this build has no update signing key.
    pub updates_enabled: bool,
    pub update_in_progress: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<InstallationStatus>,
    /// Set when the installer started. The service stops and restarts during the install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorPayload>,
}

impl UpdateReply {
    pub fn failure(error: &Error) -> Self {
        let reply = ipc::Reply::failure(error);
        Self {
            error: reply.error,
            ..Self::default()
        }
    }

    pub fn encode_for_wire(&self) -> Vec<u8> {
        ipc::encode(self).unwrap_or_else(|error| {
            ipc::encode(&Self::failure(&error)).expect("an error reply is small")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip() {
        for request in [
            UpdateRequest::InstallationStatus,
            UpdateRequest::RequestUpdate(RequestUpdate {
                installer_path: r"C:\Users\a\Downloads\HardPause_0.3.0_x64-setup.exe".to_owned(),
                signature: "c2ln".to_owned(),
            }),
        ] {
            assert_eq!(
                UpdateRequest::decode(&request.encode().unwrap()).unwrap(),
                request
            );
        }
        assert_eq!(
            UpdateRequest::decode(br#"{"op":"list"}"#)
                .unwrap_err()
                .code(),
            "invalid_request"
        );
        assert_eq!(
            UpdateRequest::decode(br#"{"op":"requestUpdate"}"#)
                .unwrap_err()
                .code(),
            "service_error"
        );
    }

    #[test]
    fn replies_omit_empty_fields() {
        let reply = UpdateReply {
            ticket: Some("T".to_owned()),
            ..UpdateReply::default()
        };
        assert_eq!(reply.encode_for_wire(), br#"{"ticket":"T"}"#);
        let failure = UpdateReply::failure(&Error::UpdateInProgress);
        let value: Value = serde_json::from_slice(&failure.encode_for_wire()).unwrap();
        assert_eq!(value["error"]["code"], "update_in_progress");
    }
}
