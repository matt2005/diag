//! The typed allow-list of everything the ELM327 transport writes (OD-14).
//!
//! Every byte the transport sends to the adapter is the encoding of one [`Command`],
//! with one documented exception: the bare CR of a resynchronisation (see
//! `transport.rs`). A command can only be one of the variants below, so there is no
//! free-form string path. Text comes in only through [`Command::parse`], which maps
//! it onto a variant or refuses it, and the transport re-parses every encoding
//! before writing it, so an encoding that drifts out of the grammar is refused, not
//! sent.
//!
//! The ELM327 ignores spaces and case, so `AT D`, `at d` and `ATD` are one command.
//! Parsing compares on that squashed form and matches it exactly; nothing is matched
//! by prefix, so `ATD` is not `ATDP` and `ATIB96` is not `ATI`.
//!
//! Not in the list, and so refused: resets and defaults (`ATZ`, `ATWS`, `ATD`),
//! anything that stores a setting (`ATSP`, `ATPP`, `ATSD`, `ATCV`), protocol forcing
//! (`ATTP`; D4 keeps AUTO), long messages (`ATAL`), the receive filter `ATCRA` and
//! `ATAR` (D5: no read-did in this slice), the OpenDIAG mode switches (`AT VIF ...`)
//! and programming voltage (`AT PROGV`). Bus requests are limited to the read-only
//! set in [`BusRequest::new`].

use opencardev_core::CoreError;

/// The highest 11-bit CAN ID.
const MAX_STANDARD_ID: u32 = 0x7FF;

/// The longest request one ISO-TP single frame carries on classic CAN. A longer one
/// would need `ATAL` and a multi-frame send, neither of which is allowed.
pub const MAX_REQUEST_BYTES: usize = 7;

/// Removes whitespace and upper-cases, as the ELM327 itself reads a command.
pub(crate) fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// An 11-bit CAN ID for `ATSH`. It cannot hold a wider ID, so `ATSH` is always
/// written with exactly 3 hex digits and never selects 29-bit addressing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header(u16);

impl Header {
    pub fn new(id: u32) -> Result<Self, CoreError> {
        if id > MAX_STANDARD_ID {
            return Err(CoreError::InvalidArgument {
                what: "ELM327 header must be an 11-bit CAN ID",
            });
        }
        Ok(Self(id as u16))
    }

    pub fn id(self) -> u32 {
        u32::from(self.0)
    }
}

/// One request for the bus, checked against the read-only service list. The bytes
/// are private, so a value of this type is always on the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusRequest(Vec<u8>);

impl BusRequest {
    /// Accepts only these, each in its exact form:
    ///
    /// | Service | Accepted |
    /// |---|---|
    /// | OBD 0x01, 0x09 | with at least one PID |
    /// | OBD 0x03, 0x07, 0x0A | the service byte alone |
    /// | UDS 0x10 | sub-functions 0x01 (default) and 0x03 (extended) only |
    /// | UDS 0x3E | sub-function 0x00 only |
    /// | UDS 0x22 | one or more 2-byte DIDs |
    /// | UDS 0x19 | 0x01 or 0x02 with a status mask, or 0x0A |
    ///
    /// Everything else is refused, among them OBD 0x04 (clear), 0x06 and 0x08, and
    /// UDS 0x11, 0x14, 0x27, 0x28, 0x2E, 0x2F, 0x31, 0x34, 0x36, 0x37 and 0x85.
    pub fn new(bytes: &[u8]) -> Result<Self, CoreError> {
        if bytes.is_empty() {
            return Err(CoreError::InvalidArgument {
                what: "empty ELM327 request",
            });
        }
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(CoreError::Unsupported {
                capability: "ELM327 requests longer than one ISO-TP single frame",
            });
        }
        if !is_read_only(bytes) {
            return Err(CoreError::Unsupported {
                capability: "ELM327 request outside the read-only allow-list",
            });
        }
        Ok(Self(bytes.to_vec()))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

fn is_read_only(bytes: &[u8]) -> bool {
    match bytes {
        // Current data and vehicle information, with at least one PID.
        [0x01 | 0x09, _, ..] => true,
        // Stored, pending and permanent DTCs. Never 0x04, which clears them.
        [0x03 | 0x07 | 0x0A] => true,
        // The programming session (0x02) and the suppress-reply forms are refused.
        [0x10, 0x01 | 0x03] => true,
        [0x3E, 0x00] => true,
        [0x22, dids @ ..] => !dids.is_empty() && dids.len().is_multiple_of(2),
        [0x19, 0x01 | 0x02, _mask] => true,
        [0x19, 0x0A] => true,
        _ => false,
    }
}

/// Every command the transport may write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `ATI`, the version string. Read only.
    Identify,
    /// `AT@1`, the device description. Read only.
    DeviceDescription,
    /// `ATE0`, echo off. Volatile.
    EchoOff,
    /// `ATH1`, headers on, so each reply line names its ECU. Volatile.
    HeadersOn,
    /// `ATS1`, spaces between bytes. Volatile.
    SpacesOn,
    /// `ATDP`, the protocol in words. Read only.
    DescribeProtocol,
    /// `ATDPN`, the protocol number. Read only.
    DescribeProtocolNumber,
    /// `ATRV`, the voltage the adapter reads. Read only.
    ReadVoltage,
    /// `ATSH hhh`, the 11-bit request ID. Volatile; restored on disconnect.
    SetHeader(Header),
    /// A read-only bus request, as hex.
    Request(BusRequest),
}

impl Command {
    /// The text sent to the adapter, without the CR.
    pub fn encode(&self) -> String {
        match self {
            Self::Identify => "ATI".to_owned(),
            Self::DeviceDescription => "AT@1".to_owned(),
            Self::EchoOff => "ATE0".to_owned(),
            Self::HeadersOn => "ATH1".to_owned(),
            Self::SpacesOn => "ATS1".to_owned(),
            Self::DescribeProtocol => "ATDP".to_owned(),
            Self::DescribeProtocolNumber => "ATDPN".to_owned(),
            Self::ReadVoltage => "ATRV".to_owned(),
            Self::SetHeader(header) => format!("ATSH{:03X}", header.0),
            Self::Request(request) => request.0.iter().map(|b| format!("{b:02X}")).collect(),
        }
    }

    /// Maps text onto a command, or refuses it. Malformed text (empty, odd-length or
    /// bad hex) is `InvalidArgument`; well-formed text that is not on the list is
    /// `Unsupported`. Empty text is refused because a bare CR makes the ELM327 repeat
    /// its last command.
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        let squashed = squash(text);
        if squashed.is_empty() {
            return Err(CoreError::InvalidArgument {
                what: "empty ELM327 command",
            });
        }
        if let Some(at) = squashed.strip_prefix("AT") {
            return match at {
                "I" => Ok(Self::Identify),
                "@1" => Ok(Self::DeviceDescription),
                "E0" => Ok(Self::EchoOff),
                "H1" => Ok(Self::HeadersOn),
                "S1" => Ok(Self::SpacesOn),
                "DP" => Ok(Self::DescribeProtocol),
                "DPN" => Ok(Self::DescribeProtocolNumber),
                "RV" => Ok(Self::ReadVoltage),
                _ => match at.strip_prefix("SH") {
                    Some(id) if id.len() == 3 && is_hex(id) => {
                        let id = u32::from_str_radix(id, 16).map_err(|_| {
                            CoreError::InvalidArgument {
                                what: "ELM327 header is not hex",
                            }
                        })?;
                        Header::new(id).map(Self::SetHeader)
                    }
                    _ => Err(CoreError::Unsupported {
                        capability: "AT command outside the ELM327 allow-list",
                    }),
                },
            };
        }
        if !is_hex(&squashed) {
            return Err(CoreError::Unsupported {
                capability: "ELM327 command outside the allow-list",
            });
        }
        if !squashed.len().is_multiple_of(2) {
            return Err(CoreError::InvalidArgument {
                what: "odd-length hex in an ELM327 request",
            });
        }
        // All ASCII hex digits, checked above, so every 2-byte slice is on a char boundary.
        let bytes = (0..squashed.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&squashed[i..i + 2], 16))
            .collect::<Result<Vec<u8>, _>>()
            .map_err(|_| CoreError::InvalidArgument {
                what: "bad hex in an ELM327 request",
            })?;
        BusRequest::new(&bytes).map(Self::Request)
    }
}

/// True when every byte is an ASCII hex digit. `from_str_radix` alone would also
/// accept a leading `+`.
pub(crate) fn is_hex(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(id: u32) -> Header {
        Header::new(id).expect("11-bit ID")
    }

    fn request(bytes: &[u8]) -> BusRequest {
        BusRequest::new(bytes).expect("allowed request")
    }

    /// SIMULATED: pure parsing, no stream.
    #[test]
    fn every_allowed_command_round_trips_through_parse() {
        let commands = [
            Command::Identify,
            Command::DeviceDescription,
            Command::EchoOff,
            Command::HeadersOn,
            Command::SpacesOn,
            Command::DescribeProtocol,
            Command::DescribeProtocolNumber,
            Command::ReadVoltage,
            Command::SetHeader(header(0x7E0)),
            Command::SetHeader(header(0x000)),
            Command::SetHeader(header(0x7FF)),
            Command::Request(request(&[0x01, 0x00])),
            Command::Request(request(&[0x03])),
            Command::Request(request(&[0x07])),
            Command::Request(request(&[0x09, 0x02])),
            Command::Request(request(&[0x0A])),
            Command::Request(request(&[0x10, 0x01])),
            Command::Request(request(&[0x10, 0x03])),
            Command::Request(request(&[0x3E, 0x00])),
            Command::Request(request(&[0x22, 0xF1, 0x90])),
            Command::Request(request(&[0x19, 0x02, 0xFF])),
            Command::Request(request(&[0x19, 0x0A])),
        ];
        for command in commands {
            assert_eq!(Command::parse(&command.encode()), Ok(command.clone()));
        }
    }

    /// SIMULATED: pure parsing, no stream.
    #[test]
    fn parsing_ignores_spaces_and_case_as_the_adapter_does() {
        assert_eq!(
            Command::parse("at sh 7e0"),
            Ok(Command::SetHeader(header(0x7E0)))
        );
        assert_eq!(
            Command::parse(" 22 f1 90 "),
            Ok(Command::Request(request(&[0x22, 0xF1, 0x90])))
        );
        let spaced = Command::parse("A T D P N");
        assert_eq!(spaced, Ok(Command::DescribeProtocolNumber));
    }

    /// SIMULATED: pure parsing, no stream.
    #[test]
    fn atsh_takes_exactly_three_hex_digits_of_an_11_bit_id() {
        assert_eq!(Command::SetHeader(header(0x7DF)).encode(), "ATSH7DF");
        assert_eq!(Command::SetHeader(header(0x0A)).encode(), "ATSH00A");
        for text in [
            "ATSH7E",
            "ATSH07E0",
            "ATSH18DAF110",
            "ATSHDA10F1",
            "ATSH",
            "ATSHXYZ",
            "ATSH+7E",
        ] {
            let result = Command::parse(text);
            assert!(
                matches!(result, Err(CoreError::Unsupported { .. })),
                "{text}"
            );
        }
        let wide = Command::parse("ATSH800");
        assert!(matches!(wide, Err(CoreError::InvalidArgument { .. })));
        assert!(Header::new(0x800).is_err());
    }

    /// SIMULATED: pure parsing, no stream.
    #[test]
    fn lookalikes_of_allowed_commands_are_refused() {
        for text in [
            "ATD",
            "ATDPNX",
            "A T D P N X",
            "ATIB96",
            "ATIFR",
            "ATI0",
            "ATE1",
            "ATH0",
            "ATS0",
            "ATRVX",
            "AT",
            "AT@2",
        ] {
            assert!(Command::parse(text).is_err(), "{text}");
        }
    }

    /// SIMULATED: pure parsing, no stream.
    #[test]
    fn empty_and_odd_length_hex_is_refused() {
        for text in [
            "",
            " ",
            "\r",
            "\r\n",
            "010",
            "0 1 0",
            "22F19",
            "2 2 F 1 9 0 0",
        ] {
            let result = Command::parse(text);
            assert!(
                matches!(result, Err(CoreError::InvalidArgument { .. })),
                "{text:?}"
            );
        }
        let empty = BusRequest::new(&[]);
        assert!(matches!(empty, Err(CoreError::InvalidArgument { .. })));
    }

    /// SIMULATED: pure parsing, no stream.
    #[test]
    fn write_and_control_services_are_not_on_the_list() {
        let refused: &[&[u8]] = &[
            &[0x04],
            &[0x06, 0x00],
            &[0x08, 0x01],
            &[0x02, 0x00, 0x00],
            &[0x11, 0x01],
            &[0x14, 0xFF, 0xFF, 0xFF],
            &[0x27, 0x01],
            &[0x28, 0x03, 0x01],
            &[0x2E, 0xF1, 0x90, 0x00],
            &[0x2F, 0x01, 0x00, 0x03],
            &[0x31, 0x01, 0xFF, 0x00],
            &[0x34, 0x00, 0x44, 0x00, 0x00, 0x00, 0x00],
            &[0x36, 0x01],
            &[0x37],
            &[0x85, 0x02],
            &[0x10, 0x02],
            &[0x10, 0x81],
            &[0x10],
            &[0x3E, 0x01],
            &[0x3E, 0x80],
            &[0x19, 0x04, 0x01, 0x02, 0x03, 0x01],
            &[0x19, 0x06],
            &[0x19, 0x02],
            &[0x22],
            &[0x22, 0xF1],
            &[0x01],
            &[0x03, 0x00],
        ];
        for bytes in refused {
            assert!(BusRequest::new(bytes).is_err(), "{bytes:02X?}");
        }
        assert!(matches!(
            BusRequest::new(&[0x01, 0x00, 0x20, 0x40, 0x60, 0x80, 0xA0, 0xC0]),
            Err(CoreError::Unsupported { .. })
        ));
    }
}
