// SPDX-License-Identifier: GPL-3.0-only
use opencardev_elm327::EcuProbe;
use opencardev_services::uds::TesterPresentReply;

use crate::failure::{ErrorView, describe_view};
use crate::input::EcuIdPair;
use crate::message::Locale;

/// The first two sentences of the send dialogs that may start the adapter's AUTO protocol
/// search.
pub const AUTO_SEARCH_NOTICE: &str = "Read-only. If the adapter has not found the vehicle's \
protocol yet, it first searches the bus for it (AUTO), which can put its own traffic on the bus.";

/// What a physical request (Find ECUs, Read DID) sends first on an ELM327 link: the link lets the
/// adapter find the bus with a mode 01 request, so an ECU that ignores the request is silent and
/// not a failed search (`Elm327Link::find_protocol`).
pub const PROTOCOL_PROBE_NOTICE: &str =
    "OBD mode 01 PID 00 (supported PIDs, a read-only request) once, to find the protocol,";

/// A CAN ID as every surface shows it, for example `0x7E8`.
pub fn ecu_id(id: u32) -> String {
    format!("0x{id:X}")
}

/// One request and reply pair as the CLI plan and the dialogs show it.
pub fn ecu_pair_line(request_id: u32, response_id: u32) -> String {
    format!(
        "request {}, reply {}",
        ecu_id(request_id),
        ecu_id(response_id)
    )
}

/// The sentence the confirmation dialog shows before a ReadDataByIdentifier is sent.
pub fn describe_read_did(request_id: u32, response_id: u32, did: u16) -> String {
    format!(
        "{AUTO_SEARCH_NOTICE} It then sends {PROTOCOL_PROBE_NOTICE} and transmits \
ReadDataByIdentifier 0x22 {did:04X}, a diagnostic read, not a write service, to ECU {} (reply {}).",
        ecu_id(request_id),
        ecu_id(response_id)
    )
}

/// The sentence the confirmation dialog shows before TesterPresent probes the listed IDs.
pub fn describe_find_ecus(pairs: &[EcuIdPair]) -> String {
    let listed: Vec<String> = pairs
        .iter()
        .map(|pair| {
            format!(
                "{} (reply {})",
                ecu_id(pair.request_id),
                ecu_id(pair.response_id)
            )
        })
        .collect();
    format!(
        "{AUTO_SEARCH_NOTICE} It then sends {PROTOCOL_PROBE_NOTICE} and transmits TesterPresent \
(0x3E 00), a diagnostic request, not a write service, to each listed request ID: {}.",
        listed.join(", ")
    )
}

/// The sentence the confirmation dialog shows before the adapter is switched to J2534 mode.
pub fn describe_j2534_read(request_id: u32, response_id: u32, timeout_ms: u32) -> String {
    format!(
        "Listen-only, read-only. The adapter is switched to J2534 mode and listens for CAN \
messages for up to {timeout_ms} ms (request ID {}, reply ID {}). Nothing is transmitted on the \
bus. The adapter returns to ELM327 mode when the USB connection closes.",
        ecu_id(request_id),
        ecu_id(response_id)
    )
}

/// One line of a TesterPresent scan: what the ECU at `request_id` did.
pub fn describe_tester_present(
    request_id: u32,
    response_id: u32,
    reply: TesterPresentReply,
) -> String {
    let request = format!("request {}", ecu_id(request_id));
    let response = ecu_id(response_id);
    match reply {
        TesterPresentReply::Answered => format!("{request}: answered at response {response}"),
        TesterPresentReply::Refused(code) => format!(
            "{request}: answered at response {response} with a negative response (code 0x{code:02X})"
        ),
        TesterPresentReply::Malformed(what) => {
            describe_tester_present_malformed(request_id, response_id, what)
        }
        TesterPresentReply::Silent => format!("{request}: no reply"),
    }
}

/// The line for a reply that did not match the protocol, for a caller that holds the reason
/// as owned text.
pub fn describe_tester_present_malformed(request_id: u32, response_id: u32, what: &str) -> String {
    format!(
        "request {}: reply on {} was malformed ({what})",
        ecu_id(request_id),
        ecu_id(response_id)
    )
}

/// The line for an ECU that could not be checked at all (a timeout, an adapter error, a lost
/// link), which is not the same as one that stayed silent.
pub fn describe_tester_present_failure(
    request_id: u32,
    failure: ErrorView<'_>,
    locale: Locale,
) -> String {
    format!(
        "request {}: not checked, {}",
        ecu_id(request_id),
        describe_view(failure, locale)
    )
}

/// What checking one candidate ECU found, as a frontend holds it: the shared reply, a reply
/// whose reason it owns as text (the Android records), or why the ECU could not be checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EcuCheck<'a> {
    Answered,
    Refused(u8),
    Malformed(&'a str),
    Silent,
    NotChecked(ErrorView<'a>),
}

impl EcuCheck<'_> {
    /// Whether an ECU is there: it answered or refused the request. A malformed reply, a silent
    /// ECU and an ECU that could not be checked are not counted.
    pub fn responded(&self) -> bool {
        matches!(self, Self::Answered | Self::Refused(_))
    }
}

impl<'a> From<&'a EcuProbe> for EcuCheck<'a> {
    fn from(probe: &'a EcuProbe) -> Self {
        if let Some(error) = &probe.failure {
            return Self::NotChecked(ErrorView::from(error));
        }
        match probe.reply {
            TesterPresentReply::Answered => Self::Answered,
            TesterPresentReply::Refused(code) => Self::Refused(code),
            TesterPresentReply::Malformed(what) => Self::Malformed(what),
            TesterPresentReply::Silent => Self::Silent,
        }
    }
}

/// One result line of a find-ECUs list, worded as the CLI words a scan line: what the ECU did,
/// or why it was not checked.
pub fn describe_ecu_check(
    request_id: u32,
    response_id: u32,
    check: EcuCheck<'_>,
    locale: Locale,
) -> String {
    let reply = match check {
        EcuCheck::NotChecked(view) => {
            return describe_tester_present_failure(request_id, view, locale);
        }
        EcuCheck::Malformed(what) => {
            return describe_tester_present_malformed(request_id, response_id, what);
        }
        EcuCheck::Answered => TesterPresentReply::Answered,
        EcuCheck::Refused(code) => TesterPresentReply::Refused(code),
        EcuCheck::Silent => TesterPresentReply::Silent,
    };
    describe_tester_present(request_id, response_id, reply)
}

/// The result lines of a find-ECUs call: one per candidate, then the summary.
pub fn find_ecus_lines(probes: &[EcuProbe], locale: Locale) -> Vec<String> {
    let mut lines: Vec<String> = probes
        .iter()
        .map(|probe| describe_ecu_check(probe.request_id, probe.response_id, probe.into(), locale))
        .collect();
    let answered = probes.iter().filter(|probe| probe.responded()).count();
    lines.push(describe_scan_summary(answered, probes.len()));
    lines
}

/// The closing line of a TesterPresent scan.
pub fn describe_scan_summary(answered: usize, total: usize) -> String {
    format!("{answered} of {total} ECUs answered.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_find_ecus_list_has_a_line_per_candidate_and_a_summary() {
        use opencardev_core::CoreError;
        let probes = [
            EcuProbe {
                request_id: 0x7E0,
                response_id: 0x7E8,
                reply: TesterPresentReply::Refused(0x12),
                failure: None,
            },
            EcuProbe {
                request_id: 0x7E1,
                response_id: 0x7E9,
                reply: TesterPresentReply::Silent,
                failure: None,
            },
            EcuProbe {
                request_id: 0x7E2,
                response_id: 0x7EA,
                reply: TesterPresentReply::Silent,
                failure: Some(CoreError::Timeout),
            },
        ];

        assert_eq!(
            find_ecus_lines(&probes, Locale::default()),
            [
                "request 0x7E0: answered at response 0x7E8 with a negative response (code 0x12)",
                "request 0x7E1: no reply",
                "request 0x7E2: not checked, timed out waiting for a reply. Next: check the connection, then run Test adapter",
                "1 of 3 ECUs answered."
            ]
        );
        assert!(EcuCheck::Answered.responded());
        assert!(!EcuCheck::Malformed("x").responded());
    }

    #[test]
    fn each_tester_present_result_has_its_own_line() {
        let line = |reply| describe_tester_present(0x7E0, 0x7E8, reply);
        assert_eq!(
            line(TesterPresentReply::Answered),
            "request 0x7E0: answered at response 0x7E8"
        );
        assert_eq!(
            line(TesterPresentReply::Refused(0x12)),
            "request 0x7E0: answered at response 0x7E8 with a negative response (code 0x12)"
        );
        assert_eq!(
            line(TesterPresentReply::Malformed("short positive response")),
            "request 0x7E0: reply on 0x7E8 was malformed (short positive response)"
        );
        assert_eq!(line(TesterPresentReply::Silent), "request 0x7E0: no reply");
        assert_eq!(describe_scan_summary(1, 3), "1 of 3 ECUs answered.");
    }

    #[test]
    fn an_ecu_that_could_not_be_checked_says_why() {
        assert_eq!(
            describe_tester_present_failure(0x7E1, ErrorView::Timeout, Locale::default()),
            "request 0x7E1: not checked, timed out waiting for a reply. Next: check the connection, then run Test adapter"
        );
    }

    #[test]
    fn ids_show_with_0x_and_no_padding() {
        assert_eq!(ecu_id(0x7E8), "0x7E8");
        assert_eq!(ecu_id(0x18), "0x18");
        assert_eq!(ecu_pair_line(0x7E0, 0x7E8), "request 0x7E0, reply 0x7E8");
    }

    #[test]
    fn the_read_did_dialog_names_the_service_the_did_and_both_ids() {
        let text = describe_read_did(0x7E0, 0x7E8, 0xF190);
        assert!(text.starts_with(AUTO_SEARCH_NOTICE), "{text}");
        assert_eq!(
            text.strip_prefix(AUTO_SEARCH_NOTICE).unwrap(),
            " It then sends OBD mode 01 PID 00 (supported PIDs, a read-only request) once, to find \
the protocol, and transmits ReadDataByIdentifier 0x22 F190, a diagnostic read, not a write \
service, to ECU 0x7E0 (reply 0x7E8)."
        );
    }

    #[test]
    fn the_find_ecus_dialog_lists_every_pair() {
        let text = describe_find_ecus(&[
            EcuIdPair {
                request_id: 0x7E0,
                response_id: 0x7E8,
            },
            EcuIdPair {
                request_id: 0x18,
                response_id: 0x19,
            },
        ]);
        assert!(
            text.contains(
                "It then sends OBD mode 01 PID 00 (supported PIDs, a read-only request) once, to \
find the protocol, and transmits TesterPresent (0x3E 00)"
            ),
            "{text}"
        );
        assert!(text.contains("not a write service"), "{text}");
        assert!(
            text.ends_with("to each listed request ID: 0x7E0 (reply 0x7E8), 0x18 (reply 0x19)."),
            "{text}"
        );
    }

    #[test]
    fn the_j2534_dialog_says_nothing_is_transmitted() {
        let text = describe_j2534_read(0x7E0, 0x7E8, 2000);
        assert_eq!(
            text,
            "Listen-only, read-only. The adapter is switched to J2534 mode and listens for CAN \
messages for up to 2000 ms (request ID 0x7E0, reply ID 0x7E8). Nothing is transmitted on the \
bus. The adapter returns to ELM327 mode when the USB connection closes."
        );
    }
}
