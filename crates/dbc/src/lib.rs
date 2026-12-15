// SPDX-License-Identifier: GPL-3.0-only
//! Read-only DBC decoding: the CAN signal database format that SavvyCAN, CAN-RE-Tool and most
//! signal databases use. A file is read once into a [`Database`]; a frame is then decoded to
//! named signals with [`Database::decode`].
//!
//! Read: `BO_` (messages), `SG_` (signals, including the multiplexer markers `M` and `m<n>`) and
//! `VAL_` (value names). Every other statement is counted in [`Database::skipped`] and not
//! decoded, so a partly read file is visible.
//!
//! A decoded value is what the file says a frame means. It is not evidence that an ECU or a
//! vehicle sends that signal. Every output names the file it came from. Nothing here opens a
//! transport or writes to a bus.

mod parse;

use std::collections::BTreeMap;

pub use parse::{ParseError, parse};

/// The summary of a DBC file, worded in `locale`: its message and signal counts, then the count of
/// statements not read when there are any. A file the reader refuses is the [`ParseError`]; the
/// caller words it with [`ParseError::message`]. Shared by the window, the CLI and the phone.
pub fn summary_lines(
    source: &str,
    text: &str,
    locale: opencardev_present::Locale,
) -> Result<Vec<String>, ParseError> {
    use opencardev_present::Message;

    let database = parse(source, text)?;
    let messages = database.messages().count();
    let signals = database
        .messages()
        .map(|message| message.signals.len())
        .sum();
    let mut lines = vec![
        Message::DbcLoaded {
            source,
            messages,
            signals,
        }
        .render(locale),
    ];
    if database.skipped() > 0 {
        lines.push(
            Message::DbcSkipped {
                source,
                count: database.skipped(),
            }
            .render(locale),
        );
    }
    Ok(lines)
}

/// How a signal takes part in multiplexing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mux {
    None,
    /// `M`: its raw value says which multiplexed signals the frame carries.
    Switch,
    /// `m<n>`: present only when the switch's raw value is `n`.
    Multiplexed(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    pub name: String,
    pub mux: Mux,
    /// The first bit: the least significant bit of an Intel (`@1`) signal, the most significant of
    /// a Motorola (`@0`) one.
    pub start_bit: u32,
    /// 1 to 64 bits.
    pub length: u32,
    pub big_endian: bool,
    pub signed: bool,
    pub factor: f64,
    pub offset: f64,
    pub minimum: f64,
    pub maximum: f64,
    pub unit: String,
    pub receivers: Vec<String>,
    /// Value names from `VAL_`, by raw value.
    pub values: BTreeMap<i128, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// The identifier without the extended-frame flag.
    pub id: u32,
    /// A 29-bit identifier.
    pub extended: bool,
    pub name: String,
    pub dlc: u8,
    pub transmitter: String,
    pub signals: Vec<Signal>,
}

/// The messages and signals of one DBC file, and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Database {
    source: String,
    messages: BTreeMap<(bool, u32), Message>,
    skipped: usize,
}

impl Database {
    /// The file's name as the user gave it. Every decoded output carries it.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// How many statements were not read. A file with many of these is only partly decoded.
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    pub fn messages(&self) -> impl Iterator<Item = &Message> {
        self.messages.values()
    }

    pub fn message(&self, id: u32, extended: bool) -> Option<&Message> {
        self.messages.get(&(extended, id))
    }

    /// Every signal of the frame that this file's message can decode. A signal whose bits lie
    /// past the end of `data` is left out, so a short frame decodes only its earlier signals. A
    /// multiplexed signal is decoded only when the switch's raw value matches it.
    pub fn decode(&self, id: u32, extended: bool, data: &[u8]) -> Vec<Decoded<'_>> {
        let Some(message) = self.message(id, extended) else {
            return Vec::new();
        };
        let switch = message
            .signals
            .iter()
            .find(|signal| signal.mux == Mux::Switch)
            .and_then(|signal| raw_value(signal, data));
        message
            .signals
            .iter()
            .filter(|signal| match signal.mux {
                Mux::None | Mux::Switch => true,
                Mux::Multiplexed(n) => switch == Some(i128::from(n)),
            })
            .filter_map(|signal| {
                let raw = raw_value(signal, data)?;
                Some(Decoded {
                    message: &message.name,
                    signal: &signal.name,
                    raw,
                    value: raw as f64 * signal.factor + signal.offset,
                    unit: &signal.unit,
                    text: signal.values.get(&raw).map(String::as_str),
                })
            })
            .collect()
    }
}

/// One decoded signal of one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded<'a> {
    pub message: &'a str,
    pub signal: &'a str,
    /// The bits as an integer, sign-extended for a signed signal.
    pub raw: i128,
    /// `raw * factor + offset`.
    pub value: f64,
    pub unit: &'a str,
    /// The file's value name for `raw`, when it has one.
    pub text: Option<&'a str>,
}

impl Decoded<'_> {
    /// The value as the user reads it: a whole number without a decimal point, otherwise up to
    /// six decimal places with trailing zeros removed.
    pub fn value_text(&self) -> String {
        opencardev_present::format_number(self.value)
    }
}

/// The bit positions of a signal, most significant bit first. Intel signals count up from the
/// start bit; Motorola signals count down within a byte and then continue at the most significant
/// bit of the next byte.
pub(crate) fn bit_positions(start: u32, length: u32, big_endian: bool) -> Vec<u32> {
    if big_endian {
        let mut positions = Vec::with_capacity(length as usize);
        let mut position = start;
        for _ in 0..length {
            positions.push(position);
            position = if position.is_multiple_of(8) {
                position + 15
            } else {
                position - 1
            };
        }
        positions
    } else {
        (start..start + length).rev().collect()
    }
}

/// The signal's raw value from `data`, or `None` when a bit lies past the end of `data`.
fn raw_value(signal: &Signal, data: &[u8]) -> Option<i128> {
    let mut raw: u128 = 0;
    for position in bit_positions(signal.start_bit, signal.length, signal.big_endian) {
        let byte = *data.get(position as usize / 8)?;
        raw = (raw << 1) | u128::from((byte >> (position % 8)) & 1);
    }
    let sign_bit = (raw >> (signal.length - 1)) & 1;
    if signal.signed && sign_bit == 1 {
        Some(raw as i128 - (1i128 << signal.length))
    } else {
        Some(raw as i128)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(name: &str, start_bit: u32, length: u32, big_endian: bool) -> Signal {
        Signal {
            name: name.to_owned(),
            mux: Mux::None,
            start_bit,
            length,
            big_endian,
            signed: false,
            factor: 1.0,
            offset: 0.0,
            minimum: 0.0,
            maximum: 0.0,
            unit: String::new(),
            receivers: Vec::new(),
            values: BTreeMap::new(),
        }
    }

    #[test]
    fn intel_bits_count_up_from_the_start_bit() {
        // A 12-bit signal starting at bit 4: bits 4..16, least significant first.
        assert_eq!(
            bit_positions(4, 12, false),
            (4..16).rev().collect::<Vec<_>>()
        );
        let data = [0xF0, 0x0F];
        assert_eq!(raw_value(&signal("s", 4, 12, false), &data), Some(0x0FF));
    }

    #[test]
    fn motorola_bits_run_down_within_a_byte_then_into_the_next() {
        // Start at bit 7 of byte 0, 12 bits: byte 0 bits 7..0, then byte 1 bits 7..4.
        assert_eq!(
            bit_positions(7, 12, true),
            vec![7, 6, 5, 4, 3, 2, 1, 0, 15, 14, 13, 12]
        );
        let data = [0xAB, 0xCD];
        assert_eq!(raw_value(&signal("s", 7, 12, true), &data), Some(0xABC));
    }

    #[test]
    fn a_signed_signal_is_sign_extended() {
        let mut s = signal("s", 0, 8, false);
        s.signed = true;
        assert_eq!(raw_value(&s, &[0xFF]), Some(-1));
        assert_eq!(raw_value(&s, &[0x80]), Some(-128));
        assert_eq!(raw_value(&s, &[0x7F]), Some(127));
    }

    #[test]
    fn a_64_bit_unsigned_signal_is_read_in_full() {
        let s = signal("s", 0, 64, false);
        assert_eq!(
            raw_value(&s, &u64::MAX.to_le_bytes()),
            Some(i128::from(u64::MAX))
        );
    }

    #[test]
    fn a_bit_past_the_data_is_not_decoded() {
        assert_eq!(raw_value(&signal("s", 8, 8, false), &[0x01]), None);
    }

    #[test]
    fn value_text_drops_a_zero_fraction_and_trailing_zeros() {
        let decoded = |value: f64| Decoded {
            message: "m",
            signal: "s",
            raw: 0,
            value,
            unit: "",
            text: None,
        };
        assert_eq!(decoded(42.0).value_text(), "42");
        assert_eq!(decoded(-40.0).value_text(), "-40");
        assert_eq!(decoded(0.5).value_text(), "0.5");
        assert_eq!(decoded(0.1 + 0.2).value_text(), "0.3");
        assert_eq!(decoded(1.0 / 3.0).value_text(), "0.333333");
    }

    #[test]
    fn the_demo_dbc_in_examples_loads_and_skips_its_two_comments() {
        let text = include_str!("../../../examples/demo-engine.dbc");
        let lines = summary_lines(
            "demo-engine.dbc",
            text,
            opencardev_present::Locale::EnglishUs,
        )
        .expect("the demo DBC loads");
        assert_eq!(
            lines[0],
            "demo-engine.dbc loaded: 3 message(s), 5 signal(s)"
        );
        assert_eq!(
            lines[1],
            "2 statement(s) in demo-engine.dbc are not read, so they are not decoded"
        );
    }
}
