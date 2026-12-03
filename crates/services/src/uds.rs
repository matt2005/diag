// SPDX-License-Identifier: GPL-3.0-only
//! Unified Diagnostic Services (ISO 14229-1): typed read-only services.
//!
//! Each function sends one request and checks the positive response: its service
//! byte, then the subfunction or identifier echo, then the body length. Negative
//! responses arrive from `exchange` as `CoreError::NegativeResponse`, so they are
//! not re-checked here.
//!
//! Write-class services are not in this module (architecture AD-5). ECUReset (0x11),
//! ClearDiagnosticInformation (0x14), WriteDataByIdentifier (0x2E), InputOutputControl
//! (0x2F), RoutineControl (0x31), SecurityAccess (0x27), RequestDownload (0x34),
//! TransferData (0x36), RequestTransferExit (0x37), ControlDTCSetting (0x85),
//! CommunicationControl (0x28) and the programming session (0x10 0x02) arrive in
//! Phase 7 behind `Authorized<T>`. Diagnostic Session Control only ever sends the
//! default (0x01) or extended (0x03) session.

use std::time::Duration;

use opencardev_core::CoreError;
use opencardev_link::MessageLink;

use crate::exchange::{Classified, RESPONSE_PENDING, Timing, classify_reply, exchange};

/// Diagnostic Session Control.
pub const SID_DIAGNOSTIC_SESSION_CONTROL: u8 = 0x10;
/// Read DTC Information.
pub const SID_READ_DTC_INFORMATION: u8 = 0x19;
/// Read Data By Identifier.
pub const SID_READ_DATA_BY_IDENTIFIER: u8 = 0x22;
/// Tester Present, defined once in `exchange` and kept at this path for callers.
pub use crate::exchange::SID_TESTER_PRESENT;

/// The `reportDTCByStatusMask` subfunction of Read DTC Information.
const SUBFUNCTION_REPORT_DTC_BY_STATUS_MASK: u8 = 0x02;

// Standard identifiers (ISO 14229-1 Annex C).

/// activeDiagnosticSessionDataIdentifier.
pub const DID_ACTIVE_DIAGNOSTIC_SESSION: u16 = 0xF186;
/// vehicleIdentificationNumber (VIN), 17 ASCII characters on road vehicles.
pub const DID_VEHICLE_IDENTIFICATION_NUMBER: u16 = 0xF190;
/// ecuSerialNumber.
pub const DID_ECU_SERIAL_NUMBER: u16 = 0xF18C;
/// systemSupplierECUSoftwareVersionNumber.
// VERIFY: Annex C names for F18x/F19x vary between editions; confirm 0xF195 against the
// edition in use before relying on it for supplier software identification.
pub const DID_ECU_SOFTWARE_VERSION: u16 = 0xF195;

/// A diagnostic session that the tester can request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    Default,
    Extended,
}

impl Session {
    fn subfunction(self) -> u8 {
        match self {
            Self::Default => 0x01,
            Self::Extended => 0x03,
        }
    }
}

/// The ECU's timing limits, as it reports them in a positive session response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTiming {
    /// P2server_max: how long the ECU may take to answer before it sends response-pending.
    pub p2_server_max: Duration,
    /// P2*server_max: how long the ECU may take to answer after response-pending.
    pub p2_star_server_max: Duration,
}

/// One stored DTC record from a `reportDTCByStatusMask` response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dtc {
    /// The three DTC bytes, as the ECU sends them.
    pub code: [u8; 3],
    /// The DTC status byte (ISO 14229-1 Annex D).
    pub status: u8,
}

/// Builds a request: the service identifier followed by its parameters. Every
/// request in this module is built here, so the encoding lives in one place.
fn request(service: u8, parameters: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(1 + parameters.len());
    message.push(service);
    message.extend_from_slice(parameters);
    message
}

/// Checks the positive service byte and returns the bytes after it.
fn body_of(reply: &[u8], service: u8) -> Result<&[u8], CoreError> {
    match reply.split_first() {
        Some((_, body)) if classify_reply(service, reply) == Classified::Positive => Ok(body),
        _ => Err(CoreError::Protocol {
            what: "positive response has the wrong service byte",
        }),
    }
}

/// Checks that `body` starts with `echo` and returns the bytes after it.
fn echo_of<'a>(body: &'a [u8], echo: &[u8]) -> Result<&'a [u8], CoreError> {
    let Some((head, rest)) = body.split_at_checked(echo.len()) else {
        return Err(CoreError::Protocol {
            what: "short positive response",
        });
    };
    if head != echo {
        return Err(CoreError::Protocol {
            what: "positive response echo differs from request",
        });
    }
    Ok(rest)
}

/// Sends TesterPresent (0x3E 0x00) and checks the 0x7E 0x00 reply.
pub fn tester_present(link: &mut dyn MessageLink, timing: Timing) -> Result<(), CoreError> {
    let reply = exchange(link, &request(SID_TESTER_PRESENT, &[0x00]), timing)?;
    echo_of(body_of(&reply, SID_TESTER_PRESENT)?, &[0x00])?;
    Ok(())
}

/// What one ECU did when it was sent TesterPresent. The one result type for every path
/// (the CLI scan and the Android find-ECUs list), so they report the same four cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TesterPresentReply {
    /// Positive response (`0x7E 0x00`).
    Answered,
    /// The ECU answered with a negative response carrying this code.
    Refused(u8),
    /// A reply arrived but did not match the protocol. The reason is named.
    Malformed(&'static str),
    /// Nothing arrived within P2.
    Silent,
}

impl TesterPresentReply {
    /// Whether an ECU is there: a refusal is still an answer, a malformed reply is not.
    pub fn responded(self) -> bool {
        matches!(self, Self::Answered | Self::Refused(_))
    }

    /// Sorts the result of [`tester_present`]. Only a failure of the transport or the
    /// adapter stays an error; an ECU that is silent, refuses or garbles its reply is a
    /// result.
    pub fn from_result(result: Result<(), CoreError>) -> Result<Self, CoreError> {
        match result {
            Ok(()) => Ok(Self::Answered),
            Err(CoreError::NegativeResponse { code, .. }) => Ok(Self::Refused(code)),
            Err(CoreError::Timeout) => Ok(Self::Silent),
            Err(CoreError::Protocol { what }) => Ok(Self::Malformed(what)),
            Err(other) => Err(other),
        }
    }

    /// Reads one complete message from the ECU's response ID, for a link that hands over
    /// what arrived without waiting. `None` is traffic for some other request, which
    /// [`tester_present`] ignores too. Response-pending is `Refused(0x78)`: the ECU is
    /// there, but has not answered yet.
    pub fn from_message(message: &[u8]) -> Option<Self> {
        Some(match classify_reply(SID_TESTER_PRESENT, message) {
            Classified::Positive => {
                match body_of(message, SID_TESTER_PRESENT).and_then(|body| echo_of(body, &[0x00])) {
                    Ok(_) => Self::Answered,
                    Err(CoreError::Protocol { what }) => Self::Malformed(what),
                    Err(_) => Self::Malformed("positive response is not a TesterPresent reply"),
                }
            }
            Classified::Pending => Self::Refused(RESPONSE_PENDING),
            Classified::Negative(code) => Self::Refused(code),
            Classified::NegativeWithoutCode => Self::Malformed("negative response without a code"),
            Classified::Other => return None,
        })
    }
}

/// Sends TesterPresent and sorts the outcome as [`TesterPresentReply::from_result`] does.
pub fn tester_present_reply(
    link: &mut dyn MessageLink,
    timing: Timing,
) -> Result<TesterPresentReply, CoreError> {
    TesterPresentReply::from_result(tester_present(link, timing))
}

/// Requests a diagnostic session (0x10 0x01 or 0x10 0x03) and returns the ECU's timing.
pub fn diagnostic_session_control(
    link: &mut dyn MessageLink,
    timing: Timing,
    session: Session,
) -> Result<SessionTiming, CoreError> {
    let reply = exchange(
        link,
        &request(SID_DIAGNOSTIC_SESSION_CONTROL, &[session.subfunction()]),
        timing,
    )?;
    let rest = echo_of(
        body_of(&reply, SID_DIAGNOSTIC_SESSION_CONTROL)?,
        &[session.subfunction()],
    )?;
    // P2server_max and P2*server_max are big-endian; P2* is in units of 10 ms.
    let &[p2_hi, p2_lo, p2_star_hi, p2_star_lo] = rest else {
        return Err(CoreError::Protocol {
            what: "short session timing in response",
        });
    };
    let p2 = u16::from_be_bytes([p2_hi, p2_lo]);
    let p2_star = u16::from_be_bytes([p2_star_hi, p2_star_lo]);
    Ok(SessionTiming {
        p2_server_max: Duration::from_millis(u64::from(p2)),
        p2_star_server_max: Duration::from_millis(u64::from(p2_star) * 10),
    })
}

/// Reads one data identifier (0x22 DID) and returns the data after the DID echo.
pub fn read_data_by_identifier(
    link: &mut dyn MessageLink,
    timing: Timing,
    did: u16,
) -> Result<Vec<u8>, CoreError> {
    let reply = exchange(
        link,
        &request(SID_READ_DATA_BY_IDENTIFIER, &did.to_be_bytes()),
        timing,
    )?;
    let data = echo_of(
        body_of(&reply, SID_READ_DATA_BY_IDENTIFIER)?,
        &did.to_be_bytes(),
    )?;
    Ok(data.to_vec())
}

/// Reads the stored DTCs whose status matches `mask` (0x19 0x02 mask).
pub fn read_dtc_by_status_mask(
    link: &mut dyn MessageLink,
    timing: Timing,
    mask: u8,
) -> Result<Vec<Dtc>, CoreError> {
    let reply = exchange(
        link,
        &request(
            SID_READ_DTC_INFORMATION,
            &[SUBFUNCTION_REPORT_DTC_BY_STATUS_MASK, mask],
        ),
        timing,
    )?;
    let rest = echo_of(
        body_of(&reply, SID_READ_DTC_INFORMATION)?,
        &[SUBFUNCTION_REPORT_DTC_BY_STATUS_MASK],
    )?;
    // The first byte after the echo is the DTC status availability mask, which this
    // read does not use.
    let Some((_availability_mask, records)) = rest.split_first() else {
        return Err(CoreError::Protocol {
            what: "short DTC response without availability mask",
        });
    };
    let chunks = records.chunks_exact(4);
    if !chunks.remainder().is_empty() {
        return Err(CoreError::Protocol {
            what: "trailing partial DTC record",
        });
    }
    Ok(chunks
        .map(|record| Dtc {
            code: [record[0], record[1], record[2]],
            status: record[3],
        })
        .collect())
}

/// The length of a VIN (ISO 3779).
const VIN_LENGTH: usize = 17;

/// Reads the VIN (DID 0xF190) and returns it as text. Trailing NUL padding is removed.
/// The rest must be exactly 17 printable ASCII characters. Anything else is a protocol
/// error, not a string with replacement characters or control characters.
pub fn read_vin(link: &mut dyn MessageLink, timing: Timing) -> Result<String, CoreError> {
    let data = read_data_by_identifier(link, timing, DID_VEHICLE_IDENTIFICATION_NUMBER)?;
    let end = data
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(0, |last| last + 1);
    let vin = &data[..end];
    // `is_ascii_graphic` excludes control characters, space and anything above 0x7E.
    if vin.len() != VIN_LENGTH || !vin.iter().all(u8::is_ascii_graphic) {
        return Err(CoreError::Protocol {
            what: "VIN is not 17 printable ASCII characters",
        });
    }
    // Every byte is ASCII, so the bytes are valid UTF-8.
    String::from_utf8(vin.to_vec()).map_err(|_| CoreError::Protocol {
        what: "VIN is not 17 printable ASCII characters",
    })
}

/// Reads an identification data identifier and returns the part number it carries, as
/// text. The caller supplies `did`: which identifier an ECU answers with its part number
/// is ECU-specific, so no identifier is assumed here. Trailing NUL and space padding is
/// removed, and nothing else. A space inside the value is refused: part numbers are
/// written without spaces, so a space there usually means the ECU sent something other
/// than a part number. An empty, all-0xFF or non-printable value is a protocol error, so
/// it cannot be matched as if it were a real part number.
pub fn read_identification(
    link: &mut dyn MessageLink,
    timing: Timing,
    did: u16,
) -> Result<String, CoreError> {
    let data = read_data_by_identifier(link, timing, did)?;
    let end = data
        .iter()
        .rposition(|&byte| byte != 0 && byte != b' ')
        .map_or(0, |last| last + 1);
    let part = &data[..end];
    if part.is_empty() {
        return Err(CoreError::Protocol {
            what: "identification is empty",
        });
    }
    // Checked on the untrimmed reply: 0xFF is the erased-memory value, not padding.
    if data.iter().all(|&byte| byte == 0xFF) {
        return Err(CoreError::Protocol {
            what: "identification is all 0xFF",
        });
    }
    // `is_ascii_graphic` excludes control characters, space and anything above 0x7E.
    if !part.iter().all(u8::is_ascii_graphic) {
        return Err(CoreError::Protocol {
            what: "identification is not printable ASCII",
        });
    }
    // Every byte is ASCII, so each byte maps to the same character.
    Ok(part.iter().map(|&byte| char::from(byte)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::testing::ScriptedLink;

    const VIN: &[u8] = b"WVWZZZ1KZAW000001";
    const PART_NUMBER: &[u8] = b"ABC1234567";

    /// A positive 0x22 reply for DID 0xF189 carrying `data`.
    fn identification_reply(data: &[u8]) -> Vec<u8> {
        let mut reply = vec![0x62, 0xF1, 0x89];
        reply.extend_from_slice(data);
        reply
    }

    #[test]
    fn request_bytes_for_each_service() {
        let mut link = ScriptedLink::with_replies(&[&[0x7E, 0x00]]);
        tester_present(&mut link, Timing::default()).expect("tester present");
        assert_eq!(link.sent, vec![vec![0x3E, 0x00]]);

        let mut link = ScriptedLink::with_replies(&[&[0x50, 0x01, 0x00, 0x32, 0x01, 0xF4]]);
        diagnostic_session_control(&mut link, Timing::default(), Session::Default)
            .expect("default session");
        assert_eq!(link.sent, vec![vec![0x10, 0x01]]);

        let mut link = ScriptedLink::with_replies(&[&[0x50, 0x03, 0x00, 0x32, 0x01, 0xF4]]);
        diagnostic_session_control(&mut link, Timing::default(), Session::Extended)
            .expect("extended session");
        assert_eq!(link.sent, vec![vec![0x10, 0x03]]);

        let mut link = ScriptedLink::with_replies(&[&[0x62, 0xF1, 0x90, 0x01]]);
        read_data_by_identifier(&mut link, Timing::default(), 0xF190).expect("read did");
        assert_eq!(link.sent, vec![vec![0x22, 0xF1, 0x90]]);

        let mut link = ScriptedLink::with_replies(&[&[0x59, 0x02, 0xFF]]);
        read_dtc_by_status_mask(&mut link, Timing::default(), 0x08).expect("read dtc");
        assert_eq!(link.sent, vec![vec![0x19, 0x02, 0x08]]);
    }

    #[test]
    fn tester_present_accepts_positive_reply() {
        let mut link = ScriptedLink::with_replies(&[&[0x7E, 0x00]]);
        assert_eq!(tester_present(&mut link, Timing::default()), Ok(()));
    }

    #[test]
    fn tester_present_rejects_wrong_subfunction_echo() {
        let mut link = ScriptedLink::with_replies(&[&[0x7E, 0x01]]);
        assert!(matches!(
            tester_present(&mut link, Timing::default()),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn tester_present_rejects_short_reply() {
        let mut link = ScriptedLink::with_replies(&[&[0x7E]]);
        assert!(matches!(
            tester_present(&mut link, Timing::default()),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn tester_present_results_keep_the_four_cases_apart() {
        let reply = |replies: &[&[u8]]| {
            tester_present_reply(&mut ScriptedLink::with_replies(replies), Timing::default())
        };
        assert_eq!(reply(&[&[0x7E, 0x00]]), Ok(TesterPresentReply::Answered));
        assert_eq!(
            reply(&[&[0x7F, 0x3E, 0x12]]),
            Ok(TesterPresentReply::Refused(0x12))
        );
        assert_eq!(reply(&[]), Ok(TesterPresentReply::Silent));
        assert_eq!(
            reply(&[&[0x7E, 0x01]]),
            Ok(TesterPresentReply::Malformed(
                "positive response echo differs from request"
            ))
        );
        assert!(!TesterPresentReply::Silent.responded());
        assert!(!TesterPresentReply::Malformed("x").responded());
        assert!(TesterPresentReply::Refused(0x12).responded());
        assert_eq!(
            TesterPresentReply::from_result(Err(CoreError::Unsupported { capability: "x" })),
            Err(CoreError::Unsupported { capability: "x" })
        );
    }

    #[test]
    fn a_received_message_is_sorted_like_a_waited_for_one() {
        use TesterPresentReply as R;
        assert_eq!(R::from_message(&[0x7E, 0x00]), Some(R::Answered));
        assert_eq!(R::from_message(&[0x7F, 0x3E, 0x12]), Some(R::Refused(0x12)));
        assert_eq!(R::from_message(&[0x7F, 0x3E, 0x78]), Some(R::Refused(0x78)));
        assert_eq!(
            R::from_message(&[0x7F, 0x3E]),
            Some(R::Malformed("negative response without a code"))
        );
        assert_eq!(
            R::from_message(&[0x7E, 0x01]),
            Some(R::Malformed("positive response echo differs from request"))
        );
        assert_eq!(
            R::from_message(&[0x7E]),
            Some(R::Malformed("short positive response"))
        );
        // Traffic for another request is not a reply.
        assert_eq!(R::from_message(&[0x62, 0xF1, 0x90]), None);
        assert_eq!(R::from_message(&[0x7F, 0x22, 0x31]), None);
    }

    #[test]
    fn session_timing_is_parsed_from_the_response() {
        let mut link = ScriptedLink::with_replies(&[&[0x50, 0x03, 0x00, 0x32, 0x01, 0xF4]]);
        assert_eq!(
            diagnostic_session_control(&mut link, Timing::default(), Session::Extended),
            Ok(SessionTiming {
                p2_server_max: Duration::from_millis(50),
                p2_star_server_max: Duration::from_millis(5000),
            })
        );
    }

    #[test]
    fn session_echo_mismatch_is_rejected() {
        let mut link = ScriptedLink::with_replies(&[&[0x50, 0x01, 0x00, 0x32, 0x01, 0xF4]]);
        assert!(matches!(
            diagnostic_session_control(&mut link, Timing::default(), Session::Extended),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn short_session_reply_is_rejected() {
        let mut link = ScriptedLink::with_replies(&[&[0x50, 0x01, 0x00, 0x32]]);
        assert!(matches!(
            diagnostic_session_control(&mut link, Timing::default(), Session::Default),
            Err(CoreError::Protocol { .. })
        ));
        let mut link = ScriptedLink::with_replies(&[&[0x50]]);
        assert!(matches!(
            diagnostic_session_control(&mut link, Timing::default(), Session::Default),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn data_identifier_reply_returns_only_the_data() {
        let mut link = ScriptedLink::with_replies(&[&[0x62, 0xF1, 0x86, 0x03]]);
        assert_eq!(
            read_data_by_identifier(&mut link, Timing::default(), DID_ACTIVE_DIAGNOSTIC_SESSION),
            Ok(vec![0x03])
        );
    }

    #[test]
    fn data_identifier_echo_mismatch_is_rejected() {
        let mut link = ScriptedLink::with_replies(&[&[0x62, 0xF1, 0x91, 0x03]]);
        assert!(matches!(
            read_data_by_identifier(&mut link, Timing::default(), 0xF190),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn data_identifier_short_reply_is_rejected() {
        let mut link = ScriptedLink::with_replies(&[&[0x62, 0xF1]]);
        assert!(matches!(
            read_data_by_identifier(&mut link, Timing::default(), 0xF190),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn dtc_reply_with_two_records_is_parsed() {
        let mut link = ScriptedLink::with_replies(&[&[
            0x59, 0x02, 0xFF, // response, echo, availability mask
            0x01, 0x23, 0x45, 0x08, // first record
            0xC0, 0x00, 0x11, 0x2F, // second record
        ]]);
        assert_eq!(
            read_dtc_by_status_mask(&mut link, Timing::default(), 0xFF),
            Ok(vec![
                Dtc {
                    code: [0x01, 0x23, 0x45],
                    status: 0x08,
                },
                Dtc {
                    code: [0xC0, 0x00, 0x11],
                    status: 0x2F,
                },
            ])
        );
    }

    #[test]
    fn dtc_reply_without_records_is_empty() {
        let mut link = ScriptedLink::with_replies(&[&[0x59, 0x02, 0xFF]]);
        assert_eq!(
            read_dtc_by_status_mask(&mut link, Timing::default(), 0xFF),
            Ok(Vec::new())
        );
    }

    #[test]
    fn dtc_trailing_partial_record_is_rejected() {
        let mut link = ScriptedLink::with_replies(&[&[
            0x59, 0x02, 0xFF, //
            0x01, 0x23, 0x45, 0x08, //
            0xC0, 0x00,
        ]]);
        assert_eq!(
            read_dtc_by_status_mask(&mut link, Timing::default(), 0xFF),
            Err(CoreError::Protocol {
                what: "trailing partial DTC record",
            })
        );
    }

    #[test]
    fn dtc_echo_mismatch_and_short_reply_are_rejected() {
        let mut link = ScriptedLink::with_replies(&[&[0x59, 0x01, 0xFF]]);
        assert!(matches!(
            read_dtc_by_status_mask(&mut link, Timing::default(), 0xFF),
            Err(CoreError::Protocol { .. })
        ));
        let mut link = ScriptedLink::with_replies(&[&[0x59, 0x02]]);
        assert!(matches!(
            read_dtc_by_status_mask(&mut link, Timing::default(), 0xFF),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn negative_response_maps_to_nrc_error() {
        let mut link = ScriptedLink::with_replies(&[&[0x7F, 0x22, 0x31]]);
        assert_eq!(
            read_data_by_identifier(&mut link, Timing::default(), 0xF190),
            Err(CoreError::NegativeResponse {
                service: 0x22,
                code: 0x31,
            })
        );
    }

    #[test]
    fn vin_is_read_as_text() {
        let mut reply = vec![0x62, 0xF1, 0x90];
        reply.extend_from_slice(VIN);
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert_eq!(
            read_vin(&mut link, Timing::default()),
            Ok(String::from_utf8(VIN.to_vec()).expect("ascii"))
        );
        assert_eq!(link.sent, vec![vec![0x22, 0xF1, 0x90]]);
    }

    #[test]
    fn non_ascii_vin_is_rejected() {
        let mut link = ScriptedLink::with_replies(&[&[0x62, 0xF1, 0x90, 0xC3, 0xA9]]);
        assert_eq!(
            read_vin(&mut link, Timing::default()),
            Err(CoreError::Protocol {
                what: "VIN is not 17 printable ASCII characters",
            })
        );
    }

    #[test]
    fn vin_with_trailing_nul_padding_is_read_without_the_padding() {
        let mut reply = vec![0x62, 0xF1, 0x90];
        reply.extend_from_slice(VIN);
        reply.extend_from_slice(&[0x00, 0x00, 0x00]);
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert_eq!(
            read_vin(&mut link, Timing::default()),
            Ok(String::from_utf8(VIN.to_vec()).expect("ascii"))
        );
    }

    #[test]
    fn vin_must_be_exactly_seventeen_characters() {
        for vin in [&VIN[..16], &b"WVWZZZ1KZAW0000012"[..]] {
            let mut reply = vec![0x62, 0xF1, 0x90];
            reply.extend_from_slice(vin);
            let mut link = ScriptedLink::with_replies(&[&reply]);
            assert!(
                matches!(
                    read_vin(&mut link, Timing::default()),
                    Err(CoreError::Protocol { .. })
                ),
                "{} bytes",
                vin.len()
            );
        }
    }

    #[test]
    fn vin_with_a_control_character_or_space_is_rejected() {
        for bad in [b'\t', b' ', 0x7F] {
            let mut vin = VIN.to_vec();
            vin[5] = bad;
            let mut reply = vec![0x62, 0xF1, 0x90];
            reply.extend_from_slice(&vin);
            let mut link = ScriptedLink::with_replies(&[&reply]);
            assert!(
                matches!(
                    read_vin(&mut link, Timing::default()),
                    Err(CoreError::Protocol { .. })
                ),
                "byte {bad:#04x}"
            );
        }
    }

    #[test]
    fn session_reply_with_trailing_bytes_is_rejected() {
        let mut link = ScriptedLink::with_replies(&[&[0x50, 0x03, 0x00, 0x32, 0x01, 0xF4, 0x00]]);
        assert!(matches!(
            diagnostic_session_control(&mut link, Timing::default(), Session::Extended),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn read_identification_parses_the_reply_and_sends_only_the_read_request() {
        let reply = identification_reply(PART_NUMBER);
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert_eq!(
            read_identification(&mut link, Timing::default(), 0xF189),
            Ok(String::from("ABC1234567"))
        );
        assert_eq!(link.sent, vec![vec![0x22, 0xF1, 0x89]]);
    }

    #[test]
    fn read_identification_trims_only_trailing_padding() {
        let reply = identification_reply(b"ABC1234567\0\0 \0");
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert_eq!(
            read_identification(&mut link, Timing::default(), 0xF189),
            Ok(String::from("ABC1234567"))
        );
    }

    #[test]
    fn read_identification_propagates_a_negative_response() {
        let mut link = ScriptedLink::with_replies(&[&[0x7F, 0x22, 0x31]]);
        assert_eq!(
            read_identification(&mut link, Timing::default(), 0xF189),
            Err(CoreError::NegativeResponse {
                service: 0x22,
                code: 0x31,
            })
        );
    }

    #[test]
    fn read_identification_waits_through_a_pending_response() {
        let reply = identification_reply(PART_NUMBER);
        let mut link = ScriptedLink::with_replies(&[&[0x7F, 0x22, 0x78], &reply[..]]);
        assert_eq!(
            read_identification(&mut link, Timing::default(), 0xF189),
            Ok(String::from("ABC1234567"))
        );
        assert_eq!(link.sent, vec![vec![0x22, 0xF1, 0x89]]);
    }

    #[test]
    fn read_identification_refuses_a_did_echo_mismatch() {
        let mut reply = identification_reply(PART_NUMBER);
        reply[2] = 0x8A;
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert!(matches!(
            read_identification(&mut link, Timing::default(), 0xF189),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn read_identification_refuses_an_empty_value() {
        for data in [&b""[..], &b"\0\0 "[..]] {
            let reply = identification_reply(data);
            let mut link = ScriptedLink::with_replies(&[&reply]);
            assert_eq!(
                read_identification(&mut link, Timing::default(), 0xF189),
                Err(CoreError::Protocol {
                    what: "identification is empty",
                }),
                "data {data:?}"
            );
        }
    }

    #[test]
    fn read_identification_refuses_all_ff() {
        let reply = identification_reply(&[0xFF; 10]);
        let mut link = ScriptedLink::with_replies(&[&reply]);
        assert_eq!(
            read_identification(&mut link, Timing::default(), 0xF189),
            Err(CoreError::Protocol {
                what: "identification is all 0xFF",
            })
        );
    }

    #[test]
    fn read_identification_refuses_a_non_printable_byte() {
        // Interior NUL, tab, space (refused by design), DEL and a non-ASCII lead byte.
        for bad in [0x00, 0x09, b' ', 0x7F, 0xC3] {
            let mut data = PART_NUMBER.to_vec();
            data[3] = bad;
            let reply = identification_reply(&data);
            let mut link = ScriptedLink::with_replies(&[&reply]);
            assert_eq!(
                read_identification(&mut link, Timing::default(), 0xF189),
                Err(CoreError::Protocol {
                    what: "identification is not printable ASCII",
                }),
                "byte {bad:#04x}"
            );
        }
    }

    #[test]
    fn standard_identifiers_match_annex_c() {
        assert_eq!(DID_ACTIVE_DIAGNOSTIC_SESSION, 0xF186);
        assert_eq!(DID_VEHICLE_IDENTIFICATION_NUMBER, 0xF190);
        assert_eq!(DID_ECU_SERIAL_NUMBER, 0xF18C);
        assert_eq!(DID_ECU_SOFTWARE_VERSION, 0xF195);
    }

    #[test]
    fn write_class_services_are_absent() {
        // Services that change the ECU or its state. None may be sent from this module.
        const WRITE_CLASS: [u8; 12] = [
            0x11, 0x14, 0x2E, 0x2F, 0x31, 0x27, 0x34, 0x36, 0x37, 0x85, 0x28, 0x02,
        ];
        const READ_ONLY_SIDS: [u8; 4] = [
            SID_DIAGNOSTIC_SESSION_CONTROL,
            SID_READ_DTC_INFORMATION,
            SID_READ_DATA_BY_IDENTIFIER,
            SID_TESTER_PRESENT,
        ];

        let timing = Timing::default();
        let mut sent: Vec<Vec<u8>> = Vec::new();

        let mut link = ScriptedLink::with_replies(&[&[0x7E, 0x00]]);
        tester_present(&mut link, timing).expect("tester present");
        sent.append(&mut link.sent);

        for (session, reply) in [
            (Session::Default, [0x50, 0x01, 0x00, 0x32, 0x01, 0xF4]),
            (Session::Extended, [0x50, 0x03, 0x00, 0x32, 0x01, 0xF4]),
        ] {
            let mut link = ScriptedLink::with_replies(&[&reply]);
            diagnostic_session_control(&mut link, timing, session).expect("session");
            sent.append(&mut link.sent);
        }

        let mut link = ScriptedLink::with_replies(&[&[0x62, 0xF1, 0x86, 0x01]]);
        read_data_by_identifier(&mut link, timing, DID_ACTIVE_DIAGNOSTIC_SESSION).expect("did");
        sent.append(&mut link.sent);

        let mut link = ScriptedLink::with_replies(&[&[0x59, 0x02, 0xFF]]);
        read_dtc_by_status_mask(&mut link, timing, 0xFF).expect("dtc");
        sent.append(&mut link.sent);

        let mut vin_reply = vec![0x62, 0xF1, 0x90];
        vin_reply.extend_from_slice(VIN);
        let mut link = ScriptedLink::with_replies(&[&vin_reply]);
        read_vin(&mut link, timing).expect("vin");
        sent.append(&mut link.sent);

        let identification = identification_reply(PART_NUMBER);
        let mut link = ScriptedLink::with_replies(&[&identification]);
        read_identification(&mut link, timing, 0xF189).expect("identification");
        sent.append(&mut link.sent);

        assert_eq!(sent.len(), 7);
        for message in &sent {
            let service = message[0];
            assert!(
                READ_ONLY_SIDS.contains(&service),
                "unexpected service {service:#04x}"
            );
            assert!(!WRITE_CLASS.contains(&service));
            if service == SID_DIAGNOSTIC_SESSION_CONTROL {
                assert!(
                    matches!(message.get(1), Some(0x01) | Some(0x03)),
                    "only the default and extended sessions may be requested"
                );
            }
        }
    }
}
