//! The Android boundary (Phase 11, OD-A5 and OD-A7).
//!
//! Kotlin owns the transport and a bounded queue of received bytes. Rust pulls
//! from it with a timeout and owns framing and timing. This crate is not a
//! dependency of core, link, services or the CLI (AD-1).

uniffi::setup_scaffolding!();

pub mod elm327;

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
    let mut link = elm327::Elm327Link::new(pipe);
    link.initialise()?;
    Ok(opencardev_ffi::functional_current_data(&mut link, pid)?)
}

/// What an ELM327 reports about itself, from read-only queries. Optional fields are
/// `None` when the adapter did not answer that query.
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

/// Identifies the ELM327 behind `pipe`. Sends only read-only queries, never a protocol
/// change or an OBD request, so it does not touch the bus. Blocks, so call it from the
/// worker thread.
#[uniffi::export]
pub fn elm327_adapter_info(pipe: Arc<dyn BytePipe>) -> Result<AdapterInfo, ScanError> {
    Ok(elm327::Elm327Link::new(pipe).identify()?)
}
