// SPDX-License-Identifier: GPL-3.0-only
//! Validated CAN identifier for the vehicle data file.
//!
//! Values up to `0x7FF` are 11-bit and display with three hex digits; larger
//! values up to `0x1FFFFFFF` are 29-bit and display with eight. Text must carry
//! the `0x` prefix; YAML integers are accepted too, and are what gets written.
//! Anything else is refused, so a `CanId` never holds an out-of-range value.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const MAX_STANDARD: u32 = 0x7FF;
const MAX_EXTENDED: u32 = 0x1FFF_FFFF;

/// An 11-bit or 29-bit CAN identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CanId(u32);

/// Why a string is not a valid CAN identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanIdError {
    MissingPrefix,
    NotHex,
    OutOfRange,
}

impl fmt::Display for CanIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPrefix => f.write_str("CAN identifier needs a 0x prefix"),
            Self::NotHex => f.write_str("CAN identifier is not hexadecimal"),
            Self::OutOfRange => f.write_str("CAN identifier is above 0x1FFFFFFF"),
        }
    }
}

impl std::error::Error for CanIdError {}

impl CanId {
    /// Returns `None` when `value` is above `0x1FFFFFFF`.
    pub fn new(value: u32) -> Option<Self> {
        (value <= MAX_EXTENDED).then_some(Self(value))
    }

    pub fn value(self) -> u32 {
        self.0
    }

    pub fn is_extended(self) -> bool {
        self.0 > MAX_STANDARD
    }
}

impl FromStr for CanId {
    type Err = CanIdError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = text
            .strip_prefix("0x")
            .or_else(|| text.strip_prefix("0X"))
            .ok_or(CanIdError::MissingPrefix)?;
        // from_str_radix would accept a leading `+`, so check every digit.
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CanIdError::NotHex);
        }
        let value = u32::from_str_radix(digits, 16).map_err(|_| CanIdError::OutOfRange)?;
        Self::new(value).ok_or(CanIdError::OutOfRange)
    }
}

impl fmt::Display for CanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_extended() {
            write!(f, "0x{:08X}", self.0)
        } else {
            write!(f, "0x{:03X}", self.0)
        }
    }
}

impl Serialize for CanId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // A plain integer: DBMUXEv types its identifiers as integers, so a
        // quoted `0x7E0` string would not match its schema.
        serializer.serialize_u32(self.0)
    }
}

impl<'de> Deserialize<'de> for CanId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IdVisitor;

        impl Visitor<'_> for IdVisitor {
            type Value = CanId;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a CAN identifier such as 0x7E0 or 2016")
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<CanId, E> {
                u32::try_from(value)
                    .ok()
                    .and_then(CanId::new)
                    .ok_or_else(|| E::custom(format!("{}: {value}", CanIdError::OutOfRange)))
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<CanId, E> {
                text.parse()
                    .map_err(|error| E::custom(format!("{error}: {text:?}")))
            }
        }

        deserializer.deserialize_any(IdVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_standard_and_extended() {
        assert_eq!("0x7E0".parse::<CanId>().unwrap().value(), 0x7E0);
        let extended: CanId = "0x18DA0102".parse().unwrap();
        assert_eq!(extended.value(), 0x18DA_0102);
        assert!(extended.is_extended());
        assert_eq!("0x1FFFFFFF".parse::<CanId>().unwrap().value(), MAX_EXTENDED);
    }

    #[test]
    fn refuses_bad_text() {
        assert_eq!("0x20000000".parse::<CanId>(), Err(CanIdError::OutOfRange));
        assert_eq!("0x1FFFFFFFF".parse::<CanId>(), Err(CanIdError::OutOfRange));
        assert_eq!("7E0".parse::<CanId>(), Err(CanIdError::MissingPrefix));
        assert_eq!("0xZZZ".parse::<CanId>(), Err(CanIdError::NotHex));
        assert_eq!("-0x1".parse::<CanId>(), Err(CanIdError::MissingPrefix));
        assert_eq!("0x-1".parse::<CanId>(), Err(CanIdError::NotHex));
        assert_eq!("0x+1".parse::<CanId>(), Err(CanIdError::NotHex));
        assert_eq!("0x".parse::<CanId>(), Err(CanIdError::NotHex));
        assert_eq!("".parse::<CanId>(), Err(CanIdError::MissingPrefix));
    }

    #[test]
    fn displays_by_width() {
        assert_eq!(CanId::new(0x7E).unwrap().to_string(), "0x07E");
        assert_eq!(CanId::new(0x7FF).unwrap().to_string(), "0x7FF");
        assert_eq!(CanId::new(0x800).unwrap().to_string(), "0x00000800");
        assert_eq!(CanId::new(0x18DA_0102).unwrap().to_string(), "0x18DA0102");
        assert!(CanId::new(0x2000_0000).is_none());
    }

    #[test]
    fn serde_round_trip_and_refusal() {
        let id: CanId = serde_yaml_ng::from_str("0x7E0").unwrap();
        assert_eq!(id.value(), 0x7E0);
        let text = serde_yaml_ng::to_string(&id).unwrap();
        assert_eq!(serde_yaml_ng::from_str::<CanId>(&text).unwrap(), id);
        assert!(serde_yaml_ng::from_str::<CanId>("0x20000000").is_err());
        assert!(serde_yaml_ng::from_str::<CanId>("\"\"").is_err());
        assert!(serde_yaml_ng::from_str::<CanId>("\"7E0\"").is_err());
    }
}
