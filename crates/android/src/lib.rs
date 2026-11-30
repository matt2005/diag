//! The Android boundary (Phase 11, OD-A5 and OD-A7).
//!
//! Kotlin owns the transport and a bounded queue of received bytes. Rust pulls
//! from it with a timeout and owns framing and timing. This crate is not a
//! dependency of core, link, services or the CLI (AD-1).

uniffi::setup_scaffolding!();

pub mod elm327;
pub mod j2534;

use std::sync::Arc;

use opencardev_core::{CoreError, TransportReason};
use opencardev_ffi::{EcuReading, FfiError};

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
    // Checked before the setup commands, so a refused ID writes nothing at all.
    elm327::check_standard_ids(request_id, response_id)?;
    let mut link = elm327::pipe_link(pipe);
    link.initialise()?;
    Ok(link.read_data_by_identifier(request_id, response_id, did)?)
}

/// One ECU to look for: the ID it listens on and the ID it answers on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct EcuCandidate {
    pub request_id: u32,
    pub response_id: u32,
}

/// Whether a candidate ECU answered its TesterPresent request, or why it could not be
/// checked.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EcuAnswer {
    pub request_id: u32,
    pub response_id: u32,
    /// `true` when anything answered on `response_id`. Always `false` with a `failure`.
    pub answered: bool,
    /// Why this candidate could not be checked (a timeout, an adapter error, a lost
    /// link). `None` when the check completed, whether or not the ECU answered.
    pub failure: Option<FfiError>,
}

/// The most candidates one find-ECUs call may check.
const MAX_CANDIDATES: usize = 32;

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
    if candidates.is_empty() || candidates.len() > MAX_CANDIDATES {
        return Err(CoreError::InvalidArgument {
            what: "find-ECUs takes between 1 and 32 candidates",
        }
        .into());
    }
    for candidate in &candidates {
        elm327::check_standard_ids(candidate.request_id, candidate.response_id)?;
    }
    link.initialise()?;
    let mut answers = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        // Each check sets its own ATSH and ATCRA first, so a failed restore after one
        // candidate does not leave the next pointed at the wrong ECU.
        let (answered, failure) =
            match link.tester_present(candidate.request_id, candidate.response_id) {
                Ok(answered) => (answered, None),
                Err(error) => (false, Some(FfiError::from(error))),
            };
        answers.push(EcuAnswer {
            request_id: candidate.request_id,
            response_id: candidate.response_id,
            answered,
            failure,
        });
    }
    Ok(answers)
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
    opencardev_elm327::check_terminal_command(&command).err()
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
