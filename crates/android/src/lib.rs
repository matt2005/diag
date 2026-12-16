// SPDX-License-Identifier: GPL-3.0-only
//! The Android boundary (Phase 11, OD-A5 and OD-A7).
//!
//! Kotlin owns the transport and a bounded queue of received bytes. Rust pulls
//! from it with a timeout and owns framing and timing. This crate is not a
//! dependency of core, link, services or the CLI (AD-1).

uniffi::setup_scaffolding!();

pub mod dashboard;
pub mod dbc;
pub mod elm327;
pub mod j2534;
pub mod script;

use std::sync::Arc;

use opencardev_core::{CoreError, TransportReason};
use opencardev_ffi::{
    DtcKind, EcuDtcs, EcuReading, FfiError, MonitorEvidence, MonitorLogFormat, MonitorSettings,
    VinMethod,
};
use opencardev_present::{EcuCheck, ErrorView};
use opencardev_services::uds::TesterPresentReply;

/// Why a pipe call failed. Kotlin maps its BLE and USB errors onto these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Error)]
pub enum PipeError {
    Disconnected,
    PermissionDenied,
    RadioOff,
    Other,
}

impl std::fmt::Display for PipeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "byte pipe failed: {self:?}")
    }
}

/// What a scan export returns on failure. UniFFI needs `Display` on an exported
/// error and `FfiError` has none (it is in `opencardev-ffi`), so the error is carried
/// inside this one. Kotlin branches on the `FfiError` variant, not on text.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum ScanError {
    Failed { error: FfiError },
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::Failed { error } = self;
        write!(f, "scan failed: {error:?}")
    }
}

impl From<FfiError> for ScanError {
    fn from(error: FfiError) -> Self {
        Self::Failed { error }
    }
}

impl From<CoreError> for ScanError {
    fn from(error: CoreError) -> Self {
        FfiError::from(error).into()
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for PipeError {
    /// A Kotlin exception that is not a `PipeError` is a failed pipe, not a crash.
    fn from(_: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Other
    }
}

impl From<PipeError> for CoreError {
    fn from(error: PipeError) -> Self {
        CoreError::Transport {
            reason: match error {
                PipeError::Disconnected => TransportReason::Disconnected,
                PipeError::PermissionDenied => TransportReason::PermissionDenied,
                PipeError::RadioOff => TransportReason::RadioOff,
                PipeError::Other => TransportReason::Other,
            },
        }
    }
}

/// The byte pipe Kotlin implements over its BLE or USB transport. Kotlin calls
/// Rust from one worker thread and keeps the received bytes in a bounded queue.
#[uniffi::export(with_foreign)]
pub trait BytePipe: Send + Sync {
    /// Writes all of `bytes` to the adapter.
    fn write(&self, bytes: Vec<u8>) -> Result<(), PipeError>;

    /// Waits up to `timeout_ms` for received bytes. `None` means nothing arrived.
    fn read(&self, timeout_ms: u32) -> Result<Option<Vec<u8>>, PipeError>;

    /// How many bytes the queue dropped since the last call, then resets the count.
    /// Rust polls it after every read; a non-zero count fails the exchange.
    fn take_dropped_bytes(&self) -> u32;
}

/// Reads one mode 01 PID from every ECU that answers over an ELM327 adapter behind
/// `pipe`. PID 0x00 reads the first supported-PID bitmap. Blocks until the reply
/// or a timeout, so call it from the worker thread.
#[uniffi::export]
pub fn elm327_current_data(pipe: Arc<dyn BytePipe>, pid: u8) -> Result<Vec<EcuReading>, ScanError> {
    let mut link = elm327::pipe_link(pipe);
    link.initialise()?;
    Ok(opencardev_ffi::functional_current_data(&mut link, pid)?)
}

/// One decoded value on an ECU's scan card.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PidValueRecord {
    pub pid: u8,
    pub label: String,
    pub text: String,
}

/// One PID an ECU did not deliver, with the failure already worded.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PidFailureRecord {
    pub pid: u8,
    pub failure: String,
}

/// What one responding ECU delivered over a current-data scan, decoded and worded in Rust.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EcuReportRecord {
    pub id: u32,
    pub supported_pids: Vec<u8>,
    pub values: Vec<PidValueRecord>,
    pub failures: Vec<PidFailureRecord>,
}

/// Runs the whole current-data scan over an ELM327 adapter behind `pipe`: the supported-PID
/// bitmap, then each PID this scan decodes that some ECU lists (`obd::scan_current_data`, the
/// scan the desktop GUI runs too), and returns one record per ECU. Read-only. A failure of the
/// first call is the call's failure; a later one is recorded on the ECUs that listed the PID.
/// Blocks until the replies or a timeout, so call it from the worker thread.
#[uniffi::export]
pub fn elm327_scan_current_data(
    pipe: Arc<dyn BytePipe>,
    locale: String,
) -> Result<Vec<EcuReportRecord>, ScanError> {
    let locale = opencardev_present::Locale::from_tag(&locale);
    let mut link = elm327::pipe_link(pipe);
    link.initialise()?;
    let scan = opencardev_services::obd::scan_current_data(
        &mut link,
        opencardev_services::exchange::Timing::default(),
        opencardev_present::decoded_pid_numbers(),
    )?;
    Ok(opencardev_present::ecu_cards(&scan, locale)
        .into_iter()
        .map(|card| EcuReportRecord {
            id: card.id,
            supported_pids: card.supported,
            values: card
                .values
                .into_iter()
                .map(|value| PidValueRecord {
                    pid: value.pid,
                    label: value.label,
                    text: value.text,
                })
                .collect(),
            failures: card
                .failures
                .into_iter()
                .map(|failure| PidFailureRecord {
                    pid: failure.pid,
                    failure: failure.failure,
                })
                .collect(),
        })
        .collect())
}

/// Reads one DTC list from every ECU that answers over an ELM327 adapter behind `pipe`:
/// stored (mode 03), pending (07) or permanent (0A). Read-only. A refused reply is that
/// ECU's `Failed` entry. Blocks until the replies or a timeout, so call it from the
/// worker thread.
#[uniffi::export]
pub fn elm327_read_dtcs(pipe: Arc<dyn BytePipe>, kind: DtcKind) -> Result<Vec<EcuDtcs>, ScanError> {
    let mut link = elm327::pipe_link(pipe);
    link.initialise()?;
    Ok(opencardev_ffi::functional_dtcs(&mut link, kind)?)
}

/// Reads one data identifier (ReadDataByIdentifier, service 0x22) from the ECU that
/// listens on `request_id` and answers on `response_id`, and returns the data after the
/// DID echo. Read-only. Only 11-bit CAN IDs (0x000 to 0x7FF) are accepted for now; a
/// larger ID fails with `InvalidArgument` before anything is sent. A negative response
/// comes back as `NegativeResponse` with service 0x22 and the code. Blocks until the
/// reply or a timeout, so call it from the worker thread.
#[uniffi::export]
pub fn elm327_read_did(
    pipe: Arc<dyn BytePipe>,
    request_id: u32,
    response_id: u32,
    did: u16,
) -> Result<Vec<u8>, ScanError> {
    // The IDs are checked before the setup commands, so a refused ID writes nothing at all.
    let mut link = elm327::pipe_link(pipe);
    Ok(link.initialise_and_read_did(request_id, response_id, did)?)
}

/// Reads the VIN over an ELM327 adapter behind `pipe` and returns the result lines, worded in
/// `locale` (a BCP 47 tag). Read-only: `Did` sends ReadDataByIdentifier 0xF190 and `Obd` sends
/// OBD mode 09 PID 02, each to the ECU that listens on `request_id` and answers on `response_id`;
/// `Functional` sends mode 09 PID 02 to every ECU and returns one line per ECU that answered
/// (the IDs are ignored). Only 11-bit CAN IDs are accepted; a larger one fails with
/// `InvalidArgument` before anything is sent. A reply that is not a VIN is a result line with
/// its bytes. The VIN is returned to the caller and written nowhere else. Blocks until the reply
/// or a timeout, so call it from the worker thread.
#[uniffi::export]
pub fn elm327_read_vin(
    pipe: Arc<dyn BytePipe>,
    method: VinMethod,
    request_id: u32,
    response_id: u32,
    locale: String,
) -> Result<Vec<String>, ScanError> {
    let mut link = elm327::pipe_link(pipe);
    Ok(elm327::read_vin_lines(
        &mut link,
        method,
        request_id,
        response_id,
        opencardev_present::Locale::from_tag(&locale),
    )?)
}

/// Reads the VIN through the adapter's J2534 mode and returns the result lines, worded in
/// `locale` (a BCP 47 tag). Unlike `j2534_read_messages` this transmits: `Did` sends
/// ReadDataByIdentifier 0xF190 and `Obd` sends OBD mode 09 PID 02, each to the ECU that listens on
/// `request_id` and answers on `response_id`, and nothing else goes to the bus. Only 11-bit CAN IDs
/// are accepted for now; a larger one fails with `InvalidArgument` before anything is sent.
/// `Functional` fails with `Unsupported` before anything is sent: the adapter's logical channel
/// carries one reply ID, so it cannot collect the replies of every ECU.
///
/// The adapter is switched to J2534 mode, and only an OpenDIAG adapter at the pinned wire revision
/// is used: any other fails with `Unsupported` after only `Open`, `Version` and `Close`. A DID reply
/// that is not a VIN is a result line with its bytes; an OBD one fails with `Protocol`. The VIN is
/// returned to the caller and written nowhere else. Only one J2534 call may run at a time (a second
/// fails with an `Adapter` error, code 14). Blocks until the reply or a timeout, so call it from
/// the worker thread.
///
/// The adapter stays in J2534 mode after this returns. The caller must close the byte pipe; the
/// link then reverts to ELM327 (`opendiag-firmware/docs/manual.md`, "Switching modes").
#[uniffi::export]
pub fn j2534_read_vin(
    pipe: Arc<dyn BytePipe>,
    method: VinMethod,
    request_id: u32,
    response_id: u32,
    locale: String,
) -> Result<Vec<String>, ScanError> {
    j2534::read_vin_lines(
        pipe,
        &j2534::SESSION_OPEN,
        &j2534::VinRequest {
            method,
            request_id,
            response_id,
            id_width: opencardev_core::CanIdWidth::Bits11,
        },
        opencardev_present::Locale::from_tag(&locale),
        &j2534::Timing::default(),
    )
}

/// One ECU to look for: the ID it listens on and the ID it answers on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct EcuCandidate {
    pub request_id: u32,
    pub response_id: u32,
}

/// What a candidate ECU did when it was sent TesterPresent (`uds::TesterPresentReply`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum TesterReply {
    Answered,
    /// A negative response carrying this code. The ECU is there.
    Refused {
        code: u8,
    },
    /// A reply arrived but did not match the protocol.
    Malformed {
        reason: String,
    },
    Silent,
}

impl From<TesterPresentReply> for TesterReply {
    fn from(reply: TesterPresentReply) -> Self {
        match reply {
            TesterPresentReply::Answered => Self::Answered,
            TesterPresentReply::Refused(code) => Self::Refused { code },
            TesterPresentReply::Malformed(reason) => Self::Malformed {
                reason: reason.to_owned(),
            },
            TesterPresentReply::Silent => Self::Silent,
        }
    }
}

/// What a candidate ECU answered to its TesterPresent request, or why it could not be
/// checked.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EcuAnswer {
    pub request_id: u32,
    pub response_id: u32,
    /// What came back on `response_id`. `Silent` whenever there is a `failure`.
    pub reply: TesterReply,
    /// Why this candidate could not be checked (a timeout, an adapter error, a lost
    /// link). `None` when the check completed, whether or not the ECU answered.
    pub failure: Option<FfiError>,
}

impl EcuAnswer {
    /// The shared view of this answer, which words it and counts it like every other frontend.
    fn check(&self) -> EcuCheck<'_> {
        if let Some(failure) = &self.failure {
            return EcuCheck::NotChecked(ErrorView::from(failure));
        }
        match &self.reply {
            TesterReply::Answered => EcuCheck::Answered,
            TesterReply::Refused { code } => EcuCheck::Refused(*code),
            TesterReply::Malformed { reason } => EcuCheck::Malformed(reason),
            TesterReply::Silent => EcuCheck::Silent,
        }
    }
}

/// One result line, worded as the CLI words it: what the ECU did, or why it was not checked.
#[uniffi::export]
pub fn describe_ecu_answer(answer: EcuAnswer, locale: String) -> String {
    opencardev_present::describe_ecu_check(
        answer.request_id,
        answer.response_id,
        answer.check(),
        opencardev_present::Locale::from_tag(&locale),
    )
}

/// The closing line of a find-ECUs result: how many ECUs are there.
#[uniffi::export]
pub fn describe_find_summary(answers: Vec<EcuAnswer>) -> String {
    let answered = answers
        .iter()
        .filter(|answer| answer.check().responded())
        .count();
    opencardev_present::describe_scan_summary(answered, answers.len())
}

/// Sends TesterPresent (0x3E 0x00) to each candidate in turn and reports which ones
/// answered. Read-only: TesterPresent is the only service sent. Each candidate needs
/// 11-bit IDs, and the list must hold between 1 and 32 candidates. Every candidate is
/// checked before anything is sent, so a refused list writes nothing at all. A silent
/// ECU is reported as not answering, not as an error. A failure on one candidate (a
/// timeout, an adapter error) is recorded in that candidate's `failure` and the next
/// candidate is still checked, so the answers already gathered are kept; the call itself
/// fails only for a refused list or a failed adapter setup. Blocks until all candidates
/// are done, so call it from the worker thread.
#[uniffi::export]
pub fn elm327_find_ecus(
    pipe: Arc<dyn BytePipe>,
    candidates: Vec<EcuCandidate>,
) -> Result<Vec<EcuAnswer>, ScanError> {
    find_ecus(elm327::pipe_link(pipe), candidates)
}

/// `elm327_find_ecus` over a link the caller built, so a test can shorten the reply wait.
fn find_ecus(
    mut link: elm327::PipeLink,
    candidates: Vec<EcuCandidate>,
) -> Result<Vec<EcuAnswer>, ScanError> {
    let pairs: Vec<(u32, u32)> = candidates
        .iter()
        .map(|candidate| (candidate.request_id, candidate.response_id))
        .collect();
    Ok(link
        .find_ecus(&pairs)?
        .into_iter()
        .map(|probe| EcuAnswer {
            request_id: probe.request_id,
            response_id: probe.response_id,
            reply: probe.reply.into(),
            failure: probe.failure.map(FfiError::from),
        })
        .collect())
}

/// One CAN message from a J2534 read.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct J2534Message {
    /// The CAN ID, from the first four bytes of the message data.
    pub id: u32,
    /// The adapter's receive timestamp, in microseconds (`Message.timestamp_us`).
    pub timestamp_us: u32,
    /// The data after the CAN ID.
    pub data: Vec<u8>,
}

/// Listens on the OBD-II CAN bus (500 kbit/s) through the adapter's J2534 mode and
/// returns the first message that passes a filter for `request_id` or `response_id`,
/// waiting up to `timeout_ms`. An empty list means nothing arrived. Read-only: the
/// channel is opened listen-only and only Open, Connect, pass filters, Read, Disconnect
/// and Close are sent.
///
/// Both IDs must be 11-bit (`InvalidArgument` before anything is written, as for a
/// `timeout_ms` above 30000), and only one call may run at a time (a second fails with
/// an `Adapter` error, code 14). Blocks for up to `timeout_ms` plus the adapter's reply
/// times, so call it from the worker thread.
///
/// The adapter stays in J2534 mode after this returns. The caller must close the byte
/// pipe; the link then reverts to ELM327 (`opendiag-firmware/docs/manual.md`, "Switching
/// modes").
#[uniffi::export]
pub fn j2534_read_messages(
    pipe: Arc<dyn BytePipe>,
    request_id: u32,
    response_id: u32,
    timeout_ms: u32,
) -> Result<Vec<J2534Message>, ScanError> {
    Ok(j2534::read_messages(
        pipe,
        &j2534::SESSION_OPEN,
        request_id,
        response_id,
        timeout_ms,
        &j2534::Timing::default(),
    )?)
}

/// Where a capture's lines go. Kotlin implements it and keeps a bounded queue; Rust calls it from
/// the worker thread that runs the capture, so the methods must return quickly.
#[uniffi::export(with_foreign)]
pub trait MonitorListener: Send + Sync {
    /// One line for the screen, already worded and aligned in Rust.
    fn screen_line(&self, line: String);

    /// One line for the log file, in the format chosen for the capture.
    fn log_line(&self, line: String);

    /// The number of frames shown so far, after each frame. It counts frames, not the loss markers.
    fn progress(&self, frames: u32);

    /// Asked after every frame and every read that returned nothing. `false` stops the capture.
    fn keep_going(&self) -> bool;
}

/// What a finished capture reports.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MonitorOutcome {
    pub frames: u32,
    /// Frames were lost, so the capture is not complete.
    pub lost: bool,
    /// The closing line, as the screen and the log show it.
    pub summary: String,
}

/// Listens on the OBD-II CAN bus through the adapter's J2534 mode, listen-only, and hands each
/// frame to `listener` as a screen line and a log line until a limit of `settings` is reached or
/// the listener stops it. The log lines start with the header (`adapter` names what Kotlin
/// opened, `evidence` is what the user said the capture is) and end with the summary. When `dbc`
/// (from `dbc_load`) is given, each frame's signals are decoded with it.
///
/// Read-only and listen-only: the adapter does not acknowledge frames, send error frames or
/// transmit, and only Capabilities, Open, Connect, pass filters, Read, Disconnect and Close are
/// sent. The wire revision is checked before the channel is opened. A second call while one is
/// open fails with an `Adapter` error, code 14. Blocks for the length of the capture, so call it
/// from the worker thread.
///
/// The adapter stays in J2534 mode after this returns. The caller must close the byte pipe; the
/// link then reverts to ELM327 (`opendiag-firmware/docs/manual.md`, "Switching modes").
#[uniffi::export]
pub fn can_monitor(
    pipe: Arc<dyn BytePipe>,
    settings: MonitorSettings,
    evidence: MonitorEvidence,
    format: MonitorLogFormat,
    adapter: String,
    dbc: Option<Arc<dbc::DbcDatabase>>,
    listener: Arc<dyn MonitorListener>,
) -> Result<MonitorOutcome, ScanError> {
    let capture = opencardev_monitor::Capture {
        program: opencardev_core::VERSION,
        adapter: &adapter,
        config: settings.config()?,
        evidence: evidence.into(),
        format: format.into(),
        decoder: dbc.as_deref().map(|dbc| opencardev_monitor::Decoder {
            database: &dbc.database,
            locale: dbc.locale,
        }),
    };
    let summary = j2534::capture(
        pipe,
        &j2534::SESSION_OPEN,
        &capture,
        &j2534::Timing::default(),
        opencardev_monitor::CaptureCallbacks {
            screen: &mut |line| listener.screen_line(line.to_owned()),
            log: &mut |line| listener.log_line(line.to_owned()),
            keep_going: &mut || listener.keep_going(),
            frames: &mut |frames| listener.progress(frames),
        },
    )?;
    Ok(MonitorOutcome {
        frames: summary.frames,
        lost: summary.lost,
        summary: opencardev_monitor::describe_summary(&summary),
    })
}

/// Where a debug log's lines go. Kotlin implements it over the log file, and Rust calls it from
/// the worker thread that runs the capture, so the methods must return quickly.
#[uniffi::export(with_foreign)]
pub trait ConsoleListener: Send + Sync {
    /// One line for the log file: the header, the timed console lines, notes and the summary.
    fn log_line(&self, line: String);

    /// Asked after every read, including those that returned nothing. `false` stops the capture.
    fn keep_going(&self) -> bool;
}

/// What a finished debug log reports.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ConsoleOutcome {
    pub lines: u64,
    pub bytes: u64,
    pub dropped: u64,
    /// The console port went away before the listener stopped the capture.
    pub port_lost: bool,
    /// The closing line, as the log shows it.
    pub summary: String,
}

/// Whether the console pipe may be written with `bytes`: only the trace switches, exactly as the
/// capture sends them. Kotlin's console link asks this before every write and refuses the rest.
#[uniffi::export]
pub fn console_write_allowed(bytes: Vec<u8>) -> bool {
    opencardev_monitor::is_trace_switch(&bytes)
}

/// Records the adapter's console behind `pipe` (its second USB serial port) as a debug log:
/// every line goes to `listener` until it says stop or the port is lost. `adapter` names what
/// Kotlin opened and `evidence` is what the user said the log is. The capture writes only the
/// trace switches (on at the start, off when stopped). Blocks for the length of the log, so
/// call it from a worker thread of its own, beside the adapter's data port.
#[uniffi::export]
pub fn console_capture(
    pipe: Arc<dyn BytePipe>,
    adapter: String,
    evidence: MonitorEvidence,
    listener: Arc<dyn ConsoleListener>,
) -> ConsoleOutcome {
    let mut source = opencardev_monitor::ConsoleStream(elm327::PipeStream::new(pipe));
    let header = opencardev_monitor::ConsoleLogHeader {
        program: opencardev_core::VERSION,
        adapter: &adapter,
        evidence: evidence.into(),
        started: std::time::SystemTime::now(),
    };
    let started = std::time::Instant::now();
    let summary = opencardev_monitor::run_console_capture(
        &mut source,
        opencardev_monitor::ConsoleStart::Fresh(&header),
        &mut || started.elapsed(),
        &mut |line| listener.log_line(line.to_owned()),
        &mut || listener.keep_going(),
    );
    ConsoleOutcome {
        lines: summary.lines,
        bytes: summary.bytes,
        dropped: summary.dropped,
        port_lost: summary.end == opencardev_monitor::ConsoleEnd::PortLost,
        summary: opencardev_monitor::describe_console_summary(&summary),
    }
}

/// What an ELM327 reports about itself, from read-only queries. Optional fields are
/// `None` when the adapter did not answer that query. The platform-free twin is
/// `opencardev_elm327::AdapterInfo`; this record is the UniFFI copy Kotlin sees.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AdapterInfo {
    /// `ATI`, for example `ELM327 v1.5`.
    pub version: String,
    /// `AT@1`, the device description.
    pub device_description: Option<String>,
    /// `ATDP`, the protocol in use, for example `ISO 15765-4 (CAN 11/500)`.
    pub protocol: Option<String>,
    /// `ATDPN`, the protocol number, for example `A6`.
    pub protocol_number: Option<String>,
    /// `ATRV`, the battery voltage the adapter reads, for example `12.6V`.
    pub battery_volts: Option<String>,
}

impl From<opencardev_elm327::AdapterInfo> for AdapterInfo {
    fn from(info: opencardev_elm327::AdapterInfo) -> Self {
        Self {
            version: info.version,
            device_description: info.device_description,
            protocol: info.protocol,
            protocol_number: info.protocol_number,
            battery_volts: info.battery_volts,
        }
    }
}

impl From<AdapterInfo> for opencardev_elm327::AdapterInfo {
    fn from(info: AdapterInfo) -> Self {
        Self {
            version: info.version,
            device_description: info.device_description,
            protocol: info.protocol,
            protocol_number: info.protocol_number,
            battery_volts: info.battery_volts,
        }
    }
}

/// The adapter test's result lines, worded as the CLI words them.
#[uniffi::export]
pub fn describe_adapter_info(info: AdapterInfo) -> Vec<String> {
    opencardev_present::adapter_info_lines(&info.into())
}

/// Identifies the ELM327 behind `pipe`. Sends only read-only queries, never a protocol
/// change or an OBD request, so it does not touch the bus. The `ATI` answer must start
/// with `ELM327`, as on the desktop: a port that answers as anything else fails with
/// `Protocol` and only `ATI` is sent to it. Blocks, so call it from the worker thread.
#[uniffi::export]
pub fn elm327_adapter_info(pipe: Arc<dyn BytePipe>) -> Result<AdapterInfo, ScanError> {
    Ok(elm327::pipe_link(pipe).identify()?.into())
}

/// Why the terminal refuses `command`, or `None` when the shared read-only allow-list
/// (`opencardev_elm327::check_terminal_command`) lets it through. Pure: it writes
/// nothing, so the screen can show the sentence while the user types. The Kotlin side
/// keeps no list of its own.
#[uniffi::export]
pub fn elm327_terminal_refusal(command: String) -> Option<String> {
    opencardev_present::terminal_refusal(&command)
}

/// Sends one terminal command to the ELM327 behind `pipe` and returns the reply lines
/// (echo and `SEARCHING...` removed), joined by newlines. The command is checked here
/// against the shared allow-list, and the link only takes a command that passed, so a
/// refused command fails with `InvalidArgument` (the sentence from
/// `elm327_terminal_refusal`) before the pipe is touched. An allowed command passes the
/// `ATI` identity check first; a request also gets the echo, headers and spaces setup,
/// the functional header and the `ATDPN` protocol check (`Elm327Link::terminal_command`).
/// Read-only. Blocks until the reply or a timeout, so call it from the worker thread.
#[uniffi::export]
pub fn elm327_terminal_command(
    pipe: Arc<dyn BytePipe>,
    command: String,
) -> Result<String, ScanError> {
    let checked = opencardev_elm327::check_terminal_command(&command)
        .map_err(|what| FfiError::InvalidArgument { what })?;
    let lines = elm327::pipe_link(pipe).terminal_command(&checked)?;
    Ok(lines.join("\n"))
}
