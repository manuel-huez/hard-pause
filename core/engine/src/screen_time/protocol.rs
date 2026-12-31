use std::fmt;

use serde::{Deserialize, Serialize};

use super::{Configuration, WebsiteTargets};
use crate::ipc::{self, ErrorPayload, MAXIMUM_ERROR_MESSAGE_BYTES};
use crate::model::{utf8_prefix, Id};
use crate::Error;

/// The Screen Time code. Its text never appears in logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Passcode(String);

impl Passcode {
    pub fn new(value: String) -> Result<Self, ScreenTimeError> {
        if value.len() == 4 && value.bytes().all(|byte| byte.is_ascii_digit()) {
            Ok(Self(value))
        } else {
            Err(ScreenTimeError::CredentialUnavailable)
        }
    }

    pub(super) fn generate() -> Result<Self, ScreenTimeError> {
        let mut digits = String::new();
        while digits.len() < 4 {
            let mut byte = [0];
            getrandom::fill(&mut byte).map_err(|_| ScreenTimeError::CredentialStoreFailed)?;
            // Bytes from 250 up would make some digits more likely.
            if byte[0] < 250 {
                digits.push(char::from(b'0' + byte[0] % 10));
            }
        }
        Ok(Self(digits))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Passcode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PublicPhase {
    Inactive,
    PendingSetup,
    Active,
    WaitingForFullUnlock,
    ReadyForRelease,
    ReleaseInProgress,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenTimeSnapshot {
    pub phase: PublicPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<Configuration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_delay: Option<f64>,
    #[serde(
        rename = "operationID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_id: Option<Id>,
    pub website_sync_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_website_targets: Option<WebsiteTargets>,
    /// Screen Time no longer matches: its web filter is off or misses a website. `None` when
    /// this is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<bool>,
}

/// The code with the operation it belongs to. Only the app receives it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credential {
    #[serde(rename = "operationID")]
    pub operation_id: Id,
    pub passcode: Passcode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationRequest {
    #[serde(rename = "operationID")]
    pub operation_id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_across_devices_verified: Option<bool>,
}

/// Starts protection for a code that Screen Time already uses, from its synced backup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RestoreRequest {
    pub passcode: Passcode,
    pub setup: Configuration,
}

/// The websites to bring into Screen Time and those that Hard Pause added before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebsiteSync {
    /// Set after a claim. `completeWebsiteSync` needs it.
    #[serde(
        rename = "operationID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_id: Option<Id>,
    pub passcode: Passcode,
    pub targets: WebsiteTargets,
    pub mirrored: WebsiteTargets,
}

/// Records which websites the app will add before it adds them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebsiteSyncClaim {
    pub domains: Vec<String>,
    pub allowed_domains: Vec<String>,
    pub expected_domains: Vec<String>,
    pub expected_allowed_domains: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebsiteSyncCompletion {
    #[serde(rename = "operationID")]
    pub operation_id: Id,
    pub verified_domains: Vec<String>,
    pub verified_allowed_domains: Vec<String>,
    pub mirrored_domains: Vec<String>,
    pub mirrored_allowed_domains: Vec<String>,
}

/// Screen Time operations as they travel to the service: `{"op", "request"?}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", content = "request")]
pub enum ScreenTimeRequest {
    #[serde(rename = "screenTimeStatus")]
    Status,
    #[serde(rename = "beginScreenTimeSetup")]
    BeginSetup(Configuration),
    #[serde(rename = "resumeScreenTimeSetup")]
    ResumeSetup(OperationRequest),
    #[serde(rename = "completeScreenTimeSetup")]
    CompleteSetup(OperationRequest),
    #[serde(rename = "requestScreenTimeEnd")]
    RequestEnd,
    #[serde(rename = "beginScreenTimeRelease")]
    BeginRelease,
    #[serde(rename = "completeScreenTimeRelease")]
    CompleteRelease(OperationRequest),
    #[serde(rename = "restoreScreenTime")]
    Restore(RestoreRequest),
    /// The current code, for the iCloud Keychain backup and for repair.
    #[serde(rename = "currentScreenTimeCode")]
    CurrentCode,
    /// The code removed at the last full unlock, for devices that still use it.
    #[serde(rename = "lastScreenTimeCode")]
    LastCode,
    #[serde(rename = "inspectWebsiteSync")]
    InspectWebsites,
    #[serde(rename = "claimWebsiteSync")]
    ClaimWebsites(WebsiteSyncClaim),
    #[serde(rename = "completeWebsiteSync")]
    CompleteWebsites(WebsiteSyncCompletion),
}

pub const SCREEN_TIME_OPS: [&str; 13] = [
    "screenTimeStatus",
    "beginScreenTimeSetup",
    "resumeScreenTimeSetup",
    "completeScreenTimeSetup",
    "requestScreenTimeEnd",
    "beginScreenTimeRelease",
    "completeScreenTimeRelease",
    "restoreScreenTime",
    "currentScreenTimeCode",
    "lastScreenTimeCode",
    "inspectWebsiteSync",
    "claimWebsiteSync",
    "completeWebsiteSync",
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenTimeReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_time: Option<ScreenTimeSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<Credential>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_code: Option<Passcode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website_sync: Option<WebsiteSync>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorPayload>,
}

impl ScreenTimeReply {
    pub fn failure(error: &ScreenTimeError) -> Self {
        Self {
            error: Some(ErrorPayload {
                code: error.code().to_owned(),
                message: utf8_prefix(&error.to_string(), MAXIMUM_ERROR_MESSAGE_BYTES),
            }),
            ..Self::default()
        }
    }

    pub fn encode_for_wire(&self) -> Vec<u8> {
        ipc::encode(self).unwrap_or_else(|_| {
            ipc::encode(&Self::failure(&ScreenTimeError::StateUnavailable))
                .expect("an error reply is small")
        })
    }
}

pub(super) const WEBSITE_SYNC_UNAVAILABLE: ScreenTimeError =
    ScreenTimeError::InvalidRequest("Screen Time website sync is not available.");

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenTimeError {
    InvalidRequest(&'static str),
    SetupAlreadyPending,
    SetupNotPending,
    OperationMismatch,
    ProtectionNotActive,
    ReleaseAlreadyRequested,
    ReleaseNotReady,
    NormalProtectionActiveOrUnhealthy,
    ReleaseInProgress,
    CredentialUnavailable,
    CredentialStoreFailed,
    StateUnavailable,
    WebsiteSyncPending,
    WebsiteSyncTargetsChanged,
    /// The state file could not be read or written.
    Storage(Error),
}

impl ScreenTimeError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::SetupAlreadyPending => "setup_pending",
            Self::SetupNotPending => "setup_not_pending",
            Self::OperationMismatch => "operation_mismatch",
            Self::ProtectionNotActive => "protection_inactive",
            Self::ReleaseAlreadyRequested => "release_pending",
            Self::ReleaseNotReady => "release_not_ready",
            Self::NormalProtectionActiveOrUnhealthy => "normal_protection_active",
            Self::ReleaseInProgress => "release_in_progress",
            Self::CredentialUnavailable => "credential_unavailable",
            Self::CredentialStoreFailed => "credential_store_failed",
            Self::StateUnavailable => "state_unavailable",
            Self::WebsiteSyncPending => "website_sync_pending",
            Self::WebsiteSyncTargetsChanged => "website_sync_targets_changed",
            Self::Storage(error) => error.code(),
        }
    }
}

impl fmt::Display for ScreenTimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidRequest(message) => message,
            Self::SetupAlreadyPending => "Screen Time setup is already in progress.",
            Self::SetupNotPending => "Screen Time setup is not in progress.",
            Self::OperationMismatch => "The Screen Time change is out of date. Try again.",
            Self::ProtectionNotActive => "Screen Time protection is not on.",
            Self::ReleaseAlreadyRequested => "Screen Time protection is already ending.",
            Self::ReleaseNotReady => "The wait to remove the Screen Time code is not over.",
            Self::NormalProtectionActiveOrUnhealthy => {
                "A plan still needs Screen Time, or protection has a problem."
            }
            Self::ReleaseInProgress => "Remove the Screen Time code first.",
            Self::CredentialUnavailable => {
                "Hard Pause cannot read the Screen Time code. Nothing changed."
            }
            Self::CredentialStoreFailed => "Hard Pause cannot save the Screen Time code safely.",
            Self::StateUnavailable => "Hard Pause cannot read its Screen Time state.",
            Self::WebsiteSyncPending => "Update the websites in Screen Time first.",
            Self::WebsiteSyncTargetsChanged => {
                "Your plans changed during the Screen Time update. Update the websites again."
            }
            Self::Storage(error) => return error.fmt(f),
        })
    }
}

impl std::error::Error for ScreenTimeError {}

impl From<Error> for ScreenTimeError {
    fn from(error: Error) -> Self {
        Self::Storage(error)
    }
}
