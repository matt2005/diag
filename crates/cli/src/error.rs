//! The failures a command can end with, and the exit code each one maps to.

use std::fmt;

use opencardev_core::{CoreError, RefusalReason};
use opencardev_transports::elm327::SerialError;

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

/// A serial failure is an operational failure (exit code 1). The text is the detail, which
/// names the port and why it was refused; the core error inside has no room for that.
impl From<SerialError> for Failure {
    fn from(error: SerialError) -> Self {
        Self::Operation(error.detail)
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
                RefusalReason::IdentityEcuMismatch => {
                    "identity was read from a different ECU than the target"
                }
                RefusalReason::IdentityMismatch => "ECU identity does not match the vehicle",
                RefusalReason::IdentityUnknown => "ECU identity could not be verified",
                RefusalReason::ConfirmationDeclined => "confirmation declined",
                RefusalReason::TokenMismatch => "authorization does not match this write",
            };
            format!("not authorized: {check}")
        }
        CoreError::SessionClosed => "session is closed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencardev_core::TransportReason;

    #[test]
    fn exit_codes_follow_the_usage_text() {
        assert_eq!(Failure::Usage(String::new()).exit_code(), 2);
        for failure in [
            Failure::Unsupported(String::new()),
            Failure::Declined,
            Failure::Operation(String::new()),
        ] {
            assert_eq!(failure.exit_code(), 1);
            assert!(!failure.is_usage());
        }
    }

    #[test]
    fn declined_says_nothing_was_sent() {
        assert_eq!(
            Failure::Declined.to_string(),
            "not confirmed; nothing was sent"
        );
    }

    #[test]
    fn core_errors_become_operational_failures_with_text() {
        let cases = [
            (
                CoreError::Transport {
                    reason: TransportReason::Disconnected,
                },
                "transport failed (Disconnected)",
            ),
            (
                CoreError::Unsupported { capability: "x" },
                "not supported: x",
            ),
            (
                CoreError::Adapter {
                    code: 0x0A,
                    description: "busy".to_owned(),
                },
                "adapter refused the request (status 0x0A): busy",
            ),
            (
                CoreError::InvalidArgument { what: "w" },
                "invalid argument: w",
            ),
            (CoreError::Protocol { what: "p" }, "protocol error: p"),
            (
                CoreError::NegativeResponse {
                    service: 0x22,
                    code: 0x31,
                },
                "ECU refused service 0x22 with response code 0x31",
            ),
            (CoreError::Timeout, "timed out waiting for a reply"),
            (CoreError::SessionClosed, "session is closed"),
        ];
        for (error, text) in cases {
            let failure = Failure::from(error);
            assert_eq!(failure, Failure::Operation(text.to_owned()));
            assert_eq!(failure.exit_code(), 1);
        }
    }

    /// SIMULATED. A serial refusal keeps the port-naming detail and exits 1, and the
    /// ATI identity refusal is not turned into a usage error or a success.
    #[test]
    fn serial_errors_become_operational_failures_with_the_detail() {
        let error = SerialError {
            error: CoreError::Protocol {
                what: "the port did not identify as an ELM327",
            },
            detail: "COM6 was refused before any setup command".to_owned(),
        };
        let failure = Failure::from(error);
        assert_eq!(
            failure,
            Failure::Operation("COM6 was refused before any setup command".to_owned())
        );
        assert_eq!(failure.exit_code(), 1);
        assert!(!failure.is_usage());
    }

    #[test]
    fn each_refusal_reason_has_its_own_text() {
        let texts: Vec<String> = [
            RefusalReason::ExplicitVehicle,
            RefusalReason::IdentityEcuMismatch,
            RefusalReason::IdentityMismatch,
            RefusalReason::IdentityUnknown,
            RefusalReason::ConfirmationDeclined,
            RefusalReason::TokenMismatch,
        ]
        .into_iter()
        .map(|reason| describe(&CoreError::NotAuthorized { reason }))
        .collect();
        for text in &texts {
            assert!(text.starts_with("not authorized: "), "{text}");
        }
        let mut unique = texts.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 6, "{texts:?}");
    }
}
