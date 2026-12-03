// SPDX-License-Identifier: GPL-3.0-only
//! KWP2000 (ISO 14230-3): typed read-only services.
//!
//! Every request is built here, and every positive reply is checked for the
//! response identifier (service + 0x40) and for the echoed parameter where the
//! service has one. A mismatch is `CoreError::Protocol`. Negative responses (`0x7F`)
//! reach the caller as `CoreError::NegativeResponse` from `exchange`, so they are not
//! checked again here.
//!
//! Write-class services (ClearDiagnosticInformation, InputOutputControl by local and
//! common identifier, RoutineControl, WriteDataByLocalIdentifier, SecurityAccess,
//! ECUReset, RequestDownload, TransferData, RequestTransferExit) and every programming
//! session are absent from this module (architecture AD-5). They return in Phase 7
//! behind `Authorized<T>`. There is no generic "send any service" function.
//!
//! StartCommunication is the fast-init request. The transport sends it on the K-Line
//! (ISO 14230-2) and returns the key bytes, which `parse_start_communication_response`
//! checks. It does not go through `MessageLink`.

use opencardev_core::CoreError;
use opencardev_link::MessageLink;

use crate::exchange::{Timing, exchange};

/// StartCommunication (fast init request).
pub const SID_START_COMMUNICATION: u8 = 0x81;
/// StartDiagnosticSession (DiagnosticSessionControl).
pub const SID_START_DIAGNOSTIC_SESSION: u8 = 0x10;
/// ReadDiagnosticTroubleCodes.
pub const SID_READ_DIAGNOSTIC_TROUBLE_CODES: u8 = 0x13;
/// ReadStatusOfDiagnosticTroubleCodes.
pub const SID_READ_STATUS_OF_DTCS: u8 = 0x17;
/// ReadDiagnosticTroubleCodesByStatus.
pub const SID_READ_DTC_BY_STATUS: u8 = 0x18;
/// ReadEcuIdentification.
pub const SID_READ_ECU_IDENTIFICATION: u8 = 0x1A;
/// ReadDataByLocalIdentifier.
pub const SID_READ_DATA_BY_LOCAL_ID: u8 = 0x21;
/// TesterPresent, defined once in `exchange` and kept at this path for callers.
pub use crate::exchange::SID_TESTER_PRESENT;

/// Added to a request's service identifier to make the positive response identifier.
const POSITIVE_OFFSET: u8 = 0x40;

/// TesterPresent sub-function that asks the ECU to reply. VERIFY: the KWP2000
/// responseRequired value in ISO 14230-3 is 0x01 as used here, but this was not
/// checked against the standard text.
const RESPONSE_REQUIRED: u8 = 0x01;

/// The standard (non-programming) diagnostic session for StartDiagnosticSession.
/// VERIFY: 0x81 is the value commonly used for the normal KWP2000 session
/// ("initiate diagnostic operation"). It was not checked against ISO 14230-3 text.
pub const STANDARD_SESSION: u8 = 0x81;

/// The DTC group high byte for ReadDiagnosticTroubleCodesByStatus that selects all
/// groups. VERIFY: the request layout `18 <status> FF 00` is common in KWP2000
/// tools but was not checked against ISO 14230-3 text. Only the status byte is
/// caller-chosen.
const ALL_DTC_GROUPS_HIGH: u8 = 0xFF;
const ALL_DTC_GROUPS_LOW: u8 = 0x00;

/// The two key bytes the ECU returns in its StartCommunication reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBytes {
    pub key1: u8,
    pub key2: u8,
}

/// The StartCommunication request for fast init. The transport sends it with its
/// own K-Line header.
pub fn start_communication_request() -> [u8; 1] {
    [SID_START_COMMUNICATION]
}

/// Reads the key bytes from a StartCommunication positive response (`C1 KB1 KB2`).
/// The reply has no address byte. VERIFY against the ISO 14230-2 fast-init section.
/// The exact length is checked, as the CLI's fast-init parser does, so an
/// unexpected extra byte is refused rather than silently ignored.
pub fn parse_start_communication_response(reply: &[u8]) -> Result<KeyBytes, CoreError> {
    check_positive(reply, SID_START_COMMUNICATION)?;
    match reply {
        [_, key1, key2] => Ok(KeyBytes {
            key1: *key1,
            key2: *key2,
        }),
        _ => Err(CoreError::Protocol {
            what: "StartCommunication response is not three bytes",
        }),
    }
}

/// TesterPresent with a reply required. Replies `0x7E`.
pub fn tester_present(link: &mut dyn MessageLink, timing: Timing) -> Result<(), CoreError> {
    let reply = exchange(link, &tester_present_request(), timing)?;
    check_positive(&reply, SID_TESTER_PRESENT)
}

/// Opens the standard diagnostic session. The reply echoes the session.
pub fn start_diagnostic_session(
    link: &mut dyn MessageLink,
    timing: Timing,
) -> Result<(), CoreError> {
    let reply = exchange(link, &start_diagnostic_session_request(), timing)?;
    check_positive(&reply, SID_START_DIAGNOSTIC_SESSION)?;
    check_echo(
        &reply,
        STANDARD_SESSION,
        "StartDiagnosticSession reply does not echo the session",
    )
}

/// ReadEcuIdentification for `option`. Returns the data after the option echo.
pub fn read_ecu_identification(
    link: &mut dyn MessageLink,
    timing: Timing,
    option: u8,
) -> Result<Vec<u8>, CoreError> {
    let reply = exchange(link, &read_ecu_identification_request(option), timing)?;
    check_positive(&reply, SID_READ_ECU_IDENTIFICATION)?;
    check_echo(
        &reply,
        option,
        "ReadEcuIdentification reply does not echo the option",
    )?;
    Ok(reply[2..].to_vec())
}

/// ReadDataByLocalIdentifier for `local_id`. Returns the data after the identifier
/// echo.
pub fn read_data_by_local_identifier(
    link: &mut dyn MessageLink,
    timing: Timing,
    local_id: u8,
) -> Result<Vec<u8>, CoreError> {
    let reply = exchange(
        link,
        &read_data_by_local_identifier_request(local_id),
        timing,
    )?;
    check_positive(&reply, SID_READ_DATA_BY_LOCAL_ID)?;
    check_echo(
        &reply,
        local_id,
        "ReadDataByLocalIdentifier reply does not echo the identifier",
    )?;
    Ok(reply[2..].to_vec())
}

/// ReadDiagnosticTroubleCodesByStatus for all DTC groups with `status`. Returns the
/// reply after the response identifier as raw bytes. The record layout, including
/// any count byte, is not interpreted here.
pub fn read_dtc_by_status(
    link: &mut dyn MessageLink,
    timing: Timing,
    status: u8,
) -> Result<Vec<u8>, CoreError> {
    let reply = exchange(link, &read_dtc_by_status_request(status), timing)?;
    check_positive(&reply, SID_READ_DTC_BY_STATUS)?;
    Ok(reply[1..].to_vec())
}

/// ReadDiagnosticTroubleCodes. Returns the reply after the response identifier as
/// raw bytes.
pub fn read_dtcs(link: &mut dyn MessageLink, timing: Timing) -> Result<Vec<u8>, CoreError> {
    let reply = exchange(link, &read_dtcs_request(), timing)?;
    check_positive(&reply, SID_READ_DIAGNOSTIC_TROUBLE_CODES)?;
    Ok(reply[1..].to_vec())
}

/// ReadStatusOfDiagnosticTroubleCodes. Returns the reply after the response
/// identifier as raw bytes.
pub fn read_status_of_dtcs(
    link: &mut dyn MessageLink,
    timing: Timing,
) -> Result<Vec<u8>, CoreError> {
    let reply = exchange(link, &read_status_of_dtcs_request(), timing)?;
    check_positive(&reply, SID_READ_STATUS_OF_DTCS)?;
    Ok(reply[1..].to_vec())
}

fn tester_present_request() -> [u8; 2] {
    [SID_TESTER_PRESENT, RESPONSE_REQUIRED]
}

fn start_diagnostic_session_request() -> [u8; 2] {
    [SID_START_DIAGNOSTIC_SESSION, STANDARD_SESSION]
}

fn read_ecu_identification_request(option: u8) -> [u8; 2] {
    [SID_READ_ECU_IDENTIFICATION, option]
}

fn read_data_by_local_identifier_request(local_id: u8) -> [u8; 2] {
    [SID_READ_DATA_BY_LOCAL_ID, local_id]
}

fn read_dtc_by_status_request(status: u8) -> [u8; 4] {
    [
        SID_READ_DTC_BY_STATUS,
        status,
        ALL_DTC_GROUPS_HIGH,
        ALL_DTC_GROUPS_LOW,
    ]
}

fn read_dtcs_request() -> [u8; 1] {
    [SID_READ_DIAGNOSTIC_TROUBLE_CODES]
}

fn read_status_of_dtcs_request() -> [u8; 1] {
    [SID_READ_STATUS_OF_DTCS]
}

/// Checks the response identifier of a positive reply. The check is repeated after
/// `exchange`, which already returns only positive replies, so each service's own
/// rule stays visible here.
fn check_positive(reply: &[u8], service: u8) -> Result<(), CoreError> {
    if reply.first() == Some(&service.wrapping_add(POSITIVE_OFFSET)) {
        Ok(())
    } else {
        Err(CoreError::Protocol {
            what: "positive response identifier does not match the request",
        })
    }
}

/// Checks that the reply echoes `parameter` in its second byte. A reply too short to
/// carry the echo fails the same check.
fn check_echo(reply: &[u8], parameter: u8, what: &'static str) -> Result<(), CoreError> {
    if reply.get(1) == Some(&parameter) {
        Ok(())
    } else {
        Err(CoreError::Protocol { what })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::exchange::testing::ScriptedLink;

    /// Runs one public call against a fresh scripted link and returns the first byte
    /// of the request it sent.
    fn sent_first_byte(
        call: impl FnOnce(&mut ScriptedLink) -> Result<(), CoreError>,
        replies: &[&[u8]],
    ) -> u8 {
        let mut link = ScriptedLink::with_replies(replies);
        call(&mut link).expect("scripted call succeeds");
        link.sent[0][0]
    }

    fn quick() -> Timing {
        Timing {
            p2: Duration::from_millis(10),
            p2_star: Duration::from_millis(10),
            max_pending: 2,
        }
    }

    #[test]
    fn start_communication_request_is_0x81() {
        assert_eq!(start_communication_request(), [0x81]);
    }

    #[test]
    fn start_communication_key_bytes_are_parsed() {
        assert_eq!(
            parse_start_communication_response(&[0xC1, 0xEF, 0x8F]),
            Ok(KeyBytes {
                key1: 0xEF,
                key2: 0x8F,
            })
        );
    }

    #[test]
    fn start_communication_rejects_wrong_identifier_and_wrong_length() {
        assert!(matches!(
            parse_start_communication_response(&[0x81, 0xEF, 0x8F]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse_start_communication_response(&[0xC1, 0xEF]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse_start_communication_response(&[0xC1, 0xEF, 0x8F, 0x00]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse_start_communication_response(&[]),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn tester_present_sends_response_required_and_accepts_0x7e() {
        let mut link = ScriptedLink::with_replies(&[&[0x7E]]);
        assert_eq!(tester_present(&mut link, quick()), Ok(()));
        assert_eq!(link.sent, vec![vec![0x3E, 0x01]]);
    }

    #[test]
    fn tester_present_waits_through_response_pending() {
        let mut link = ScriptedLink::with_replies(&[&[0x7F, 0x3E, 0x78], &[0x7E]]);
        assert_eq!(tester_present(&mut link, quick()), Ok(()));
    }

    #[test]
    fn start_diagnostic_session_sends_standard_session_and_accepts_echo() {
        let mut link = ScriptedLink::with_replies(&[&[0x50, 0x81]]);
        assert_eq!(start_diagnostic_session(&mut link, quick()), Ok(()));
        assert_eq!(link.sent, vec![vec![0x10, 0x81]]);
    }

    #[test]
    fn start_diagnostic_session_rejects_session_echo_mismatch() {
        let mut link = ScriptedLink::with_replies(&[&[0x50, 0x82]]);
        assert!(matches!(
            start_diagnostic_session(&mut link, quick()),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn start_diagnostic_session_rejects_a_reply_without_the_echo() {
        let mut link = ScriptedLink::with_replies(&[&[0x50]]);
        assert!(matches!(
            start_diagnostic_session(&mut link, quick()),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn read_ecu_identification_sends_option_and_returns_data() {
        let mut link = ScriptedLink::with_replies(&[&[0x5A, 0x80, b'A', b'B']]);
        assert_eq!(
            read_ecu_identification(&mut link, quick(), 0x80),
            Ok(vec![b'A', b'B'])
        );
        assert_eq!(link.sent, vec![vec![0x1A, 0x80]]);
    }

    #[test]
    fn read_ecu_identification_rejects_echo_mismatch_and_short_reply() {
        let mut link = ScriptedLink::with_replies(&[&[0x5A, 0x81, 0x00]]);
        assert!(matches!(
            read_ecu_identification(&mut link, quick(), 0x80),
            Err(CoreError::Protocol { .. })
        ));
        let mut link = ScriptedLink::with_replies(&[&[0x5A]]);
        assert!(matches!(
            read_ecu_identification(&mut link, quick(), 0x80),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn read_data_by_local_identifier_sends_local_id_and_returns_data() {
        let mut link = ScriptedLink::with_replies(&[&[0x61, 0x01, 0x12, 0x34]]);
        assert_eq!(
            read_data_by_local_identifier(&mut link, quick(), 0x01),
            Ok(vec![0x12, 0x34])
        );
        assert_eq!(link.sent, vec![vec![0x21, 0x01]]);
    }

    #[test]
    fn read_data_by_local_identifier_rejects_echo_mismatch_and_short_reply() {
        let mut link = ScriptedLink::with_replies(&[&[0x61, 0x02, 0x00]]);
        assert!(matches!(
            read_data_by_local_identifier(&mut link, quick(), 0x01),
            Err(CoreError::Protocol { .. })
        ));
        let mut link = ScriptedLink::with_replies(&[&[0x61]]);
        assert!(matches!(
            read_data_by_local_identifier(&mut link, quick(), 0x01),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn read_data_by_local_identifier_maps_negative_response() {
        let mut link = ScriptedLink::with_replies(&[&[0x7F, 0x21, 0x12]]);
        assert_eq!(
            read_data_by_local_identifier(&mut link, quick(), 0x01),
            Err(CoreError::NegativeResponse {
                service: 0x21,
                code: 0x12,
            })
        );
    }

    #[test]
    fn read_dtc_by_status_sends_status_with_all_groups_and_returns_raw_records() {
        let mut link = ScriptedLink::with_replies(&[&[0x58, 0x01, 0x01, 0x33, 0x20]]);
        assert_eq!(
            read_dtc_by_status(&mut link, quick(), 0x02),
            Ok(vec![0x01, 0x01, 0x33, 0x20])
        );
        assert_eq!(link.sent, vec![vec![0x18, 0x02, 0xFF, 0x00]]);
    }

    #[test]
    fn read_dtcs_sends_0x13_and_returns_raw_data() {
        let mut link = ScriptedLink::with_replies(&[&[0x53, 0x00]]);
        assert_eq!(read_dtcs(&mut link, quick()), Ok(vec![0x00]));
        assert_eq!(link.sent, vec![vec![0x13]]);
    }

    #[test]
    fn read_dtcs_accepts_a_bare_positive_response() {
        let mut link = ScriptedLink::with_replies(&[&[0x53]]);
        assert_eq!(read_dtcs(&mut link, quick()), Ok(Vec::new()));
    }

    #[test]
    fn read_status_of_dtcs_sends_0x17_and_returns_raw_data() {
        let mut link = ScriptedLink::with_replies(&[&[0x57, 0x02]]);
        assert_eq!(read_status_of_dtcs(&mut link, quick()), Ok(vec![0x02]));
        assert_eq!(link.sent, vec![vec![0x17]]);
    }

    #[test]
    fn negative_response_maps_to_typed_error_without_extra_checks() {
        let mut link = ScriptedLink::with_replies(&[&[0x7F, 0x13, 0x12]]);
        assert_eq!(
            read_dtcs(&mut link, quick()),
            Err(CoreError::NegativeResponse {
                service: 0x13,
                code: 0x12,
            })
        );
    }

    #[test]
    fn every_public_request_starts_with_a_read_only_service() {
        const READ_ONLY: [u8; 8] = [0x3E, 0x10, 0x1A, 0x21, 0x13, 0x18, 0x17, 0x81];

        let first_bytes = [
            start_communication_request()[0],
            sent_first_byte(|link| tester_present(link, quick()).map(|_| ()), &[&[0x7E]]),
            sent_first_byte(
                |link| start_diagnostic_session(link, quick()),
                &[&[0x50, 0x81]],
            ),
            sent_first_byte(
                |link| read_ecu_identification(link, quick(), 0x80).map(|_| ()),
                &[&[0x5A, 0x80]],
            ),
            sent_first_byte(
                |link| read_data_by_local_identifier(link, quick(), 0x01).map(|_| ()),
                &[&[0x61, 0x01]],
            ),
            sent_first_byte(
                |link| read_dtc_by_status(link, quick(), 0x00).map(|_| ()),
                &[&[0x58]],
            ),
            sent_first_byte(|link| read_dtcs(link, quick()).map(|_| ()), &[&[0x53]]),
            sent_first_byte(
                |link| read_status_of_dtcs(link, quick()).map(|_| ()),
                &[&[0x57]],
            ),
        ];

        for first in first_bytes {
            assert!(
                READ_ONLY.contains(&first),
                "request starts with 0x{first:02X}, which is not on the read-only list"
            );
        }
    }
}
