//! IPC of device sync: requests from the app and the status it shows. The sync node in
//! `core/sync` answers them.

use serde::{Deserialize, Serialize};

use crate::ipc::ErrorPayload;
use crate::Id;

pub const SYNC_OPS: [&str; 5] = [
    "syncStatus",
    "beginPairing",
    "confirmPairing",
    "cancelPairing",
    "removeDevice",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "request", rename_all = "camelCase")]
pub enum SyncRequest {
    /// `looking` keeps this device visible for pairing for a few seconds.
    SyncStatus {
        #[serde(default)]
        looking: bool,
    },
    BeginPairing {
        id: String,
    },
    ConfirmPairing,
    /// Also closes a failed pairing.
    CancelPairing,
    /// Stops the sync, only when the peer is `removable`. Blocks stay as they are.
    RemoveDevice {
        id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// `mac` or `windows`.
    pub platform: String,
    /// The app version. Unknown until the device connects, and for versions before 0.3.11.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PeerState {
    Synced,
    Syncing,
    Away,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerStatus {
    #[serde(flatten)]
    pub device: Device,
    pub state: PeerState,
    /// Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<f64>,
    /// Blocks that also wait for their end on that device.
    #[serde(rename = "waitingBlockIDs")]
    pub waiting_block_ids: Vec<Id>,
    /// False while a block is active on either device.
    pub removable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PairingStage {
    Connecting,
    /// Both devices show `code`.
    Compare,
    /// Confirmed here; the other device must still confirm.
    Confirmed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingStatus {
    pub device: Device,
    pub stage: PairingStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub device: Device,
    pub peers: Vec<PeerStatus>,
    /// Devices on this network that can be paired.
    pub nearby: Vec<Device>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<PairingStatus>,
    /// Why this device cannot be found, when discovery failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
}

/// `{"sync":{...}}` or `{"error":{...}}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<SyncStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorPayload>,
}

impl SyncReply {
    pub fn failure(message: &str) -> Self {
        Self {
            sync: None,
            error: Some(ErrorPayload {
                code: "sync_failed".to_owned(),
                message: message.to_owned(),
            }),
        }
    }
}
