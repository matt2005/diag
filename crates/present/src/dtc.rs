// SPDX-License-Identifier: GPL-3.0-only
use crate::failure::{ErrorView, describe_view};
use crate::message::Locale;
use crate::requests::{AUTO_SEARCH_NOTICE, ecu_id};

pub use opencardev_services::obd::DtcList;
use opencardev_services::obd::EcuDtcs;

/// The list name and OBD mode the buttons, dialog and result use.
pub fn dtc_list_label(list: DtcList) -> &'static str {
    match list {
        DtcList::Stored => "stored (mode 03)",
        DtcList::Pending => "pending (mode 07)",
        DtcList::Permanent => "permanent (mode 0A)",
    }
}

/// The heading of a DTC result.
pub fn dtc_result_title(list: DtcList) -> String {
    format!("Trouble codes: {}", dtc_list_label(list))
}

/// The sentence a confirmation dialog shows before anything is sent.
pub fn describe_dtc_read(list: DtcList) -> String {
    format!(
        "{AUTO_SEARCH_NOTICE} It then sends the read-only OBD request for {} trouble codes to \
every ECU. Nothing is cleared.",
        dtc_list_label(list)
    )
}

/// One ECU's trouble code answer: its codes, or why its reply was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcuCodes<'a> {
    pub id: u32,
    pub outcome: Result<&'a [String], ErrorView<'a>>,
}

/// One ECU's result line. An ECU whose reply was refused shows its failure, not "no codes":
/// an empty list always means the ECU listed none.
fn dtc_line(ecu: &EcuCodes<'_>, locale: Locale) -> String {
    let id = ecu_id(ecu.id);
    match &ecu.outcome {
        Ok([]) => format!("{id}: no codes"),
        Ok(codes) => format!("{id}: {}", codes.join(", ")),
        Err(error) => format!("{id}: not read, {}", describe_view(*error, locale)),
    }
}

/// The result lines, one per answering ECU. A silent bus is said so, not shown as empty.
pub fn dtc_result_lines(ecus: &[EcuCodes<'_>], locale: Locale) -> Vec<String> {
    if ecus.is_empty() {
        return vec!["No ECU answered".to_owned()];
    }
    ecus.iter().map(|ecu| dtc_line(ecu, locale)).collect()
}

/// The result lines for the replies of `functional_dtc_list`, as the Android screen shows them
/// (it reaches the same lines through the FFI records).
pub fn dtc_reply_lines(replies: &[EcuDtcs], locale: Locale) -> Vec<String> {
    let codes: Vec<Result<Vec<String>, ErrorView<'_>>> = replies
        .iter()
        .map(|reply| match &reply.codes {
            Ok(list) => Ok(list.iter().map(|dtc| dtc.code.clone()).collect()),
            Err(error) => Err(ErrorView::from(error)),
        })
        .collect();
    let views: Vec<EcuCodes<'_>> = replies
        .iter()
        .zip(&codes)
        .map(|(reply, outcome)| EcuCodes {
            id: reply.id,
            outcome: match outcome {
                Ok(list) => Ok(list.as_slice()),
                Err(view) => Err(*view),
            },
        })
        .collect();
    dtc_result_lines(&views, locale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(id: u32, list: &[String]) -> EcuCodes<'_> {
        EcuCodes {
            id,
            outcome: Ok(list),
        }
    }

    #[test]
    fn an_ecu_with_codes_lists_them_under_its_id() {
        let list = ["P0133".to_owned(), "P0300".to_owned()];
        assert_eq!(
            dtc_result_lines(&[codes(0x7E8, &list)], Locale::default()),
            ["0x7E8: P0133, P0300"]
        );
    }

    #[test]
    fn an_ecu_with_no_codes_says_so() {
        assert_eq!(
            dtc_result_lines(&[codes(0x7E9, &[])], Locale::default()),
            ["0x7E9: no codes"]
        );
    }

    #[test]
    fn a_refused_reply_is_not_shown_as_no_codes() {
        let ecu = EcuCodes {
            id: 0x7E8,
            outcome: Err(ErrorView::NegativeResponse {
                service: 0x03,
                code: 0x12,
            }),
        };
        assert_eq!(
            dtc_result_lines(&[ecu], Locale::default()),
            [
                "0x7E8: not read, ECU refused service 0x03 with response code 0x12 (sub-function not supported). Next: this ECU answered, so the connection works; it did not accept that request"
            ]
        );
    }

    #[test]
    fn the_result_heading_names_the_list() {
        assert_eq!(
            dtc_result_title(DtcList::Stored),
            "Trouble codes: stored (mode 03)"
        );
    }

    #[test]
    fn service_replies_give_the_same_lines_as_the_ffi_path() {
        use opencardev_core::CoreError;
        use opencardev_services::obd::Dtc;
        let replies = [
            EcuDtcs {
                id: 0x7E8,
                codes: Ok(vec![Dtc {
                    code: "P0133".to_owned(),
                }]),
            },
            EcuDtcs {
                id: 0x7E9,
                codes: Err(CoreError::NegativeResponse {
                    service: 0x03,
                    code: 0x12,
                }),
            },
        ];
        assert_eq!(
            dtc_reply_lines(&replies, Locale::default()),
            [
                "0x7E8: P0133",
                "0x7E9: not read, ECU refused service 0x03 with response code 0x12 (sub-function not supported). Next: this ECU answered, so the connection works; it did not accept that request"
            ]
        );
        assert_eq!(dtc_reply_lines(&[], Locale::default()), ["No ECU answered"]);
    }

    #[test]
    fn a_silent_bus_is_said_not_shown_as_empty() {
        assert_eq!(
            dtc_result_lines(&[], Locale::default()),
            ["No ECU answered"]
        );
    }

    #[test]
    fn one_line_per_answering_ecu() {
        let one = ["P0133".to_owned()];
        assert_eq!(
            dtc_result_lines(&[codes(0x7E8, &one), codes(0x7E9, &[])], Locale::default()),
            ["0x7E8: P0133", "0x7E9: no codes"]
        );
    }

    #[test]
    fn the_dialog_names_the_mode_and_says_nothing_is_cleared() {
        for (list, mode) in [
            (DtcList::Stored, "mode 03"),
            (DtcList::Pending, "mode 07"),
            (DtcList::Permanent, "mode 0A"),
        ] {
            let text = describe_dtc_read(list);
            assert!(text.starts_with(AUTO_SEARCH_NOTICE), "{text}");
            assert!(text.contains(mode), "{text}");
            assert!(text.ends_with("Nothing is cleared."), "{text}");
        }
    }

    #[test]
    fn the_dialog_text_is_the_one_android_showed() {
        // Byte-identical to DtcInput.kt's describeDtcRead for the stored list.
        assert_eq!(
            describe_dtc_read(DtcList::Stored),
            "Read-only. If the adapter has not found the vehicle's protocol yet, it first \
searches the bus for it (AUTO), which can put its own traffic on the bus. It then sends the \
read-only OBD request for stored (mode 03) trouble codes to every ECU. Nothing is cleared."
        );
    }
}
