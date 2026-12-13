// SPDX-License-Identifier: GPL-3.0-only
//! The protocol number an ELM327 reports for `ATDPN`.
//!
//! The numbers are the adapter's own table: ELM327DSL v2.3, "ELM327 Protocol Numbers"
//! (Figure 2, p. 38), and the `DPN` entry (p. 18), which says the same number is used
//! by the set-protocol commands. They are not the J2534 protocol IDs (`0x200` and so on)
//! in `opencardev-j2534-wire`: the two number spaces differ, so a value from one must
//! never be passed where the other is expected.

use std::fmt;

use crate::allow_list::squash;

/// A protocol number from the ELM327's table. The numbers this code gives a meaning to
/// have their own variant; every other number in the table is `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElmProtocol {
    /// `0`, "Automatic" (p. 38): AUTO has not settled on a protocol.
    Automatic,
    /// `6`, ISO 15765-4 CAN (11 bit ID, 500 kbaud), the protocol this tool accepts.
    Iso15765Can11Bit500,
    /// Any other number in the table, `1` to `5`, `7` to `9` or `A` to `C`. Built only by
    /// [`ElmProtocol::from_number`], which keeps the value in that range.
    Other(u8),
}

impl ElmProtocol {
    /// Reads an `ATDPN` reply. Spaces and case are ignored. With AUTO on, the adapter puts
    /// the letter `A` before the number (p. 18); it is dropped here, because the protocol
    /// is the number and the check does not need to know whether AUTO chose it. What is
    /// left must be exactly one digit of the table, so `16`, `?`, `AA6` and an empty reply
    /// are `None`.
    pub fn from_reply(reply: &str) -> Option<Self> {
        let squashed = squash(reply);
        let number = squashed.strip_prefix('A').unwrap_or(&squashed);
        let [digit] = number.as_bytes() else {
            return None;
        };
        let value = match digit {
            b'0'..=b'9' => digit - b'0',
            b'A'..=b'F' => digit - b'A' + 10,
            _ => return None,
        };
        Self::from_number(value)
    }

    /// The protocol for a table number, or `None` when the table has no such number
    /// (`0xD` to `0xF` are not defined, and nothing above them is).
    pub fn from_number(number: u8) -> Option<Self> {
        match number {
            0 => Some(Self::Automatic),
            6 => Some(Self::Iso15765Can11Bit500),
            1..=0xC => Some(Self::Other(number)),
            _ => None,
        }
    }

    /// The table number, as a value.
    pub fn number(self) -> u8 {
        match self {
            Self::Automatic => 0,
            Self::Iso15765Can11Bit500 => 6,
            Self::Other(number) => number,
        }
    }
}

/// The reply text the adapter gives for this protocol: the one hex digit, as `ATDPN`
/// prints it without the AUTO letter.
impl fmt::Display for ElmProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:X}", self.number())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each number in the table maps to its variant, and back to the same number and digit.
    /// SIMULATED: the table is the spec's (p. 38), not read from hardware.
    #[test]
    fn every_table_number_maps_to_its_variant_and_back() {
        assert_eq!(ElmProtocol::from_number(0), Some(ElmProtocol::Automatic));
        assert_eq!(
            ElmProtocol::from_number(6),
            Some(ElmProtocol::Iso15765Can11Bit500)
        );
        for number in (1..=0xC).filter(|&n| n != 6) {
            assert_eq!(
                ElmProtocol::from_number(number),
                Some(ElmProtocol::Other(number)),
                "{number:#x}"
            );
        }
        for number in 0..=0xC {
            let protocol = ElmProtocol::from_number(number).expect("in the table");
            assert_eq!(protocol.number(), number, "{number:#x}");
            assert_eq!(protocol.to_string(), format!("{number:X}"), "{number:#x}");
        }
        for number in 0xD..=u8::MAX {
            assert_eq!(ElmProtocol::from_number(number), None, "{number:#x}");
        }
    }

    /// The reply forms `ATDPN` can give, with and without AUTO, spaces and lower case.
    /// SIMULATED: hand-written reply lines.
    #[test]
    fn reply_forms_are_read_to_the_protocol_they_name() {
        for reply in ["6", "A6", "a6", " A 6 ", "a 6"] {
            assert_eq!(
                ElmProtocol::from_reply(reply),
                Some(ElmProtocol::Iso15765Can11Bit500),
                "{reply:?}"
            );
        }
        for reply in ["0", "A0", "a0", " A0 "] {
            assert_eq!(
                ElmProtocol::from_reply(reply),
                Some(ElmProtocol::Automatic),
                "{reply:?}"
            );
        }
        for (reply, number) in [
            ("1", 1),
            ("A3", 3),
            ("7", 7),
            ("A7", 7),
            ("9", 9),
            ("AA", 0xA),
            ("C", 0xC),
        ] {
            assert_eq!(
                ElmProtocol::from_reply(reply),
                Some(ElmProtocol::Other(number)),
                "{reply:?}"
            );
        }
    }

    /// Replies that are not one table digit, with or without the AUTO letter.
    /// SIMULATED: hand-written reply lines.
    #[test]
    fn replies_that_are_not_one_table_digit_are_none() {
        for reply in [
            "", " ", "A", "?", "NO DATA", "16", "60", "00", "D", "AD", "AA6", "AA0", "A0A", "AB7",
        ] {
            assert_eq!(ElmProtocol::from_reply(reply), None, "{reply:?}");
        }
    }
}
