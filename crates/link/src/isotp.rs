// SPDX-License-Identifier: GPL-3.0-only
//! ISO 15765-2 (ISO-TP) PDU codec over classic CAN.
//!
//! This module only converts between payloads and the 8-byte CAN data of each
//! frame. It keeps no state, so the timing and sequencing rules live in `link`.
//! Frames are padded with zeros. ISO 15765-2 recommends 0xAA or 0xCC padding, but
//! no receiver here depends on the padding value.

use std::time::Duration;

use opencardev_core::CoreError;

/// Data bytes that fit in one classic CAN frame after the one-byte PCI.
pub const SINGLE_FRAME_MAX_DATA: usize = 7;
/// Data bytes in a first frame, after the two-byte PCI.
pub const FIRST_FRAME_DATA: usize = 6;
/// Data bytes in a consecutive frame, after the one-byte PCI.
pub const CONSECUTIVE_DATA: usize = 7;
/// The largest message a 12-bit first-frame length can describe. Longer messages
/// use the escaped 32-bit length.
pub const MAX_MESSAGE: usize = 0xFFF;
/// The largest message the escaped first frame can describe (a 32-bit length).
pub const MAX_ESCAPED_MESSAGE: usize = u32::MAX as usize;

/// Bytes of CAN data in one classic CAN frame.
const FRAME_BYTES: usize = 8;

/// Bytes of one frame left for the PCI and payload. Extended addressing spends the
/// first byte on the target address (ISO 15765-2 extended addressing).
const fn capacity(address: Option<u8>) -> usize {
    if address.is_some() {
        FRAME_BYTES - 1
    } else {
        FRAME_BYTES
    }
}

/// Most payload bytes one single frame carries with this addressing.
pub const fn single_frame_max(address: Option<u8>) -> usize {
    capacity(address) - 1
}

/// Payload bytes in each full consecutive frame with this addressing.
pub const fn consecutive_data(address: Option<u8>) -> usize {
    capacity(address) - 1
}

/// Payload bytes in the first frame of a message of `length` bytes. The escaped
/// length (messages over `MAX_MESSAGE`) takes four more PCI bytes.
pub const fn first_frame_data(address: Option<u8>, length: usize) -> usize {
    if length > MAX_MESSAGE {
        capacity(address) - 6
    } else {
        capacity(address) - 2
    }
}

/// The flow-control status, as ISO 15765-2 §9.6.5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowStatus {
    ContinueToSend,
    Wait,
    Overflow,
}

/// One decoded PDU. The data borrows from the frame it was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pdu<'a> {
    Single(&'a [u8]),
    First {
        length: usize,
        data: &'a [u8],
    },
    Consecutive {
        sequence: u8,
        data: &'a [u8],
    },
    FlowControl {
        status: FlowStatus,
        block_size: u8,
        st_min: u8,
    },
}

/// Encodes a payload as one ISO-TP single frame padded to eight bytes.
///
/// The PCI byte is `0x0N`, where `N` is the payload length. Payloads longer than
/// seven bytes need multi-frame transfer, so they are rejected here instead of
/// being truncated.
pub fn encode_single_frame(payload: &[u8]) -> Result<[u8; 8], CoreError> {
    encode_single_frame_addressed(None, payload)
}

/// As `encode_single_frame`, with the target address in byte 0 when `address` is set.
/// With extended addressing a single frame carries at most six payload bytes.
pub fn encode_single_frame_addressed(
    address: Option<u8>,
    payload: &[u8],
) -> Result<[u8; 8], CoreError> {
    if payload.is_empty() || payload.len() > single_frame_max(address) {
        return Err(CoreError::Unsupported {
            capability: "isotp single frame length",
        });
    }
    let (mut frame, at) = start_frame(address);
    frame[at] = payload.len() as u8;
    frame[at + 1..=at + payload.len()].copy_from_slice(payload);
    Ok(frame)
}

/// A zeroed frame with the target address in place, and the index of the PCI byte.
fn start_frame(address: Option<u8>) -> ([u8; 8], usize) {
    let mut frame = [0u8; 8];
    match address {
        Some(byte) => {
            frame[0] = byte;
            (frame, 1)
        }
        None => (frame, 0),
    }
}

/// Encodes the first frame of a multi-frame message. `data` is the first six
/// payload bytes, and `length` is the whole message length, from 8 to `MAX_MESSAGE`.
pub fn encode_first_frame(length: usize, data: &[u8]) -> [u8; 8] {
    debug_assert!(length <= MAX_MESSAGE);
    encode_first_frame_addressed(None, length, data)
}

/// Encodes a first frame. Lengths up to `MAX_MESSAGE` use the 12-bit length. Longer
/// lengths, up to `MAX_ESCAPED_MESSAGE`, use the escape: a 12-bit length of zero
/// followed by a 32-bit big-endian length. `data` must be exactly
/// `first_frame_data(address, length)` bytes.
pub fn encode_first_frame_addressed(address: Option<u8>, length: usize, data: &[u8]) -> [u8; 8] {
    debug_assert!((single_frame_max(address) + 1..=MAX_ESCAPED_MESSAGE).contains(&length));
    debug_assert_eq!(data.len(), first_frame_data(address, length));
    let (mut frame, at) = start_frame(address);
    let header = if length <= MAX_MESSAGE {
        frame[at] = 0x10 | (length >> 8) as u8;
        frame[at + 1] = length as u8;
        2
    } else {
        frame[at] = 0x10;
        frame[at + 1] = 0;
        frame[at + 2..at + 6].copy_from_slice(&(length as u32).to_be_bytes());
        6
    };
    frame[at + header..].copy_from_slice(data);
    frame
}

/// Encodes one consecutive frame. `sequence` is taken modulo 16, and `data` is up to
/// seven payload bytes.
pub fn encode_consecutive_frame(sequence: u8, data: &[u8]) -> [u8; 8] {
    encode_consecutive_frame_addressed(None, sequence, data)
}

/// As `encode_consecutive_frame`, with the target address in byte 0 when `address`
/// is set. With extended addressing a frame carries at most six payload bytes.
pub fn encode_consecutive_frame_addressed(
    address: Option<u8>,
    sequence: u8,
    data: &[u8],
) -> [u8; 8] {
    debug_assert!(data.len() <= consecutive_data(address));
    debug_assert!(sequence < 16);
    let (mut frame, at) = start_frame(address);
    frame[at] = 0x20 | sequence;
    frame[at + 1..=at + data.len()].copy_from_slice(data);
    frame
}

/// Encodes a flow-control frame.
pub fn encode_flow_control(status: FlowStatus, block_size: u8, st_min: u8) -> [u8; 8] {
    encode_flow_control_addressed(None, status, block_size, st_min)
}

/// As `encode_flow_control`, with the target address in byte 0 when `address` is set.
pub fn encode_flow_control_addressed(
    address: Option<u8>,
    status: FlowStatus,
    block_size: u8,
    st_min: u8,
) -> [u8; 8] {
    let (mut frame, at) = start_frame(address);
    frame[at] = 0x30
        | match status {
            FlowStatus::ContinueToSend => 0,
            FlowStatus::Wait => 1,
            FlowStatus::Overflow => 2,
        };
    frame[at + 1] = block_size;
    frame[at + 2] = st_min;
    frame
}

/// Decodes one PDU from the data of a CAN frame (the bytes after the CAN ID).
pub fn parse(data: &[u8]) -> Result<Pdu<'_>, CoreError> {
    parse_addressed(None, data)
}

/// Decodes one PDU from the data of a CAN frame. With `address` set, byte 0 must be
/// that extended address and the PCI starts at byte 1. A frame for another address
/// is a protocol error here, so callers that share a CAN ID filter it out first.
pub fn parse_addressed(address: Option<u8>, data: &[u8]) -> Result<Pdu<'_>, CoreError> {
    let data = match address {
        Some(expected) => {
            if data.first() != Some(&expected) {
                return Err(CoreError::Protocol {
                    what: "ISO-TP extended address mismatch",
                });
            }
            &data[1..]
        }
        None => data,
    };
    let cap = capacity(address);
    let pci = *data.first().ok_or(CoreError::Protocol {
        what: "empty ISO-TP frame",
    })?;
    match pci >> 4 {
        0 => {
            let length = usize::from(pci & 0x0F);
            if length == 0 || length >= cap || data.len() < 1 + length {
                return Err(CoreError::Protocol {
                    what: "single frame length",
                });
            }
            Ok(Pdu::Single(&data[1..=length]))
        }
        1 => {
            let second = *data.get(1).ok_or(CoreError::Protocol {
                what: "first frame without a length",
            })?;
            let short = usize::from(pci & 0x0F) << 8 | usize::from(second);
            let (length, header) = if short == 0 {
                let Some(escaped) = data.get(2..6) else {
                    return Err(CoreError::Protocol {
                        what: "short escaped first frame",
                    });
                };
                let length =
                    u32::from_be_bytes([escaped[0], escaped[1], escaped[2], escaped[3]]) as usize;
                // A length the 12-bit field can hold must not use the escape.
                if length <= MAX_MESSAGE {
                    return Err(CoreError::Protocol {
                        what: "escaped first frame length not above 4095",
                    });
                }
                (length, 6)
            } else {
                (short, 2)
            };
            if length < cap {
                return Err(CoreError::Protocol {
                    what: "first frame shorter than a single frame",
                });
            }
            if data.len() < cap {
                return Err(CoreError::Protocol {
                    what: "short first frame",
                });
            }
            Ok(Pdu::First {
                length,
                data: &data[header..cap],
            })
        }
        2 => {
            if data.len() < 2 {
                return Err(CoreError::Protocol {
                    what: "consecutive frame without data",
                });
            }
            let end = data.len().min(cap);
            Ok(Pdu::Consecutive {
                sequence: pci & 0x0F,
                data: &data[1..end],
            })
        }
        3 => {
            let status = match pci & 0x0F {
                0 => FlowStatus::ContinueToSend,
                1 => FlowStatus::Wait,
                2 => FlowStatus::Overflow,
                _ => {
                    return Err(CoreError::Protocol {
                        what: "unknown flow-control status",
                    });
                }
            };
            if data.len() < 3 {
                return Err(CoreError::Protocol {
                    what: "short flow-control frame",
                });
            }
            Ok(Pdu::FlowControl {
                status,
                block_size: data[1],
                st_min: data[2],
            })
        }
        _ => Err(CoreError::Protocol {
            what: "unknown ISO-TP frame type",
        }),
    }
}

/// Decodes one single frame and returns its payload.
pub fn decode_single_frame(frame: &[u8]) -> Result<&[u8], CoreError> {
    match parse(frame)? {
        Pdu::Single(payload) => Ok(payload),
        _ => Err(CoreError::Unsupported {
            capability: "isotp frame type other than single",
        }),
    }
}

/// The separation time that an STmin byte asks for (ISO 15765-2 §9.6.5.4).
///
/// `0x00` to `0x7F` are milliseconds. `0xF1` to `0xF9` are 100 to 900 microseconds.
/// Every other value is reserved, and ISO 15765-2 says to treat it as 127 ms.
pub fn st_min_duration(st_min: u8) -> Duration {
    match st_min {
        0x00..=0x7F => Duration::from_millis(u64::from(st_min)),
        0xF1..=0xF9 => Duration::from_micros(u64::from(st_min - 0xF0) * 100),
        _ => Duration::from_millis(127),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_frame_round_trips_and_pads_to_eight_bytes() {
        let frame = encode_single_frame(&[0x3E, 0x00]).expect("encode");
        assert_eq!(frame, [0x02, 0x3E, 0x00, 0, 0, 0, 0, 0]);
        assert_eq!(decode_single_frame(&frame).expect("decode"), &[0x3E, 0x00]);
    }

    #[test]
    fn longest_single_frame_is_accepted() {
        let payload = [1, 2, 3, 4, 5, 6, 7];
        let frame = encode_single_frame(&payload).expect("encode");
        assert_eq!(frame[0], 7);
        assert_eq!(decode_single_frame(&frame).expect("decode"), &payload);
    }

    #[test]
    fn oversized_or_empty_payloads_are_rejected_not_truncated() {
        assert!(encode_single_frame(&[0; 8]).is_err());
        assert!(encode_single_frame(&[]).is_err());
    }

    #[test]
    fn first_frame_and_length_overruns_are_rejected() {
        assert!(decode_single_frame(&[0x10, 0x08, 0, 0, 0, 0, 0, 0]).is_err());
        assert!(decode_single_frame(&[0x05, 0x01]).is_err());
        assert!(decode_single_frame(&[]).is_err());
    }

    #[test]
    fn first_frame_carries_a_twelve_bit_length() {
        let frame = encode_first_frame(0x123, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(frame, [0x11, 0x23, 1, 2, 3, 4, 5, 6]);
        assert_eq!(
            parse(&frame).expect("parse"),
            Pdu::First {
                length: 0x123,
                data: &[1, 2, 3, 4, 5, 6],
            }
        );
    }

    #[test]
    fn short_first_frame_lengths_are_protocol_errors() {
        // A first frame must describe more than seven bytes.
        assert!(matches!(
            parse(&[0x10, 0x07, 0, 0, 0, 0, 0, 0]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse(&[0x10, 0x14, 1, 2]),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn consecutive_frame_carries_the_four_bit_sequence_number() {
        let frame = encode_consecutive_frame(0x0F, &[9; 7]);
        assert_eq!(frame[0], 0x2F);
        assert_eq!(
            parse(&frame).expect("parse"),
            Pdu::Consecutive {
                sequence: 0x0F,
                data: &[9; 7],
            }
        );
    }

    #[test]
    #[should_panic]
    fn consecutive_frame_refuses_a_sequence_number_past_fifteen() {
        encode_consecutive_frame(16, &[9; 7]);
    }

    #[test]
    fn flow_control_round_trips_every_status() {
        for (status, code) in [
            (FlowStatus::ContinueToSend, 0x30),
            (FlowStatus::Wait, 0x31),
            (FlowStatus::Overflow, 0x32),
        ] {
            let frame = encode_flow_control(status, 4, 0x0A);
            assert_eq!(frame[0], code);
            assert_eq!(
                parse(&frame).expect("parse"),
                Pdu::FlowControl {
                    status,
                    block_size: 4,
                    st_min: 0x0A,
                }
            );
        }
    }

    #[test]
    fn unknown_pci_types_and_flow_statuses_are_protocol_errors() {
        assert!(matches!(
            parse(&[0x40, 0, 0]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse(&[0x34, 0, 0]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(parse(&[0x30, 0]), Err(CoreError::Protocol { .. })));
    }

    #[test]
    fn st_min_bytes_map_to_their_separation_times() {
        assert_eq!(st_min_duration(0x00), Duration::ZERO);
        assert_eq!(st_min_duration(0x7F), Duration::from_millis(127));
        assert_eq!(st_min_duration(0xF1), Duration::from_micros(100));
        assert_eq!(st_min_duration(0xF9), Duration::from_micros(900));
        // Reserved values are treated as the maximum.
        assert_eq!(st_min_duration(0x80), Duration::from_millis(127));
        assert_eq!(st_min_duration(0xFA), Duration::from_millis(127));
    }

    #[test]
    fn first_frame_length_accepts_eight_and_the_twelve_bit_maximum() {
        assert_eq!(
            parse(&[0x10, 0x08, 1, 2, 3, 4, 5, 6]).expect("parse"),
            Pdu::First {
                length: 8,
                data: &[1, 2, 3, 4, 5, 6],
            }
        );
        assert_eq!(
            parse(&[0x1F, 0xFF, 1, 2, 3, 4, 5, 6]).expect("parse"),
            Pdu::First {
                length: 4095,
                data: &[1, 2, 3, 4, 5, 6],
            }
        );
    }

    #[test]
    fn st_min_reserved_boundary_is_treated_as_127_ms() {
        // 0xF0 sits just below the microsecond range, so it is reserved.
        assert_eq!(st_min_duration(0xF0), Duration::from_millis(127));
    }

    #[test]
    fn first_frame_boundary_4095_uses_the_twelve_bit_length() {
        assert_eq!(first_frame_data(None, MAX_MESSAGE), 6);
        let frame = encode_first_frame_addressed(None, MAX_MESSAGE, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(frame, [0x1F, 0xFF, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn first_frame_boundary_4096_uses_the_escaped_length() {
        assert_eq!(first_frame_data(None, MAX_MESSAGE + 1), 2);
        let frame = encode_first_frame_addressed(None, MAX_MESSAGE + 1, &[1, 2]);
        assert_eq!(frame, [0x10, 0x00, 0x00, 0x00, 0x10, 0x00, 1, 2]);
        assert_eq!(
            parse(&frame).expect("parse"),
            Pdu::First {
                length: 4096,
                data: &[1, 2],
            }
        );
    }

    #[test]
    fn first_frame_boundary_maximum_uses_the_full_thirty_two_bit_length() {
        let frame = encode_first_frame_addressed(None, MAX_ESCAPED_MESSAGE, &[1, 2]);
        assert_eq!(frame, [0x10, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 1, 2]);
        assert_eq!(
            parse(&frame).expect("parse"),
            Pdu::First {
                length: MAX_ESCAPED_MESSAGE,
                data: &[1, 2],
            }
        );
    }

    #[test]
    fn escaped_first_frame_with_a_length_the_short_field_could_hold_is_refused() {
        for length in [0u8, 0x07, 0xFF] {
            assert!(matches!(
                parse(&[0x10, 0x00, 0, 0, 0, length, 1, 2]),
                Err(CoreError::Protocol { .. })
            ));
        }
        // 4095 is the largest length the 12-bit field holds, so the escape is not allowed.
        assert!(matches!(
            parse(&[0x10, 0x00, 0, 0, 0x0F, 0xFF, 1, 2]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse(&[0x10, 0x00, 0, 0, 0x10, 0x00]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse(&[0x10, 0x00, 0, 0]),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn extended_single_frame_puts_the_address_first_and_holds_six_bytes() {
        let frame = encode_single_frame_addressed(Some(0xF1), &[0x3E, 0x00]).expect("encode");
        assert_eq!(frame, [0xF1, 0x02, 0x3E, 0x00, 0, 0, 0, 0]);
        assert_eq!(
            parse_addressed(Some(0xF1), &frame).expect("parse"),
            Pdu::Single(&[0x3E, 0x00])
        );
        let longest = encode_single_frame_addressed(Some(0xF1), &[1, 2, 3, 4, 5, 6]).expect("six");
        assert_eq!(longest, [0xF1, 0x06, 1, 2, 3, 4, 5, 6]);
        assert!(encode_single_frame_addressed(Some(0xF1), &[0; 7]).is_err());
        assert!(encode_single_frame_addressed(Some(0xF1), &[]).is_err());
        // A seven-byte single frame is valid only without an address byte.
        assert!(parse_addressed(Some(0xF1), &[0xF1, 0x07, 1, 2, 3, 4, 5, 6]).is_err());
    }

    #[test]
    fn extended_first_frame_normal_and_escaped_lengths() {
        assert_eq!(first_frame_data(Some(1), 0x123), 5);
        let normal = encode_first_frame_addressed(Some(0xF1), 0x123, &[1, 2, 3, 4, 5]);
        assert_eq!(normal, [0xF1, 0x11, 0x23, 1, 2, 3, 4, 5]);
        assert_eq!(
            parse_addressed(Some(0xF1), &normal).expect("parse"),
            Pdu::First {
                length: 0x123,
                data: &[1, 2, 3, 4, 5],
            }
        );
        assert_eq!(first_frame_data(Some(1), MAX_MESSAGE), 5);
        assert_eq!(first_frame_data(Some(1), MAX_MESSAGE + 1), 1);
        let escaped = encode_first_frame_addressed(Some(0xF1), MAX_MESSAGE + 1, &[9]);
        assert_eq!(escaped, [0xF1, 0x10, 0x00, 0x00, 0x00, 0x10, 0x00, 9]);
        assert_eq!(
            parse_addressed(Some(0xF1), &escaped).expect("parse"),
            Pdu::First {
                length: 4096,
                data: &[9],
            }
        );
        let largest = encode_first_frame_addressed(Some(0xF1), MAX_ESCAPED_MESSAGE, &[9]);
        assert_eq!(largest, [0xF1, 0x10, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 9]);
        // Seven bytes fit a first frame with an address byte, because a single frame holds six.
        let seven = encode_first_frame_addressed(Some(0xF1), 7, &[1, 2, 3, 4, 5]);
        assert_eq!(seven, [0xF1, 0x10, 0x07, 1, 2, 3, 4, 5]);
        assert!(parse_addressed(Some(0xF1), &seven).is_ok());
        assert!(parse_addressed(Some(0xF1), &[0xF1, 0x10, 0x06, 1, 2, 3, 4, 5]).is_err());
    }

    #[test]
    fn extended_consecutive_and_flow_control_frames_round_trip() {
        let consecutive = encode_consecutive_frame_addressed(Some(0xF1), 3, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(consecutive, [0xF1, 0x23, 1, 2, 3, 4, 5, 6]);
        assert_eq!(
            parse_addressed(Some(0xF1), &consecutive).expect("parse"),
            Pdu::Consecutive {
                sequence: 3,
                data: &[1, 2, 3, 4, 5, 6],
            }
        );
        let flow = encode_flow_control_addressed(Some(0xF1), FlowStatus::Wait, 4, 0x0A);
        assert_eq!(flow, [0xF1, 0x31, 4, 0x0A, 0, 0, 0, 0]);
        assert_eq!(
            parse_addressed(Some(0xF1), &flow).expect("parse"),
            Pdu::FlowControl {
                status: FlowStatus::Wait,
                block_size: 4,
                st_min: 0x0A,
            }
        );
    }

    #[test]
    fn extended_parse_refuses_a_frame_for_another_address_or_with_no_pci() {
        let frame = encode_single_frame_addressed(Some(0xF1), &[0x3E]).expect("encode");
        assert!(matches!(
            parse_addressed(Some(0xF2), &frame),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse_addressed(Some(0xF1), &[0xF1]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse_addressed(Some(0xF1), &[]),
            Err(CoreError::Protocol { .. })
        ));
    }
}
