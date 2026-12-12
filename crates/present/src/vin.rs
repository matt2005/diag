// SPDX-License-Identifier: GPL-3.0-only
//! Read VIN: the method names, the dialog and plan wording, and the one check and the result
//! lines every frontend ends a VIN read in. The CLI and the desktop (`opencardev-commands`) and
//! the Android crate (which cannot depend on it: it opens serial ports) call these, so one reply
//! gives one text everywhere and no method can show an unchecked VIN.

use opencardev_core::{CoreError, vin_from_reply};
use opencardev_services::obd::EcuVin;

use crate::failure::{ErrorView, failure_message};
use crate::message::{Locale, Message, VinOutcome, VinRequestKind};
use crate::plan::read_did_action;
use crate::requests::describe_read_did;
use crate::results::hex_bytes;

/// The DID that carries the VIN (ISO 14229 data identifier 0xF190).
pub const VIN_DID: u16 = 0xF190;

/// How a VIN is asked for. The tags are the ones `--method` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VinMethod {
    /// UDS ReadDataByIdentifier, DID 0xF190, to one ECU.
    Did,
    /// OBD mode 09 PID 02 to one ECU.
    Obd,
    /// OBD mode 09 PID 02 to 0x7DF: one VIN per responding ECU.
    Functional,
}

impl VinMethod {
    /// The method for its tag (`did`, `obd`, `functional`). Anything else is `None`: a method is
    /// never guessed.
    pub fn parse(tag: &str) -> Option<Self> {
        match tag {
            "did" => Some(Self::Did),
            "obd" => Some(Self::Obd),
            "functional" => Some(Self::Functional),
            _ => None,
        }
    }
}

/// The heading of a Read VIN result. It never holds the VIN: the heading is also shown for a
/// failed read.
pub fn read_vin_title(locale: Locale) -> String {
    Message::VinTitle.render(locale)
}

/// The refusal of a `--method` value that is none of the tags `VinMethod::parse` takes.
pub fn unknown_vin_method_line(given: &str, locale: Locale) -> String {
    Message::VinMethodUnknown { given }.render(locale)
}

/// The refusal of an ECU flag given with the functional method, which asks every ECU.
pub fn functional_vin_flag_line(flag: &str, locale: Locale) -> String {
    Message::VinFlagWithFunctional { flag }.render(locale)
}

/// The sentence the confirmation dialog shows before a VIN is requested over ELM327. The DID
/// method is the DID read of 0xF190 and is worded by `describe_read_did` (English only until that
/// module moves into the catalogue). The IDs are ignored by the functional method, which names
/// no ECU.
pub fn describe_read_vin(
    method: VinMethod,
    request_id: u32,
    response_id: u32,
    locale: Locale,
) -> String {
    match method {
        VinMethod::Did => describe_read_did(request_id, response_id, VIN_DID),
        VinMethod::Obd => Message::VinDialogObd {
            request_id,
            response_id,
        }
        .render(locale),
        VinMethod::Functional => Message::VinDialogFunctional.render(locale),
    }
}

/// The sentence the confirmation dialog shows before a VIN is requested over J2534. Unlike the
/// ELM327 dialog there is no protocol search: the adapter is switched to J2534 mode, the driver
/// is identified, and the request (0x22 F190 or mode 09 PID 02) is transmitted. For the
/// functional method `request_id` is the functional ID the request goes to and `response_id` is
/// ignored.
pub fn describe_read_vin_j2534(
    method: VinMethod,
    request_id: u32,
    response_id: u32,
    locale: Locale,
) -> String {
    match method {
        VinMethod::Did => Message::VinDialogJ2534Ecu {
            request: VinRequestKind::Did,
            request_id,
            response_id,
        },
        VinMethod::Obd => Message::VinDialogJ2534Ecu {
            request: VinRequestKind::Obd,
            request_id,
            response_id,
        },
        VinMethod::Functional => Message::VinDialogJ2534Functional { request_id },
    }
    .render(locale)
}

/// The action line of a VIN plan. The DID wording is the DID read's own (`read_did_action`).
pub fn read_vin_action(method: VinMethod, locale: Locale) -> String {
    match method {
        VinMethod::Did => read_did_action(VIN_DID),
        VinMethod::Obd => Message::VinPlanObd.render(locale),
        VinMethod::Functional => Message::VinPlanFunctional.render(locale),
    }
}

/// The ECU line of a plan for a functional request: every ECU that answers `request_id`.
pub fn functional_ecu_line(request_id: u32, locale: Locale) -> String {
    Message::PlanEcuFunctional { request_id }.render(locale)
}

/// The bus line of a plan over ELM327, where the adapter, not this program, finds the bus.
pub fn adapter_bus_line(locale: Locale) -> String {
    Message::PlanBusAuto.render(locale)
}

/// The VIN from the data of a reply, or the result line that says the reply is not a VIN, with
/// its bytes. The one check every VIN read ends in.
pub fn checked_vin(response_id: u32, data: &[u8], locale: Locale) -> Result<String, String> {
    vin_from_reply(data).map_err(|_| not_a_vin_line(response_id, data, locale))
}

/// The VIN from the data of a mode 09 PID 02 reply: the message count, then the VIN. Only a count
/// of 1 is read; anything else is shown as not a VIN. Checked as `checked_vin` checks it.
pub fn vin_from_obd_reply(response_id: u32, data: &[u8], locale: Locale) -> Result<String, String> {
    match data.split_first() {
        Some((&1, vin)) => checked_vin(response_id, vin, locale),
        _ => Err(not_a_vin_line(response_id, data, locale)),
    }
}

fn not_a_vin_line(response_id: u32, data: &[u8], locale: Locale) -> String {
    Message::VinNotValid {
        response_id,
        bytes_hex: &hex_bytes(data),
    }
    .render(locale)
}

/// The result lines of a functional VIN read: one per ECU that answered, its VIN or its failure,
/// then one line when the VINs differ. Every value is shown and none is chosen. No answer at all
/// is a timeout.
pub fn functional_vin_lines(results: &[EcuVin], locale: Locale) -> Result<Vec<String>, CoreError> {
    if results.is_empty() {
        return Err(CoreError::Timeout);
    }
    let mut lines: Vec<String> = results
        .iter()
        .map(|ecu| match &ecu.vin {
            Ok(vin) => Message::VinFromEcu {
                response_id: ecu.id,
                outcome: VinOutcome::Vin(vin),
            }
            .render(locale),
            Err(error) => {
                let failure = failure_message(ErrorView::from(error));
                Message::VinFromEcu {
                    response_id: ecu.id,
                    outcome: VinOutcome::Failed(&failure),
                }
                .render(locale)
            }
        })
        .collect();
    let vins: Vec<&str> = results
        .iter()
        .filter_map(|ecu| ecu.vin.as_deref().ok())
        .collect();
    if vins.iter().any(|vin| *vin != vins[0]) {
        lines.push(Message::VinsDiffer { count: vins.len() }.render(locale));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requests::AUTO_SEARCH_NOTICE;

    /// A synthetic VIN. Tests and docs never use a real one.
    const VIN: &str = "1HGCM82633A004352";

    #[test]
    fn a_method_is_parsed_from_its_tag_and_never_guessed() {
        assert_eq!(VinMethod::parse("did"), Some(VinMethod::Did));
        assert_eq!(VinMethod::parse("obd"), Some(VinMethod::Obd));
        assert_eq!(VinMethod::parse("functional"), Some(VinMethod::Functional));
        for other in ["", "DID", "Obd", " did", "vin"] {
            assert_eq!(VinMethod::parse(other), None, "{other:?}");
        }
    }

    #[test]
    fn the_title_and_the_option_refusals_are_pinned_in_full() {
        let us = Locale::EnglishUs;
        assert_eq!(read_vin_title(us), "Read VIN");
        assert_eq!(
            unknown_vin_method_line("all", us),
            "--method takes did, obd or functional, not `all`"
        );
        assert_eq!(
            functional_vin_flag_line("--rx-offset", us),
            "--rx-offset does not go with --method functional, which asks every ECU"
        );
        for line in [
            read_vin_title(Locale::Pseudo),
            unknown_vin_method_line("all", Locale::Pseudo),
            functional_vin_flag_line("--ecu", Locale::Pseudo),
        ] {
            assert!(line.starts_with('[') && line.ends_with(']'), "{line}");
        }
        assert_eq!(read_vin_title(Locale::EnglishGb), "Read VIN");
    }

    #[test]
    fn the_dialog_for_each_method_is_pinned_in_full() {
        let probe = "OBD mode 01 PID 00 (supported PIDs, a read-only request) once, to find the \
protocol,";
        assert_eq!(
            describe_read_vin(VinMethod::Did, 0x7E0, 0x7E8, Locale::EnglishUs),
            describe_read_did(0x7E0, 0x7E8, 0xF190)
        );
        assert_eq!(
            describe_read_vin(VinMethod::Obd, 0x7E0, 0x7E8, Locale::EnglishUs),
            format!(
                "{AUTO_SEARCH_NOTICE} It then sends {probe} and transmits OBD mode 09 PID 02 \
(the VIN), a diagnostic read, not a write service, to ECU 0x7E0 (reply 0x7E8)."
            )
        );
        assert_eq!(
            describe_read_vin(VinMethod::Functional, 0x7E0, 0x7E8, Locale::EnglishUs),
            format!(
                "{AUTO_SEARCH_NOTICE} It then sends OBD mode 09 PID 02 (the VIN), a diagnostic \
read, not a write service, to every ECU (request 0x7DF), and shows the VIN each one answers with."
            )
        );
        // The functional dialog names no ECU of the caller's.
        assert!(
            !describe_read_vin(VinMethod::Functional, 0x7E0, 0x7E8, Locale::EnglishUs)
                .contains("0x7E0")
        );
    }

    #[test]
    fn the_j2534_dialog_for_each_method_names_the_request_and_says_it_is_transmitted() {
        let us = Locale::EnglishUs;
        let tail = " The adapter returns to ELM327 mode when the USB connection closes.";
        let head = "Read-only. The adapter is switched to J2534 mode and the J2534 driver is \
identified. Then";
        assert_eq!(
            describe_read_vin_j2534(VinMethod::Did, 0x7E0, 0x7E8, us),
            format!(
                "{head} ReadDataByIdentifier 0x22 F190 (the VIN), a diagnostic read, not a write \
service, is transmitted on the bus to ECU 0x7E0 (reply 0x7E8) and its reply is read.{tail}"
            )
        );
        assert_eq!(
            describe_read_vin_j2534(VinMethod::Obd, 0x7E0, 0x7E8, us),
            format!(
                "{head} OBD mode 09 PID 02 (the VIN), a diagnostic read, not a write service, is \
transmitted on the bus to ECU 0x7E0 (reply 0x7E8) and its reply is read.{tail}"
            )
        );
        let functional = describe_read_vin_j2534(VinMethod::Functional, 0x18DB33F1, 0, us);
        assert_eq!(
            functional,
            format!(
                "{head} OBD mode 09 PID 02 (the VIN), a diagnostic read, not a write service, is \
transmitted on the bus to every ECU (request 0x18DB33F1) and the VIN each one answers with is \
shown.{tail}"
            )
        );
        // No protocol search and no "nothing is transmitted": neither is true of this path.
        for text in [
            describe_read_vin_j2534(VinMethod::Did, 0x7E0, 0x7E8, us),
            functional,
        ] {
            assert!(
                !text.contains("AUTO") && !text.contains("Nothing"),
                "{text}"
            );
        }
        let pseudo = describe_read_vin_j2534(VinMethod::Obd, 0x7E0, 0x7E8, Locale::Pseudo);
        assert!(
            pseudo.starts_with('[') && pseudo.ends_with(".]"),
            "{pseudo}"
        );
        assert_eq!(
            describe_read_vin_j2534(VinMethod::Did, 0x7E0, 0x7E8, Locale::EnglishGb),
            describe_read_vin_j2534(VinMethod::Did, 0x7E0, 0x7E8, us)
        );
    }

    #[test]
    fn the_dialogs_follow_the_locale_and_leave_the_ids_alone() {
        let obd = |locale| describe_read_vin(VinMethod::Obd, 0x7E0, 0x7E8, locale);
        // No word that differs between the two spellings.
        assert_eq!(obd(Locale::EnglishGb), obd(Locale::EnglishUs));
        let pseudo = obd(Locale::Pseudo);
        assert!(pseudo.starts_with('[') && pseudo.ends_with(']'), "{pseudo}");
        assert!(
            pseudo.contains("ECU 0x7E0") || pseudo.contains("0x7E0"),
            "{pseudo}"
        );
        assert!(pseudo.contains("0x7E8"), "{pseudo}");
        assert!(!pseudo.contains("diagnostic"), "{pseudo}");
        let functional = describe_read_vin(VinMethod::Functional, 0, 0, Locale::Pseudo);
        assert!(functional.starts_with('['), "{functional}");
        assert!(!functional.contains("every"), "{functional}");
    }

    #[test]
    fn the_plan_wording_is_pinned_in_full() {
        let us = Locale::EnglishUs;
        assert_eq!(
            read_vin_action(VinMethod::Did, us),
            "send ReadDataByIdentifier (0x22 F190) to this ECU and wait for its reply. Read-only."
        );
        assert_eq!(
            read_vin_action(VinMethod::Obd, us),
            "send OBD mode 09 PID 02 (vehicle information, VIN) to this ECU and wait for its \
reply. Read-only."
        );
        assert_eq!(
            read_vin_action(VinMethod::Functional, us),
            "send OBD mode 09 PID 02 (vehicle information, VIN) to every ECU and wait for each \
reply. Read-only."
        );
        assert_eq!(
            functional_ecu_line(0x7DF, us),
            "every ECU that answers, request 0x7DF"
        );
        assert_eq!(
            functional_ecu_line(0x18DB33F1, us),
            "every ECU that answers, request 0x18DB33F1"
        );
        assert_eq!(
            adapter_bus_line(us),
            "found by the adapter (AUTO protocol search)"
        );
    }

    #[test]
    fn the_plan_wording_follows_the_locale() {
        {
            let locale = Locale::EnglishGb;
            assert_eq!(
                read_vin_action(VinMethod::Obd, locale),
                read_vin_action(VinMethod::Obd, Locale::EnglishUs)
            );
            assert_eq!(
                adapter_bus_line(locale),
                adapter_bus_line(Locale::EnglishUs)
            );
        }
        let ecu = functional_ecu_line(0x7DF, Locale::Pseudo);
        assert!(ecu.starts_with('[') && ecu.ends_with("0x7DF]"), "{ecu}");
        assert!(!ecu.contains("answers"), "{ecu}");
        for text in [
            read_vin_action(VinMethod::Functional, Locale::Pseudo),
            adapter_bus_line(Locale::Pseudo),
        ] {
            assert!(text.starts_with('[') && text.ends_with(']'), "{text}");
            assert!(
                !text.contains("adapter") && !text.contains("send"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_reply_that_is_not_a_vin_is_a_line_with_its_bytes() {
        let us = Locale::EnglishUs;
        assert_eq!(checked_vin(0x7E8, VIN.as_bytes(), us), Ok(VIN.to_owned()));
        assert_eq!(
            checked_vin(0x7E8, &[0x41, 0x42], us),
            Err("the reply from ECU 0x7E8 is not a VIN: 41 42".to_owned())
        );
    }

    #[test]
    fn only_an_obd_count_of_one_is_read() {
        let us = Locale::EnglishUs;
        let mut data = vec![1];
        data.extend_from_slice(VIN.as_bytes());
        assert_eq!(vin_from_obd_reply(0x7E8, &data, us), Ok(VIN.to_owned()));
        data[0] = 2;
        let line = vin_from_obd_reply(0x7E8, &data, us).unwrap_err();
        assert!(
            line.starts_with("the reply from ECU 0x7E8 is not a VIN: 02 31 48 47"),
            "{line}"
        );
        assert_eq!(
            vin_from_obd_reply(0x7E8, &[], us),
            Err("the reply from ECU 0x7E8 is not a VIN: ".to_owned())
        );
    }

    #[test]
    fn a_functional_read_shows_every_ecu_and_says_when_the_vins_differ() {
        let us = Locale::EnglishUs;
        assert_eq!(functional_vin_lines(&[], us), Err(CoreError::Timeout));
        let ecu = |id, vin: &str| EcuVin {
            id,
            vin: Ok(vin.to_owned()),
        };
        assert_eq!(
            functional_vin_lines(&[ecu(0x7E8, VIN), ecu(0x7E9, VIN)], us),
            Ok(vec![
                "ECU 0x7E8: VIN 1HGCM82633A004352".to_owned(),
                "ECU 0x7E9: VIN 1HGCM82633A004352".to_owned()
            ])
        );
        let lines = functional_vin_lines(
            &[
                ecu(0x7E8, VIN),
                ecu(0x7E9, "1HGCM82633A004353"),
                EcuVin {
                    id: 0x7EA,
                    vin: Err(CoreError::Timeout),
                },
            ],
            us,
        )
        .expect("lines");
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[1], "ECU 0x7E9: VIN 1HGCM82633A004353");
        assert!(lines[2].starts_with("ECU 0x7EA: timed out"), "{lines:?}");
        assert_eq!(
            lines[3],
            "2 ECUs returned different VINs; every value is shown, none is chosen"
        );
    }
}
