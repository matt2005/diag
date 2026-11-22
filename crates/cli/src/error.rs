//! The failures a command can end with, and the exit code each one maps to.

use std::fmt;

use opencardev_core::{CoreError, RefusalReason};

/// Why a command did not complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The command line is malformed. Exit code 2.
    Usage(String),
    /// The platform cannot do what was asked.
    Unsupported(String),
    /// The user did not confirm traffic to an ECU. Nothing was sent.
    Declined,
    /// The adapter, the driver, or the bus failed.
    Operation(String),
}

impl Failure {
    /// Exit code 2 is a usage error and 1 is an operational failure (see USAGE).
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => 2,
            Self::Unsupported(_) | Self::Declined | Self::Operation(_) => 1,
        }
    }

    pub fn is_usage(&self) -> bool {
        matches!(self, Self::Usage(_))
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(text) | Self::Unsupported(text) | Self::Operation(text) => {
                f.write_str(text)
            }
            Self::Declined => f.write_str("not confirmed; nothing was sent"),
        }
    }
}

impl From<CoreError> for Failure {
    fn from(error: CoreError) -> Self {
        Self::Operation(describe(&error))
    }
}

/// Renders a core error for the user. The core has no `Display`, so the text lives here.
pub fn describe(error: &CoreError) -> String {
    match error {
        CoreError::Transport { reason } => format!("transport failed ({reason:?})"),
        CoreError::Unsupported { capability } => format!("not supported: {capability}"),
        CoreError::Adapter { code, description } => {
            format!("adapter refused the request (status 0x{code:02X}): {description}")
        }
        CoreError::InvalidArgument { what } => format!("invalid argument: {what}"),
        CoreError::Protocol { what } => format!("protocol error: {what}"),
        CoreError::NegativeResponse { service, code } => {
            format!("ECU refused service 0x{service:02X} with response code 0x{code:02X}")
        }
        CoreError::Timeout => "timed out waiting for a reply".to_owned(),
        CoreError::NotAuthorized { reason } => {
            let check = match reason {
                RefusalReason::ExplicitVehicle => "no explicit vehicle was named",
                RefusalReason::IdentityMismatch => "ECU identity does not match the vehicle",
                RefusalReason::IdentityUnknown => "ECU identity could not be verified",
                RefusalReason::ConfirmationDeclined => "confirmation declined",
            };
            format!("not authorized: {check}")
        }
        CoreError::SessionClosed => "session is closed".to_owned(),
    }
}
