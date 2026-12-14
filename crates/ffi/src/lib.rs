// SPDX-License-Identifier: GPL-3.0-only
//! UniFFI exports for Kotlin and Swift (architecture AD-9).
//!
//! This is the only crate that depends on `uniffi`. It maps core types onto
//! FFI-safe types, so the core never carries UniFFI annotations.

uniffi::setup_scaffolding!();

/// The core version, so the Android app can check it matches its bindings.
#[uniffi::export]
pub fn core_version() -> String {
    opencardev_core::VERSION.to_string()
}

/// FFI form of `opencardev_core::TransportReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TransportReason {
    Disconnected,
    PermissionDenied,
    RadioOff,
    Other,
}

/// FFI form of `opencardev_core::RefusalReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RefusalReason {
    ExplicitVehicle,
    IdentityEcuMismatch,
    IdentityMismatch,
    IdentityUnknown,
    ConfirmationDeclined,
    TokenMismatch,
}

/// FFI form of `opencardev_core::CoreError`. Variant names are the stable
/// contract with Kotlin (AD-9).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum FfiError {
    Transport { reason: TransportReason },
    Unsupported { capability: String },
    Adapter { code: u32, description: String },
    InvalidArgument { what: String },
    Protocol { what: String },
    NegativeResponse { service: u8, code: u8 },
    Timeout,
    NotAuthorized { reason: RefusalReason },
    SessionClosed,
}

impl From<opencardev_core::TransportReason> for TransportReason {
    fn from(reason: opencardev_core::TransportReason) -> Self {
        match reason {
            opencardev_core::TransportReason::Disconnected => Self::Disconnected,
            opencardev_core::TransportReason::PermissionDenied => Self::PermissionDenied,
            opencardev_core::TransportReason::RadioOff => Self::RadioOff,
            opencardev_core::TransportReason::Other => Self::Other,
        }
    }
}

impl From<opencardev_core::RefusalReason> for RefusalReason {
    fn from(reason: opencardev_core::RefusalReason) -> Self {
        match reason {
            opencardev_core::RefusalReason::ExplicitVehicle => Self::ExplicitVehicle,
            opencardev_core::RefusalReason::IdentityEcuMismatch => Self::IdentityEcuMismatch,
            opencardev_core::RefusalReason::IdentityMismatch => Self::IdentityMismatch,
            opencardev_core::RefusalReason::IdentityUnknown => Self::IdentityUnknown,
            opencardev_core::RefusalReason::ConfirmationDeclined => Self::ConfirmationDeclined,
            opencardev_core::RefusalReason::TokenMismatch => Self::TokenMismatch,
        }
    }
}

impl From<opencardev_core::CoreError> for FfiError {
    fn from(error: opencardev_core::CoreError) -> Self {
        use opencardev_core::CoreError;
        match error {
            CoreError::Transport { reason } => Self::Transport {
                reason: reason.into(),
            },
            CoreError::Unsupported { capability } => Self::Unsupported {
                capability: capability.to_string(),
            },
            CoreError::Adapter { code, description } => Self::Adapter { code, description },
            CoreError::InvalidArgument { what } => Self::InvalidArgument {
                what: what.to_string(),
            },
            CoreError::Protocol { what } => Self::Protocol {
                what: what.to_string(),
            },
            CoreError::NegativeResponse { service, code } => {
                Self::NegativeResponse { service, code }
            }
            CoreError::Timeout => Self::Timeout,
            CoreError::NotAuthorized { reason } => Self::NotAuthorized {
                reason: reason.into(),
            },
            CoreError::SessionClosed => Self::SessionClosed,
        }
    }
}

impl From<TransportReason> for opencardev_core::TransportReason {
    fn from(reason: TransportReason) -> Self {
        match reason {
            TransportReason::Disconnected => Self::Disconnected,
            TransportReason::PermissionDenied => Self::PermissionDenied,
            TransportReason::RadioOff => Self::RadioOff,
            TransportReason::Other => Self::Other,
        }
    }
}

impl From<RefusalReason> for opencardev_core::RefusalReason {
    fn from(reason: RefusalReason) -> Self {
        match reason {
            RefusalReason::ExplicitVehicle => Self::ExplicitVehicle,
            RefusalReason::IdentityEcuMismatch => Self::IdentityEcuMismatch,
            RefusalReason::IdentityMismatch => Self::IdentityMismatch,
            RefusalReason::IdentityUnknown => Self::IdentityUnknown,
            RefusalReason::ConfirmationDeclined => Self::ConfirmationDeclined,
            RefusalReason::TokenMismatch => Self::TokenMismatch,
        }
    }
}

impl<'a> From<&'a FfiError> for opencardev_present::ErrorView<'a> {
    fn from(error: &'a FfiError) -> Self {
        match error {
            FfiError::Transport { reason } => Self::Transport {
                reason: (*reason).into(),
            },
            FfiError::Unsupported { capability } => Self::Unsupported { capability },
            FfiError::Adapter { code, description } => Self::Adapter {
                code: *code,
                description,
            },
            FfiError::InvalidArgument { what } => Self::InvalidArgument { what },
            FfiError::Protocol { what } => Self::Protocol { what },
            FfiError::NegativeResponse { service, code } => Self::NegativeResponse {
                service: *service,
                code: *code,
            },
            FfiError::Timeout => Self::Timeout,
            FfiError::NotAuthorized { reason } => Self::NotAuthorized {
                reason: (*reason).into(),
            },
            FfiError::SessionClosed => Self::SessionClosed,
        }
    }
}

/// The text every frontend shows for a failure. The wording is written once, in
/// `opencardev-present`, and the CLI shows the same sentences.
#[uniffi::export]
pub fn describe_failure(error: FfiError, locale: String) -> String {
    opencardev_present::describe_view(
        (&error).into(),
        opencardev_present::Locale::from_tag(&locale),
    )
}

/// What one ECU answered to a functional request: the data bytes, or why its reply
/// was refused.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EcuOutcome {
    Data { bytes: Vec<u8> },
    Failed { error: FfiError },
}

/// FFI form of `opencardev_services::obd::EcuReply`: one responding ECU.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EcuReading {
    /// The response CAN ID the reply arrived on (0x7E8 to 0x7EF).
    pub id: u32,
    pub outcome: EcuOutcome,
}

/// Reads one mode 01 PID from every ECU that answers. A silent bus gives an empty
/// list; a refused reply is that ECU's `Failed` entry. Only a failure of the call
/// itself is `Err`.
///
/// UniFFI cannot export a `&mut dyn FunctionalMessageLink`, and this crate has no
/// link handle yet, so this is a plain function for the future handle to call.
pub fn functional_current_data(
    link: &mut dyn opencardev_link::FunctionalMessageLink,
    pid: u8,
) -> Result<Vec<EcuReading>, FfiError> {
    let replies = opencardev_services::obd::functional_current_data(
        link,
        opencardev_services::exchange::Timing::default(),
        pid,
    )?;
    Ok(replies
        .into_iter()
        .map(|reply| EcuReading {
            id: reply.id,
            outcome: match reply.data {
                Ok(bytes) => EcuOutcome::Data { bytes },
                Err(error) => EcuOutcome::Failed {
                    error: error.into(),
                },
            },
        })
        .collect())
}

/// Which DTC list to read: mode 03 (stored), 07 (pending) or 0A (permanent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DtcKind {
    Stored,
    Pending,
    Permanent,
}

/// What one ECU's DTC list held: its codes, or why its reply was refused.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DtcOutcome {
    Codes { codes: Vec<String> },
    Failed { error: FfiError },
}

/// FFI form of `opencardev_services::obd::EcuDtcs`: one responding ECU.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EcuDtcs {
    /// The response CAN ID the reply arrived on (0x7E8 to 0x7EF).
    pub id: u32,
    pub outcome: DtcOutcome,
}

/// Reads one DTC list from every ECU that answers. A silent bus gives an empty list; a
/// refused reply is that ECU's `Failed` entry. Only a failure of the call itself is
/// `Err`. Like `functional_current_data`, this is a plain function for the future link
/// handle to call.
pub fn functional_dtcs(
    link: &mut dyn opencardev_link::FunctionalMessageLink,
    kind: DtcKind,
) -> Result<Vec<EcuDtcs>, FfiError> {
    let replies = opencardev_services::obd::functional_dtc_list(
        link,
        opencardev_services::exchange::Timing::default(),
        kind.into(),
    )?;
    Ok(replies
        .into_iter()
        .map(|reply| EcuDtcs {
            id: reply.id,
            outcome: match reply.codes {
                Ok(codes) => DtcOutcome::Codes {
                    codes: codes.into_iter().map(|dtc| dtc.code).collect(),
                },
                Err(error) => DtcOutcome::Failed {
                    error: error.into(),
                },
            },
        })
        .collect())
}

impl From<DtcKind> for opencardev_present::DtcList {
    fn from(kind: DtcKind) -> Self {
        match kind {
            DtcKind::Stored => Self::Stored,
            DtcKind::Pending => Self::Pending,
            DtcKind::Permanent => Self::Permanent,
        }
    }
}

/// The first two sentences of the send dialogs that may start the adapter's AUTO search.
#[uniffi::export]
pub fn auto_search_notice() -> String {
    opencardev_present::AUTO_SEARCH_NOTICE.to_owned()
}

/// Why typed input was refused. `text` names the field and says what it takes, in the
/// words the CLI uses for the same mistake.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum InputError {
    Invalid { text: String },
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::Invalid { text } = self;
        f.write_str(text)
    }
}

impl std::error::Error for InputError {}

fn invalid(text: String) -> InputError {
    InputError::Invalid { text }
}

/// One ECU to probe: the CAN ID the tester sends on and the CAN ID the ECU replies on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct EcuIdPair {
    pub request_id: u32,
    pub response_id: u32,
}

impl From<opencardev_present::EcuIdPair> for EcuIdPair {
    fn from(pair: opencardev_present::EcuIdPair) -> Self {
        Self {
            request_id: pair.request_id,
            response_id: pair.response_id,
        }
    }
}

impl From<EcuIdPair> for opencardev_present::EcuIdPair {
    fn from(pair: EcuIdPair) -> Self {
        Self {
            request_id: pair.request_id,
            response_id: pair.response_id,
        }
    }
}

/// An 11-bit CAN ID, the limit of the ELM327 path. `name` is the field's name for the error.
#[uniffi::export]
pub fn parse_can_id_11bit(text: String, name: String) -> Result<u32, InputError> {
    opencardev_present::parse_id(&text, &name, opencardev_core::CanIdWidth::Bits11).map_err(invalid)
}

/// A data identifier: hex that fits 16 bits.
#[uniffi::export]
pub fn parse_did(text: String, name: String) -> Result<u16, InputError> {
    opencardev_present::parse_did(&text, &name).map_err(invalid)
}

/// A read timeout in whole milliseconds, 1 to 30000.
#[uniffi::export]
pub fn parse_timeout_ms(text: String, name: String) -> Result<u32, InputError> {
    opencardev_present::parse_timeout_ms(&text, &name).map_err(invalid)
}

/// `REQUEST:REPLY` pairs of 11-bit IDs, one to 32, split on commas or new lines.
#[uniffi::export]
pub fn parse_ecu_pairs_11bit(text: String, name: String) -> Result<Vec<EcuIdPair>, InputError> {
    opencardev_present::parse_ecu_pairs(&text, &name, opencardev_core::CanIdWidth::Bits11)
        .map(|pairs| pairs.into_iter().map(Into::into).collect())
        .map_err(invalid)
}

/// The sentence the confirmation dialog shows before a ReadDataByIdentifier is sent.
#[uniffi::export]
pub fn describe_read_did(request_id: u32, response_id: u32, did: u16) -> String {
    opencardev_present::describe_read_did(request_id, response_id, did)
}

/// How a VIN is asked for. The names are the ones the CLI takes for `--method`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum VinMethod {
    /// UDS ReadDataByIdentifier, DID 0xF190, to one ECU.
    Did,
    /// OBD mode 09 PID 02 to one ECU.
    Obd,
    /// OBD mode 09 PID 02 to 0x7DF: one VIN per responding ECU.
    Functional,
}

impl From<VinMethod> for opencardev_present::VinMethod {
    fn from(method: VinMethod) -> Self {
        match method {
            VinMethod::Did => Self::Did,
            VinMethod::Obd => Self::Obd,
            VinMethod::Functional => Self::Functional,
        }
    }
}

/// The sentence the confirmation dialog shows before a VIN is requested through the adapter's
/// J2534 mode, worded by `opencardev_present::describe_read_vin_j2534` in `locale` (a BCP 47 tag).
/// It says the request is transmitted on the bus. The IDs are ignored by the functional method,
/// which names the 11-bit functional ID itself.
#[uniffi::export]
pub fn describe_read_vin_j2534(
    method: VinMethod,
    request_id: u32,
    response_id: u32,
    locale: String,
) -> String {
    let request_id = match method {
        VinMethod::Functional => {
            opencardev_services::obd::functional_addressing(opencardev_core::CanIdWidth::Bits11).0
        }
        VinMethod::Did | VinMethod::Obd => request_id,
    };
    opencardev_present::describe_read_vin_j2534(
        method.into(),
        request_id,
        response_id,
        opencardev_present::Locale::from_tag(&locale),
    )
}

/// The sentence the confirmation dialog shows before a VIN is requested over ELM327, worded by
/// `opencardev_present::describe_read_vin` (the DID method is `describe_read_did`'s own text).
/// The IDs are ignored by the functional method, which names no ECU. The dialogs are English
/// until the `present` request module moves into the catalogue, so no locale is passed.
#[uniffi::export]
pub fn describe_read_vin(method: VinMethod, request_id: u32, response_id: u32) -> String {
    opencardev_present::describe_read_vin(
        method.into(),
        request_id,
        response_id,
        opencardev_present::Locale::default(),
    )
}

/// The sentence the confirmation dialog shows before TesterPresent probes the pairs.
#[uniffi::export]
pub fn describe_find_ecus(pairs: Vec<EcuIdPair>) -> String {
    let pairs: Vec<_> = pairs.into_iter().map(Into::into).collect();
    opencardev_present::describe_find_ecus(&pairs)
}

/// The sentence the confirmation dialog shows before the adapter is switched to J2534 mode.
#[uniffi::export]
pub fn describe_j2534_read(request_id: u32, response_id: u32, timeout_ms: u32) -> String {
    opencardev_present::describe_j2534_read(request_id, response_id, timeout_ms)
}

/// What the user says a capture is. The monitor never decides this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MonitorEvidence {
    NotStated,
    Bench,
    Vehicle,
}

impl From<MonitorEvidence> for opencardev_monitor::Evidence {
    fn from(evidence: MonitorEvidence) -> Self {
        match evidence {
            MonitorEvidence::NotStated => Self::NotStated,
            MonitorEvidence::Bench => Self::Bench,
            MonitorEvidence::Vehicle => Self::Vehicle,
        }
    }
}

/// The two log layouts a capture can be saved in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MonitorLogFormat {
    Candump,
    Csv,
}

impl From<MonitorLogFormat> for opencardev_monitor::LogFormat {
    fn from(format: MonitorLogFormat) -> Self {
        match format {
            MonitorLogFormat::Candump => Self::Candump,
            MonitorLogFormat::Csv => Self::Csv,
        }
    }
}

/// The checked settings of one capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct MonitorSettings {
    pub bitrate_bps: u32,
    pub seconds: u32,
    pub max_frames: u32,
}

impl MonitorSettings {
    /// The core's checked form. The values came from `parse_monitor_settings`, but a caller
    /// may build the record by hand, so the core checks them again.
    pub fn config(&self) -> Result<opencardev_monitor::MonitorConfig, opencardev_core::CoreError> {
        opencardev_monitor::MonitorConfig::new(self.bitrate_bps, self.seconds, self.max_frames)
    }
}

/// The monitor form: bit rate, time limit and frame limit as typed. An empty field takes its
/// default. Each refusal names the field, with the words the CLI uses.
#[uniffi::export]
pub fn parse_monitor_settings(
    bitrate: String,
    seconds: String,
    frames: String,
    locale: String,
) -> Result<MonitorSettings, InputError> {
    let locale = opencardev_present::Locale::from_tag(&locale);
    opencardev_monitor::MonitorConfig::from_text(&bitrate, &seconds, &frames, locale)
        .map(|config| MonitorSettings {
            bitrate_bps: config.bitrate_bps(),
            seconds: config.seconds(),
            max_frames: config.max_frames(),
        })
        .map_err(invalid)
}

/// The sentence the confirmation dialog shows before a capture starts.
#[uniffi::export]
pub fn describe_monitor(settings: MonitorSettings, locale: String) -> Result<String, InputError> {
    let locale = opencardev_present::Locale::from_tag(&locale);
    settings
        .config()
        .map(|config| opencardev_monitor::describe_monitor(&config))
        .map_err(|error| invalid(opencardev_present::describe(&error, locale)))
}

/// The hint under the monitor form: the defaults, and that seconds alone is a timed capture.
#[uniffi::export]
pub fn monitor_form_hint() -> String {
    opencardev_monitor::FORM_HINT.to_owned()
}

/// The line under a running capture: how many frames so far, and when it stops.
#[uniffi::export]
pub fn monitor_progress_line(frames: u32, settings: MonitorSettings) -> String {
    format!(
        "{frames} frames so far. It stops at {} frames or {} seconds, or when you stop it.",
        settings.max_frames, settings.seconds
    )
}

/// The adapter status shown on every screen: attached or not, and what holds it if something does.
#[uniffi::export]
pub fn adapter_chip_text(attached: bool, busy_with: Option<String>) -> String {
    match (attached, busy_with) {
        (_, Some(what)) => format!("Adapter busy: {what}"),
        (true, None) => "Adapter connected".to_owned(),
        (false, None) => "No adapter connected".to_owned(),
    }
}

/// The banner shown over a finished capture that lost frames.
#[uniffi::export]
pub fn monitor_lost_notice() -> String {
    opencardev_monitor::LOST_NOTICE.to_owned()
}

/// Why a button is disabled while `what` holds the adapter. The adapter has one port, so one section
/// at a time uses it.
#[uniffi::export]
pub fn adapter_busy_line(what: String) -> String {
    format!("Waiting: {what} is using the adapter. It has one port, so one thing runs at a time.")
}

/// The file extension for a log in `format`, without the dot.
#[uniffi::export]
pub fn monitor_log_extension(format: MonitorLogFormat) -> String {
    opencardev_monitor::LogFormat::from(format)
        .extension()
        .to_owned()
}

/// The words for an evidence choice, as the log header states it.
#[uniffi::export]
pub fn monitor_evidence_label(evidence: MonitorEvidence) -> String {
    opencardev_monitor::Evidence::from(evidence)
        .label()
        .to_owned()
}

/// The name of a log layout, as the CLI's `--format` takes it.
#[uniffi::export]
pub fn monitor_log_format_label(format: MonitorLogFormat) -> String {
    opencardev_monitor::LogFormat::from(format)
        .name()
        .to_owned()
}

/// What the debug log switch does, shown beside the switch.
#[uniffi::export]
pub fn debug_log_notice() -> String {
    opencardev_monitor::CONSOLE_NOTICE.to_owned()
}

/// `debug-YYYYMMDD-HHMMSS.log` for a time in seconds since the Unix epoch, the name every
/// frontend gives a debug log.
#[uniffi::export]
pub fn debug_log_file_name(epoch_seconds: u64) -> String {
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(epoch_seconds);
    opencardev_monitor::console_log_name(&opencardev_monitor::console_stamp(time))
}

/// The line shown when a debug log has started, for the file at `path` and the console named
/// `source` (Android has no port name, so it says what it opened).
#[uniffi::export]
pub fn debug_log_started_line(path: String, source: String) -> String {
    opencardev_monitor::describe_console_started(&path, &source)
}

/// The heading of a DID result card.
#[uniffi::export]
pub fn did_title(did: u16, request_id: u32) -> String {
    opencardev_present::did_title(did, request_id)
}

/// The body of a DID result card: size, hex bytes, and the bytes as text if printable.
#[uniffi::export]
pub fn did_result_lines(data: Vec<u8>) -> Vec<String> {
    opencardev_present::did_result_lines(&data)
}

/// One CAN message from a J2534 read, as a line.
#[uniffi::export]
pub fn describe_j2534_message(id: u32, data: Vec<u8>) -> String {
    opencardev_present::describe_j2534_message(id, &data)
}

/// The heading of one ECU's scan card.
#[uniffi::export]
pub fn ecu_title(id: u32) -> String {
    opencardev_present::ecu_title(id)
}

/// The scan card's supported-PID line, or `None` when the ECU listed none.
#[uniffi::export]
pub fn supported_pids_line(pids: Vec<u8>) -> Option<String> {
    opencardev_present::supported_pids_line(&pids)
}

/// One decoded value on the scan card.
#[uniffi::export]
pub fn pid_value_line(pid: u8, label: String, text: String) -> String {
    opencardev_present::pid_value_line(pid, &label, &text)
}

/// One PID the ECU did not deliver, with its already-worded failure.
#[uniffi::export]
pub fn pid_failure_line(pid: u8, failure: String) -> String {
    opencardev_present::pid_failure_line(pid, &failure)
}

/// One decoded mode 01 value, ready to show.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PidReading {
    pub label: String,
    pub text: String,
}

/// The PIDs a scan reads after the bitmap, in order.
#[uniffi::export]
pub fn decoded_pid_numbers() -> Vec<u8> {
    opencardev_present::decoded_pid_numbers().to_vec()
}

/// The PIDs listed by a supported-PID bitmap (PID 0x00).
#[uniffi::export]
pub fn supported_pid_numbers(bitmap: Vec<u8>) -> Vec<u8> {
    opencardev_present::supported_pid_numbers(&bitmap)
}

/// One PID's value as text with its unit, or `None` if the scan does not show that PID or
/// the data is too short.
#[uniffi::export]
pub fn decode_pid(pid: u8, data: Vec<u8>) -> Option<PidReading> {
    opencardev_present::decode_pid(pid, &data).map(|reading| PidReading {
        label: reading.label.to_owned(),
        text: reading.text,
    })
}

/// The list name and OBD mode the buttons, dialog and result use.
#[uniffi::export]
pub fn dtc_kind_label(kind: DtcKind) -> String {
    opencardev_present::dtc_list_label(kind.into()).to_owned()
}

/// The heading of a DTC result.
#[uniffi::export]
pub fn dtc_result_title(kind: DtcKind) -> String {
    opencardev_present::dtc_result_title(kind.into())
}

/// The notice under the terminal.
#[uniffi::export]
pub fn terminal_notice() -> String {
    opencardev_present::TERMINAL_NOTICE.to_owned()
}

/// The command as the terminal confirms it.
#[uniffi::export]
pub fn normalise_terminal_command(command: String) -> String {
    opencardev_present::normalise_terminal_command(&command)
}

/// The sentence the terminal's confirmation shows.
#[uniffi::export]
pub fn describe_terminal_send(command: String) -> String {
    opencardev_present::describe_terminal_send(&command)
}

/// A terminal reply as shown: the reply, or "(no reply)" when it is empty.
#[uniffi::export]
pub fn terminal_reply_text(reply: String) -> String {
    if reply.is_empty() {
        opencardev_present::NO_TERMINAL_REPLY.to_owned()
    } else {
        reply
    }
}

/// The sentence the confirmation dialog shows before anything is sent.
#[uniffi::export]
pub fn describe_dtc_read(kind: DtcKind) -> String {
    opencardev_present::describe_dtc_read(kind.into())
}

/// The sentence the confirmation dialog shows before a mode 01 (current data) scan is sent: the
/// Adapter screen's USB scan and the Current data section both send it. Worded in `locale` (a
/// BCP 47 tag).
#[uniffi::export]
pub fn describe_usb_scan(locale: String) -> String {
    opencardev_present::describe_usb_scan(opencardev_present::Locale::from_tag(&locale))
}

/// The result lines for one DTC read, one per answering ECU.
#[uniffi::export]
pub fn dtc_result_lines(ecus: Vec<EcuDtcs>, locale: String) -> Vec<String> {
    let views: Vec<_> = ecus
        .iter()
        .map(|ecu| opencardev_present::EcuCodes {
            id: ecu.id,
            outcome: match &ecu.outcome {
                DtcOutcome::Codes { codes } => Ok(codes.as_slice()),
                DtcOutcome::Failed { error } => Err(error.into()),
            },
        })
        .collect();
    opencardev_present::dtc_result_lines(&views, opencardev_present::Locale::from_tag(&locale))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use opencardev_core::{CoreError, TransportReason as CoreReason};
    use opencardev_link::{FunctionalMessageLink, FunctionalReply, FunctionalResponder};

    use super::*;

    /// A scripted functional link: it returns the canned replies. No transport or
    /// hardware is involved.
    struct ScriptedLink(Vec<FunctionalReply>);

    impl FunctionalMessageLink for ScriptedLink {
        fn request_functional(
            &mut self,
            _functional_id: u32,
            _payload: &[u8],
            _responders: &[FunctionalResponder],
            _timeout: Duration,
        ) -> Result<Vec<FunctionalReply>, CoreError> {
            Ok(std::mem::take(&mut self.0))
        }
    }

    fn reply(id: u32, payload: &[u8]) -> FunctionalReply {
        FunctionalReply {
            id,
            payload: Ok(payload.to_vec()),
        }
    }

    #[test]
    fn functional_read_returns_one_ecu_with_its_data() {
        let mut link = ScriptedLink(vec![reply(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8])]);
        assert_eq!(
            functional_current_data(&mut link, 0x0C),
            Ok(vec![EcuReading {
                id: 0x7E8,
                outcome: EcuOutcome::Data {
                    bytes: vec![0x1A, 0xF8],
                },
            }])
        );
    }

    #[test]
    fn functional_read_keeps_each_ecu_under_its_own_id_and_error() {
        let mut link = ScriptedLink(vec![
            reply(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
            reply(0x7E9, &[0x7F, 0x01, 0x12]),
        ]);
        assert_eq!(
            functional_current_data(&mut link, 0x0C),
            Ok(vec![
                EcuReading {
                    id: 0x7E8,
                    outcome: EcuOutcome::Data {
                        bytes: vec![0x1A, 0xF8],
                    },
                },
                EcuReading {
                    id: 0x7E9,
                    outcome: EcuOutcome::Failed {
                        error: FfiError::NegativeResponse {
                            service: 0x01,
                            code: 0x12,
                        },
                    },
                },
            ])
        );
    }

    #[test]
    fn functional_read_of_a_silent_bus_is_an_empty_list() {
        let mut link = ScriptedLink(vec![]);
        assert_eq!(functional_current_data(&mut link, 0x0C), Ok(vec![]));
    }

    #[test]
    fn functional_dtcs_decodes_each_ecus_codes_and_keeps_its_refusal() {
        // 43 01 01 33 is one code, P0133 (a count byte comes first on CAN).
        let mut link = ScriptedLink(vec![
            reply(0x7E8, &[0x43, 0x01, 0x01, 0x33]),
            reply(0x7E9, &[0x7F, 0x03, 0x12]),
        ]);
        assert_eq!(
            functional_dtcs(&mut link, DtcKind::Stored),
            Ok(vec![
                EcuDtcs {
                    id: 0x7E8,
                    outcome: DtcOutcome::Codes {
                        codes: vec!["P0133".to_owned()],
                    },
                },
                EcuDtcs {
                    id: 0x7E9,
                    outcome: DtcOutcome::Failed {
                        error: FfiError::NegativeResponse {
                            service: 0x03,
                            code: 0x12,
                        },
                    },
                },
            ])
        );
    }

    #[test]
    fn core_errors_keep_their_variant_names_across_the_boundary() {
        assert_eq!(
            FfiError::from(CoreError::Transport {
                reason: CoreReason::RadioOff,
            }),
            FfiError::Transport {
                reason: TransportReason::RadioOff,
            }
        );
        assert_eq!(
            FfiError::from(CoreError::NotAuthorized {
                reason: opencardev_core::RefusalReason::IdentityUnknown,
            }),
            FfiError::NotAuthorized {
                reason: RefusalReason::IdentityUnknown,
            }
        );
    }

    #[test]
    fn an_ffi_failure_has_the_same_text_as_the_core_one() {
        let cases = [
            CoreError::Transport {
                reason: CoreReason::RadioOff,
            },
            CoreError::Unsupported { capability: "x" },
            CoreError::Adapter {
                code: 7,
                description: "bus busy".to_owned(),
            },
            CoreError::InvalidArgument { what: "w" },
            CoreError::Protocol { what: "p" },
            CoreError::NegativeResponse {
                service: 1,
                code: 0x12,
            },
            CoreError::Timeout,
            CoreError::NotAuthorized {
                reason: opencardev_core::RefusalReason::TokenMismatch,
            },
            CoreError::SessionClosed,
        ];
        for error in cases {
            let text = opencardev_present::describe(&error, opencardev_present::Locale::default());
            assert_eq!(describe_failure(error.into(), "en-US".to_owned()), text);
        }
    }

    #[test]
    fn the_language_tag_a_frontend_passes_reaches_the_wording() {
        let timeout = || FfiError::Timeout;
        let us = describe_failure(timeout(), "en-US".to_owned());
        // Britain spells the same words the same way, apart from the few that differ.
        assert_eq!(describe_failure(timeout(), "en-GB".to_owned()), us);
        let refusal = || FfiError::NotAuthorized {
            reason: RefusalReason::TokenMismatch,
        };
        assert_eq!(
            describe_failure(refusal(), "en-US".to_owned()),
            "not authorized: authorization does not match this write"
        );
        assert_eq!(
            describe_failure(refusal(), "en-GB".to_owned()),
            "not authorised: authorisation does not match this write"
        );
        // The pseudo-locale (Android's en-XA) shows the words came through the catalogue.
        let pseudo = describe_failure(timeout(), "en-XA".to_owned());
        assert!(pseudo.starts_with('[') && pseudo.ends_with(']'), "{pseudo}");
        assert_ne!(pseudo, us);
        // A language with no translation falls back to the default.
        assert_eq!(describe_failure(timeout(), "de-DE".to_owned()), us);
        // The list functions take the tag too.
        let lines = dtc_result_lines(
            vec![EcuDtcs {
                id: 0x7E8,
                outcome: DtcOutcome::Failed {
                    error: FfiError::Timeout,
                },
            }],
            "en-XA".to_owned(),
        );
        assert!(lines[0].contains('['), "{lines:?}");
    }

    #[test]
    fn dtc_lines_show_each_ecu_and_keep_a_refusal_as_its_own_failure() {
        let lines = dtc_result_lines(
            vec![
                EcuDtcs {
                    id: 0x7E8,
                    outcome: DtcOutcome::Codes {
                        codes: vec!["P0133".to_owned(), "P0300".to_owned()],
                    },
                },
                EcuDtcs {
                    id: 0x7E9,
                    outcome: DtcOutcome::Failed {
                        error: FfiError::NegativeResponse {
                            service: 0x03,
                            code: 0x12,
                        },
                    },
                },
            ],
            "en-US".to_owned(),
        );
        assert_eq!(
            lines,
            [
                "0x7E8: P0133, P0300",
                "0x7E9: not read, ECU refused service 0x03 with response code 0x12 (sub-function not supported). Next: this ECU answered, so the connection works; it did not accept that request"
            ]
        );
        assert_eq!(
            dtc_result_lines(vec![], "en-US".to_owned()),
            ["No ECU answered"]
        );
    }

    #[test]
    fn input_errors_carry_the_shared_text() {
        assert_eq!(
            parse_can_id_11bit("800".to_owned(), "request ID".to_owned()),
            Err(InputError::Invalid {
                text: "request ID 0x800 does not fit in 11 bits (largest 0x7FF)".to_owned()
            })
        );
        assert_eq!(parse_did("F190".to_owned(), "DID".to_owned()), Ok(0xF190));
        assert_eq!(
            parse_timeout_ms("2000".to_owned(), "timeout".to_owned()),
            Ok(2000)
        );
        assert_eq!(
            parse_ecu_pairs_11bit("7E0:7E8".to_owned(), "pairs".to_owned()),
            Ok(vec![EcuIdPair {
                request_id: 0x7E0,
                response_id: 0x7E8
            }])
        );
    }

    #[test]
    fn result_lines_are_the_shared_text() {
        assert_eq!(did_title(0xF190, 0x7E0), "DID F190 from ECU 0x7E0");
        assert_eq!(did_result_lines(b"AB".to_vec())[1], "Hex: 41 42");
        assert_eq!(describe_j2534_message(0x7E8, vec![0x41]), "0x7E8: 41");
        assert_eq!(ecu_title(0x7E8), "ECU 0x7E8");
        assert_eq!(supported_pids_line(vec![]), None);
        assert_eq!(
            pid_value_line(0x0C, "Engine speed".into(), "1 rpm".into()),
            "PID 0C Engine speed: 1 rpm"
        );
        assert_eq!(pid_failure_line(0x0D, "x".into()), "PID 0D - x");
    }

    /// SIMULATED. The VIN dialog by method: the DID method is the DID read's own text, the OBD
    /// method names mode 09 and the protocol probe the DID dialog names, and the functional
    /// method names no ECU.
    #[test]
    fn the_vin_dialog_names_each_method_and_the_probe_the_did_dialog_names() {
        let did_dialog = describe_read_did(0x7E0, 0x7E8, 0xF190);
        assert!(
            did_dialog.contains(opencardev_present::PROTOCOL_PROBE_NOTICE),
            "{did_dialog}"
        );
        assert_eq!(describe_read_vin(VinMethod::Did, 0x7E0, 0x7E8), did_dialog);
        assert_eq!(
            describe_read_vin(VinMethod::Obd, 0x7E0, 0x7E8),
            format!(
                "{} It then sends {} and transmits OBD mode 09 PID 02 \
(the VIN), a diagnostic read, not a write service, to ECU 0x7E0 (reply 0x7E8).",
                auto_search_notice(),
                opencardev_present::PROTOCOL_PROBE_NOTICE
            )
        );
        let functional = describe_read_vin(VinMethod::Functional, 0x7E0, 0x7E8);
        assert!(
            functional.starts_with(&auto_search_notice()),
            "{functional}"
        );
        assert!(
            functional.contains("to every ECU (request 0x7DF)"),
            "{functional}"
        );
        assert!(!functional.contains("0x7E0"), "{functional}");
    }

    /// SIMULATED. The J2534 VIN dialog is `present`'s text: it says the request is transmitted,
    /// names no protocol search, follows the locale tag, and the functional method names the
    /// 11-bit functional ID whatever IDs it is given.
    #[test]
    fn the_j2534_vin_dialog_says_the_request_is_transmitted() {
        let did = describe_read_vin_j2534(VinMethod::Did, 0x7E0, 0x7E8, "en-US".to_owned());
        assert!(did.contains("ReadDataByIdentifier 0x22 F190"), "{did}");
        assert!(
            did.contains("is transmitted on the bus to ECU 0x7E0 (reply 0x7E8)"),
            "{did}"
        );
        assert!(!did.contains("AUTO") && !did.contains("Nothing"), "{did}");
        let functional = describe_read_vin_j2534(VinMethod::Functional, 0, 0, "en-US".to_owned());
        assert!(
            functional.contains("to every ECU (request 0x7DF)"),
            "{functional}"
        );
        let pseudo = describe_read_vin_j2534(VinMethod::Obd, 0x7E0, 0x7E8, "en-XA".to_owned());
        assert!(pseudo.starts_with('[') && pseudo.ends_with(']'), "{pseudo}");
    }

    #[test]
    fn the_dialogs_are_the_shared_text() {
        assert!(describe_read_did(0x7E0, 0x7E8, 0xF190).contains("0x22 F190"));
        assert!(describe_j2534_read(0x7E0, 0x7E8, 2000).contains("up to 2000 ms"));
        let pairs = vec![EcuIdPair {
            request_id: 0x7E0,
            response_id: 0x7E8,
        }];
        assert!(describe_find_ecus(pairs).ends_with("0x7E0 (reply 0x7E8)."));
    }

    /// SIMULATED. The debug log's name and wording come from the shared crate.
    #[test]
    fn the_debug_log_is_named_and_worded_by_the_shared_crate() {
        assert_eq!(
            debug_log_file_name(1_796_000_000),
            "debug-20261130-005320.log"
        );
        assert!(debug_log_notice().contains("turns the adapter's ELM327 and J2534 traces on"));
        assert_eq!(
            debug_log_started_line("debug-1.log".to_owned(), "USB interface 2".to_owned()),
            "Debug log recording to debug-1.log from the adapter's console (USB interface 2). \
It turns the traces on and off; nothing else is sent to the console."
        );
    }

    #[test]
    fn the_monitor_form_is_checked_and_worded_by_the_shared_crate() {
        let defaults = parse_monitor_settings(
            String::new(),
            String::new(),
            String::new(),
            "en-US".to_owned(),
        );
        assert_eq!(
            defaults,
            Ok(MonitorSettings {
                bitrate_bps: 500_000,
                seconds: 10,
                max_frames: 2_000
            })
        );
        assert_eq!(
            parse_monitor_settings(
                "400000".to_owned(),
                String::new(),
                String::new(),
                "en-US".to_owned()
            ),
            Err(InputError::Invalid {
                text: "bit rate takes 50000, 125000, 250000, 500000 or 1000000".to_owned()
            })
        );
        let text = describe_monitor(defaults.unwrap(), "en-US".to_owned()).unwrap();
        assert!(text.contains("Listen-only"));
        assert!(text.contains("500000 bit/s"));
        assert!(
            describe_monitor(
                MonitorSettings {
                    bitrate_bps: 1,
                    seconds: 1,
                    max_frames: 1
                },
                "en-US".to_owned()
            )
            .is_err()
        );
        assert_eq!(monitor_log_extension(MonitorLogFormat::Csv), "csv");
        assert_eq!(monitor_log_extension(MonitorLogFormat::Candump), "log");
        assert_eq!(
            monitor_evidence_label(MonitorEvidence::NotStated),
            "not stated"
        );
        assert_eq!(monitor_log_format_label(MonitorLogFormat::Csv), "csv");
        assert!(monitor_form_hint().contains("timed capture"));
        assert!(monitor_lost_notice().contains("not complete"));
        let settings = MonitorSettings {
            bitrate_bps: 500000,
            seconds: 30,
            max_frames: 100000,
        };
        assert_eq!(
            monitor_progress_line(12, settings),
            "12 frames so far. It stops at 100000 frames or 30 seconds, or when you stop it."
        );
        assert_eq!(adapter_chip_text(true, None), "Adapter connected");
        assert_eq!(adapter_chip_text(false, None), "No adapter connected");
        assert_eq!(
            adapter_chip_text(true, Some("Scan".to_owned())),
            "Adapter busy: Scan"
        );
        assert_eq!(
            adapter_busy_line("CAN monitor".to_owned()),
            "Waiting: CAN monitor is using the adapter. It has one port, so one thing runs at a time."
        );
    }

    #[test]
    fn pid_exports_decode_through_the_shared_crate() {
        assert_eq!(decoded_pid_numbers(), [0x05, 0x0C, 0x0D]);
        assert_eq!(supported_pid_numbers(vec![0x80, 0, 0, 0]), [0x01]);
        assert_eq!(
            decode_pid(0x0D, vec![60]),
            Some(PidReading {
                label: "Vehicle speed".to_owned(),
                text: "60 km/h".to_owned()
            })
        );
        assert_eq!(decode_pid(0x0D, vec![]), None);
    }

    #[test]
    fn the_notice_is_the_one_in_the_present_crate() {
        assert_eq!(auto_search_notice(), opencardev_present::AUTO_SEARCH_NOTICE);
    }

    #[test]
    fn dtc_kinds_map_to_their_own_label_and_dialog() {
        for (kind, mode) in [
            (DtcKind::Stored, "mode 03"),
            (DtcKind::Pending, "mode 07"),
            (DtcKind::Permanent, "mode 0A"),
        ] {
            assert!(dtc_kind_label(kind).contains(mode));
            assert!(describe_dtc_read(kind).contains(mode));
        }
    }

    #[test]
    fn the_usb_scan_dialog_names_the_identity_check_and_mode_01_in_the_locale() {
        let english = describe_usb_scan("en-US".to_owned());
        assert_eq!(
            english,
            opencardev_present::describe_usb_scan(opencardev_present::Locale::EnglishUs)
        );
        assert!(english.contains("ATI") && english.contains("mode 01"));
        assert!(english.contains("no write, clear or session service"));
        assert!(english.ends_with("which puts its own traffic on the bus."));
        assert_eq!(
            describe_usb_scan("en-GB".to_owned()),
            opencardev_present::describe_usb_scan(opencardev_present::Locale::EnglishGb)
        );
        assert!(describe_usb_scan("en-XA".to_owned()).starts_with('['));
    }

    #[test]
    fn core_version_is_the_shared_build_version() {
        assert_eq!(core_version(), opencardev_core::VERSION);
    }
}
