// SPDX-License-Identifier: GPL-3.0-only
//! The failures a command can end with, and the exit code each one maps to.

use std::fmt;

use opencardev_core::CoreError;
use opencardev_present::describe;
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
        Self::Operation(describe(&error, crate::locale::output_locale()))
    }
}

/// A serial failure is an operational failure (exit code 1). The text is the detail, which
/// names the port and why it was refused; the core error inside has no room for that.
impl From<SerialError> for Failure {
    fn from(error: SerialError) -> Self {
        Self::Operation(error.detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The wording is tested in `opencardev-present`; this checks the CLI uses it and exits 1.
    #[test]
    fn core_errors_become_operational_failures_with_the_shared_text() {
        for error in [
            CoreError::Timeout,
            CoreError::NegativeResponse {
                service: 0x22,
                code: 0x31,
            },
        ] {
            let failure = Failure::from(error.clone());
            assert_eq!(
                failure,
                Failure::Operation(describe(&error, crate::locale::output_locale()))
            );
            assert_eq!(failure.exit_code(), 1);
        }
        assert_eq!(
            Failure::from(CoreError::NegativeResponse {
                service: 0x22,
                code: 0x31,
            })
            .to_string(),
            "ECU refused service 0x22 with response code 0x31 (request out of range). Next: this ECU answered, so the connection works; it did not accept that request"
        );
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
}
