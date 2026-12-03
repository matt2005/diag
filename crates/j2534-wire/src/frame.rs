// SPDX-License-Identifier: GPL-3.0-only
//! One link frame: 16-byte header, payload, CRC-32.
//!
//! Layout: bytes 0..4 magic `J253`, 4 version (1), 5 operation, 6..8 flags,
//! 8..12 sequence, 12..14 fragment offset, 14..16 payload length (at most
//! 1024), all little-endian. The CRC covers bytes 4 up to the end of the
//! payload and follows the payload.
//!
//! `decode` takes exactly one frame. Short input, trailing bytes, a wrong magic
//! or version, an oversize length and a CRC mismatch are all refused, and no
//! input can make it panic.

use crate::crc::crc32;

pub const MAGIC: [u8; 4] = *b"J253";
pub const VERSION: u8 = 1;
pub const HEADER_SIZE: usize = 16;
pub const CRC_SIZE: usize = 4;
/// Largest payload of one frame (`J2534_FRAGMENT_MAX`).
pub const FRAGMENT_MAX: usize = 1024;

/// More fragments of this request or response follow.
pub const FLAG_MORE: u16 = 1;
/// Host asks for the response fragment at an offset; the payload is empty.
pub const FLAG_FETCH: u16 = 2;
/// Device acknowledges a request fragment.
pub const FLAG_ACK: u16 = 4;
/// Host ends the held request with this sequence; the payload is empty.
pub const FLAG_WAKE: u16 = 8;
/// Set on every device-to-host frame.
pub const FLAG_RESPONSE: u16 = 128;

/// Why a frame was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// Fewer bytes than the header and the length it declares need.
    Short,
    /// More bytes than one frame holds.
    Trailing,
    BadMagic,
    BadVersion(u8),
    /// The payload is longer than 1024 bytes.
    TooLong(usize),
    BadCrc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub operation: u8,
    pub flags: u16,
    pub sequence: u32,
    pub fragment_offset: u16,
    pub payload: Vec<u8>,
}

impl Frame {
    /// Encodes the frame, or refuses a payload over 1024 bytes.
    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        let len = self.payload.len();
        if len > FRAGMENT_MAX {
            return Err(FrameError::TooLong(len));
        }
        let mut out = Vec::with_capacity(HEADER_SIZE + len + CRC_SIZE);
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(self.operation);
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.sequence.to_le_bytes());
        out.extend_from_slice(&self.fragment_offset.to_le_bytes());
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.extend_from_slice(&self.payload);
        let crc = crc32(&out[MAGIC.len()..]);
        out.extend_from_slice(&crc.to_le_bytes());
        Ok(out)
    }

    /// Decodes exactly one frame from `bytes`.
    pub fn decode(bytes: &[u8]) -> Result<Frame, FrameError> {
        if bytes.len() < HEADER_SIZE {
            return Err(FrameError::Short);
        }
        if bytes[..4] != MAGIC {
            return Err(FrameError::BadMagic);
        }
        if bytes[4] != VERSION {
            return Err(FrameError::BadVersion(bytes[4]));
        }
        let len = usize::from(u16::from_le_bytes([bytes[14], bytes[15]]));
        if len > FRAGMENT_MAX {
            return Err(FrameError::TooLong(len));
        }
        let total = HEADER_SIZE + len + CRC_SIZE;
        if bytes.len() < total {
            return Err(FrameError::Short);
        }
        if bytes.len() > total {
            return Err(FrameError::Trailing);
        }
        let crc_at = HEADER_SIZE + len;
        let stored = u32::from_le_bytes([
            bytes[crc_at],
            bytes[crc_at + 1],
            bytes[crc_at + 2],
            bytes[crc_at + 3],
        ]);
        if stored != crc32(&bytes[MAGIC.len()..crc_at]) {
            return Err(FrameError::BadCrc);
        }
        Ok(Frame {
            operation: bytes[5],
            flags: u16::from_le_bytes([bytes[6], bytes[7]]),
            sequence: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            fragment_offset: u16::from_le_bytes([bytes[12], bytes[13]]),
            payload: bytes[HEADER_SIZE..crc_at].to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Frame {
        Frame {
            operation: 2,
            flags: FLAG_RESPONSE,
            sequence: 0x0102_0304,
            fragment_offset: 0,
            payload: vec![0x08, 0x00],
        }
    }

    /// Worked out from the C layout, with the CRC taken from an independent
    /// implementation (Python zlib) over bytes 4..18.
    const SAMPLE_BYTES: [u8; 22] = [
        0x4A, 0x32, 0x35, 0x33, // "J253"
        0x01, // version
        0x02, // operation
        0x80, 0x00, // flags: RESPONSE
        0x04, 0x03, 0x02, 0x01, // sequence 0x01020304, little-endian
        0x00, 0x00, // fragment offset
        0x02, 0x00, // length
        0x08, 0x00, // payload
        0xEF, 0x90, 0xCB, 0xFA, // CRC-32 0xFACB90EF, little-endian
    ];

    #[test]
    fn round_trip() {
        let frame = Frame {
            operation: 9,
            flags: FLAG_MORE | FLAG_RESPONSE,
            sequence: u32::MAX,
            fragment_offset: 1024,
            payload: (0..=255).cycle().take(1024).collect(),
        };
        let bytes = frame.encode().unwrap();
        assert_eq!(bytes.len(), 1044);
        assert_eq!(Frame::decode(&bytes), Ok(frame));
    }

    #[test]
    fn hand_computed_bytes() {
        assert_eq!(sample().encode().unwrap(), SAMPLE_BYTES);
        assert_eq!(Frame::decode(&SAMPLE_BYTES), Ok(sample()));
    }

    #[test]
    fn crc_corruption_refused() {
        let mut bytes = SAMPLE_BYTES;
        bytes[21] ^= 1;
        assert_eq!(Frame::decode(&bytes), Err(FrameError::BadCrc));
        let mut bytes = SAMPLE_BYTES;
        bytes[16] ^= 1;
        assert_eq!(Frame::decode(&bytes), Err(FrameError::BadCrc));
    }

    #[test]
    fn magic_corruption_refused() {
        let mut bytes = SAMPLE_BYTES;
        bytes[0] = b'K';
        assert_eq!(Frame::decode(&bytes), Err(FrameError::BadMagic));
    }

    #[test]
    fn version_two_refused() {
        let mut bytes = SAMPLE_BYTES;
        bytes[4] = 2;
        assert_eq!(Frame::decode(&bytes), Err(FrameError::BadVersion(2)));
    }

    #[test]
    fn length_1025_refused() {
        let mut bytes = SAMPLE_BYTES.to_vec();
        bytes[14..16].copy_from_slice(&1025u16.to_le_bytes());
        assert_eq!(Frame::decode(&bytes), Err(FrameError::TooLong(1025)));
        let frame = Frame {
            payload: vec![0; 1025],
            ..sample()
        };
        assert_eq!(frame.encode(), Err(FrameError::TooLong(1025)));
    }

    #[test]
    fn every_prefix_refused() {
        for end in 0..SAMPLE_BYTES.len() {
            assert!(Frame::decode(&SAMPLE_BYTES[..end]).is_err(), "prefix {end}");
        }
        let long = sample().encode().unwrap();
        for end in 0..long.len() {
            assert!(Frame::decode(&long[..end]).is_err());
        }
    }

    #[test]
    fn trailing_bytes_refused() {
        let mut bytes = SAMPLE_BYTES.to_vec();
        bytes.push(0);
        assert_eq!(Frame::decode(&bytes), Err(FrameError::Trailing));
    }

    #[test]
    fn arbitrary_bytes_do_not_panic() {
        let mut state = 0x1234_5678u32;
        for size in 0..64 {
            let bytes: Vec<u8> = (0..size)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8
                })
                .collect();
            let _ = Frame::decode(&bytes);
        }
    }
}
