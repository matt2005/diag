// SPDX-License-Identifier: GPL-3.0-only
//! The message catalogue: every sentence a failure can show, under a stable id.
//!
//! A [`Message`] is an id and its parameters. A frontend shows [`Message::render`], a string
//! chosen by locale; a log records [`Message::log_line`], the id and the raw parameters, which
//! is the same in every language, so a log reads the same whatever language the user saw.
//! An id is never shown to the user. Ids are stable: renaming one changes what old logs mean.
//!
//! The locales are American English (the default, and what the text was written in), British
//! English, and a pseudo-locale for testing. A new language is a new [`Locale`] variant and a
//! new arm in [`Message::render`]; the compiler then finds every message still to translate,
//! and the ids, the parameters, the logs and the callers do not change.
//!
//! Failures are the first messages in the catalogue; the other `present` modules still write
//! their own English and move here one at a time.

use opencardev_core::{RefusalReason, TransportReason};

use crate::requests::{AUTO_SEARCH_NOTICE, PROTOCOL_PROBE_NOTICE};

/// A language the messages can be shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Locale {
    /// American English: what the text was written in, and the default.
    #[default]
    EnglishUs,
    /// British English: the same words, spelt as in Britain where they differ.
    EnglishGb,
    /// Not a language. The English with its letters accented and the whole message in
    /// brackets, parameters left as they are, so that a message which did not come through
    /// the catalogue is easy to see on a screen. Android calls this locale `en-XA`.
    Pseudo,
}

impl Locale {
    /// The locale for a BCP 47 tag such as `en-GB` or `de`, which is what Android's
    /// `Locale.toLanguageTag()` returns. A tag with no translation gets American English.
    pub fn from_tag(tag: &str) -> Self {
        let mut parts = tag.split(['-', '_']);
        let language = parts.next().unwrap_or_default().to_ascii_lowercase();
        let region = parts.next().unwrap_or_default().to_ascii_uppercase();
        match (language.as_str(), region.as_str()) {
            ("en", "GB") => Self::EnglishGb,
            ("en", "XA") => Self::Pseudo,
            _ => Self::EnglishUs,
        }
    }

    /// The locale named by the environment variables `LC_ALL`, `LC_MESSAGES` and `LANG`, in
    /// that order, as a POSIX locale such as `en_GB.UTF-8`. Unset or `C` gives the default.
    pub fn from_posix_environment(get: impl Fn(&str) -> Option<String>) -> Self {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(get)
            .find(|value| !value.is_empty())
            .map(|value| Self::from_tag(value.split(['.', '@']).next().unwrap_or_default()))
            .unwrap_or_default()
    }
}

/// How the English is written for one locale.
#[derive(Debug, Clone, Copy)]
struct Style {
    /// British spelling.
    british: bool,
    /// Wrap every parameter in markers, so the pseudo-locale can leave it as it is.
    mark: bool,
}

impl Style {
    const US: Self = Self {
        british: false,
        mark: false,
    };
    const GB: Self = Self {
        british: true,
        mark: false,
    };
    const MARKED: Self = Self {
        british: false,
        mark: true,
    };

    fn param(self, text: impl std::fmt::Display) -> String {
        if self.mark {
            format!("{PARAM_START}{text}{PARAM_END}")
        } else {
            text.to_string()
        }
    }
}

/// Private-use characters that bracket a parameter while a pseudo-locale string is built.
const PARAM_START: char = '\u{E000}';
const PARAM_END: char = '\u{E001}';

/// The English with its letters accented and the message in brackets. Text between parameter
/// markers (the adapter's own words, numbers, names) is copied as it is.
fn pseudo(marked: &str) -> String {
    const PLAIN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const FANCY: &str = "\u{e1}\u{180}\u{e7}\u{f0}\u{e9}\u{192}\u{11d}\u{125}\u{ed}\u{135}\u{137}\u{13c}\u{271}\u{f1}\u{f3}\u{fe}\u{1eb}\u{155}\u{161}\u{163}\u{fa}\u{1e7d}\u{175}\u{1e8b}\u{fd}\u{17e}\u{c5}\u{df}\u{c7}\u{d0}\u{c9}\u{191}\u{11c}\u{124}\u{cd}\u{134}\u{136}\u{13b}\u{1e40}\u{d1}\u{d3}\u{de}\u{1ea}\u{154}\u{160}\u{162}\u{da}\u{1e7c}\u{174}\u{1e8a}\u{dd}\u{17d}";
    let mut out = String::with_capacity(marked.len() + 2);
    out.push('[');
    let mut in_parameter = false;
    for c in marked.chars() {
        match c {
            PARAM_START => in_parameter = true,
            PARAM_END => in_parameter = false,
            _ if in_parameter => out.push(c),
            _ => out.push(
                PLAIN
                    .chars()
                    .position(|p| p == c)
                    .and_then(|index| FANCY.chars().nth(index))
                    .unwrap_or(c),
            ),
        }
    }
    out.push(']');
    out
}

/// The ELM327 lines that reach the user as adapter failures, as ELM327DSL v2.3 defines them
/// ("Error Messages and Alerts", pp. 91 to 93).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterLine {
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

impl AdapterLine {
    /// The last part of the id of this line's next step.
    fn id_suffix(self) -> &'static str {
        match self {
            Self::SearchFailed => "search_failed",
            Self::Misunderstood => "misunderstood",
            Self::BusBusy => "bus_busy",
            Self::BufferFull => "buffer_full",
            Self::Stopped => "stopped",
            Self::CanError => "can_error",
            Self::BusError => "bus_error",
            Self::DataError => "data_error",
            Self::DataErrorInLine => "data_error_in_line",
            Self::RxErrorInLine => "rx_error_in_line",
            Self::FeedbackError => "feedback_error",
            Self::InternalError => "internal_error",
            Self::LowVoltageReset => "low_voltage_reset",
            Self::PowerAlert => "power_alert",
        }
    }
}

/// What one ECU gave back to a VIN request: the VIN, or the failure that took its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VinOutcome<'a> {
    Vin(&'a str),
    /// The failure is worded by the same locale as the line around it.
    Failed(&'a FailureMessage<'a>),
}

/// The request a single-ECU Read VIN sends, for the J2534 confirmation text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VinRequestKind {
    /// UDS ReadDataByIdentifier 0x22, DID 0xF190.
    Did,
    /// OBD mode 09 PID 02.
    Obd,
}

/// Why a line of a DBC file was refused. The DBC crate reports the line number with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbcProblem {
    /// A `BO_` line is malformed or repeats an identifier.
    BadMessage,
    /// An `SG_` line is malformed, repeats a name, or does not fit its message's bytes.
    BadSignal,
    /// An `SG_` line comes before any `BO_` line.
    SignalWithoutMessage,
    /// A `VAL_` line is malformed or names no known message and signal.
    BadValue,
    /// A quoted text is not closed before the end of the file.
    UnterminatedText,
}

/// One message and its parameters. Borrowed text is the adapter's or the core's own words,
/// which are never translated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message<'a> {
    // What happened.
    TransportFailed {
        reason: TransportReason,
    },
    Unsupported {
        capability: &'a str,
    },
    AdapterSearchFailed {
        line: &'a str,
    },
    AdapterRefused {
        code: u32,
        line: &'a str,
    },
    AdapterReported {
        line: &'a str,
    },
    InvalidArgument {
        what: &'a str,
    },
    ProtocolError {
        what: &'a str,
    },
    NegativeResponse {
        service: u8,
        code: u8,
    },
    Timeout,
    NotAuthorized {
        reason: RefusalReason,
    },
    SessionClosed,
    // Read VIN. A VIN identifies a vehicle: it is shown to the person who asked and is left
    // out of `log_line`.
    VinRead {
        request_id: u32,
        response_id: u32,
        vin: &'a str,
    },
    VinNotValid {
        response_id: u32,
        bytes_hex: &'a str,
    },
    VinFromEcu {
        response_id: u32,
        outcome: VinOutcome<'a>,
    },
    VinsDiffer {
        count: usize,
    },
    // Read VIN: the confirmation dialog over ELM327 and the plan over J2534. They name the ECUs
    // and the request, never a VIN.
    VinDialogObd {
        request_id: u32,
        response_id: u32,
    },
    VinDialogFunctional,
    // The Adapter screen's USB scan: the confirmation dialog, shown before any request is sent.
    UsbScanDialog,
    // Read VIN: the confirmation dialog over J2534, where the adapter is switched to J2534 mode
    // and the request is transmitted on the bus.
    VinDialogJ2534Ecu {
        request: VinRequestKind,
        request_id: u32,
        response_id: u32,
    },
    VinDialogJ2534Functional {
        request_id: u32,
    },
    VinPlanObd,
    VinPlanFunctional,
    // Read VIN: the heading of its result (never the VIN: the heading is also shown for a failed
    // read) and what the command line refuses in its options.
    VinTitle,
    VinMethodUnknown {
        given: &'a str,
    },
    VinFlagWithFunctional {
        flag: &'a str,
    },
    // The plan lines a read shares with Read DID.
    PlanEcuFunctional {
        request_id: u32,
    },
    PlanBusAuto,
    // What to do next.
    NextTransport {
        reason: TransportReason,
    },
    NextAdapter {
        line: AdapterLine,
    },
    NextProtocolError,
    NextEcuAnswered,
    NextTimeout,
    NextSessionClosed,
    // DBC files: a read-only signal database.
    DbcRefused {
        source: &'a str,
        line: usize,
        problem: DbcProblem,
    },
    /// Statements the reader does not decode. They are counted, so a partly read file is visible.
    DbcSkipped {
        source: &'a str,
        count: usize,
    },
    /// One decoded signal. `value` and `text` are the file's numbers and words, formatted by the
    /// decoder.
    DbcSignal {
        source: &'a str,
        message: &'a str,
        signal: &'a str,
        value: &'a str,
        unit: &'a str,
        text: &'a str,
    },
    /// The DBC file could not be read. `detail` is the operating system's words.
    DbcFileError {
        path: &'a str,
        detail: &'a str,
    },
    /// A saved log has a line that is not a frame, so the log is refused from that line.
    LogLineRefused {
        format: &'a str,
        line: usize,
    },
}

impl Message<'_> {
    /// The stable id, for logs and bug reports. Never shown to the user.
    pub fn id(&self) -> String {
        let fixed = match self {
            Self::TransportFailed { .. } => "failure.transport",
            Self::Unsupported { .. } => "failure.unsupported",
            Self::AdapterSearchFailed { .. } => "failure.adapter.search_failed",
            Self::AdapterRefused { .. } => "failure.adapter.refused",
            Self::AdapterReported { .. } => "failure.adapter.reported",
            Self::InvalidArgument { .. } => "failure.invalid_argument",
            Self::ProtocolError { .. } => "failure.protocol",
            Self::NegativeResponse { .. } => "failure.negative_response",
            Self::Timeout => "failure.timeout",
            Self::NotAuthorized { .. } => "failure.not_authorized",
            Self::SessionClosed => "failure.session_closed",
            Self::VinRead { .. } => "vin.read",
            Self::VinNotValid { .. } => "vin.not_valid",
            Self::VinFromEcu { .. } => "vin.from_ecu",
            Self::VinsDiffer { .. } => "vin.differ",
            Self::VinDialogObd { .. } => "vin.dialog.obd",
            Self::VinDialogFunctional => "vin.dialog.functional",
            Self::VinDialogJ2534Ecu { .. } => "vin.dialog.passthru.ecu",
            Self::VinDialogJ2534Functional { .. } => "vin.dialog.passthru.functional",
            Self::VinPlanObd => "vin.plan.obd",
            Self::VinPlanFunctional => "vin.plan.functional",
            Self::VinTitle => "vin.title",
            Self::VinMethodUnknown { .. } => "vin.method.unknown",
            Self::VinFlagWithFunctional { .. } => "vin.method.functional_flag",
            Self::PlanEcuFunctional { .. } => "plan.ecu_functional",
            Self::PlanBusAuto => "plan.bus_auto",
            Self::UsbScanDialog => "scan.usb_dialog",
            Self::NextProtocolError => "next.protocol",
            Self::NextEcuAnswered => "next.negative_response.answered",
            Self::NextTimeout => "next.timeout",
            Self::NextSessionClosed => "next.session_closed",
            Self::DbcRefused { .. } => "dbc.refused",
            Self::DbcSkipped { .. } => "dbc.skipped",
            Self::DbcSignal { .. } => "dbc.signal",
            Self::DbcFileError { .. } => "dbc.file",
            Self::LogLineRefused { .. } => "log.refused",
            Self::NextTransport { reason } => {
                return format!(
                    "next.transport.{}",
                    match reason {
                        TransportReason::Disconnected => "disconnected",
                        TransportReason::PermissionDenied => "permission_denied",
                        TransportReason::RadioOff => "radio_off",
                        TransportReason::Other => "other",
                    }
                );
            }
            Self::NextAdapter { line } => {
                return format!("next.adapter.{}", line.id_suffix());
            }
        };
        fixed.to_owned()
    }

    /// The id and the raw parameters, in one line: `failure.adapter.reported line="BUS BUSY"`.
    /// The same in every language, so logs can be read and searched whatever the user saw.
    pub fn log_line(&self) -> String {
        let id = self.id();
        match self {
            Self::TransportFailed { reason } => format!("{id} reason={reason:?}"),
            Self::Unsupported { capability } => format!("{id} capability={capability:?}"),
            Self::AdapterSearchFailed { line } | Self::AdapterReported { line } => {
                format!("{id} line={line:?}")
            }
            Self::AdapterRefused { code, line } => format!("{id} code={code} line={line:?}"),
            Self::InvalidArgument { what } | Self::ProtocolError { what } => {
                format!("{id} what={what:?}")
            }
            Self::NegativeResponse { service, code } => {
                format!("{id} service=0x{service:02X} code=0x{code:02X}")
            }
            Self::NotAuthorized { reason } => format!("{id} reason={reason:?}"),
            // The VIN and the reply bytes are identifying data: the log keeps ids and sizes.
            Self::VinRead {
                request_id,
                response_id,
                vin,
            } => format!(
                "{id} request_id=0x{request_id:X} response_id=0x{response_id:X} vin_len={}",
                vin.len()
            ),
            Self::VinNotValid {
                response_id,
                bytes_hex,
            } => format!(
                "{id} response_id=0x{response_id:X} bytes={}",
                bytes_hex.split_whitespace().count()
            ),
            Self::VinFromEcu {
                response_id,
                outcome,
            } => match outcome {
                VinOutcome::Vin(vin) => {
                    format!("{id} response_id=0x{response_id:X} vin_len={}", vin.len())
                }
                VinOutcome::Failed(failure) => format!(
                    "{id} response_id=0x{response_id:X} failure={}",
                    failure.log_line()
                ),
            },
            Self::VinsDiffer { count } => format!("{id} count={count}"),
            Self::VinDialogObd {
                request_id,
                response_id,
            } => format!("{id} request_id=0x{request_id:X} response_id=0x{response_id:X}"),
            Self::VinDialogJ2534Ecu {
                request,
                request_id,
                response_id,
            } => format!(
                "{id} request={request:?} request_id=0x{request_id:X} response_id=0x{response_id:X}"
            ),
            Self::VinDialogJ2534Functional { request_id } => {
                format!("{id} request_id=0x{request_id:X}")
            }
            Self::VinMethodUnknown { given } => format!("{id} given={given:?}"),
            Self::VinFlagWithFunctional { flag } => format!("{id} flag={flag:?}"),
            Self::PlanEcuFunctional { request_id } => {
                format!("{id} request_id=0x{request_id:X}")
            }
            Self::DbcRefused {
                source,
                line,
                problem,
            } => format!("{id} source={source:?} line={line} problem={problem:?}"),
            Self::DbcSkipped { source, count } => format!("{id} source={source:?} count={count}"),
            Self::DbcSignal {
                source,
                message,
                signal,
                value,
                unit,
                text: _,
            } => format!(
                "{id} source={source:?} message={message:?} signal={signal:?} value={value} unit={unit:?}"
            ),
            Self::DbcFileError { path, detail } => {
                format!("{id} path={path:?} detail={detail:?}")
            }
            Self::LogLineRefused { format, line } => {
                format!("{id} format={format:?} line={line}")
            }
            Self::Timeout
            | Self::SessionClosed
            | Self::VinDialogFunctional
            | Self::VinPlanObd
            | Self::VinPlanFunctional
            | Self::VinTitle
            | Self::PlanBusAuto
            | Self::UsbScanDialog
            | Self::NextTransport { .. }
            | Self::NextAdapter { .. }
            | Self::NextProtocolError
            | Self::NextEcuAnswered
            | Self::NextTimeout
            | Self::NextSessionClosed => id,
        }
    }

    /// The message in a language. Parameters the core or the adapter wrote are inserted as
    /// they are.
    pub fn render(&self, locale: Locale) -> String {
        match locale {
            Locale::EnglishUs => self.english(Style::US),
            Locale::EnglishGb => self.english(Style::GB),
            Locale::Pseudo => pseudo(&self.english(Style::MARKED)),
        }
    }

    fn english(&self, style: Style) -> String {
        match *self {
            Self::TransportFailed { reason } => {
                format!("transport failed ({})", style.param(format!("{reason:?}")))
            }
            Self::Unsupported { capability } => {
                format!("not supported: {}", style.param(capability))
            }
            Self::AdapterSearchFailed { line } => format!(
                "no vehicle answered: the adapter's protocol search found nothing ({})",
                style.param(line)
            ),
            Self::AdapterRefused { code, line } => format!(
                "adapter refused the request (status {}): {}",
                style.param(format!("0x{code:02X}")),
                style.param(line)
            ),
            Self::AdapterReported { line } => {
                format!("the adapter reported {}", style.param(line))
            }
            Self::InvalidArgument { what } => {
                format!("invalid argument: {}", style.param(what))
            }
            Self::ProtocolError { what } => format!("protocol error: {}", style.param(what)),
            Self::NegativeResponse { service, code } => {
                let text = format!(
                    "ECU refused service {} with response code {}",
                    style.param(format!("0x{service:02X}")),
                    style.param(format!("0x{code:02X}"))
                );
                match negative_response_name_en(code) {
                    Some(name) => format!("{text} ({name})"),
                    None => text,
                }
            }
            Self::Timeout => "timed out waiting for a reply".to_owned(),
            Self::NotAuthorized { reason } => {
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
                let (authorised, authorisation) = if style.british {
                    ("authorised", "authorisation")
                } else {
                    ("authorized", "authorization")
                };
                let check = check.replace("authorization", authorisation);
                format!("not {authorised}: {check}")
            }
            Self::SessionClosed => "session is closed".to_owned(),
            Self::VinRead {
                request_id,
                response_id,
                vin,
            } => format!(
                "VIN read from ECU {} (reply {}): {}",
                style.param(format!("0x{request_id:03X}")),
                style.param(format!("0x{response_id:03X}")),
                style.param(vin)
            ),
            Self::VinNotValid {
                response_id,
                bytes_hex,
            } => format!(
                "the reply from ECU {} is not a VIN: {}",
                style.param(format!("0x{response_id:03X}")),
                style.param(bytes_hex)
            ),
            Self::VinFromEcu {
                response_id,
                outcome,
            } => {
                let ecu = style.param(format!("0x{response_id:03X}"));
                match outcome {
                    VinOutcome::Vin(vin) => format!("ECU {ecu}: VIN {}", style.param(vin)),
                    VinOutcome::Failed(failure) => {
                        format!("ECU {ecu}: {}", failure.english(style))
                    }
                }
            }
            Self::VinsDiffer { count } => format!(
                "{} ECUs returned different VINs; every value is shown, none is chosen",
                style.param(count)
            ),
            Self::VinDialogObd {
                request_id,
                response_id,
            } => format!(
                "{AUTO_SEARCH_NOTICE} It then sends {PROTOCOL_PROBE_NOTICE} and transmits OBD mode \
09 PID 02 (the VIN), a diagnostic read, not a write service, to ECU {} (reply {}).",
                style.param(format!("0x{request_id:X}")),
                style.param(format!("0x{response_id:X}"))
            ),
            Self::VinDialogFunctional => format!(
                "{AUTO_SEARCH_NOTICE} It then sends OBD mode 09 PID 02 (the VIN), a diagnostic \
read, not a write service, to every ECU (request 0x7DF), and shows the VIN each one answers with."
            ),
            Self::VinDialogJ2534Ecu {
                request,
                request_id,
                response_id,
            } => {
                let service = match request {
                    VinRequestKind::Did => "ReadDataByIdentifier 0x22 F190 (the VIN)",
                    VinRequestKind::Obd => "OBD mode 09 PID 02 (the VIN)",
                };
                format!(
                    "Read-only. The adapter is switched to J2534 mode and the J2534 driver is \
identified. Then {service}, a diagnostic read, not a write service, is transmitted on the bus to \
ECU {} (reply {}) and its reply is read. The adapter returns to ELM327 mode when the USB \
connection closes.",
                    style.param(format!("0x{request_id:X}")),
                    style.param(format!("0x{response_id:X}"))
                )
            }
            Self::VinDialogJ2534Functional { request_id } => format!(
                "Read-only. The adapter is switched to J2534 mode and the J2534 driver is \
identified. Then OBD mode 09 PID 02 (the VIN), a diagnostic read, not a write service, is \
transmitted on the bus to every ECU (request {}) and the VIN each one answers with is shown. The \
adapter returns to ELM327 mode when the USB connection closes.",
                style.param(format!("0x{request_id:X}"))
            ),
            Self::VinPlanObd => "send OBD mode 09 PID 02 (vehicle information, VIN) to this ECU \
and wait for its reply. Read-only."
                .to_owned(),
            Self::VinPlanFunctional => "send OBD mode 09 PID 02 (vehicle information, VIN) to \
every ECU and wait for each reply. Read-only."
                .to_owned(),
            Self::VinTitle => "Read VIN".to_owned(),
            Self::VinMethodUnknown { given } => format!(
                "{} takes {}, not `{}`",
                style.param("--method"),
                style.param("did, obd or functional"),
                style.param(given)
            ),
            Self::VinFlagWithFunctional { flag } => format!(
                "{} does not go with {} functional, which asks every ECU",
                style.param(flag),
                style.param("--method")
            ),
            Self::PlanEcuFunctional { request_id } => format!(
                "every ECU that answers, request {}",
                style.param(format!("0x{request_id:X}"))
            ),
            Self::PlanBusAuto => "found by the adapter (AUTO protocol search)".to_owned(),
            Self::UsbScanDialog => "Read-only: it asks the vehicle for data (OBD mode 01) and sends no \
write, clear or session service. In order: the ELM327 identity query (ATI), and a port that does \
not answer as an ELM327 gets nothing more; then the echo, header, spaces and addressing settings, \
which put nothing on the bus; then the mode 01 requests to every ECU, the supported-PID list first, \
then coolant temperature, engine speed and vehicle speed where an ECU lists them. If the adapter \
has not found the vehicle's protocol yet, that first request starts its AUTO search, which puts \
its own traffic on the bus."
                .to_owned(),
            Self::NextTransport { reason } => match reason {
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
            }
            .to_owned(),
            Self::NextAdapter { line } => next_adapter_en(line).to_owned(),
            Self::NextProtocolError => {
                "try again; if it repeats, record it with the debug log and report it".to_owned()
            }
            Self::NextEcuAnswered => {
                "this ECU answered, so the connection works; it did not accept that request"
                    .to_owned()
            }
            Self::NextTimeout => "check the connection, then run Test adapter".to_owned(),
            Self::NextSessionClosed => "open the adapter again (Test adapter)".to_owned(),
            Self::DbcRefused {
                source,
                line,
                problem,
            } => format!(
                "{} line {line}: {}",
                style.param(source),
                dbc_problem_en(problem)
            ),
            Self::DbcFileError { path, detail } => format!(
                "cannot read the DBC file {}: {}",
                style.param(path),
                style.param(detail)
            ),
            Self::LogLineRefused { format, line } => format!(
                "line {line} of the {} log is not a CAN frame, so the log was not read",
                style.param(format)
            ),
            Self::DbcSkipped { source, count } => format!(
                "{count} statement(s) in {} are not read, so they are not decoded",
                style.param(source)
            ),
            Self::DbcSignal {
                source,
                message,
                signal,
                value,
                unit,
                text,
            } => {
                let unit = if unit.is_empty() {
                    String::new()
                } else {
                    format!(" {}", style.param(unit))
                };
                let text = if text.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", style.param(text))
                };
                format!(
                    "{}.{} = {}{unit}{text}, from {}",
                    style.param(message),
                    style.param(signal),
                    style.param(value),
                    style.param(source)
                )
            }
        }
    }
}

/// A failure as the user reads it: what happened, and where there is something to do, the
/// next step. The two are joined by the locale, not by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureMessage<'a> {
    pub lead: Message<'a>,
    pub next: Option<Message<'a>>,
}

impl FailureMessage<'_> {
    pub fn render(&self, locale: Locale) -> String {
        match locale {
            // The whole sentence is built first and accented once, so the words that join the
            // two messages are accented like the rest.
            Locale::Pseudo => pseudo(&self.english(Style::MARKED)),
            Locale::EnglishUs => self.english(Style::US),
            Locale::EnglishGb => self.english(Style::GB),
        }
    }

    /// The sentence in one style, so a message that holds a failure words it the same way.
    fn english(&self, style: Style) -> String {
        let lead = self.lead.english(style);
        match self.next {
            Some(next) => format!("{lead}. Next: {}", next.english(style)),
            None => lead,
        }
    }

    /// The id and parameters of what happened, for a log. The next step is advice for the
    /// reader and is left out: it follows from the lead.
    pub fn log_line(&self) -> String {
        self.lead.log_line()
    }
}

fn next_adapter_en(line: AdapterLine) -> &'static str {
    match line {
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
    }
}

/// The name of a UDS negative response code in English, as the OpenDIAG command line names
/// them (`opendiag-cli/src/obd/uds.rs`). Codes outside the table show their number only.
/// The English reason a DBC line was refused.
fn dbc_problem_en(problem: DbcProblem) -> &'static str {
    match problem {
        DbcProblem::BadMessage => "a BO_ line is malformed or repeats an identifier",
        DbcProblem::BadSignal => {
            "an SG_ line is malformed, repeats a name, or does not fit its message"
        }
        DbcProblem::SignalWithoutMessage => "an SG_ line comes before any BO_ line",
        DbcProblem::BadValue => "a VAL_ line is malformed or names no known message and signal",
        DbcProblem::UnterminatedText => "a quoted text is not closed before the end of the file",
    }
}

fn negative_response_name_en(code: u8) -> Option<&'static str> {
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
    use std::collections::HashSet;

    /// One of every message. `covers_every_message` fails to compile when a variant is added,
    /// so this list is updated in the same change.
    fn every_message() -> Vec<Message<'static>> {
        let mut all = vec![
            Message::TransportFailed {
                reason: TransportReason::Other,
            },
            Message::Unsupported { capability: "x" },
            Message::AdapterSearchFailed {
                line: "UNABLE TO CONNECT",
            },
            Message::AdapterRefused { code: 7, line: "x" },
            Message::AdapterReported { line: "BUS BUSY" },
            Message::InvalidArgument { what: "w" },
            Message::ProtocolError { what: "p" },
            Message::NegativeResponse {
                service: 0x22,
                code: 0x31,
            },
            Message::Timeout,
            Message::NotAuthorized {
                reason: RefusalReason::ExplicitVehicle,
            },
            Message::SessionClosed,
            Message::VinRead {
                request_id: 0x7E0,
                response_id: 0x7E8,
                vin: "1HGCM82633A004352",
            },
            Message::VinNotValid {
                response_id: 0x7E8,
                bytes_hex: "00 11",
            },
            Message::VinFromEcu {
                response_id: 0x7E8,
                outcome: VinOutcome::Vin("1HGCM82633A004352"),
            },
            // One sample per id; the failed form is pinned in its own test.
            Message::VinsDiffer { count: 2 },
            Message::VinDialogObd {
                request_id: 0x7E0,
                response_id: 0x7E8,
            },
            Message::VinDialogFunctional,
            Message::VinDialogJ2534Ecu {
                request: VinRequestKind::Did,
                request_id: 0x7E0,
                response_id: 0x7E8,
            },
            Message::VinDialogJ2534Functional { request_id: 0x7DF },
            Message::VinPlanObd,
            Message::VinPlanFunctional,
            Message::VinTitle,
            Message::VinMethodUnknown { given: "all" },
            Message::VinFlagWithFunctional { flag: "--ecu" },
            Message::PlanEcuFunctional { request_id: 0x7DF },
            Message::PlanBusAuto,
            Message::UsbScanDialog,
            Message::NextProtocolError,
            Message::NextEcuAnswered,
            Message::NextTimeout,
            Message::NextSessionClosed,
            Message::DbcRefused {
                source: "bms.dbc",
                line: 12,
                problem: DbcProblem::BadSignal,
            },
            Message::DbcSkipped {
                source: "bms.dbc",
                count: 3,
            },
            Message::DbcSignal {
                source: "bms.dbc",
                message: "BMS_STATUS",
                signal: "Voltage",
                value: "42",
                unit: "V",
                text: "",
            },
            Message::DbcFileError {
                path: "bms.dbc",
                detail: "No such file or directory",
            },
            Message::LogLineRefused {
                format: "candump",
                line: 9,
            },
        ];
        for reason in [
            TransportReason::Disconnected,
            TransportReason::PermissionDenied,
            TransportReason::RadioOff,
            TransportReason::Other,
        ] {
            all.push(Message::NextTransport { reason });
        }
        for line in [
            AdapterLine::SearchFailed,
            AdapterLine::Misunderstood,
            AdapterLine::BusBusy,
            AdapterLine::BufferFull,
            AdapterLine::Stopped,
            AdapterLine::CanError,
            AdapterLine::BusError,
            AdapterLine::DataError,
            AdapterLine::DataErrorInLine,
            AdapterLine::RxErrorInLine,
            AdapterLine::FeedbackError,
            AdapterLine::InternalError,
            AdapterLine::LowVoltageReset,
            AdapterLine::PowerAlert,
        ] {
            all.push(Message::NextAdapter { line });
        }
        all
    }

    /// Breaks the build when a `Message` variant is added without a sample above.
    #[allow(dead_code)]
    fn covers_every_message(message: &Message<'_>) {
        match message {
            Message::TransportFailed { .. }
            | Message::Unsupported { .. }
            | Message::AdapterSearchFailed { .. }
            | Message::AdapterRefused { .. }
            | Message::AdapterReported { .. }
            | Message::InvalidArgument { .. }
            | Message::ProtocolError { .. }
            | Message::NegativeResponse { .. }
            | Message::Timeout
            | Message::NotAuthorized { .. }
            | Message::SessionClosed
            | Message::VinRead { .. }
            | Message::VinNotValid { .. }
            | Message::VinFromEcu { .. }
            | Message::VinsDiffer { .. }
            | Message::VinDialogObd { .. }
            | Message::VinDialogFunctional
            | Message::VinDialogJ2534Ecu { .. }
            | Message::VinDialogJ2534Functional { .. }
            | Message::VinPlanObd
            | Message::VinPlanFunctional
            | Message::VinTitle
            | Message::VinMethodUnknown { .. }
            | Message::VinFlagWithFunctional { .. }
            | Message::PlanEcuFunctional { .. }
            | Message::PlanBusAuto
            | Message::UsbScanDialog
            | Message::NextTransport { .. }
            | Message::NextAdapter { .. }
            | Message::NextProtocolError
            | Message::NextEcuAnswered
            | Message::NextTimeout
            | Message::NextSessionClosed
            | Message::DbcRefused { .. }
            | Message::DbcSkipped { .. }
            | Message::DbcSignal { .. }
            | Message::DbcFileError { .. }
            | Message::LogLineRefused { .. } => {}
        }
    }

    #[test]
    fn every_message_has_its_own_id_and_some_english() {
        let all = every_message();
        let ids: HashSet<String> = all.iter().map(Message::id).collect();
        assert_eq!(ids.len(), all.len(), "two messages share an id");
        for message in &all {
            let id = message.id();
            assert!(
                id.starts_with("failure.")
                    || id.starts_with("next.")
                    || id.starts_with("vin.")
                    || id.starts_with("plan.")
                    || id.starts_with("scan.")
                    || id.starts_with("dbc.")
                    || id.starts_with("log."),
                "{id}"
            );
            assert!(
                id.bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_'),
                "{id}"
            );
            assert!(!message.render(Locale::EnglishUs).is_empty(), "{id}");
        }
    }

    #[test]
    fn a_log_line_is_the_id_and_the_raw_parameters_not_the_english() {
        let log = |message: Message<'_>| message.log_line();
        assert_eq!(log(Message::Timeout), "failure.timeout");
        assert_eq!(
            log(Message::AdapterReported {
                line: "BUS BUSY after 0100"
            }),
            r#"failure.adapter.reported line="BUS BUSY after 0100""#
        );
        assert_eq!(
            log(Message::AdapterRefused {
                code: 0,
                line: "? after 0100"
            }),
            r#"failure.adapter.refused code=0 line="? after 0100""#
        );
        assert_eq!(
            log(Message::NegativeResponse {
                service: 0x3E,
                code: 0x12
            }),
            "failure.negative_response service=0x3E code=0x12"
        );
        assert_eq!(
            log(Message::TransportFailed {
                reason: TransportReason::Disconnected
            }),
            "failure.transport reason=Disconnected"
        );
        assert_eq!(
            Message::NextAdapter {
                line: AdapterLine::BusBusy
            }
            .id(),
            "next.adapter.bus_busy"
        );
        // A failure logs what happened, not the advice.
        let failure = FailureMessage {
            lead: Message::Timeout,
            next: Some(Message::NextTimeout),
        };
        assert_eq!(failure.log_line(), "failure.timeout");
    }

    #[test]
    fn a_tag_picks_its_locale_and_a_language_with_no_translation_is_american_english() {
        for (tag, locale) in [
            ("en-GB", Locale::EnglishGb),
            ("en_GB", Locale::EnglishGb),
            ("EN-gb", Locale::EnglishGb),
            ("en-XA", Locale::Pseudo),
            ("en-US", Locale::EnglishUs),
            ("en", Locale::EnglishUs),
            ("en-AU", Locale::EnglishUs),
            ("de", Locale::EnglishUs),
            ("fr-CA", Locale::EnglishUs),
            ("", Locale::EnglishUs),
            ("zz", Locale::EnglishUs),
        ] {
            assert_eq!(Locale::from_tag(tag), locale, "{tag}");
        }
        assert_eq!(Locale::default(), Locale::EnglishUs);
    }

    #[test]
    fn the_posix_environment_is_read_in_order_and_c_means_the_default() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            Locale::from_posix_environment(move |name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            })
        };
        assert_eq!(env(&[("LANG", "en_GB.UTF-8")]), Locale::EnglishGb);
        assert_eq!(
            env(&[("LANG", "en_GB.UTF-8"), ("LC_ALL", "en_US.UTF-8")]),
            Locale::EnglishUs
        );
        assert_eq!(env(&[("LC_ALL", ""), ("LANG", "en_GB")]), Locale::EnglishGb);
        assert_eq!(env(&[("LANG", "C")]), Locale::EnglishUs);
        assert_eq!(env(&[]), Locale::EnglishUs);
    }

    #[test]
    fn british_english_differs_only_where_the_spelling_does() {
        for message in every_message() {
            let us = message.render(Locale::EnglishUs);
            let gb = message.render(Locale::EnglishGb);
            if matches!(message, Message::NotAuthorized { .. }) {
                assert_ne!(us, gb, "{}", message.id());
            } else {
                assert_eq!(us, gb, "{}", message.id());
            }
        }
        assert_eq!(
            Message::NotAuthorized {
                reason: RefusalReason::TokenMismatch
            }
            .render(Locale::EnglishGb),
            "not authorised: authorisation does not match this write"
        );
        assert_eq!(
            Message::NotAuthorized {
                reason: RefusalReason::TokenMismatch
            }
            .render(Locale::EnglishUs),
            "not authorized: authorization does not match this write"
        );
    }

    #[test]
    fn the_pseudo_locale_accents_the_words_and_leaves_the_parameters() {
        // The adapter's own line is a parameter and keeps its letters; the words around it are ours.
        let rendered = Message::AdapterReported {
            line: "BUS BUSY after 0100",
        }
        .render(Locale::Pseudo);
        assert!(rendered.starts_with("[\u{163}\u{125}\u{e9} "), "{rendered}");
        assert!(rendered.ends_with(" BUS BUSY after 0100]"), "{rendered}");
        assert!(!rendered.contains("the adapter"), "{rendered}");
        // Hex numbers are parameters; the name of the code and the words around them are ours.
        let negative = Message::NegativeResponse {
            service: 0x3E,
            code: 0x12,
        }
        .render(Locale::Pseudo);
        assert!(
            negative.contains("0x3E") && negative.contains("0x12"),
            "{negative}"
        );
        assert!(negative.starts_with("[\u{c9}\u{c7}\u{da} "), "{negative}");
        assert!(negative.ends_with(")]"), "{negative}");
        assert!(!negative.contains("sub-function"), "{negative}");
    }

    #[test]
    fn every_message_in_the_pseudo_locale_has_no_plain_english_word_left() {
        // A word of ours left unaccented would look like English in the pseudo-locale. Parameters
        // are the one exception, and these samples have short ones.
        for message in every_message() {
            let text = message.render(Locale::Pseudo);
            assert!(text.starts_with('[') && text.ends_with(']'), "{text}");
            assert!(
                !text.contains(PARAM_START) && !text.contains(PARAM_END),
                "{text}"
            );
            let english = message.render(Locale::EnglishUs);
            assert_ne!(text, english, "{}", message.id());
        }
    }

    #[test]
    fn a_failure_joins_what_happened_and_the_next_step_in_the_locale() {
        let failure = FailureMessage {
            lead: Message::Timeout,
            next: Some(Message::NextTimeout),
        };
        assert_eq!(
            failure.render(Locale::EnglishUs),
            "timed out waiting for a reply. Next: check the connection, then run Test adapter"
        );
        let bare = FailureMessage {
            lead: Message::Unsupported { capability: "x" },
            next: None,
        };
        assert_eq!(bare.render(Locale::EnglishUs), "not supported: x");
    }

    /// A synthetic VIN. Tests and docs never use a real one.
    const SYNTHETIC_VIN: &str = "1HGCM82633A004352";

    #[test]
    fn the_vin_messages_render_the_whole_string_in_every_locale() {
        let read = Message::VinRead {
            request_id: 0x7E0,
            response_id: 0x7E8,
            vin: SYNTHETIC_VIN,
        };
        let expected = "VIN read from ECU 0x7E0 (reply 0x7E8): 1HGCM82633A004352";
        assert_eq!(read.render(Locale::EnglishUs), expected);
        assert_eq!(read.render(Locale::EnglishGb), expected);
        assert_eq!(
            read.render(Locale::Pseudo),
            "[\u{1e7c}\u{cd}\u{d1} \u{155}\u{e9}\u{e1}\u{f0} \u{192}\u{155}\u{f3}\u{271} \u{c9}\u{c7}\u{da} 0x7E0 (\u{155}\u{e9}\u{fe}\u{13c}\u{fd} 0x7E8): 1HGCM82633A004352]"
        );

        let invalid = Message::VinNotValid {
            response_id: 0x7E8,
            bytes_hex: "31 48 47",
        };
        let expected = "the reply from ECU 0x7E8 is not a VIN: 31 48 47";
        assert_eq!(invalid.render(Locale::EnglishUs), expected);
        assert_eq!(invalid.render(Locale::EnglishGb), expected);
        assert_eq!(
            invalid.render(Locale::Pseudo),
            "[\u{163}\u{125}\u{e9} \u{155}\u{e9}\u{fe}\u{13c}\u{fd} \u{192}\u{155}\u{f3}\u{271} \u{c9}\u{c7}\u{da} 0x7E8 \u{ed}\u{161} \u{f1}\u{f3}\u{163} \u{e1} \u{1e7c}\u{cd}\u{d1}: 31 48 47]"
        );

        let vin = Message::VinFromEcu {
            response_id: 0x7E8,
            outcome: VinOutcome::Vin(SYNTHETIC_VIN),
        };
        let expected = "ECU 0x7E8: VIN 1HGCM82633A004352";
        assert_eq!(vin.render(Locale::EnglishUs), expected);
        assert_eq!(vin.render(Locale::EnglishGb), expected);
        assert_eq!(
            vin.render(Locale::Pseudo),
            "[\u{c9}\u{c7}\u{da} 0x7E8: \u{1e7c}\u{cd}\u{d1} 1HGCM82633A004352]"
        );

        let failure = FailureMessage {
            lead: Message::NegativeResponse {
                service: 0x09,
                code: 0x31,
            },
            next: Some(Message::NextEcuAnswered),
        };
        let failed = Message::VinFromEcu {
            response_id: 0x7E9,
            outcome: VinOutcome::Failed(&failure),
        };
        // The failure is worded as it is anywhere else, after the ECU.
        let expected = "ECU 0x7E9: ECU refused service 0x09 with response code 0x31 (request out of range). Next: this ECU answered, so the connection works; it did not accept that request";
        assert_eq!(failed.render(Locale::EnglishUs), expected);
        assert_eq!(failed.render(Locale::EnglishGb), expected);
        let pseudo_failed = failed.render(Locale::Pseudo);
        assert!(
            pseudo_failed.starts_with("[\u{c9}\u{c7}\u{da} 0x7E9: \u{c9}\u{c7}\u{da} "),
            "{pseudo_failed}"
        );
        assert!(
            pseudo_failed.contains("0x09") && pseudo_failed.contains("0x31"),
            "{pseudo_failed}"
        );
        assert!(!pseudo_failed.contains("refused"), "{pseudo_failed}");

        let differ = Message::VinsDiffer { count: 2 };
        let expected = "2 ECUs returned different VINs; every value is shown, none is chosen";
        assert_eq!(differ.render(Locale::EnglishUs), expected);
        assert_eq!(differ.render(Locale::EnglishGb), expected);
        let pseudo_differ = differ.render(Locale::Pseudo);
        assert!(
            pseudo_differ.starts_with("[2 \u{c9}\u{c7}\u{da}\u{161} "),
            "{pseudo_differ}"
        );
        assert!(!pseudo_differ.contains("different"), "{pseudo_differ}");
    }

    #[test]
    fn the_vin_title_and_the_option_refusals_render_the_whole_string_in_every_locale() {
        let title = Message::VinTitle;
        assert_eq!(title.render(Locale::EnglishUs), "Read VIN");
        assert_eq!(title.render(Locale::EnglishGb), "Read VIN");
        assert_eq!(
            title.render(Locale::Pseudo),
            "[\u{154}\u{e9}\u{e1}\u{f0} \u{1e7c}\u{cd}\u{d1}]"
        );

        let unknown = Message::VinMethodUnknown { given: "all" };
        let expected = "--method takes did, obd or functional, not `all`";
        assert_eq!(unknown.render(Locale::EnglishUs), expected);
        assert_eq!(unknown.render(Locale::EnglishGb), expected);
        // The flag, the values and what the user typed are left as they are.
        assert_eq!(
            unknown.render(Locale::Pseudo),
            "[--method \u{163}\u{e1}\u{137}\u{e9}\u{161} did, obd or functional, \u{f1}\u{f3}\u{163} `all`]"
        );

        let flag = Message::VinFlagWithFunctional { flag: "--rx-ids" };
        let expected = "--rx-ids does not go with --method functional, which asks every ECU";
        assert_eq!(flag.render(Locale::EnglishUs), expected);
        assert_eq!(flag.render(Locale::EnglishGb), expected);
        assert_eq!(
            flag.render(Locale::Pseudo),
            "[--rx-ids \u{f0}\u{f3}\u{e9}\u{161} \u{f1}\u{f3}\u{163} \u{11d}\u{f3} \u{175}\u{ed}\u{163}\u{125} --method \u{192}\u{fa}\u{f1}\u{e7}\u{163}\u{ed}\u{f3}\u{f1}\u{e1}\u{13c}, \u{175}\u{125}\u{ed}\u{e7}\u{125} \u{e1}\u{161}\u{137}\u{161} \u{e9}\u{1e7d}\u{e9}\u{155}\u{fd} \u{c9}\u{c7}\u{da}]"
        );
    }

    #[test]
    fn the_vin_log_lines_carry_the_ids_and_never_the_vin_or_the_reply_bytes() {
        let read = Message::VinRead {
            request_id: 0x7E0,
            response_id: 0x7E8,
            vin: SYNTHETIC_VIN,
        };
        assert_eq!(
            read.log_line(),
            "vin.read request_id=0x7E0 response_id=0x7E8 vin_len=17"
        );
        let invalid = Message::VinNotValid {
            response_id: 0x7E8,
            bytes_hex: "31 48 47",
        };
        assert_eq!(
            invalid.log_line(),
            "vin.not_valid response_id=0x7E8 bytes=3"
        );
        let vin = Message::VinFromEcu {
            response_id: 0x7E8,
            outcome: VinOutcome::Vin(SYNTHETIC_VIN),
        };
        assert_eq!(vin.log_line(), "vin.from_ecu response_id=0x7E8 vin_len=17");
        assert_eq!(Message::VinTitle.log_line(), "vin.title");
        assert_eq!(
            Message::VinMethodUnknown { given: "all" }.log_line(),
            "vin.method.unknown given=\"all\""
        );
        assert_eq!(
            Message::VinFlagWithFunctional { flag: "--ecu" }.log_line(),
            "vin.method.functional_flag flag=\"--ecu\""
        );
        let failure = FailureMessage {
            lead: Message::Timeout,
            next: Some(Message::NextTimeout),
        };
        let failed = Message::VinFromEcu {
            response_id: 0x7E9,
            outcome: VinOutcome::Failed(&failure),
        };
        assert_eq!(
            failed.log_line(),
            "vin.from_ecu response_id=0x7E9 failure=failure.timeout"
        );
        assert_eq!(
            Message::VinsDiffer { count: 2 }.log_line(),
            "vin.differ count=2"
        );
        for line in [read.log_line(), vin.log_line(), invalid.log_line()] {
            assert!(
                !line.contains(SYNTHETIC_VIN) && !line.contains("31 48"),
                "{line}"
            );
        }
    }

    #[test]
    fn the_plan_and_dialog_messages_render_the_whole_string_in_every_locale() {
        let plan_ecu = Message::PlanEcuFunctional {
            request_id: 0x18DB33F1,
        };
        let expected = "every ECU that answers, request 0x18DB33F1";
        assert_eq!(plan_ecu.render(Locale::EnglishUs), expected);
        assert_eq!(plan_ecu.render(Locale::EnglishGb), expected);
        assert_eq!(
            plan_ecu.render(Locale::Pseudo),
            "[\u{e9}\u{1e7d}\u{e9}\u{155}\u{fd} \u{c9}\u{c7}\u{da} \u{163}\u{125}\u{e1}\u{163} \u{e1}\u{f1}\u{161}\u{175}\u{e9}\u{155}\u{161}, \u{155}\u{e9}\u{1eb}\u{fa}\u{e9}\u{161}\u{163} 0x18DB33F1]"
        );

        let bus = Message::PlanBusAuto;
        let expected = "found by the adapter (AUTO protocol search)";
        assert_eq!(bus.render(Locale::EnglishUs), expected);
        assert_eq!(bus.render(Locale::EnglishGb), expected);
        assert_eq!(
            bus.render(Locale::Pseudo),
            "[\u{192}\u{f3}\u{fa}\u{f1}\u{f0} \u{180}\u{fd} \u{163}\u{125}\u{e9} \u{e1}\u{f0}\u{e1}\u{fe}\u{163}\u{e9}\u{155} (\u{c5}\u{da}\u{162}\u{d3} \u{fe}\u{155}\u{f3}\u{163}\u{f3}\u{e7}\u{f3}\u{13c} \u{161}\u{e9}\u{e1}\u{155}\u{e7}\u{125})]"
        );

        let obd = Message::VinPlanObd;
        let expected = "send OBD mode 09 PID 02 (vehicle information, VIN) to this ECU and wait for its reply. Read-only.";
        assert_eq!(obd.render(Locale::EnglishUs), expected);
        assert_eq!(obd.render(Locale::EnglishGb), expected);
        let functional = Message::VinPlanFunctional;
        let expected = "send OBD mode 09 PID 02 (vehicle information, VIN) to every ECU and wait for each reply. Read-only.";
        assert_eq!(functional.render(Locale::EnglishUs), expected);
        assert_eq!(functional.render(Locale::EnglishGb), expected);
        let pseudo_plan = functional.render(Locale::Pseudo);
        assert!(
            pseudo_plan.starts_with("[\u{161}\u{e9}\u{f1}\u{f0} "),
            "{pseudo_plan}"
        );
        assert!(
            pseudo_plan.contains("09") && !pseudo_plan.contains("every"),
            "{pseudo_plan}"
        );

        let dialog = Message::VinDialogObd {
            request_id: 0x7E0,
            response_id: 0x7E8,
        };
        let expected = "Read-only. If the adapter has not found the vehicle's protocol yet, it first searches the bus for it (AUTO), which can put its own traffic on the bus. It then sends OBD mode 01 PID 00 (supported PIDs, a read-only request) once, to find the protocol, and transmits OBD mode 09 PID 02 (the VIN), a diagnostic read, not a write service, to ECU 0x7E0 (reply 0x7E8).";
        assert_eq!(dialog.render(Locale::EnglishUs), expected);
        assert_eq!(dialog.render(Locale::EnglishGb), expected);
        let pseudo_dialog = dialog.render(Locale::Pseudo);
        assert!(
            pseudo_dialog.starts_with("[\u{1e8}") || pseudo_dialog.starts_with("[\u{154}"),
            "{pseudo_dialog}"
        );
        assert!(
            pseudo_dialog.ends_with("0x7E0 (\u{155}\u{e9}\u{fe}\u{13c}\u{fd} 0x7E8).]"),
            "{pseudo_dialog}"
        );

        let dialog = Message::VinDialogFunctional;
        let expected = "Read-only. If the adapter has not found the vehicle's protocol yet, it first searches the bus for it (AUTO), which can put its own traffic on the bus. It then sends OBD mode 09 PID 02 (the VIN), a diagnostic read, not a write service, to every ECU (request 0x7DF), and shows the VIN each one answers with.";
        assert_eq!(dialog.render(Locale::EnglishUs), expected);
        assert_eq!(dialog.render(Locale::EnglishGb), expected);
        assert!(dialog.render(Locale::Pseudo).starts_with('['));
    }

    #[test]
    fn the_j2534_vin_dialogs_render_the_whole_string_in_every_locale() {
        let did = Message::VinDialogJ2534Ecu {
            request: VinRequestKind::Did,
            request_id: 0x7E0,
            response_id: 0x7E8,
        };
        let expected = "Read-only. The adapter is switched to J2534 mode and the J2534 driver is identified. Then ReadDataByIdentifier 0x22 F190 (the VIN), a diagnostic read, not a write service, is transmitted on the bus to ECU 0x7E0 (reply 0x7E8) and its reply is read. The adapter returns to ELM327 mode when the USB connection closes.";
        assert_eq!(did.render(Locale::EnglishUs), expected);
        assert_eq!(did.render(Locale::EnglishGb), expected);
        let obd = Message::VinDialogJ2534Ecu {
            request: VinRequestKind::Obd,
            request_id: 0x18DA10F1,
            response_id: 0x18DAF110,
        };
        let expected = "Read-only. The adapter is switched to J2534 mode and the J2534 driver is identified. Then OBD mode 09 PID 02 (the VIN), a diagnostic read, not a write service, is transmitted on the bus to ECU 0x18DA10F1 (reply 0x18DAF110) and its reply is read. The adapter returns to ELM327 mode when the USB connection closes.";
        assert_eq!(obd.render(Locale::EnglishUs), expected);
        assert_eq!(obd.render(Locale::EnglishGb), expected);
        let pseudo_obd = obd.render(Locale::Pseudo);
        assert!(
            pseudo_obd.contains("0x18DA10F1 (\u{155}\u{e9}\u{fe}\u{13c}\u{fd} 0x18DAF110)"),
            "{pseudo_obd}"
        );
        assert!(pseudo_obd.starts_with('['), "{pseudo_obd}");
        assert!(pseudo_obd.ends_with(".]"), "{pseudo_obd}");
        assert!(!pseudo_obd.contains("transmitted"), "{pseudo_obd}");

        let functional = Message::VinDialogJ2534Functional { request_id: 0x7DF };
        let expected = "Read-only. The adapter is switched to J2534 mode and the J2534 driver is identified. Then OBD mode 09 PID 02 (the VIN), a diagnostic read, not a write service, is transmitted on the bus to every ECU (request 0x7DF) and the VIN each one answers with is shown. The adapter returns to ELM327 mode when the USB connection closes.";
        assert_eq!(functional.render(Locale::EnglishUs), expected);
        assert_eq!(functional.render(Locale::EnglishGb), expected);
        let pseudo_functional = functional.render(Locale::Pseudo);
        assert!(pseudo_functional.contains("0x7DF)"), "{pseudo_functional}");
        assert!(!pseudo_functional.contains("every"), "{pseudo_functional}");
    }

    #[test]
    fn the_j2534_vin_dialog_log_lines_carry_the_ids_and_the_raw_parameters() {
        assert_eq!(
            Message::VinDialogJ2534Ecu {
                request: VinRequestKind::Did,
                request_id: 0x7E0,
                response_id: 0x7E8
            }
            .log_line(),
            "vin.dialog.passthru.ecu request=Did request_id=0x7E0 response_id=0x7E8"
        );
        assert_eq!(
            Message::VinDialogJ2534Functional {
                request_id: 0x18DB33F1
            }
            .log_line(),
            "vin.dialog.passthru.functional request_id=0x18DB33F1"
        );
    }

    #[test]
    fn the_plan_log_lines_carry_the_ids_and_the_raw_parameters() {
        assert_eq!(
            Message::PlanEcuFunctional { request_id: 0x7DF }.log_line(),
            "plan.ecu_functional request_id=0x7DF"
        );
        assert_eq!(Message::PlanBusAuto.log_line(), "plan.bus_auto");
        assert_eq!(Message::VinPlanObd.log_line(), "vin.plan.obd");
        assert_eq!(Message::VinPlanFunctional.log_line(), "vin.plan.functional");
        assert_eq!(
            Message::VinDialogObd {
                request_id: 0x7E0,
                response_id: 0x7E8
            }
            .log_line(),
            "vin.dialog.obd request_id=0x7E0 response_id=0x7E8"
        );
        assert_eq!(
            Message::VinDialogFunctional.log_line(),
            "vin.dialog.functional"
        );
    }

    #[test]
    fn the_usb_scan_dialog_renders_the_whole_string_in_every_locale() {
        let dialog = Message::UsbScanDialog;
        let expected = "Read-only: it asks the vehicle for data (OBD mode 01) and sends no write, clear or session service. In order: the ELM327 identity query (ATI), and a port that does not answer as an ELM327 gets nothing more; then the echo, header, spaces and addressing settings, which put nothing on the bus; then the mode 01 requests to every ECU, the supported-PID list first, then coolant temperature, engine speed and vehicle speed where an ECU lists them. If the adapter has not found the vehicle's protocol yet, that first request starts its AUTO search, which puts its own traffic on the bus.";
        assert_eq!(dialog.render(Locale::EnglishUs), expected);
        assert_eq!(dialog.render(Locale::EnglishGb), expected);
        let pseudo = dialog.render(Locale::Pseudo);
        assert!(pseudo.starts_with("[\u{154}"), "{pseudo}");
        assert!(pseudo.ends_with(']'), "{pseudo}");
        assert!(!pseudo.contains("ATI"), "{pseudo}");
    }

    #[test]
    fn the_usb_scan_dialog_log_line_is_its_id() {
        assert_eq!(Message::UsbScanDialog.log_line(), "scan.usb_dialog");
    }
}
