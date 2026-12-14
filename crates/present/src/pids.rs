// SPDX-License-Identifier: GPL-3.0-only
use opencardev_services::obd::{self, EcuScan};

use crate::failure::{ErrorView, describe_view};
use crate::message::{Locale, Message};
use crate::results::{ecu_title, pid_failure_line, pid_value_line, supported_pids_line};

/// One decoded mode 01 value, ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PidReading {
    pub label: &'static str,
    pub text: String,
}

/// The PIDs a scan reads after the bitmap, in the order it reads them.
pub fn decoded_pid_numbers() -> &'static [u8] {
    &[0x05, 0x0C, 0x0D]
}

/// The PIDs listed by the first supported-PID bitmap (PID 0x00). A bitmap that is not four
/// bytes lists none.
pub fn supported_pid_numbers(bitmap: &[u8]) -> Vec<u8> {
    obd::supported_pids_from_bitmap(bitmap)
}

/// A decoded value without a trailing `.0`: whole numbers print whole, the rest to two places
/// with trailing zeros dropped (engine speed has a resolution of 0.25 rpm).
fn number(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Decodes one PID's data bytes with the SAE J1979 scaling in `opencardev-services`. `None`
/// for a PID this scan does not show, or data too short to decode.
pub fn decode_pid(pid: u8, data: &[u8]) -> Option<PidReading> {
    let (label, value, unit) = match pid {
        0x05 => ("Coolant temperature", obd::coolant_temperature(data)?, "°C"),
        0x0C => ("Engine speed", obd::engine_rpm(data)?, "rpm"),
        0x0D => ("Vehicle speed", obd::vehicle_speed(data)?, "km/h"),
        _ => return None,
    };
    Some(PidReading {
        label,
        text: format!("{} {unit}", number(value)),
    })
}

/// One decoded value on an ECU's card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PidValueView {
    pub pid: u8,
    pub label: String,
    pub text: String,
}

/// One PID an ECU did not deliver, with the failure worded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PidFailureView {
    pub pid: u8,
    pub failure: String,
}

/// What one ECU delivered over a current-data scan, decoded and worded. The Android card and the
/// desktop lines are both built from this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcuCard {
    pub id: u32,
    pub supported: Vec<u8>,
    pub values: Vec<PidValueView>,
    pub failures: Vec<PidFailureView>,
}

/// The cards of a scan: PIDs this scan does not show are left out, every failure is kept.
pub fn ecu_cards(ecus: &[EcuScan], locale: Locale) -> Vec<EcuCard> {
    ecus.iter()
        .map(|ecu| {
            let mut values = Vec::new();
            let mut failures = Vec::new();
            for read in &ecu.reads {
                match &read.data {
                    Ok(data) => {
                        if let Some(reading) = decode_pid(read.pid, data) {
                            values.push(PidValueView {
                                pid: read.pid,
                                label: reading.label.to_owned(),
                                text: reading.text,
                            });
                        }
                    }
                    Err(error) => failures.push(PidFailureView {
                        pid: read.pid,
                        failure: describe_view(ErrorView::from(error), locale),
                    }),
                }
            }
            EcuCard {
                id: ecu.id,
                supported: ecu.supported.clone(),
                values,
                failures,
            }
        })
        .collect()
}

/// The scan as lines: each ECU's title, then its supported PIDs, values and failures indented.
pub fn scan_card_lines(cards: &[EcuCard]) -> Vec<String> {
    if cards.is_empty() {
        return vec!["No ECU answered.".to_owned()];
    }
    let mut lines = Vec::new();
    for card in cards {
        lines.push(ecu_title(card.id));
        if let Some(line) = supported_pids_line(&card.supported) {
            lines.push(format!("  {line}"));
        }
        for value in &card.values {
            lines.push(format!(
                "  {}",
                pid_value_line(value.pid, &value.label, &value.text)
            ));
        }
        for failure in &card.failures {
            lines.push(format!(
                "  {}",
                pid_failure_line(failure.pid, &failure.failure)
            ));
        }
    }
    lines
}

/// The sentence a confirmation shows before a mode 01 (current data) scan is sent: the Adapter
/// screen's USB scan, the Android Current data section and the desktop Current data plan. It is
/// the scan `elm327_scan_current_data` runs (ATI, the setup, the mode 01 requests), worded in the
/// catalogue.
pub fn describe_usb_scan(locale: Locale) -> String {
    Message::UsbScanDialog.render(locale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_becomes_cards_and_lines_with_each_failure_on_its_ecu() {
        use opencardev_core::CoreError;
        use opencardev_services::obd::PidRead;
        let scan = [EcuScan {
            id: 0x7E8,
            supported: vec![0x05, 0x0C],
            reads: vec![
                PidRead {
                    pid: 0x05,
                    data: Ok(vec![0x5A]),
                },
                PidRead {
                    pid: 0x0C,
                    data: Err(CoreError::NegativeResponse {
                        service: 0x01,
                        code: 0x12,
                    }),
                },
                PidRead {
                    pid: 0x0B,
                    data: Ok(vec![0x01]),
                },
            ],
        }];

        let cards = ecu_cards(&scan, Locale::default());

        assert_eq!(cards[0].values.len(), 1);
        assert_eq!(cards[0].failures[0].pid, 0x0C);
        assert_eq!(
            scan_card_lines(&cards),
            [
                "ECU 0x7E8",
                "  Supported PIDs: 05 0C",
                "  PID 05 Coolant temperature: 50 °C",
                "  PID 0C - ECU refused service 0x01 with response code 0x12 (sub-function not supported). Next: this ECU answered, so the connection works; it did not accept that request"
            ]
        );
        assert_eq!(scan_card_lines(&[]), ["No ECU answered."]);
    }

    #[test]
    fn the_bitmap_is_read_most_significant_bit_first() {
        assert_eq!(
            supported_pid_numbers(&[0xBE, 0x3E, 0xA8, 0x13]),
            [
                0x01, 0x03, 0x04, 0x05, 0x06, 0x07, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x11, 0x13, 0x15,
                0x1C, 0x1F, 0x20
            ]
        );
        assert!(supported_pid_numbers(&[0xFF]).is_empty());
    }

    #[test]
    fn the_scan_decodes_coolant_speed_and_rpm() {
        let reading = |pid, data: &[u8]| decode_pid(pid, data).map(|r| (r.label, r.text));
        assert_eq!(
            reading(0x05, &[0x5A]),
            Some(("Coolant temperature", "50 °C".to_owned()))
        );
        assert_eq!(
            reading(0x0D, &[60]),
            Some(("Vehicle speed", "60 km/h".to_owned()))
        );
        assert_eq!(
            reading(0x0C, &[0x1A, 0xF8]),
            Some(("Engine speed", "1726 rpm".to_owned()))
        );
        assert_eq!(
            reading(0x05, &[0x00]),
            Some(("Coolant temperature", "-40 °C".to_owned()))
        );
    }

    /// The Kotlin decoder divided as an integer and showed 1726 here; the Rust decoder keeps
    /// the fraction, so the screen and the CLI no longer differ for the same bytes.
    #[test]
    fn engine_speed_keeps_its_quarter_rpm() {
        let reading = decode_pid(0x0C, &[0x1A, 0xF9]).expect("rpm");
        assert_eq!(reading.text, "1726.25 rpm");
        assert_eq!(
            decode_pid(0x0C, &[0x1A, 0xFA]).expect("rpm").text,
            "1726.5 rpm"
        );
    }

    #[test]
    fn short_data_and_unlisted_pids_decode_to_nothing() {
        assert_eq!(decode_pid(0x0C, &[0x1A]), None);
        assert_eq!(decode_pid(0x05, &[]), None);
        assert_eq!(decode_pid(0x42, &[1, 2]), None);
    }

    #[test]
    fn every_scanned_pid_has_a_decoder() {
        for &pid in decoded_pid_numbers() {
            assert!(decode_pid(pid, &[0, 0]).is_some(), "{pid:#04X}");
        }
    }
}
