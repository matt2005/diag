// SPDX-License-Identifier: GPL-3.0-only
//! OBD-II (SAE J1979, ISO 15031-5): read-only modes and PID decoders.
//!
//! Only the read-only modes are implemented: 01 (current data), 02 (freeze frame),
//! 03 (stored DTCs), 05 (O2 sensor monitoring test results), 06 (on-board test
//! results), 07 (pending DTCs), 09 (vehicle information) and 0A (permanent DTCs).
//! Mode 04 (clear diagnostic information) and mode 08 (control of on-board system)
//! are write-class and are never sent (AD-5).
//! Mode 05 applies only to ISO 9141 and ISO 14230 buses. A CAN ECU answers it with a
//! negative response, which `exchange` returns as `CoreError::NegativeResponse`.
//!
//! A positive reply repeats the mode with `0x40` added, then echoes the PID, frame
//! or test ID that was asked for. An echo that differs from the request means the
//! reply answers something else, so it is a Protocol error.
//!
//! The bitmap for each PID base is 4 bytes. The last PID of a bitmap (base + 0x20)
//! is set when the next bitmap is supported. That is the least significant bit of
//! the fourth byte, not bit 31, which is the first PID of the base (SAE J1979
//! PID 0x00 table).
//!
//! The decoders are pure functions over the data bytes that follow the echo. They
//! return `None` when the data is shorter than the formula needs. Formulas follow
//! SAE J1979 Table A.

use opencardev_core::{CanIdWidth, CoreError, vin_from_reply};
use opencardev_link::{FunctionalMessageLink, FunctionalReply, FunctionalResponder, MessageLink};

use crate::exchange::{
    Classified, RESPONSE_PENDING, Timing, classify_reply, exchange, receive_response,
};

const MODE_CURRENT_DATA: u8 = 0x01;
const MODE_FREEZE_FRAME: u8 = 0x02;
const MODE_STORED_DTCS: u8 = 0x03;
const MODE_O2_TEST_RESULTS: u8 = 0x05;
const MODE_TEST_RESULTS: u8 = 0x06;
const MODE_PENDING_DTCS: u8 = 0x07;
const MODE_VEHICLE_INFO: u8 = 0x09;
const MODE_PERMANENT_DTCS: u8 = 0x0A;

/// The PID bases that have a supported-PID bitmap.
const PID_BASES: [u8; 7] = [0x00, 0x20, 0x40, 0x60, 0x80, 0xA0, 0xC0];

const VEHICLE_INFO_SUPPORTED: u8 = 0x00;
const VIN_PID: u8 = 0x02;
const CALIBRATION_ID_PID: u8 = 0x04;

/// The most messages a VIN reply may span: 3 padding bytes plus 17 characters is 20
/// bytes, 4 data bytes per message. VERIFY against SAE J1979 before relying on it.
const VIN_MAX_MESSAGES: u8 = 5;

/// The PIDs a bus reports as supported in one bitmap or in a chain of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PidSet {
    pids: Vec<u8>,
}

impl PidSet {
    /// The supported PIDs in ascending order.
    pub fn pids(&self) -> &[u8] {
        &self.pids
    }

    /// Whether `pid` is in the set.
    pub fn contains(&self, pid: u8) -> bool {
        self.pids.contains(&pid)
    }

    /// Maps the bitmap for `base` to PIDs. The first bit (MSB of the first byte) is
    /// `base + 1` and the last bit (LSB of the last byte) is `base + 0x20`.
    pub fn from_bitmap(base: u8, bitmap: [u8; 4]) -> Self {
        let bits = u32::from_be_bytes(bitmap);
        let pids = (0..32u8)
            .filter(|&index| bits & (1u32 << (31 - index)) != 0)
            .map(|index| base + index + 1)
            .collect();
        Self { pids }
    }
}

/// The PIDs listed by a first supported-PID bitmap (PID 0x00). A bitmap that is not four bytes
/// lists none.
pub fn supported_pids_from_bitmap(bitmap: &[u8]) -> Vec<u8> {
    match <[u8; 4]>::try_from(bitmap) {
        Ok(bytes) => PidSet::from_bitmap(0x00, bytes).pids().to_vec(),
        Err(_) => Vec::new(),
    }
}

/// One stored, pending or permanent trouble code, for example `P0133`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dtc {
    pub code: String,
}

/// Builds a request: the mode byte and its parameters.
fn request(mode: u8, parameters: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(1 + parameters.len());
    message.push(mode);
    message.extend_from_slice(parameters);
    message
}

/// Checks a positive reply's mode byte and the echo of the request's parameters, and
/// returns the data bytes after the echo. The one place these two refusals are made, for
/// `query` and for the functional `check_current_data`.
fn check_echo<'r>(reply: &'r [u8], mode: u8, echo: &[u8]) -> Result<&'r [u8], CoreError> {
    if reply.first() != Some(&(mode + 0x40)) {
        return Err(CoreError::Protocol {
            what: "OBD reply has the wrong mode",
        });
    }
    if reply.get(1..1 + echo.len()) != Some(echo) {
        return Err(CoreError::Protocol {
            what: "OBD reply does not echo the request",
        });
    }
    Ok(&reply[1 + echo.len()..])
}

/// Sends one request and checks the positive reply's mode byte and echo. Returns the
/// data bytes after the echo.
fn query(
    link: &mut dyn MessageLink,
    timing: Timing,
    mode: u8,
    parameters: &[u8],
    echo: &[u8],
) -> Result<Vec<u8>, CoreError> {
    let reply = exchange(link, &request(mode, parameters), timing)?;
    Ok(check_echo(&reply, mode, echo)?.to_vec())
}

/// Reads the supported-PID bitmap for `base` (0x00, 0x20, ... 0xC0), mode 01.
pub fn supported_pids(
    link: &mut dyn MessageLink,
    timing: Timing,
    base: u8,
) -> Result<PidSet, CoreError> {
    if !PID_BASES.contains(&base) {
        return Err(CoreError::InvalidArgument {
            what: "OBD PID base must be 0x00, 0x20, ... or 0xC0",
        });
    }
    let data = query(link, timing, MODE_CURRENT_DATA, &[base], &[base])?;
    let bitmap: [u8; 4] = data
        .as_slice()
        .try_into()
        .map_err(|_| CoreError::Protocol {
            what: "OBD supported-PID bitmap is not 4 bytes",
        })?;
    Ok(PidSet::from_bitmap(base, bitmap))
}

/// Follows the bitmap chain from base 0x00 and returns every supported PID. The
/// chain ends when the last PID of a bitmap is clear, and never asks for a base
/// past 0xC0.
pub fn all_supported(link: &mut dyn MessageLink, timing: Timing) -> Result<Vec<u8>, CoreError> {
    let mut found = Vec::new();
    for &base in &PID_BASES {
        let set = supported_pids(link, timing, base)?;
        found.extend_from_slice(set.pids());
        if !set.contains(base + 0x20) {
            break;
        }
    }
    Ok(found)
}

/// Current data for one PID, mode 01. Returns the data bytes after the echo.
pub fn current_data(
    link: &mut dyn MessageLink,
    timing: Timing,
    pid: u8,
) -> Result<Vec<u8>, CoreError> {
    query(link, timing, MODE_CURRENT_DATA, &[pid], &[pid])
}

/// The OBD-II functional request ID on 11-bit CAN (ISO 15765-4).
pub const FUNCTIONAL_REQUEST_ID: u32 = 0x7DF;

/// The eight ECUs that may answer a functional OBD-II request. This is the SAE J1979
/// layout: ECU n answers on 0x7E8 + n and takes its flow control on 0x7E0 + n.
pub fn obd_responders() -> Vec<FunctionalResponder> {
    (0..8u32)
        .map(|n| FunctionalResponder {
            response_id: 0x7E8 + n,
            flow_control_id: 0x7E0 + n,
        })
        .collect()
}

/// The OBD-II functional request ID on 29-bit CAN. ISO 15765-4 builds it as 0x18DB, the target
/// address 0x33 (functional) and the tester address 0xF1. The sibling `opendiag-cli`
/// (`src/obd/addressing.rs`) uses the same `18DB33F1` functional header.
pub const FUNCTIONAL_REQUEST_ID_29: u32 = 0x18DB_33F1;

/// The functional request ID and the eight ECUs that may answer it, for the bus's ID width. The
/// one place a functional read takes its addressing, so the plan and the request cannot disagree.
///
/// 11 bits: `FUNCTIONAL_REQUEST_ID` and `obd_responders`.
///
/// 29 bits: `FUNCTIONAL_REQUEST_ID_29` and the eight legislated OBD ECU addresses 0x10 to 0x17.
/// The 29-bit form follows ISO 15765-4 with the tester at 0xF1 and the ECU at address `a`: ECU
/// `a` answers on `0x18DAF100 | a` (ECU to tester) and takes its flow control on
/// `0x18DA00F1 | (a << 8)` (tester to ECU). `opendiag-cli` uses the same `18DAF1xx` replies. This
/// list is not verified against a captured reply; this repository holds no 29-bit capture.
pub fn functional_addressing(id_width: CanIdWidth) -> (u32, Vec<FunctionalResponder>) {
    match id_width {
        CanIdWidth::Bits11 => (FUNCTIONAL_REQUEST_ID, obd_responders()),
        CanIdWidth::Bits29 => (
            FUNCTIONAL_REQUEST_ID_29,
            (0x10..=0x17u32)
                .map(|a| FunctionalResponder {
                    response_id: 0x18DA_F100 | a,
                    flow_control_id: 0x18DA_00F1 | (a << 8),
                })
                .collect(),
        ),
    }
}

/// What one ECU answered to a functional request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcuReply {
    /// The response ID the reply arrived on (0x7E8 to 0x7EF).
    pub id: u32,
    /// The data bytes after the echo, or why this ECU's reply was refused.
    pub data: Result<Vec<u8>, CoreError>,
}

/// What one ECU answered to a functional VIN request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcuVin {
    /// The response ID the reply arrived on (0x7E8 to 0x7EF).
    pub id: u32,
    /// The VIN, or why this ECU's reply was refused.
    pub vin: Result<String, CoreError>,
}

/// One PID's outcome on one ECU: its data bytes after the echo, or why that reply was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PidRead {
    pub pid: u8,
    pub data: Result<Vec<u8>, CoreError>,
}

/// What one responding ECU delivered over a current-data scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcuScan {
    /// The response ID the replies arrived on.
    pub id: u32,
    /// The PIDs its PID 0x00 bitmap listed. Empty if that read failed for this ECU.
    pub supported: Vec<u8>,
    /// What it delivered, in the order read: a failed bitmap is `pid` 0x00.
    pub reads: Vec<PidRead>,
}

/// Reads the supported-PID bitmap (PID 0x00) from every ECU that answers, then each of `pids`
/// that some ECU lists. The one scan the Android app and the desktop GUI both run.
///
/// A failure of the first call (nothing has been read) is the whole call's `Err`. A later call
/// that fails as a whole is recorded as that failure on each ECU that listed the PID, and what
/// was already read is kept. A refused reply stays on its own ECU. A silent bus is an empty list.
pub fn scan_current_data(
    link: &mut dyn FunctionalMessageLink,
    timing: Timing,
    pids: &[u8],
) -> Result<Vec<EcuScan>, CoreError> {
    let mut ecus: std::collections::BTreeMap<u32, EcuScan> = std::collections::BTreeMap::new();
    for reply in functional_current_data(link, timing, 0x00)? {
        let ecu = ecus.entry(reply.id).or_insert_with(|| EcuScan {
            id: reply.id,
            supported: Vec::new(),
            reads: Vec::new(),
        });
        match reply.data {
            Ok(bytes) => ecu.supported = supported_pids_from_bitmap(&bytes),
            Err(error) => ecu.reads.push(PidRead {
                pid: 0x00,
                data: Err(error),
            }),
        }
    }
    for &pid in pids {
        let listing: Vec<u32> = ecus
            .values()
            .filter(|ecu| ecu.supported.contains(&pid))
            .map(|ecu| ecu.id)
            .collect();
        if listing.is_empty() {
            continue;
        }
        match functional_current_data(link, timing, pid) {
            Err(error) => {
                for id in listing {
                    if let Some(ecu) = ecus.get_mut(&id) {
                        ecu.reads.push(PidRead {
                            pid,
                            data: Err(error.clone()),
                        });
                    }
                }
            }
            Ok(replies) => {
                for reply in replies {
                    let ecu = ecus.entry(reply.id).or_insert_with(|| EcuScan {
                        id: reply.id,
                        supported: Vec::new(),
                        reads: Vec::new(),
                    });
                    ecu.reads.push(PidRead {
                        pid,
                        data: reply.data,
                    });
                }
            }
        }
    }
    Ok(ecus.into_values().collect())
}

/// Current data for one PID from every ECU that answers, mode 01 sent to
/// `FUNCTIONAL_REQUEST_ID`. Each reply is checked as `current_data` checks one: mode
/// byte 0x41, then the PID echoed, then the data. `7F 01 code` is a NegativeResponse
/// for that ECU and any other shape is a Protocol error for that ECU. A silent ECU has
/// no entry. Only a failure of the call itself is `Err`.
///
/// Response pending (`7F 01 78`) is not handled: a functional call has no per-ECU
/// retry, so it is reported as that ECU's NegativeResponse.
pub fn functional_current_data(
    link: &mut dyn FunctionalMessageLink,
    timing: Timing,
    pid: u8,
) -> Result<Vec<EcuReply>, CoreError> {
    let replies = link.request_functional(
        FUNCTIONAL_REQUEST_ID,
        &request(MODE_CURRENT_DATA, &[pid]),
        &obd_responders(),
        timing.p2,
    )?;
    Ok(replies
        .into_iter()
        .map(|FunctionalReply { id, payload }| EcuReply {
            id,
            data: payload.and_then(|reply| check_current_data(&reply, pid)),
        })
        .collect())
}

/// Checks one mode 01 reply for `pid` and returns the data after the echo.
fn check_current_data(reply: &[u8], pid: u8) -> Result<Vec<u8>, CoreError> {
    check_functional(reply, MODE_CURRENT_DATA, &[pid])
}

/// Checks one reply to a functional request and returns the data after the echo. The
/// shared classification names `7F mode code`. Response pending is not waited for here
/// (see `functional_current_data`), so it is that ECU's NegativeResponse.
fn check_functional(reply: &[u8], mode: u8, echo: &[u8]) -> Result<Vec<u8>, CoreError> {
    match classify_reply(mode, reply) {
        Classified::Negative(code) => Err(CoreError::NegativeResponse {
            service: mode,
            code,
        }),
        Classified::Pending => Err(CoreError::NegativeResponse {
            service: mode,
            code: RESPONSE_PENDING,
        }),
        _ => check_echo(reply, mode, echo).map(<[u8]>::to_vec),
    }
}

/// One PID from a freeze frame, mode 02. `frame` is the frame number, normally 0.
pub fn freeze_frame(
    link: &mut dyn MessageLink,
    timing: Timing,
    pid: u8,
    frame: u8,
) -> Result<Vec<u8>, CoreError> {
    query(
        link,
        timing,
        MODE_FREEZE_FRAME,
        &[pid, frame],
        &[pid, frame],
    )
}

/// Stored (confirmed) DTCs, mode 03.
pub fn stored_dtcs(link: &mut dyn MessageLink, timing: Timing) -> Result<Vec<Dtc>, CoreError> {
    read_dtcs(link, timing, MODE_STORED_DTCS)
}

/// Pending DTCs, mode 07.
pub fn pending_dtcs(link: &mut dyn MessageLink, timing: Timing) -> Result<Vec<Dtc>, CoreError> {
    read_dtcs(link, timing, MODE_PENDING_DTCS)
}

/// Permanent DTCs, mode 0A.
pub fn permanent_dtcs(link: &mut dyn MessageLink, timing: Timing) -> Result<Vec<Dtc>, CoreError> {
    read_dtcs(link, timing, MODE_PERMANENT_DTCS)
}

/// On-board monitoring test results for one test ID, mode 06. Returns the data bytes
/// after the test ID echo, raw.
pub fn test_result(
    link: &mut dyn MessageLink,
    timing: Timing,
    test_id: u8,
) -> Result<Vec<u8>, CoreError> {
    query(link, timing, MODE_TEST_RESULTS, &[test_id], &[test_id])
}

/// The vehicle-information supported bitmap (mode 09, PID 0x00), raw.
pub fn vehicle_info_supported(
    link: &mut dyn MessageLink,
    timing: Timing,
) -> Result<Vec<u8>, CoreError> {
    query(
        link,
        timing,
        MODE_VEHICLE_INFO,
        &[VEHICLE_INFO_SUPPORTED],
        &[VEHICLE_INFO_SUPPORTED],
    )
}

/// O2 sensor monitoring test result, mode 05.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct O2TestResult {
    pub test_id: u8,
    pub sensor: u8,
    /// The data bytes after the test ID and sensor echo, raw. Not split into value
    /// and limits: that layout is not verified in this repository.
    pub data: Vec<u8>,
}

/// O2 sensor monitoring test results for one test ID and sensor (mode 05, ISO 9141 and
/// ISO 14230 buses only). The reply must echo both and carry at least one data byte.
pub fn o2_test_result(
    link: &mut dyn MessageLink,
    timing: Timing,
    test_id: u8,
    sensor: u8,
) -> Result<O2TestResult, CoreError> {
    let data = query(
        link,
        timing,
        MODE_O2_TEST_RESULTS,
        &[test_id, sensor],
        &[test_id, sensor],
    )?;
    if data.is_empty() {
        return Err(CoreError::Protocol {
            what: "OBD O2 test reply has no data",
        });
    }
    Ok(O2TestResult {
        test_id,
        sensor,
        data,
    })
}

/// The VIN (mode 09, PID 0x02).
///
/// Byte 0 of the first reply is the message count. Count 1 is the single-message form:
/// 17 characters follow. For a count above 1 the remaining `count - 1` messages are
/// read from the link. Each repeats `49 02`, then a sequence byte equal to its 1-based
/// position (2, 3, ...), then data. The data of all messages is joined and leading and
/// trailing NUL padding is dropped. The multi-message framing follows the task brief
/// and is not verified against SAE J1979 or a captured reply.
///
/// A count of 0 or above 5, a missing or out-of-sequence message, or data that is
/// not a VIN (`vin_from_reply`) is a Protocol error.
pub fn vin(link: &mut dyn MessageLink, timing: Timing) -> Result<String, CoreError> {
    let data = query(link, timing, MODE_VEHICLE_INFO, &[VIN_PID], &[VIN_PID])?;
    decode_vin(&data, || next_vin_message(link, timing))
}

/// The VIN from every ECU that answers, mode 09 PID 02 sent to the functional ID of `id_width`
/// (`functional_addressing`).
/// Each reply is checked as `functional_current_data` checks one, then decoded as `vin`
/// decodes the first message. A functional request has no per-ECU follow-up, so a reply
/// whose count is above 1 is a Protocol error for that ECU. A silent ECU has no entry.
/// Only a failure of the call itself is `Err`.
pub fn functional_vin(
    link: &mut dyn FunctionalMessageLink,
    timing: Timing,
    id_width: CanIdWidth,
) -> Result<Vec<EcuVin>, CoreError> {
    let (request_id, responders) = functional_addressing(id_width);
    let replies = link.request_functional(
        request_id,
        &request(MODE_VEHICLE_INFO, &[VIN_PID]),
        &responders,
        timing.p2,
    )?;
    Ok(replies
        .into_iter()
        .map(|FunctionalReply { id, payload }| EcuVin {
            id,
            vin: payload
                .and_then(|reply| check_functional(&reply, MODE_VEHICLE_INFO, &[VIN_PID]))
                .and_then(|data| {
                    decode_vin(&data, || {
                        Err(CoreError::Protocol {
                            what: "OBD VIN reply has more than one message in a functional request",
                        })
                    })
                }),
        })
        .collect())
}

/// Decodes the data after the `49 02` echo: the count byte, then the VIN. `next_message`
/// returns the bytes after the echo of each message after the first, and is called only
/// for a count above 1.
fn decode_vin(
    data: &[u8],
    mut next_message: impl FnMut() -> Result<Vec<u8>, CoreError>,
) -> Result<String, CoreError> {
    let Some((&count, first)) = data.split_first() else {
        return Err(CoreError::Protocol {
            what: "OBD VIN reply has no count byte",
        });
    };
    if count == 0 || count > VIN_MAX_MESSAGES {
        return Err(CoreError::Protocol {
            what: "OBD VIN reply count is outside 1 to 5",
        });
    }
    let mut joined = first.to_vec();
    for expected in 2..=count {
        let reply = next_message()?;
        let Some((&sequence, rest)) = reply.split_first() else {
            return Err(CoreError::Protocol {
                what: "OBD VIN message has no sequence byte",
            });
        };
        if sequence != expected {
            return Err(CoreError::Protocol {
                what: "OBD VIN message is out of sequence",
            });
        }
        joined.extend_from_slice(rest);
    }
    // Leading NUL padding is dropped here; `vin_from_reply` drops the trailing padding.
    let start = joined.iter().position(|&b| b != 0).unwrap_or(joined.len());
    vin_from_reply(&joined[start..])
}

/// Receives the next mode 09 PID 02 message and returns the bytes after its echo. It
/// sends nothing: messages 2 to `count` follow the one request `vin` sent. The wait is
/// `receive_response`'s, so response-pending extends it to `p2_star`, one deadline bounds
/// each message, and a negative response is a typed error. Messages for another mode are
/// skipped; a mode 09 reply for another PID is a Protocol error, as for the first
/// message. Silence, or too many pending replies, before the count is reached means
/// fewer messages arrived than the first one announced.
fn next_vin_message(link: &mut dyn MessageLink, timing: Timing) -> Result<Vec<u8>, CoreError> {
    let reply = receive_response(link, MODE_VEHICLE_INFO, timing).map_err(|error| match error {
        CoreError::Timeout => CoreError::Protocol {
            what: "OBD VIN reply has fewer messages than its count",
        },
        other => other,
    })?;
    Ok(check_echo(&reply, MODE_VEHICLE_INFO, &[VIN_PID])?.to_vec())
}

/// The calibration ID (mode 09, PID 0x04). Returns the raw data: the count byte,
/// then the calibration ID bytes.
pub fn calibration_id(link: &mut dyn MessageLink, timing: Timing) -> Result<Vec<u8>, CoreError> {
    query(
        link,
        timing,
        MODE_VEHICLE_INFO,
        &[CALIBRATION_ID_PID],
        &[CALIBRATION_ID_PID],
    )
}

/// Reads a DTC list. The reply carries 2-byte codes with no count byte.
fn read_dtcs(link: &mut dyn MessageLink, timing: Timing, mode: u8) -> Result<Vec<Dtc>, CoreError> {
    let data = query(link, timing, mode, &[], &[])?;
    dtcs_from_bytes(&data)
}

/// One ECU's answer to a functional DTC request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcuDtcs {
    /// The response CAN ID the reply arrived on (0x7E8 to 0x7EF).
    pub id: u32,
    /// The codes, or why this ECU's reply was refused.
    pub codes: Result<Vec<Dtc>, CoreError>,
}

/// Stored DTCs from every ECU that answers, mode 03 sent to `FUNCTIONAL_REQUEST_ID`.
/// A silent ECU has no entry. Only a failure of the call itself is `Err`.
pub fn functional_stored_dtcs(
    link: &mut dyn FunctionalMessageLink,
    timing: Timing,
) -> Result<Vec<EcuDtcs>, CoreError> {
    functional_dtcs(link, timing, MODE_STORED_DTCS)
}

/// Which trouble code list is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtcList {
    Stored,
    Pending,
    Permanent,
}

/// One DTC list (mode 03, 07 or 0A) from every ECU that answers. The one call every frontend
/// makes, so none of them picks the mode byte itself.
pub fn functional_dtc_list(
    link: &mut dyn FunctionalMessageLink,
    timing: Timing,
    list: DtcList,
) -> Result<Vec<EcuDtcs>, CoreError> {
    match list {
        DtcList::Stored => functional_stored_dtcs(link, timing),
        DtcList::Pending => functional_pending_dtcs(link, timing),
        DtcList::Permanent => functional_permanent_dtcs(link, timing),
    }
}

/// Pending DTCs from every ECU that answers, mode 07.
pub fn functional_pending_dtcs(
    link: &mut dyn FunctionalMessageLink,
    timing: Timing,
) -> Result<Vec<EcuDtcs>, CoreError> {
    functional_dtcs(link, timing, MODE_PENDING_DTCS)
}

/// Permanent DTCs from every ECU that answers, mode 0A.
pub fn functional_permanent_dtcs(
    link: &mut dyn FunctionalMessageLink,
    timing: Timing,
) -> Result<Vec<EcuDtcs>, CoreError> {
    functional_dtcs(link, timing, MODE_PERMANENT_DTCS)
}

/// Shared by the three functional DTC reads: one request, one checked reply per ECU.
fn functional_dtcs(
    link: &mut dyn FunctionalMessageLink,
    timing: Timing,
    mode: u8,
) -> Result<Vec<EcuDtcs>, CoreError> {
    let replies = link.request_functional(
        FUNCTIONAL_REQUEST_ID,
        &request(mode, &[]),
        &obd_responders(),
        timing.p2,
    )?;
    Ok(replies
        .into_iter()
        .map(|FunctionalReply { id, payload }| EcuDtcs {
            id,
            codes: payload
                .and_then(|reply| check_functional(&reply, mode, &[]))
                .and_then(|data| dtcs_from_bytes(&data)),
        })
        .collect())
}

/// Decodes a DTC reply body as ISO 15765-4 (CAN) sends it: a count byte, then that many
/// two-byte codes (SAE J1979, modes 03, 07 and 0A). Every caller is on CAN, where the count byte
/// is always there; a reply with no codes is the single byte `00`. Bytes after the counted codes
/// must be zero padding. A `0000` code is padding and is skipped.
fn dtcs_from_bytes(data: &[u8]) -> Result<Vec<Dtc>, CoreError> {
    let Some((&count, rest)) = data.split_first() else {
        return Err(CoreError::Protocol {
            what: "OBD DTC reply has no count byte",
        });
    };
    let Some((codes, padding)) = rest.split_at_checked(usize::from(count) * 2) else {
        return Err(CoreError::Protocol {
            what: "OBD DTC reply is shorter than its count",
        });
    };
    if padding.iter().any(|&byte| byte != 0) {
        return Err(CoreError::Protocol {
            what: "OBD DTC reply is longer than its count",
        });
    }
    Ok(codes
        .chunks_exact(2)
        .filter(|pair| pair[0] != 0 || pair[1] != 0)
        .map(|pair| Dtc {
            code: dtc_code(pair[0], pair[1]),
        })
        .collect())
}

/// Decodes one DTC from its two bytes (SAE J2012 / ISO 15031-6 layout).
///
/// Bits 7-6 of the first byte choose the prefix: 00 is P, 01 is C, 10 is B and 11 is
/// U. Bits 5-4 are the second character, a digit 0-3. The low nibble of the first
/// byte and both nibbles of the second byte are hex digits.
fn dtc_code(first: u8, second: u8) -> String {
    const PREFIXES: [char; 4] = ['P', 'C', 'B', 'U'];
    let prefix = PREFIXES[usize::from(first >> 6)];
    let digit = (first >> 4) & 0x3;
    format!(
        "{prefix}{digit}{:X}{:X}{:X}",
        first & 0x0F,
        second >> 4,
        second & 0x0F
    )
}

/// Engine speed (PID 0x0C): `((A*256)+B)/4` rpm.
pub fn engine_rpm(data: &[u8]) -> Option<f64> {
    Some(f64::from(word(data)?) / 4.0)
}

/// Vehicle speed (PID 0x0D): `A` km/h.
pub fn vehicle_speed(data: &[u8]) -> Option<f64> {
    Some(f64::from(byte(data)?))
}

/// Engine coolant temperature (PID 0x05): `A - 40` °C.
pub fn coolant_temperature(data: &[u8]) -> Option<f64> {
    Some(f64::from(byte(data)?) - 40.0)
}

/// Calculated engine load (PID 0x04): `A*100/255` %.
pub fn engine_load(data: &[u8]) -> Option<f64> {
    Some(f64::from(byte(data)?) * 100.0 / 255.0)
}

/// Intake air temperature (PID 0x0F): `A - 40` °C.
pub fn intake_air_temperature(data: &[u8]) -> Option<f64> {
    Some(f64::from(byte(data)?) - 40.0)
}

/// Absolute throttle position (PID 0x11): `A*100/255` %.
pub fn throttle_position(data: &[u8]) -> Option<f64> {
    Some(f64::from(byte(data)?) * 100.0 / 255.0)
}

/// Mass air flow rate (PID 0x10): `((A*256)+B)/100` g/s.
pub fn maf_rate(data: &[u8]) -> Option<f64> {
    Some(f64::from(word(data)?) / 100.0)
}

/// Control module voltage (PID 0x42): `((A*256)+B)/1000` V.
pub fn control_module_voltage(data: &[u8]) -> Option<f64> {
    Some(f64::from(word(data)?) / 1000.0)
}

/// The first byte of `data`.
fn byte(data: &[u8]) -> Option<u8> {
    data.first().copied()
}

/// The first two bytes of `data`, big-endian.
fn word(data: &[u8]) -> Option<u16> {
    let &[a, b, ..] = data else {
        return None;
    };
    Some(u16::from_be_bytes([a, b]))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Duration;

    use super::*;
    use crate::exchange::testing::{RecordingLink, ScriptedLink};

    /// Modes that a read-only client may send (SAE J1979). Mode 04 and mode 08 are not
    /// here.
    const READ_ONLY_MODES: [u8; 8] = [0x01, 0x02, 0x03, 0x05, 0x06, 0x07, 0x09, 0x0A];

    /// Records what a functional request was given and returns preset replies.
    struct ScriptedFunctionalLink {
        replies: Vec<FunctionalReply>,
        calls: Vec<(u32, Vec<u8>, Vec<FunctionalResponder>, Duration)>,
    }

    impl ScriptedFunctionalLink {
        fn new(replies: Vec<FunctionalReply>) -> Self {
            Self {
                replies,
                calls: Vec::new(),
            }
        }
    }

    impl FunctionalMessageLink for ScriptedFunctionalLink {
        fn request_functional(
            &mut self,
            functional_id: u32,
            payload: &[u8],
            responders: &[FunctionalResponder],
            timeout: Duration,
        ) -> Result<Vec<FunctionalReply>, CoreError> {
            self.calls.push((
                functional_id,
                payload.to_vec(),
                responders.to_vec(),
                timeout,
            ));
            Ok(self.replies.clone())
        }
    }

    fn ecu(id: u32, payload: &[u8]) -> FunctionalReply {
        FunctionalReply {
            id,
            payload: Ok(payload.to_vec()),
        }
    }

    /// A functional link that answers each PID from a table, as the bus would.
    struct PerPidLink(Vec<(u8, Result<Vec<FunctionalReply>, CoreError>)>);

    impl FunctionalMessageLink for PerPidLink {
        fn request_functional(
            &mut self,
            _functional_id: u32,
            payload: &[u8],
            _responders: &[FunctionalResponder],
            _timeout: Duration,
        ) -> Result<Vec<FunctionalReply>, CoreError> {
            let pid = payload[1];
            self.0
                .iter()
                .find(|(listed, _)| *listed == pid)
                .map(|(_, answer)| answer.clone())
                .unwrap_or(Ok(Vec::new()))
        }
    }

    /// SIMULATED. The scan reads the bitmap, then only the PIDs an ECU lists, and keeps a
    /// refusal on its ECU and a failed call on every ECU that listed that PID.
    #[test]
    fn a_current_data_scan_keeps_each_failure_where_it_happened() {
        let mut link = PerPidLink(vec![
            (
                0x00,
                Ok(vec![
                    ecu(0x7E9, &[0x41, 0x00, 0x08, 0x18, 0x00, 0x01]),
                    ecu(0x7E8, &[0x41, 0x00, 0xBE, 0x3E, 0xA8, 0x13]),
                ]),
            ),
            (0x05, Ok(vec![ecu(0x7E8, &[0x41, 0x05, 0x5A])])),
            (0x0C, Err(CoreError::Timeout)),
        ]);

        let scan =
            scan_current_data(&mut link, Timing::default(), &[0x05, 0x0C, 0x0D]).expect("scan");

        assert_eq!(
            scan.iter().map(|ecu| ecu.id).collect::<Vec<_>>(),
            [0x7E8, 0x7E9]
        );
        assert_eq!(scan[0].supported.len(), 17);
        assert_eq!(
            scan[0].reads,
            [
                PidRead {
                    pid: 0x05,
                    data: Ok(vec![0x5A])
                },
                PidRead {
                    pid: 0x0C,
                    data: Err(CoreError::Timeout)
                },
            ]
        );
        // 0x7E9 lists 0C too and sent no 05 or 0D data: the failed 0C call is recorded on it.
        assert!(
            scan[1]
                .reads
                .iter()
                .all(|read| read.pid == 0x0C || read.pid == 0x0D)
        );
    }

    /// SIMULATED. A failure of the first call is the whole call's failure.
    #[test]
    fn a_failed_bitmap_call_fails_the_scan() {
        let mut link = PerPidLink(vec![(0x00, Err(CoreError::Timeout))]);

        assert_eq!(
            scan_current_data(&mut link, Timing::default(), &[0x05]),
            Err(CoreError::Timeout)
        );
        assert_eq!(
            scan_current_data(&mut PerPidLink(Vec::new()), Timing::default(), &[0x05]),
            Ok(Vec::new())
        );
    }

    #[test]
    fn functional_current_data_sends_mode_01_and_pid_to_the_functional_id() {
        let mut link = ScriptedFunctionalLink::new(vec![]);
        let timing = Timing::default();
        assert_eq!(functional_current_data(&mut link, timing, 0x0C), Ok(vec![]));
        assert_eq!(
            link.calls,
            vec![(0x7DF, vec![0x01, 0x0C], obd_responders(), timing.p2)]
        );
    }

    #[test]
    fn functional_current_data_reports_each_ecu_under_its_own_id() {
        let mut link = ScriptedFunctionalLink::new(vec![
            ecu(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
            ecu(0x7E9, &[0x41, 0x0C, 0x0B, 0xB8]),
        ]);
        assert_eq!(
            functional_current_data(&mut link, Timing::default(), 0x0C),
            Ok(vec![
                EcuReply {
                    id: 0x7E8,
                    data: Ok(vec![0x1A, 0xF8]),
                },
                EcuReply {
                    id: 0x7E9,
                    data: Ok(vec![0x0B, 0xB8]),
                },
            ])
        );
    }

    #[test]
    fn functional_wrong_mode_is_a_protocol_error_for_that_ecu_only() {
        let mut link = ScriptedFunctionalLink::new(vec![
            ecu(0x7E8, &[0x42, 0x0C, 0x1A]),
            ecu(0x7E9, &[0x41, 0x0C, 0x0B]),
        ]);
        let replies = functional_current_data(&mut link, Timing::default(), 0x0C).expect("call");
        assert_eq!(
            replies[0].data,
            Err(CoreError::Protocol {
                what: "OBD reply has the wrong mode",
            })
        );
        assert_eq!(replies[1].data, Ok(vec![0x0B]));
    }

    #[test]
    fn functional_wrong_pid_echo_is_a_protocol_error_for_that_ecu() {
        let mut link =
            ScriptedFunctionalLink::new(vec![ecu(0x7E8, &[0x41, 0x0D, 0x40]), ecu(0x7E9, &[0x41])]);
        let replies = functional_current_data(&mut link, Timing::default(), 0x0C).expect("call");
        for reply in &replies {
            assert_eq!(
                reply.data,
                Err(CoreError::Protocol {
                    what: "OBD reply does not echo the request",
                })
            );
        }
    }

    #[test]
    fn functional_negative_response_is_typed_for_that_ecu() {
        let mut link = ScriptedFunctionalLink::new(vec![
            ecu(0x7E8, &[0x7F, 0x01, 0x12]),
            ecu(0x7E9, &[0x41, 0x0C, 0x0B]),
        ]);
        let replies = functional_current_data(&mut link, Timing::default(), 0x0C).expect("call");
        assert_eq!(
            replies[0].data,
            Err(CoreError::NegativeResponse {
                service: 0x01,
                code: 0x12,
            })
        );
        assert_eq!(replies[1].data, Ok(vec![0x0B]));
    }

    #[test]
    fn functional_silent_responder_is_absent() {
        let mut link = ScriptedFunctionalLink::new(vec![ecu(0x7EA, &[0x41, 0x0C, 0x01])]);
        let replies = functional_current_data(&mut link, Timing::default(), 0x0C).expect("call");
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].id, 0x7EA);
    }

    #[test]
    fn functional_link_error_for_one_ecu_is_passed_through_unchanged() {
        let mut link = ScriptedFunctionalLink::new(vec![
            FunctionalReply {
                id: 0x7E8,
                payload: Err(CoreError::Timeout),
            },
            ecu(0x7E9, &[0x41, 0x0C, 0x0B]),
        ]);
        let replies = functional_current_data(&mut link, Timing::default(), 0x0C).expect("call");
        assert_eq!(replies[0].data, Err(CoreError::Timeout));
        assert_eq!(replies[1].data, Ok(vec![0x0B]));
    }

    fn vin_reply(count: u8, text: &[u8]) -> Vec<u8> {
        let mut reply = vec![0x49, 0x02, count];
        reply.extend_from_slice(text);
        reply
    }

    #[test]
    fn functional_vin_sends_mode_09_pid_02_to_the_functional_id() {
        let mut link = ScriptedFunctionalLink::new(vec![]);
        let timing = Timing::default();
        assert_eq!(
            functional_vin(&mut link, timing, CanIdWidth::Bits11),
            Ok(vec![])
        );
        assert_eq!(
            link.calls,
            vec![(0x7DF, vec![0x09, 0x02], obd_responders(), timing.p2)]
        );
    }

    #[test]
    fn functional_vin_reports_each_ecu_under_its_own_id() {
        let mut link = ScriptedFunctionalLink::new(vec![
            ecu(0x7E8, &vin_reply(1, b"1HGCM82633A004352")),
            FunctionalReply {
                id: 0x7E9,
                payload: Err(CoreError::Timeout),
            },
            ecu(0x7EA, &[0x7F, 0x09, 0x12]),
        ]);
        assert_eq!(
            functional_vin(&mut link, Timing::default(), CanIdWidth::Bits11),
            Ok(vec![
                EcuVin {
                    id: 0x7E8,
                    vin: Ok("1HGCM82633A004352".to_string()),
                },
                EcuVin {
                    id: 0x7E9,
                    vin: Err(CoreError::Timeout),
                },
                EcuVin {
                    id: 0x7EA,
                    vin: Err(CoreError::NegativeResponse {
                        service: 0x09,
                        code: 0x12,
                    }),
                },
            ])
        );
    }

    #[test]
    fn functional_vin_silent_responder_is_absent() {
        let mut link =
            ScriptedFunctionalLink::new(vec![ecu(0x7EA, &vin_reply(1, b"1HGCM82633A004352"))]);
        let replies =
            functional_vin(&mut link, Timing::default(), CanIdWidth::Bits11).expect("call");
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].id, 0x7EA);
    }

    #[test]
    fn functional_vin_refuses_a_count_above_one_for_that_ecu_only() {
        let mut link = ScriptedFunctionalLink::new(vec![
            ecu(0x7E8, &[0x49, 0x02, 0x05, 0x00, 0x00, 0x00, b'1']),
            ecu(0x7E9, &vin_reply(1, b"1HGCM82633A004352")),
        ]);
        let replies =
            functional_vin(&mut link, Timing::default(), CanIdWidth::Bits11).expect("call");
        assert_eq!(
            replies[0].vin,
            Err(CoreError::Protocol {
                what: "OBD VIN reply has more than one message in a functional request",
            })
        );
        assert_eq!(replies[1].vin, Ok("1HGCM82633A004352".to_string()));
    }

    #[test]
    fn functional_vin_refuses_a_reply_that_is_not_a_vin() {
        let mut link = ScriptedFunctionalLink::new(vec![
            ecu(0x7E8, &vin_reply(1, b"1HGCM82633A00435")),
            ecu(0x7E9, &[0x49, 0x03, 0x01]),
        ]);
        let replies =
            functional_vin(&mut link, Timing::default(), CanIdWidth::Bits11).expect("call");
        assert_eq!(
            replies[0].vin,
            Err(CoreError::Protocol {
                what: "VIN is not 17 characters of ISO 3779",
            })
        );
        assert_eq!(
            replies[1].vin,
            Err(CoreError::Protocol {
                what: "OBD reply does not echo the request",
            })
        );
    }
    #[test]
    fn obd_responders_are_the_eight_j1979_pairs() {
        let responders = obd_responders();
        assert_eq!(responders.len(), 8);
        for (n, responder) in (0u32..).zip(&responders) {
            assert_eq!(responder.response_id, 0x7E8 + n);
            assert_eq!(responder.flow_control_id, 0x7E0 + n);
        }
        assert_eq!(responders[0].response_id, 0x7E8);
        assert_eq!(responders[7].response_id, 0x7EF);
        assert_eq!(responders[7].flow_control_id, 0x7E7);
    }

    #[test]
    fn functional_addressing_11_bit_is_7df_and_the_eight_j1979_pairs() {
        let (request_id, responders) = functional_addressing(CanIdWidth::Bits11);
        assert_eq!(request_id, 0x7DF);
        assert_eq!(responders, obd_responders());
    }

    #[test]
    fn functional_addressing_29_bit_is_18db33f1_and_the_eight_iso_15765_4_pairs() {
        let (request_id, responders) = functional_addressing(CanIdWidth::Bits29);
        assert_eq!(request_id, 0x18DB_33F1);
        assert_eq!(request_id, FUNCTIONAL_REQUEST_ID_29);
        let pairs: Vec<(u32, u32)> = responders
            .iter()
            .map(|r| (r.response_id, r.flow_control_id))
            .collect();
        assert_eq!(
            pairs,
            vec![
                (0x18DA_F110, 0x18DA_10F1),
                (0x18DA_F111, 0x18DA_11F1),
                (0x18DA_F112, 0x18DA_12F1),
                (0x18DA_F113, 0x18DA_13F1),
                (0x18DA_F114, 0x18DA_14F1),
                (0x18DA_F115, 0x18DA_15F1),
                (0x18DA_F116, 0x18DA_16F1),
                (0x18DA_F117, 0x18DA_17F1),
            ]
        );
    }

    #[test]
    fn functional_vin_29_bit_sends_mode_09_pid_02_to_18db33f1_and_reads_18daf110() {
        let reply = vin_reply(1, b"1HGCM82633A004352");
        assert_eq!(reply.len(), 20);
        let mut link = ScriptedFunctionalLink::new(vec![ecu(0x18DA_F110, &reply)]);
        let timing = Timing::default();
        assert_eq!(
            functional_vin(&mut link, timing, CanIdWidth::Bits29),
            Ok(vec![EcuVin {
                id: 0x18DA_F110,
                vin: Ok("1HGCM82633A004352".to_string()),
            }])
        );
        assert_eq!(
            link.calls,
            vec![(
                0x18DB_33F1,
                vec![0x09, 0x02],
                functional_addressing(CanIdWidth::Bits29).1,
                timing.p2
            )]
        );
    }

    fn assert_close(actual: Option<f64>, expected: f64) {
        let actual = actual.expect("decoder returned None");
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn current_data_sends_mode_01_and_pid_and_returns_data() {
        let mut link = ScriptedLink::with_replies(&[&[0x41, 0x0C, 0x1A, 0xF8]]);
        let data = current_data(&mut link, Timing::default(), 0x0C).expect("current data");
        assert_eq!(data, vec![0x1A, 0xF8]);
        assert_eq!(link.sent, vec![vec![0x01, 0x0C]]);
    }

    #[test]
    fn current_data_rejects_echo_of_another_pid() {
        let mut link = ScriptedLink::with_replies(&[&[0x41, 0x0D, 0x40]]);
        assert_eq!(
            current_data(&mut link, Timing::default(), 0x0C),
            Err(CoreError::Protocol {
                what: "OBD reply does not echo the request",
            })
        );
    }

    #[test]
    fn negative_response_is_passed_through() {
        let mut link = ScriptedLink::with_replies(&[&[0x7F, 0x01, 0x12]]);
        assert_eq!(
            current_data(&mut link, Timing::default(), 0x0C),
            Err(CoreError::NegativeResponse {
                service: 0x01,
                code: 0x12,
            })
        );
    }

    #[test]
    fn freeze_frame_sends_mode_02_pid_and_frame() {
        let mut link = ScriptedLink::with_replies(&[&[0x42, 0x0C, 0x00, 0x1A, 0xF8]]);
        let data = freeze_frame(&mut link, Timing::default(), 0x0C, 0x00).expect("freeze frame");
        assert_eq!(data, vec![0x1A, 0xF8]);
        assert_eq!(link.sent, vec![vec![0x02, 0x0C, 0x00]]);
    }

    #[test]
    fn freeze_frame_rejects_echo_of_another_frame() {
        let mut link = ScriptedLink::with_replies(&[&[0x42, 0x0C, 0x01, 0x1A, 0xF8]]);
        assert!(matches!(
            freeze_frame(&mut link, Timing::default(), 0x0C, 0x00),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn stored_dtcs_sends_mode_03() {
        let mut link = ScriptedLink::with_replies(&[&[0x43, 0x01, 0x01, 0x33]]);
        let codes = stored_dtcs(&mut link, Timing::default()).expect("stored");
        assert_eq!(link.sent, vec![vec![0x03]]);
        assert_eq!(
            codes,
            vec![Dtc {
                code: "P0133".into()
            }]
        );
    }

    #[test]
    fn pending_dtcs_sends_mode_07() {
        let mut link = ScriptedLink::with_replies(&[&[0x47, 0x01, 0x01, 0x33]]);
        let codes = pending_dtcs(&mut link, Timing::default()).expect("pending");
        assert_eq!(link.sent, vec![vec![0x07]]);
        assert_eq!(
            codes,
            vec![Dtc {
                code: "P0133".into()
            }]
        );
    }

    #[test]
    fn permanent_dtcs_sends_mode_0a() {
        let mut link = ScriptedLink::with_replies(&[&[0x4A, 0x01, 0x01, 0x33]]);
        let codes = permanent_dtcs(&mut link, Timing::default()).expect("permanent");
        assert_eq!(link.sent, vec![vec![0x0A]]);
        assert_eq!(
            codes,
            vec![Dtc {
                code: "P0133".into()
            }]
        );
    }

    #[test]
    fn dtc_codes_decode_from_the_bit_layout() {
        // Each expected value was worked out by hand from the bit layout:
        // 0x01 0x33: bits 7-6 00 = P, bits 5-4 00 = 0, nibble 1, then 3 3 -> P0133.
        // 0x41 0x23: bits 7-6 01 = C, bits 5-4 00 = 0, nibble 1, then 2 3 -> C0123.
        // 0x81 0x00: bits 7-6 10 = B, bits 5-4 00 = 0, nibble 1, then 0 0 -> B0100.
        // 0xC0 0x01: bits 7-6 11 = U, bits 5-4 00 = 0, nibble 0, then 0 1 -> U0001.
        assert_eq!(dtc_code(0x01, 0x33), "P0133");
        assert_eq!(dtc_code(0x41, 0x23), "C0123");
        assert_eq!(dtc_code(0x81, 0x00), "B0100");
        assert_eq!(dtc_code(0xC0, 0x01), "U0001");
        // Digit 3 and hex digits in the last three positions.
        assert_eq!(dtc_code(0x3F, 0xFF), "P3FFF");

        let mut link = ScriptedLink::with_replies(&[&[
            0x43, 0x04, 0x01, 0x33, 0x41, 0x23, 0x81, 0x00, 0xC0, 0x01,
        ]]);
        let codes = stored_dtcs(&mut link, Timing::default()).expect("stored");
        let codes: Vec<String> = codes.into_iter().map(|dtc| dtc.code).collect();
        assert_eq!(codes, vec!["P0133", "C0123", "B0100", "U0001"]);
    }

    #[test]
    fn dtc_reply_skips_zero_padding() {
        let mut link = ScriptedLink::with_replies(&[&[0x43, 0x02, 0x01, 0x33, 0x00, 0x00]]);
        let codes = stored_dtcs(&mut link, Timing::default()).expect("stored");
        assert_eq!(
            codes,
            vec![Dtc {
                code: "P0133".into()
            }]
        );
    }

    /// VEHICLE (2026-12-07, bug B2): an ECU with no codes answers `43 00`, which the old parser
    /// refused as an odd number of bytes.
    #[test]
    fn a_reply_with_no_codes_is_the_count_byte_alone() {
        let mut link = ScriptedLink::with_replies(&[&[0x43, 0x00]]);
        assert_eq!(stored_dtcs(&mut link, Timing::default()), Ok(vec![]));
    }

    #[test]
    fn a_dtc_reply_that_disagrees_with_its_count_is_a_protocol_error() {
        for (reply, what) in [
            (
                &[0x43, 0x02, 0x01, 0x33][..],
                "OBD DTC reply is shorter than its count",
            ),
            (
                &[0x43, 0x01, 0x01, 0x33, 0x41, 0x23][..],
                "OBD DTC reply is longer than its count",
            ),
            (&[0x43][..], "OBD DTC reply has no count byte"),
        ] {
            let mut link = ScriptedLink::with_replies(&[reply]);
            assert_eq!(
                stored_dtcs(&mut link, Timing::default()),
                Err(CoreError::Protocol { what }),
                "{reply:02X?}"
            );
        }
    }

    #[test]
    fn test_result_sends_mode_06_and_test_id() {
        let mut link = ScriptedLink::with_replies(&[&[0x46, 0x01, 0x02, 0x03]]);
        let data = test_result(&mut link, Timing::default(), 0x01).expect("test result");
        assert_eq!(data, vec![0x02, 0x03]);
        assert_eq!(link.sent, vec![vec![0x06, 0x01]]);
    }

    #[test]
    fn vehicle_info_supported_sends_mode_09_pid_00() {
        let mut link = ScriptedLink::with_replies(&[&[0x49, 0x00, 0x80, 0x00, 0x00, 0x00]]);
        let data = vehicle_info_supported(&mut link, Timing::default()).expect("vi supported");
        assert_eq!(data, vec![0x80, 0x00, 0x00, 0x00]);
        assert_eq!(link.sent, vec![vec![0x09, 0x00]]);
    }

    #[test]
    fn calibration_id_sends_mode_09_pid_04() {
        let mut link = ScriptedLink::with_replies(&[&[0x49, 0x04, 0x01, 0x41, 0x42]]);
        let data = calibration_id(&mut link, Timing::default()).expect("calid");
        assert_eq!(data, vec![0x01, 0x41, 0x42]);
        assert_eq!(link.sent, vec![vec![0x09, 0x04]]);
    }

    #[test]
    fn vin_parses_one_17_byte_message() {
        let mut reply = vec![0x49, 0x02, 0x01];
        reply.extend_from_slice(b"1HGCM82633A004352");
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert_eq!(
            vin(&mut link, Timing::default()),
            Ok("1HGCM82633A004352".to_string())
        );
        assert_eq!(link.sent, vec![vec![0x09, 0x02]]);
    }

    #[test]
    fn vin_rejects_non_ascii() {
        let mut reply = vec![0x49, 0x02, 0x01];
        reply.extend_from_slice(b"1HGCM82633A00435");
        reply.push(0xE9);
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert_eq!(
            vin(&mut link, Timing::default()),
            Err(CoreError::Protocol {
                what: "VIN is not 17 characters of ISO 3779",
            })
        );
    }

    #[test]
    fn vin_rejects_a_multi_message_count() {
        let mut reply = vec![0x49, 0x02, 0x05];
        reply.extend_from_slice(b"1HGCM82633A004352");
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert!(matches!(
            vin(&mut link, Timing::default()),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn vin_rejects_a_wrong_length() {
        let mut reply = vec![0x49, 0x02, 0x01];
        reply.extend_from_slice(b"1HGCM82633A0043");
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert!(matches!(
            vin(&mut link, Timing::default()),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn vin_joins_a_multi_message_reply_and_drops_nul_padding() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x49, 0x02, 0x05, 0x00, 0x00, 0x00, b'1'],
            &[0x49, 0x02, 0x02, b'H', b'G', b'C', b'M'],
            &[0x49, 0x02, 0x03, b'8', b'2', b'6', b'3'],
            &[0x49, 0x02, 0x04, b'3', b'A', b'0', b'0'],
            &[0x49, 0x02, 0x05, b'4', b'3', b'5', b'2'],
        ]);
        assert_eq!(
            vin(&mut link, Timing::default()),
            Ok("1HGCM82633A004352".to_string())
        );
        assert_eq!(link.sent, vec![vec![0x09, 0x02]]);
    }

    #[test]
    fn vin_refuses_fewer_messages_than_the_count() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x49, 0x02, 0x03, 0x00, 0x00, 0x00, b'1'],
            &[0x49, 0x02, 0x02, b'H', b'G', b'C', b'M'],
        ]);
        assert_eq!(
            vin(&mut link, Timing::default()),
            Err(CoreError::Protocol {
                what: "OBD VIN reply has fewer messages than its count",
            })
        );
    }

    #[test]
    fn vin_refuses_an_out_of_sequence_message() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x49, 0x02, 0x02, 0x00, 0x00, 0x00, b'1'],
            &[0x49, 0x02, 0x03, b'H', b'G', b'C', b'M'],
        ]);
        assert_eq!(
            vin(&mut link, Timing::default()),
            Err(CoreError::Protocol {
                what: "OBD VIN message is out of sequence",
            })
        );
    }

    #[test]
    fn vin_refuses_a_count_of_zero_or_above_five() {
        for count in [0x00, 0x06] {
            let mut reply = vec![0x49, 0x02, count];
            reply.extend_from_slice(b"1HGCM82633A004352");
            let mut link = ScriptedLink::with_replies(&[&reply]);
            assert_eq!(
                vin(&mut link, Timing::default()),
                Err(CoreError::Protocol {
                    what: "OBD VIN reply count is outside 1 to 5",
                })
            );
        }
    }

    #[test]
    fn vin_refuses_control_characters_and_embedded_nul() {
        for bad in [b'\t', b' ', 0x00] {
            let mut vin_bytes = b"1HGCM82633A004352".to_vec();
            vin_bytes[5] = bad;
            let mut reply = vec![0x49, 0x02, 0x01];
            reply.extend_from_slice(&vin_bytes);
            let mut link = ScriptedLink::with_replies(&[&reply]);
            assert!(matches!(
                vin(&mut link, Timing::default()),
                Err(CoreError::Protocol { .. })
            ));
        }
    }

    #[test]
    fn vin_multi_message_negative_response_is_typed() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x49, 0x02, 0x02, 0x00, 0x00, 0x00, b'1'],
            &[0x7F, 0x09, 0x12],
        ]);
        assert_eq!(
            vin(&mut link, Timing::default()),
            Err(CoreError::NegativeResponse {
                service: 0x09,
                code: 0x12,
            })
        );
    }

    #[test]
    fn vin_follow_up_pending_is_waited_for() {
        let mut link = ScriptedLink::with_replies(&[
            &[
                0x49, 0x02, 0x02, b'1', b'H', b'G', b'C', b'M', b'8', b'2', b'6', b'3', b'3', b'A',
                b'0',
            ],
            &[0x7F, 0x09, 0x78],
            &[0x49, 0x02, 0x02, b'0', b'4', b'3', b'5', b'2'],
        ]);
        assert_eq!(
            vin(&mut link, Timing::default()),
            Ok("1HGCM82633A004352".to_string())
        );
        assert_eq!(link.sent, vec![vec![0x09, 0x02]]);
    }

    #[test]
    fn vin_follow_up_pending_waits_p2_star() {
        let timing = Timing {
            p2: Duration::from_millis(50),
            p2_star: Duration::from_millis(5000),
            max_pending: 2,
        };
        let mut link = RecordingLink {
            replies: VecDeque::from([
                vec![0x49, 0x02, 0x02, 0x00, 0x00, 0x00, b'1'],
                vec![0x7F, 0x09, 0x78],
                vec![0x49, 0x02, 0x02, b'H', b'G', b'C', b'M'],
            ]),
            ..RecordingLink::default()
        };
        // The VIN is too short, which is not what this test is about.
        let _ = vin(&mut link, timing);
        // Receive 1 is message 1, 2 is the pending reply, 3 is the wait after it.
        assert_eq!(link.timeouts.len(), 3);
        assert!(link.timeouts[2] > timing.p2);
    }

    #[test]
    fn vin_follow_up_pending_forever_is_refused() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x49, 0x02, 0x02, 0x00, 0x00, 0x00, b'1'],
            &[0x7F, 0x09, 0x78],
            &[0x7F, 0x09, 0x78],
            &[0x7F, 0x09, 0x78],
        ]);
        let timing = Timing {
            max_pending: 2,
            ..Timing::default()
        };
        assert_eq!(
            vin(&mut link, timing),
            Err(CoreError::Protocol {
                what: "OBD VIN reply has fewer messages than its count",
            })
        );
    }

    #[test]
    fn vin_follow_up_negative_without_code_is_refused() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x49, 0x02, 0x02, 0x00, 0x00, 0x00, b'1'],
            &[0x7F, 0x09],
        ]);
        assert_eq!(
            vin(&mut link, Timing::default()),
            Err(CoreError::Protocol {
                what: "negative response without a code",
            })
        );
    }

    #[test]
    fn vin_follow_up_with_the_wrong_echo_is_refused() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x49, 0x02, 0x02, 0x00, 0x00, 0x00, b'1'],
            &[0x49, 0x04, 0x02, b'H', b'G', b'C', b'M'],
        ]);
        assert_eq!(
            vin(&mut link, Timing::default()),
            Err(CoreError::Protocol {
                what: "OBD reply does not echo the request",
            })
        );
    }

    #[test]
    fn vin_follow_up_deadline_is_not_reset_by_unrelated_traffic() {
        let timing = Timing {
            p2: Duration::from_millis(10),
            p2_star: Duration::from_millis(10),
            max_pending: 2,
        };
        let mut link = RecordingLink {
            replies: VecDeque::from([vec![0x49, 0x02, 0x02, 0x00, 0x00, 0x00, b'1']]),
            unrelated_forever: true,
            ..RecordingLink::default()
        };
        assert_eq!(
            vin(&mut link, timing),
            Err(CoreError::Protocol {
                what: "OBD VIN reply has fewer messages than its count",
            })
        );
    }

    #[test]
    fn o2_test_result_sends_mode_05_test_id_and_sensor() {
        let mut link = ScriptedLink::with_replies(&[&[0x45, 0x01, 0x02, 0x10, 0x05, 0x20]]);
        assert_eq!(
            o2_test_result(&mut link, Timing::default(), 0x01, 0x02),
            Ok(O2TestResult {
                test_id: 0x01,
                sensor: 0x02,
                data: vec![0x10, 0x05, 0x20],
            })
        );
        assert_eq!(link.sent, vec![vec![0x05, 0x01, 0x02]]);
    }

    #[test]
    fn o2_test_result_rejects_a_wrong_echo_empty_data_and_negative_response() {
        let mut link = ScriptedLink::with_replies(&[&[0x45, 0x01, 0x03, 0x10]]);
        assert_eq!(
            o2_test_result(&mut link, Timing::default(), 0x01, 0x02),
            Err(CoreError::Protocol {
                what: "OBD reply does not echo the request",
            })
        );
        let mut link = ScriptedLink::with_replies(&[&[0x45, 0x01, 0x02]]);
        assert_eq!(
            o2_test_result(&mut link, Timing::default(), 0x01, 0x02),
            Err(CoreError::Protocol {
                what: "OBD O2 test reply has no data",
            })
        );
        let mut link = ScriptedLink::with_replies(&[&[0x7F, 0x05, 0x11]]);
        assert_eq!(
            o2_test_result(&mut link, Timing::default(), 0x01, 0x02),
            Err(CoreError::NegativeResponse {
                service: 0x05,
                code: 0x11,
            })
        );
    }

    #[test]
    fn supported_pids_sends_base_and_reads_bitmap() {
        let mut link = ScriptedLink::with_replies(&[&[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]]);
        let set = supported_pids(&mut link, Timing::default(), 0x00).expect("supported");
        assert_eq!(link.sent, vec![vec![0x01, 0x00]]);
        assert_eq!(set.pids(), &[0x01]);
        assert!(set.contains(0x01));
        assert!(!set.contains(0x02));
    }

    #[test]
    fn bitmap_bits_map_to_pids_in_order() {
        // First bit is base + 1. Last bit (LSB of the last byte) is base + 0x20.
        let set = PidSet::from_bitmap(0x20, [0x80, 0x00, 0x00, 0x01]);
        assert_eq!(set.pids(), &[0x21, 0x40]);
    }

    #[test]
    fn supported_pids_rejects_a_base_outside_the_list_before_sending() {
        let mut link = ScriptedLink::default();
        assert!(matches!(
            supported_pids(&mut link, Timing::default(), 0x10),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(link.sent.is_empty());
    }

    #[test]
    fn supported_pids_rejects_a_short_bitmap() {
        let mut link = ScriptedLink::with_replies(&[&[0x41, 0x00, 0x80, 0x00]]);
        assert_eq!(
            supported_pids(&mut link, Timing::default(), 0x00),
            Err(CoreError::Protocol {
                what: "OBD supported-PID bitmap is not 4 bytes",
            })
        );
    }

    #[test]
    fn all_supported_follows_the_chain_until_the_bit_is_clear() {
        // Base 0x00 sets PID 0x20 (the chain bit), so base 0x20 is read next. Its
        // bitmap has no chain bit, so the walk stops.
        let mut link = ScriptedLink::with_replies(&[
            &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01],
            &[0x41, 0x20, 0x80, 0x00, 0x00, 0x00],
        ]);
        let found = all_supported(&mut link, Timing::default()).expect("all supported");
        assert_eq!(found, vec![0x20, 0x21]);
        assert_eq!(link.sent, vec![vec![0x01, 0x00], vec![0x01, 0x20]]);
    }

    #[test]
    fn all_supported_stops_at_c0_even_when_the_chain_bit_is_set() {
        // Every base sets its chain bit. Base 0xC0 sets PID 0xE0, but no base past
        // 0xC0 is requested, so the walk ends after seven requests.
        let mut link = ScriptedLink::with_replies(&[
            &[0x41, 0x00, 0x00, 0x00, 0x00, 0x01],
            &[0x41, 0x20, 0x00, 0x00, 0x00, 0x01],
            &[0x41, 0x40, 0x00, 0x00, 0x00, 0x01],
            &[0x41, 0x60, 0x00, 0x00, 0x00, 0x01],
            &[0x41, 0x80, 0x00, 0x00, 0x00, 0x01],
            &[0x41, 0xA0, 0x00, 0x00, 0x00, 0x01],
            &[0x41, 0xC0, 0x00, 0x00, 0x00, 0x01],
        ]);
        let found = all_supported(&mut link, Timing::default()).expect("all supported");
        assert_eq!(found, vec![0x20, 0x40, 0x60, 0x80, 0xA0, 0xC0, 0xE0]);
        assert_eq!(link.sent.len(), 7);
        assert_eq!(link.sent.last(), Some(&vec![0x01, 0xC0]));
    }

    #[test]
    fn engine_rpm_formula_matches_j1979() {
        assert_close(engine_rpm(&[0x1A, 0xF8]), 1726.0);
        assert_close(engine_rpm(&[0x0B, 0xB8]), 750.0);
        assert_close(engine_rpm(&[0x00, 0x00]), 0.0);
    }

    #[test]
    fn vehicle_speed_formula_matches_j1979() {
        assert_close(vehicle_speed(&[0x00]), 0.0);
        assert_close(vehicle_speed(&[0x64]), 100.0);
    }

    #[test]
    fn coolant_temperature_formula_matches_j1979() {
        assert_close(coolant_temperature(&[0x7B]), 83.0);
        assert_close(coolant_temperature(&[0x00]), -40.0);
    }

    #[test]
    fn engine_load_formula_matches_j1979() {
        assert_close(engine_load(&[0x00]), 0.0);
        assert_close(engine_load(&[0xFF]), 100.0);
    }

    #[test]
    fn intake_air_temperature_formula_matches_j1979() {
        assert_close(intake_air_temperature(&[0x28]), 0.0);
        assert_close(intake_air_temperature(&[0x50]), 40.0);
    }

    #[test]
    fn throttle_position_formula_matches_j1979() {
        assert_close(throttle_position(&[0x33]), 20.0);
        assert_close(throttle_position(&[0xFF]), 100.0);
    }

    #[test]
    fn maf_rate_formula_matches_j1979() {
        assert_close(maf_rate(&[0x0B, 0xB8]), 30.0);
        assert_close(maf_rate(&[0x00, 0x64]), 1.0);
    }

    #[test]
    fn control_module_voltage_formula_matches_j1979() {
        assert_close(control_module_voltage(&[0x3A, 0x98]), 15.0);
        assert_close(control_module_voltage(&[0x30, 0x39]), 12.345);
    }

    #[test]
    fn decoders_return_none_when_data_is_short() {
        assert_eq!(engine_rpm(&[]), None);
        assert_eq!(engine_rpm(&[0x1A]), None);
        assert_eq!(vehicle_speed(&[]), None);
        assert_eq!(coolant_temperature(&[]), None);
        assert_eq!(engine_load(&[]), None);
        assert_eq!(intake_air_temperature(&[]), None);
        assert_eq!(throttle_position(&[]), None);
        assert_eq!(maf_rate(&[0x0B]), None);
        assert_eq!(control_module_voltage(&[0x3A]), None);
    }

    #[test]
    fn every_public_request_starts_with_a_read_only_mode() {
        let timing = Timing::default();
        let mut sent_modes = Vec::new();

        let mut record = |link: &ScriptedLink| {
            for message in &link.sent {
                sent_modes.push(message[0]);
            }
        };

        let mut link = ScriptedLink::with_replies(&[&[0x41, 0x00, 0x00, 0x00, 0x00, 0x00]]);
        supported_pids(&mut link, timing, 0x00).expect("supported");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x41, 0x00, 0x00, 0x00, 0x00, 0x00]]);
        all_supported(&mut link, timing).expect("all supported");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x41, 0x0C, 0x1A, 0xF8]]);
        current_data(&mut link, timing, 0x0C).expect("current data");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x42, 0x0C, 0x00, 0x1A, 0xF8]]);
        freeze_frame(&mut link, timing, 0x0C, 0x00).expect("freeze frame");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x43, 0x01, 0x01, 0x33]]);
        stored_dtcs(&mut link, timing).expect("stored");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x47, 0x01, 0x01, 0x33]]);
        pending_dtcs(&mut link, timing).expect("pending");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x4A, 0x01, 0x01, 0x33]]);
        permanent_dtcs(&mut link, timing).expect("permanent");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x46, 0x01, 0x02]]);
        test_result(&mut link, timing, 0x01).expect("test result");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x45, 0x01, 0x02, 0x10]]);
        o2_test_result(&mut link, timing, 0x01, 0x02).expect("o2 test result");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x49, 0x00, 0x80, 0x00, 0x00, 0x00]]);
        vehicle_info_supported(&mut link, timing).expect("vi supported");
        record(&link);

        let mut vin_reply = vec![0x49, 0x02, 0x01];
        vin_reply.extend_from_slice(b"1HGCM82633A004352");
        let mut link = ScriptedLink::with_replies(&[&vin_reply]);
        vin(&mut link, timing).expect("vin");
        record(&link);

        let mut link = ScriptedLink::with_replies(&[&[0x49, 0x04, 0x01, 0x41]]);
        calibration_id(&mut link, timing).expect("calibration id");
        record(&link);

        let mut functional = ScriptedFunctionalLink::new(vec![ecu(0x7E8, &[0x41, 0x0C, 0x1A])]);
        functional_current_data(&mut functional, timing, 0x0C).expect("functional");
        for (id, payload, _, _) in &functional.calls {
            assert_eq!(*id, FUNCTIONAL_REQUEST_ID);
            sent_modes.push(payload[0]);
        }

        assert!(!sent_modes.is_empty());
        for mode in &sent_modes {
            assert!(
                READ_ONLY_MODES.contains(mode),
                "mode {mode:#04x} is not on the read-only allow-list"
            );
        }
        assert!(!sent_modes.contains(&0x04), "mode 04 must not be sent");
        assert!(!sent_modes.contains(&0x08), "mode 08 must not be sent");
    }
}
