//! Why a call to the service failed, for the named pipes and the Unix sockets.

use std::fmt;
use std::time::Duration;

#[derive(Debug)]
pub enum CallError {
    /// The service is not running, or it refused this user or program.
    Unavailable(String),
    TimedOut(Duration),
    /// The other side is not the service.
    Untrusted,
    /// The other side closed the connection or sent an incomplete message.
    Closed,
    TooLarge,
    Io(String),
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => f.write_str(message),
            Self::TimedOut(timeout) => write!(
                f,
                "The Hard Pause service did not respond within {} seconds.",
                timeout.as_secs()
            ),
            Self::Untrusted => f.write_str("The Hard Pause service could not be verified."),
            Self::Closed | Self::TooLarge => {
                f.write_str("The Hard Pause service returned an invalid response.")
            }
            Self::Io(error) => write!(f, "The Hard Pause service connection failed: {error}"),
        }
    }
}

impl std::error::Error for CallError {}
