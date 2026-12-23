use std::fmt;

/// Every failure the engine, store, enforcers and IPC layer report.
/// `code()` is the stable IPC error code; `Display` is the user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// A validation failure with a user message (`invalid_state`).
    Invalid(String),
    BlockNotFound,
    RevisionConflict,
    ActiveBlockImmutable,
    Inactive,
    PendingRequestExists,
    NoPendingBreakRequest,
    BreakAlreadyActive,
    BlockLimitReached,
    AggregateLimitReached,
    UpdateUnavailable,
    UpdateInProgress,
    /// A Hard Pause (lockdown) plan needs browser protection to be active.
    /// Like the Mac `protectionNotActive`, this maps to `service_error`.
    ProtectionNotActive,
    RequestTooLarge,
    /// The request is well-formed JSON but names an unknown operation.
    InvalidRequest(String),
    /// The request JSON cannot be decoded. Maps to `service_error`, like the Mac service.
    MalformedRequest(String),
    UnreadableState(String),
    StateWriteFailed(String),
    EnforcementFailed(String),
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid_state",
            Self::BlockNotFound => "block_not_found",
            Self::RevisionConflict => "revision_conflict",
            Self::ActiveBlockImmutable => "active_block_immutable",
            Self::Inactive => "block_inactive",
            Self::PendingRequestExists => "request_pending",
            Self::NoPendingBreakRequest => "break_request_not_pending",
            Self::BreakAlreadyActive => "break_active",
            Self::BlockLimitReached => "block_limit",
            Self::AggregateLimitReached => "aggregate_limit",
            Self::UpdateUnavailable => "update_unavailable",
            Self::UpdateInProgress => "update_in_progress",
            Self::RequestTooLarge => "request_too_large",
            Self::InvalidRequest(_) => "invalid_request",
            Self::ProtectionNotActive
            | Self::MalformedRequest(_)
            | Self::UnreadableState(_)
            | Self::StateWriteFailed(_)
            | Self::EnforcementFailed(_) => "service_error",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) | Self::InvalidRequest(message) => f.write_str(message),
            Self::BlockNotFound => f.write_str("The block no longer exists."),
            Self::RevisionConflict => f.write_str("The block changed. Reload it and try again."),
            Self::ActiveBlockImmutable => f.write_str(
                "An active block can only gain rules. It cannot be weakened or deleted.",
            ),
            Self::Inactive => f.write_str("The block is not active."),
            Self::PendingRequestExists => {
                f.write_str("A request is already waiting and cannot be replaced.")
            }
            Self::NoPendingBreakRequest => {
                f.write_str("There is no pending break request to cancel.")
            }
            Self::BreakAlreadyActive => f.write_str("This block is already on a break."),
            Self::BlockLimitReached => f.write_str("Hard Pause supports up to 128 saved blocks."),
            Self::AggregateLimitReached => {
                f.write_str("The saved blocks contain too many rules for the protection service.")
            }
            Self::UpdateUnavailable => f.write_str(
                "Protection needs attention, so the service cannot prepare for an update.",
            ),
            Self::UpdateInProgress => {
                f.write_str("Another Hard Pause update is already in progress.")
            }
            Self::ProtectionNotActive => f.write_str("Browser protection is not active."),
            Self::RequestTooLarge => f.write_str("The service request is too large."),
            Self::MalformedRequest(detail) => write!(f, "The service request is invalid: {detail}"),
            Self::UnreadableState(detail) => {
                write!(f, "The protected state cannot be read: {detail}")
            }
            Self::StateWriteFailed(detail) => {
                write!(f, "The protected state cannot be saved: {detail}")
            }
            Self::EnforcementFailed(detail) => {
                write!(f, "Hard Pause cannot apply protection: {detail}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Maps a `hard_pause_core::policy` rejection code to its user message.
pub(crate) fn policy_error(code: &str) -> Error {
    Error::Invalid(
        match code {
            "too_many_rules" => "The block has too many rules.",
            "no_rules" => "Add a website or turn on the adult website filter.",
            "invalid_domain" => "The block contains an invalid or duplicate domain.",
            "invalid_url_pattern" => "The block contains an invalid or duplicate URL pattern.",
            "invalid_adult_rules" => "The adult website rules are inconsistent.",
            "invalid_mutation_name" => "Enter a block name with 120 characters or fewer.",
            "invalid_saved_name" => "A saved block name is invalid.",
            "invalid_break_delay" => "The break delay is outside the supported range.",
            "invalid_full_unlock_delay" => "The full unlock delay is outside the supported range.",
            "invalid_break_duration" => "The break duration is outside the supported range.",
            "invalid_fixed_duration" => "The fixed duration is outside the supported range.",
            "invalid_mutation_fixed_plan" => "A Hard Pause plan cannot end automatically.",
            "invalid_saved_fixed_plan" => "A saved Hard Pause plan cannot end automatically.",
            _ => "The policy validation is unavailable.",
        }
        .to_owned(),
    )
}
