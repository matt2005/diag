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

/// The one place a failure's wording is written: what happened, then, where there is
/// something the user can do, a second sentence that starts "Next:". Both are chosen by an
/// exhaustive `match`, so a new variant breaks the build here.
pub fn describe_view(error: ErrorView<'_>) -> String {
    let lead = lead(error);
    match next_step(error) {
        Some(step) => format!("{lead}. Next: {step}"),
        None => lead,
    }
}

/// The ELM327 lines that reach the user as adapter failures, as ELM327DSL v2.3 defines them
/// ("Error Messages and Alerts", pp. 91 to 93).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AdapterLine {
    SearchFailed,
    Misunderstood,
    BusBusy,
    BufferFull,
    Stopped,
    CanError,
    BusError,
    DataError,
    DataErrorInLine,
    RxErrorInLine,
    FeedbackError,
    InternalError,
    LowVoltageReset,
    PowerAlert,
}

/// Names an adapter's error line. The line may carry the request it answered
/// (`BUS BUSY after 0100`) and a leading `!` (PP 0F bit 1 prints `!ACT ALERT`).
fn adapter_line(description: &str) -> Option<AdapterLine> {
    if description.starts_with(SEARCH_FAILED) {
        return Some(AdapterLine::SearchFailed);
    }
    let line = description
        .split(" after ")
        .next()
        .unwrap_or(description)
        .trim()
        .trim_start_matches('!');
    Some(match line {
        "?" => AdapterLine::Misunderstood,
        "BUS BUSY" => AdapterLine::BusBusy,
        "BUFFER FULL" => AdapterLine::BufferFull,
        "STOPPED" => AdapterLine::Stopped,
        "CAN ERROR" => AdapterLine::CanError,
        "BUS ERROR" => AdapterLine::BusError,
        "DATA ERROR" => AdapterLine::DataError,
        "<DATA ERROR" => AdapterLine::DataErrorInLine,
        "<RX ERROR" => AdapterLine::RxErrorInLine,
        "FB ERROR" => AdapterLine::FeedbackError,
        "LV RESET" => AdapterLine::LowVoltageReset,
        "ACT ALERT" | "LP ALERT" => AdapterLine::PowerAlert,
        // ERRxx: an internal error with a two-digit code, ERR94 being a fatal CAN error (p. 92).
        other
            if other.len() == 5
                && other.starts_with("ERR")
                && other[3..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            AdapterLine::InternalError
        }
        _ => return None,
    })
}

/// What happened. The wording of every failure is what it was before the "Next:" sentence
/// was added, except that an adapter warning that is not a refusal no longer says "refused".
fn lead(error: ErrorView<'_>) -> String {
    match error {
        ErrorView::Transport { reason } => format!("transport failed ({reason:?})"),
        ErrorView::Unsupported { capability } => format!("not supported: {capability}"),
        // The ELM327's own line for a protocol search that found nothing. The request was
        // understood, so it is not a refusal: say what happened, and keep the adapter's text.
        ErrorView::Adapter {
            code: 0,
            description,
        } if adapter_line(description) == Some(AdapterLine::SearchFailed) => {
            format!(
                "no vehicle answered: the adapter's protocol search found nothing ({description})"
            )
        }
        // The other warning lines say what the adapter saw; none of them refuses anything.
        // `?` is the one reply that is a refusal: the adapter did not understand the command.
        ErrorView::Adapter {
            code: 0,
            description,
        } if adapter_line(description).is_some_and(|line| line != AdapterLine::Misunderstood) => {
            format!("the adapter reported {description}")
        }
        ErrorView::Adapter { code, description } => {
            format!("adapter refused the request (status 0x{code:02X}): {description}")
        }
        ErrorView::InvalidArgument { what } => format!("invalid argument: {what}"),
        ErrorView::Protocol { what } => format!("protocol error: {what}"),
        ErrorView::NegativeResponse { service, code } => {
            let text =
                format!("ECU refused service 0x{service:02X} with response code 0x{code:02X}");
            match negative_response_name(code) {
                Some(name) => format!("{text} ({name})"),
                None => text,
            }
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

/// The one thing the user can do about a failure, or `None` where there is nothing to
/// suggest (the message already names what to change, or the user cannot retry it). "No
/// vehicle answered" may also mean the adapter forgot its protocol (B4), which is why the
/// first step says to read again.
fn next_step(error: ErrorView<'_>) -> Option<&'static str> {
    match error {
        ErrorView::Transport { reason } => Some(match reason {
            TransportReason::Disconnected => {
                "unplug the adapter's USB cable and plug it in again, then run Test adapter"
            }
            TransportReason::PermissionDenied => {
                "allow USB access for the adapter when Android asks, then try again"
            }
            TransportReason::RadioOff => "turn Bluetooth on, then try again",
            TransportReason::Other => {
                "run Test adapter; if it fails again, unplug and replug the adapter"
            }
        }),
        ErrorView::Unsupported { .. } => None,
        ErrorView::Adapter {
            code: 0,
            description,
        } => adapter_line(description).map(|line| match line {
            AdapterLine::SearchFailed => {
                "check the adapter is on the OBD-II connector and the ignition is on, then try \
                 again. If other reads just worked, run Test adapter and read again: the adapter \
                 may have lost its protocol"
            }
            AdapterLine::Misunderstood => {
                "the adapter did not understand that command. Run Test adapter, note the \
                 firmware version it shows, and report it with the debug log"
            }
            AdapterLine::BusBusy => {
                "check the OBD-II connector and the adapter's wiring, then try again"
            }
            AdapterLine::BufferFull => {
                "some data was lost. Try again; on a busy bus use a receive filter"
            }
            AdapterLine::Stopped => {
                "something interrupted the request, usually a new command sent before the last \
                 one finished. Try again"
            }
            AdapterLine::CanError => {
                "check the connector, the ignition and the protocol, then try again"
            }
            AdapterLine::BusError => "check the connector, then try again",
            AdapterLine::DataError => "the vehicle answered but the reply was damaged. Try again",
            AdapterLine::DataErrorInLine => "a line of the reply was damaged. Try again",
            AdapterLine::RxErrorInLine => "check the protocol and bit rate, then try again",
            AdapterLine::FeedbackError => "check the adapter's wiring",
            AdapterLine::InternalError => {
                "the adapter needs a full reset. Unplug it and plug it in again, then run Test \
                 adapter"
            }
            AdapterLine::LowVoltageReset => {
                "the adapter reset after its supply dipped, so its settings are back to the \
                 defaults. Check its power, then run Test adapter"
            }
            AdapterLine::PowerAlert => {
                "the adapter was idle and is about to sleep. Send any command to keep it awake"
            }
        }),
        // A status the adapter chose itself is not guessed at.
        ErrorView::Adapter { .. } => None,
        ErrorView::InvalidArgument { .. } => None,
        ErrorView::Protocol { .. } => {
            Some("try again; if it repeats, record it with the debug log and report it")
        }
        // The ECU answered, so the link works: say that for the three codes that mean "not this
        // request", and leave the others with their name only.
        ErrorView::NegativeResponse { code, .. } => match code {
            0x11 | 0x12 | 0x31 => {
                Some("this ECU answered, so the connection works; it did not accept that request")
            }
            _ => None,
        },
        ErrorView::Timeout => Some("check the connection, then run Test adapter"),
        ErrorView::NotAuthorized { .. } => None,
        ErrorView::SessionClosed => Some("open the adapter again (Test adapter)"),
    }
}

/// The name of a UDS negative response code, as the OpenDIAG command line names them
/// (`opendiag-cli/src/obd/uds.rs`). Codes outside the table show their number only.
fn negative_response_name(code: u8) -> Option<&'static str> {
    Some(match code {
        0x10 => "general reject",
        0x11 => "service not supported",
        0x12 => "sub-function not supported",
        0x13 => "incorrect message length or invalid format",
        0x14 => "response too long",
        0x21 => "busy repeat request",
        0x22 => "conditions not correct",
        0x24 => "request sequence error",
        0x25 => "no response from subnet component",
        0x26 => "failure prevents execution of requested action",
        0x31 => "request out of range",
        0x33 => "security access denied",
        0x35 => "invalid key",
        0x36 => "exceed number of attempts",
        0x37 => "required time delay not expired",
        0x70 => "upload download not accepted",
        0x71 => "transfer data suspended",
        0x72 => "general programming failure",
        0x73 => "wrong block sequence counter",
        0x78 => "request correctly received - response pending",
        0x7E => "sub-function not supported in active session",
        0x7F => "service not supported in active session",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEXT_SEARCH: &str = "check the adapter is on the OBD-II connector and the ignition is on, then try again. If other reads just worked, run Test adapter and read again: the adapter may have lost its protocol";

    fn adapter(code: u32, description: &str) -> CoreError {
        CoreError::Adapter {
            code,
            description: description.to_owned(),
        }
    }

    #[test]
    fn core_errors_have_their_text() {
        let cases = [
            (
                CoreError::Transport {
                    reason: TransportReason::Disconnected,
                },
                "transport failed (Disconnected). Next: unplug the adapter's USB cable and plug it in again, then run Test adapter",
            ),
            (
                CoreError::Unsupported { capability: "x" },
                "not supported: x",
            ),
            (
                adapter(0x0A, "busy"),
                "adapter refused the request (status 0x0A): busy",
            ),
            (
                CoreError::InvalidArgument { what: "w" },
                "invalid argument: w",
            ),
            (
                CoreError::Protocol { what: "p" },
                "protocol error: p. Next: try again; if it repeats, record it with the debug log and report it",
            ),
            (
                CoreError::NegativeResponse {
                    service: 0x22,
                    code: 0x31,
                },
                "ECU refused service 0x22 with response code 0x31 (request out of range). Next: this ECU answered, so the connection works; it did not accept that request",
            ),
            (
                CoreError::Timeout,
                "timed out waiting for a reply. Next: check the connection, then run Test adapter",
            ),
            (
                CoreError::SessionClosed,
                "session is closed. Next: open the adapter again (Test adapter)",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(describe(&error), text);
        }
    }

    #[test]
    fn each_transport_reason_says_what_to_do() {
        let next = |reason| describe(&CoreError::Transport { reason });
        assert_eq!(
            next(TransportReason::PermissionDenied),
            "transport failed (PermissionDenied). Next: allow USB access for the adapter when Android asks, then try again"
        );
        assert_eq!(
            next(TransportReason::RadioOff),
            "transport failed (RadioOff). Next: turn Bluetooth on, then try again"
        );
        assert_eq!(
            next(TransportReason::Other),
            "transport failed (Other). Next: run Test adapter; if it fails again, unplug and replug the adapter"
        );
    }

    #[test]
    fn a_failed_protocol_search_says_no_vehicle_answered_and_what_to_check() {
        // B4, 2026-12-08: the first request after the adapter forgot its protocol.
        assert_eq!(
            describe(&adapter(0, "UNABLE TO CONNECT after 3E00")),
            format!(
                "no vehicle answered: the adapter's protocol search found nothing (UNABLE TO CONNECT after 3E00). Next: {NEXT_SEARCH}"
            )
        );
    }

    #[test]
    fn a_misunderstood_command_is_a_refusal_and_a_coded_status_is_not_guessed_at() {
        assert_eq!(
            describe(&adapter(0, "? after 0100")),
            "adapter refused the request (status 0x00): ? after 0100. Next: the adapter did not understand that command. Run Test adapter, note the firmware version it shows, and report it with the debug log"
        );
        // A coded refusal is the adapter's own status, whatever its text says.
        assert_eq!(
            describe(&adapter(7, "UNABLE TO CONNECT")),
            "adapter refused the request (status 0x07): UNABLE TO CONNECT"
        );
        // An adapter line this table does not know stays a refusal with nothing added.
        assert_eq!(
            describe(&adapter(0, "SOMETHING NEW")),
            "adapter refused the request (status 0x00): SOMETHING NEW"
        );
    }

    #[test]
    fn the_adapters_warning_lines_are_reported_not_refused_and_each_has_a_next_step() {
        // ELM327DSL v2.3 pp. 91 to 93, one line per entry.
        let cases = [
            (
                "BUS BUSY",
                "check the OBD-II connector and the adapter's wiring, then try again",
            ),
            (
                "BUFFER FULL",
                "some data was lost. Try again; on a busy bus use a receive filter",
            ),
            (
                "STOPPED",
                "something interrupted the request, usually a new command sent before the last one finished. Try again",
            ),
            (
                "CAN ERROR",
                "check the connector, the ignition and the protocol, then try again",
            ),
            ("BUS ERROR", "check the connector, then try again"),
            (
                "DATA ERROR",
                "the vehicle answered but the reply was damaged. Try again",
            ),
            ("<DATA ERROR", "a line of the reply was damaged. Try again"),
            (
                "<RX ERROR",
                "check the protocol and bit rate, then try again",
            ),
            ("FB ERROR", "check the adapter's wiring"),
            (
                "ERR94",
                "the adapter needs a full reset. Unplug it and plug it in again, then run Test adapter",
            ),
            (
                "LV RESET",
                "the adapter reset after its supply dipped, so its settings are back to the defaults. Check its power, then run Test adapter",
            ),
            (
                "ACT ALERT",
                "the adapter was idle and is about to sleep. Send any command to keep it awake",
            ),
            (
                "LP ALERT",
                "the adapter was idle and is about to sleep. Send any command to keep it awake",
            ),
        ];
        for (line, step) in cases {
            assert_eq!(
                describe(&adapter(0, line)),
                format!("the adapter reported {line}. Next: {step}"),
                "{line}"
            );
        }
    }

    #[test]
    fn the_request_a_line_answered_and_a_leading_bang_do_not_change_it() {
        assert_eq!(
            describe(&adapter(0, "BUS BUSY after 0100")),
            "the adapter reported BUS BUSY after 0100. Next: check the OBD-II connector and the adapter's wiring, then try again"
        );
        // PP 0F bit 1 prints the alerts with a leading '!'.
        assert_eq!(
            describe(&adapter(0, "!ACT ALERT")),
            "the adapter reported !ACT ALERT. Next: the adapter was idle and is about to sleep. Send any command to keep it awake"
        );
        // ERR with something other than two digits is not ERRxx.
        assert_eq!(
            describe(&adapter(0, "ERR9")),
            "adapter refused the request (status 0x00): ERR9"
        );
    }

    #[test]
    fn a_negative_response_names_its_code_and_only_some_get_a_next_step() {
        let negative = |code| {
            describe(&CoreError::NegativeResponse {
                service: 0x3E,
                code,
            })
        };
        // Seen on the vehicle, 2026-12-09: 0x12 to `3E00`.
        assert_eq!(
            negative(0x12),
            "ECU refused service 0x3E with response code 0x12 (sub-function not supported). Next: this ECU answered, so the connection works; it did not accept that request"
        );
        // A name, no step: the code says what to change, not what to do.
        assert_eq!(
            negative(0x22),
            "ECU refused service 0x3E with response code 0x22 (conditions not correct)"
        );
        // A code outside the table keeps its number only.
        assert_eq!(
            negative(0xAB),
            "ECU refused service 0x3E with response code 0xAB"
        );
        // 0x00 is a positive response, not a refusal, so it has no name.
        assert_eq!(
            negative(0x00),
            "ECU refused service 0x3E with response code 0x00"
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
            assert!(!text.contains("Next:"), "{text}");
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
            describe(&adapter(0x0A, "busy"))
        );
        let owned = String::from("BUS BUSY after 0100");
        assert_eq!(
            describe_view(ErrorView::Adapter {
                code: 0,
                description: &owned,
            }),
            describe(&adapter(0, "BUS BUSY after 0100"))
        );
    }
}
