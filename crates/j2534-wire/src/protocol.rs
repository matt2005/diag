// SPDX-License-Identifier: GPL-3.0-only
//! The J2534 protocol IDs, defined once for the wire and the transports.
//!
//! The firmware compares a protocol number with its channel protocol and refuses any
//! other value (`main/j2534.h`: `J2534_CAN` is 5, `J2534_ISOTP` is 0x200). So the number
//! sent on the wire is the J2534 ID itself, never an index into a list. Each variant's
//! discriminant is that ID, and [`Protocol::j2534_id`] is the only way to read it.

/// A J2534 protocol ID (SAE J2534-1 Table 77).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    J1850Vpw = 0x01,
    J1850Pwm = 0x02,
    Iso9141 = 0x03,
    Iso14230 = 0x04,
    Can = 0x05,
    Iso15765 = 0x200,
}

impl Protocol {
    /// The protocol ID as the wire and the J2534 API carry it.
    pub const fn j2534_id(self) -> u32 {
        self as u32
    }

    /// The protocol for an ID, or `None` for an ID this crate does not name.
    pub fn from_j2534_id(id: u32) -> Option<Self> {
        match id {
            0x01 => Some(Self::J1850Vpw),
            0x02 => Some(Self::J1850Pwm),
            0x03 => Some(Self::Iso9141),
            0x04 => Some(Self::Iso14230),
            0x05 => Some(Self::Can),
            0x200 => Some(Self::Iso15765),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SIMULATED: the IDs are the firmware's `main/j2534.h` values, and each round-trips.
    #[test]
    fn ids_match_the_firmware_and_round_trip() {
        assert_eq!(Protocol::Can.j2534_id(), 0x05);
        assert_eq!(Protocol::Iso15765.j2534_id(), 0x200);
        for protocol in [
            Protocol::J1850Vpw,
            Protocol::J1850Pwm,
            Protocol::Iso9141,
            Protocol::Iso14230,
            Protocol::Can,
            Protocol::Iso15765,
        ] {
            assert_eq!(Protocol::from_j2534_id(protocol.j2534_id()), Some(protocol));
        }
    }

    /// SIMULATED: the wire's old index 6 is not a protocol; nothing maps to it.
    #[test]
    fn an_unnamed_id_is_none() {
        assert_eq!(Protocol::from_j2534_id(6), None);
        assert_eq!(Protocol::from_j2534_id(0), None);
    }
}
