// SPDX-License-Identifier: GPL-3.0-only
use opencardev_core::{CoreError, RefusalReason, TransportReason};

/// A failure with its text fields borrowed. `CoreError` holds `&'static str` and the FFI
/// error holds `String`, so neither can be the input of one shared function; this is what
/// both convert to. The wording is written once, in [`describe_view`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorView<'a> {
    Transport { reason: TransportReason },
    Unsupported { capability: &'a str },
    Adapter { code: u32, description: &'a str },
    InvalidArgument { what: &'a str },
    Protocol { what: &'a str },
    NegativeResponse { service: u8, code: u8 },
    Timeout,
    NotAuthorized { reason: RefusalReason },
    SessionClosed,
}

impl<'a> From<&'a CoreError> for ErrorView<'a> {
    fn from(error: &'a CoreError) -> Self {
        match error {
            CoreError::Transport { reason } => Self::Transport { reason: *reason },
            CoreError::Unsupported { capability } => Self::Unsupported { capability },
            CoreError::Adapter { code, description } => Self::Adapter {
                code: *code,
                description,
            },
            CoreError::InvalidArgument { what } => Self::InvalidArgument { what },
            CoreError::Protocol { what } => Self::Protocol { what },
            CoreError::NegativeResponse { service, code } => Self::NegativeResponse {
                service: *service,
                code: *code,
            },
            CoreError::Timeout => Self::Timeout,
            CoreError::NotAuthorized { reason } => Self::NotAuthorized { reason: *reason },
            CoreError::SessionClosed => Self::SessionClosed,
        }
    }
}

/// What an ELM327 prints when its automatic protocol search found no vehicle.
const SEARCH_FAILED: &str = "UNABLE TO CONNECT";

/// Renders a core error for the user.
pub fn describe(error: &CoreError) -> String {
    describe_view(ErrorView::from(error))
}

/// The one place a failure's wording is written. The `match` is exhaustive, so a new
/// variant breaks the build here.
pub fn describe_view(error: ErrorView<'_>) -> String {
    match error {
        ErrorView::Transport { reason } => format!("transport failed ({reason:?})"),
        ErrorView::Unsupported { capability } => format!("not supported: {capability}"),
        // The ELM327's own line for a protocol search that found nothing. The request was
        // understood, so it is not a refusal: say what happened, and keep the adapter's text.
        ErrorView::Adapter {
            code: 0,
            description,
        } if description.starts_with(SEARCH_FAILED) => {
            format!(
                "no vehicle answered: the adapter's protocol search found nothing ({description})"
            )
        }
        ErrorView::Adapter { code, description } => {
            format!("adapter refused the request (status 0x{code:02X}): {description}")
        }
        ErrorView::InvalidArgument { what } => format!("invalid argument: {what}"),
        ErrorView::Protocol { what } => format!("protocol error: {what}"),
        ErrorView::NegativeResponse { service, code } => {
            format!("ECU refused service 0x{service:02X} with response code 0x{code:02X}")
        }
        ErrorView::Timeout => "timed out waiting for a reply".to_owned(),
        ErrorView::NotAuthorized { reason } => {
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
        ErrorView::SessionClosed => "session is closed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_errors_have_their_text() {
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
            assert_eq!(describe(&error), text);
        }
    }

    #[test]
    fn a_failed_protocol_search_says_no_vehicle_answered_and_other_adapter_lines_stay_refusals() {
        let adapter = |code, description: &str| CoreError::Adapter {
            code,
            description: description.to_owned(),
        };
        assert_eq!(
            describe(&adapter(0, "UNABLE TO CONNECT after 03")),
            "no vehicle answered: the adapter's protocol search found nothing (UNABLE TO CONNECT after 03)"
        );
        assert_eq!(
            describe(&adapter(0, "? after 0100")),
            "adapter refused the request (status 0x00): ? after 0100"
        );
        // A coded refusal is the adapter's own status, whatever its text says.
        assert_eq!(
            describe(&adapter(7, "UNABLE TO CONNECT")),
            "adapter refused the request (status 0x07): UNABLE TO CONNECT"
        );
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

    #[test]
    fn an_owned_failure_reads_the_same_as_a_core_one() {
        // The FFI error holds Strings; it builds the view from them. Same text out.
        let owned = String::from("busy");
        assert_eq!(
            describe_view(ErrorView::Adapter {
                code: 0x0A,
                description: &owned,
            }),
            describe(&CoreError::Adapter {
                code: 0x0A,
                description: "busy".to_owned(),
            })
        );
    }
}
