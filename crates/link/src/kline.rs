//! ISO 14230-2 (KWP 2000) and ISO 9141-2 K-Line message framing (ISO 14230-2 clause 4).
//!
//! A message is a format byte, a target and a source byte, an optional length byte,
//! the data field, and a checksum: the sum of every byte before it, mod 256 (clause
//! 4.3). The format byte's bits 7-6 select the address mode, and its bits 5-0 hold
//! the data length, or zero when a length byte follows the addresses (clause 4.1.4).
//! ISO 9141-2 CARB messages (format 0x68 or 0x48) carry the same three header bytes
//! but no length, so their data field runs to the checksum (clause 4.1.1).
//!
//! The adapter delivers each message whole (AD-13, `Framing::AdapterFramed`). On a bus
//! with checksum enabled the firmware appends the checksum on transmit and removes it
//! on receive, so this link sends and receives header and data only. On a bus with
//! checksum disabled the application owns the checksum, so this link appends it on
//! transmit and verifies and strips it on receive. The `Bus` the link is given carries
//! that flag, so the link and the connected bus cannot disagree.

use std::time::{Duration, Instant};

use opencardev_core::{Bus, CoreError, Frame, Framing, Transport, TransportReason};

use crate::MessageLink;

/// Largest data field a length-coded message carries: the length byte (clause 4.1.4).
pub const MAX_DATA: usize = 255;
/// Largest data field the six length bits of the format byte can state.
pub const SHORT_LENGTH_MAX: usize = 63;
/// Largest data field of an ISO 9141-2 CARB message, which has no length byte.
pub const CARB_MAX_DATA: usize = 7;

/// Format byte for a physically addressed request (address mode 10).
pub const FORMAT_PHYSICAL: u8 = 0x80;
/// Format byte for a functionally addressed request (address mode 11).
pub const FORMAT_FUNCTIONAL: u8 = 0xC0;
/// CARB request format byte, tester to vehicle (SAE J1979; `kline_codec.h` KLINE_FMT_CARB_REQ).
pub const FORMAT_CARB_REQUEST: u8 = 0x68;
/// CARB response format byte, vehicle to tester (`kline_codec.h` KLINE_FMT_CARB_RESP).
pub const FORMAT_CARB_RESPONSE: u8 = 0x48;
/// Functional target a CARB request is sent to (SAE J1979, `0x6A`).
pub const CARB_FUNCTIONAL_TARGET: u8 = 0x6A;
/// Target byte every CARB response carries, whoever asked (`kline_codec.h` KLINE_CARB_TESTER_ADDR).
pub const CARB_TESTER_TARGET: u8 = 0x6B;
/// The tester address a scan tool conventionally uses (VERIFY against a captured request).
pub const DEFAULT_TESTER: u8 = 0xF1;

/// Address mode, format byte bits 7-6 (clause 4.1.1).
const MODE_NONE: u8 = 0;
const MODE_CARB: u8 = 1;

/// A parsed message: its header bytes and data field, checksum already removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub format: u8,
    pub target: u8,
    pub source: u8,
    pub data: Vec<u8>,
}

/// The checksum: the sum of every byte, mod 256 (clause 4.3).
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte))
}

/// Encodes header and data, without a checksum.
///
/// `format` carries only the address mode: a length is written into its low six bits
/// here. CARB formats (`0x68`, `0x48`) take no length byte and are limited to seven
/// data bytes.
pub fn encode(format: u8, target: u8, source: u8, data: &[u8]) -> Result<Vec<u8>, CoreError> {
    if data.is_empty() {
        return Err(CoreError::InvalidArgument {
            what: "empty K-Line message",
        });
    }
    match format >> 6 {
        MODE_NONE => Err(CoreError::Unsupported {
            capability: "K-Line messages without address bytes",
        }),
        MODE_CARB => {
            if format != FORMAT_CARB_REQUEST && format != FORMAT_CARB_RESPONSE {
                return Err(CoreError::InvalidArgument {
                    what: "unknown CARB format byte",
                });
            }
            if data.len() > CARB_MAX_DATA {
                return Err(CoreError::Unsupported {
                    capability: "ISO 9141-2 messages over 7 data bytes",
                });
            }
            let mut out = vec![format, target, source];
            out.extend_from_slice(data);
            Ok(out)
        }
        _ => {
            if format & 0x3F != 0 {
                return Err(CoreError::InvalidArgument {
                    what: "format byte carries a length already",
                });
            }
            if data.len() > MAX_DATA {
                return Err(CoreError::Unsupported {
                    capability: "K-Line messages over 255 data bytes",
                });
            }
            let mut out = Vec::with_capacity(data.len() + 5);
            if data.len() <= SHORT_LENGTH_MAX {
                out.extend_from_slice(&[format | data.len() as u8, target, source]);
            } else {
                // Clause 4.1.4: zero length bits, and the length byte follows the addresses.
                out.extend_from_slice(&[format, target, source, data.len() as u8]);
            }
            out.extend_from_slice(data);
            Ok(out)
        }
    }
}

/// Parses one message that has no checksum on it.
///
/// Rejects a length that does not match the bytes received, in either direction, so a
/// frame with trailing bytes is an error rather than a longer message.
pub fn parse(frame: &[u8]) -> Result<Message, CoreError> {
    let Some(&format) = frame.first() else {
        return Err(CoreError::Protocol {
            what: "empty K-Line frame",
        });
    };
    match format >> 6 {
        MODE_NONE => Err(CoreError::Unsupported {
            capability: "K-Line messages without address bytes",
        }),
        MODE_CARB => {
            if format != FORMAT_CARB_REQUEST && format != FORMAT_CARB_RESPONSE {
                return Err(CoreError::Protocol {
                    what: "unknown CARB format byte",
                });
            }
            if frame.len() < 4 {
                return Err(CoreError::Protocol {
                    what: "K-Line frame has no data",
                });
            }
            Ok(Message {
                format,
                target: frame[1],
                source: frame[2],
                data: frame[3..].to_vec(),
            })
        }
        _ => {
            let (header, length) = if format & 0x3F != 0 {
                (3, usize::from(format & 0x3F))
            } else {
                if frame.len() < 4 {
                    return Err(CoreError::Protocol {
                        what: "K-Line length byte missing",
                    });
                }
                (4, usize::from(frame[3]))
            };
            if length == 0 {
                return Err(CoreError::Protocol {
                    what: "K-Line message with no data",
                });
            }
            if frame.len() != header + length {
                return Err(CoreError::Protocol {
                    what: "K-Line length does not match the frame",
                });
            }
            Ok(Message {
                format,
                target: frame[1],
                source: frame[2],
                data: frame[header..].to_vec(),
            })
        }
    }
}

/// Checks the checksum on the last byte and returns the bytes before it.
pub fn strip_checksum(frame: &[u8]) -> Result<&[u8], CoreError> {
    let Some((&received, body)) = frame.split_last() else {
        return Err(CoreError::Protocol {
            what: "empty K-Line frame",
        });
    };
    if body.is_empty() {
        return Err(CoreError::Protocol {
            what: "K-Line frame has no bytes before its checksum",
        });
    }
    if checksum(body) != received {
        return Err(CoreError::Protocol {
            what: "K-Line checksum mismatch",
        });
    }
    Ok(body)
}

/// Where a K-Line link's messages go: this tester and the ECU it talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KLineAddressing {
    pub tester: u8,
    pub ecu: u8,
}

/// Which header the link builds: physical addressing (ISO 14230-2) or CARB (ISO 9141-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Physical,
    Carb,
}

/// ISO 14230 or ISO 9141-2 over one K-Line transport. The transport must already be
/// connected on the same `Bus`.
pub struct KLineLink<'t, T: Transport> {
    transport: &'t mut T,
    dialect: Dialect,
    addressing: KLineAddressing,
    checksum: bool,
}

impl<'t, T: Transport> KLineLink<'t, T> {
    /// Checks the bus and the transport, then returns a link.
    ///
    /// Refuses a bus that is not K-Line, a transport that does not declare the bus at
    /// this rate, and a transport that frames the bus differently from the adapter.
    pub fn new(
        transport: &'t mut T,
        bus: &Bus,
        addressing: KLineAddressing,
    ) -> Result<Self, CoreError> {
        let (dialect, checksum) = match *bus {
            Bus::Iso9141 { checksum, .. } => (Dialect::Carb, checksum),
            Bus::Iso14230 { checksum, .. } => (Dialect::Physical, checksum),
            _ => {
                return Err(CoreError::InvalidArgument {
                    what: "bus is not a K-Line bus",
                });
            }
        };
        if addressing.tester == addressing.ecu {
            return Err(CoreError::InvalidArgument {
                what: "tester and ECU addresses must differ",
            });
        }
        let capabilities = transport.capabilities();
        capabilities.check(bus)?;
        let framing = capabilities
            .buses
            .iter()
            .find(|capability| capability.kind == bus.kind())
            .map(|capability| capability.framing);
        if framing != Some(Framing::AdapterFramed) {
            return Err(CoreError::Unsupported {
                capability: "adapter-framed K-Line messages",
            });
        }
        Ok(Self {
            transport,
            dialect,
            addressing,
            checksum,
        })
    }

    /// Sends one message. An empty payload is refused.
    pub fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
        let mut frame = match self.dialect {
            Dialect::Physical => encode(
                FORMAT_PHYSICAL,
                self.addressing.ecu,
                self.addressing.tester,
                payload,
            )?,
            Dialect::Carb => encode(
                FORMAT_CARB_REQUEST,
                CARB_FUNCTIONAL_TARGET,
                self.addressing.tester,
                payload,
            )?,
        };
        if !self.checksum {
            frame.push(checksum(&frame));
        }
        self.transport.send(&frame)
    }

    /// Waits up to `timeout` for one reply from the ECU to this tester.
    ///
    /// Returns `Ok(None)` when nothing arrives in time. A bus error or an overflow
    /// returns a transport error: K-Line has no partial message to discard, so the
    /// error is reported rather than dropped. Echoes of our own messages, frames for
    /// other addresses, and (with checksum disabled) frames with a bad checksum are
    /// skipped.
    pub fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let Some(frame) = self.transport.receive(deadline - now)? else {
                return Ok(None);
            };
            if frame.error_indication || frame.buffer_overflow {
                return Err(CoreError::Transport {
                    reason: TransportReason::Other,
                });
            }
            if frame.echo {
                continue;
            }
            if let Some(data) = self.accept(&frame)? {
                return Ok(Some(data));
            }
        }
    }

    /// The data field of a reply from the ECU, or `None` for a frame that is not one.
    ///
    /// A malformed frame is an error only when its header says it is for this tester.
    /// Otherwise it is noise from another conversation on the same wire.
    fn accept(&self, frame: &Frame) -> Result<Option<Vec<u8>>, CoreError> {
        let body = if self.checksum {
            frame.bytes.as_slice()
        } else {
            match strip_checksum(&frame.bytes) {
                Ok(body) => body,
                Err(_) => return Ok(None),
            }
        };
        match parse(body) {
            Ok(message) if self.is_reply(message.target, message.source) => Ok(Some(message.data)),
            Ok(_) => Ok(None),
            Err(error) if body.len() >= 3 && self.is_reply(body[1], body[2]) => Err(error),
            Err(_) => Ok(None),
        }
    }

    /// True when the target and source bytes say this frame is the ECU answering us.
    fn is_reply(&self, target: u8, source: u8) -> bool {
        let addressed_to = match self.dialect {
            Dialect::Physical => self.addressing.tester,
            Dialect::Carb => CARB_TESTER_TARGET,
        };
        target == addressed_to && source == self.addressing.ecu
    }
}

impl<T: Transport> MessageLink for KLineLink<'_, T> {
    fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
        KLineLink::send(self, payload)
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        KLineLink::receive(self, timeout)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use opencardev_core::{BitRates, BusCapability, BusKind, Capabilities, KLines, KwpInit};

    use super::*;

    const ECU: u8 = 0x10;

    /// A transport that returns scripted frames and records what was sent.
    struct ScriptedKLine {
        capabilities: Capabilities,
        sent: Vec<Vec<u8>>,
        inbox: VecDeque<Frame>,
    }

    impl ScriptedKLine {
        fn new(kind: BusKind, framing: Framing) -> Self {
            Self {
                capabilities: Capabilities {
                    buses: vec![BusCapability {
                        kind,
                        framing,
                        bitrates: BitRates::Range {
                            min: 1_200,
                            max: 15_625,
                        },
                    }],
                    ..Capabilities::default()
                },
                sent: Vec::new(),
                inbox: VecDeque::new(),
            }
        }

        fn push(&mut self, bytes: &[u8]) {
            self.inbox.push_back(frame(bytes));
        }
    }

    impl Transport for ScriptedKLine {
        fn capabilities(&self) -> &Capabilities {
            &self.capabilities
        }

        fn connect(&mut self, _bus: &Bus) -> Result<(), CoreError> {
            Ok(())
        }

        fn disconnect(&mut self) {}

        fn send(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
            self.sent.push(bytes.to_vec());
            Ok(())
        }

        fn receive(&mut self, _timeout: Duration) -> Result<Option<Frame>, CoreError> {
            Ok(self.inbox.pop_front())
        }
    }

    fn frame(bytes: &[u8]) -> Frame {
        Frame {
            timestamp_ms: 0,
            bytes: bytes.to_vec(),
            echo: false,
            error_indication: false,
            buffer_overflow: false,
            padding_error: false,
        }
    }

    fn kwp(checksum: bool) -> Bus {
        Bus::Iso14230 {
            bitrate_bps: 10_400,
            lines: KLines::KOnly,
            checksum,
            init: KwpInit::FiveBaud,
        }
    }

    fn carb(checksum: bool) -> Bus {
        Bus::Iso9141 {
            bitrate_bps: 10_400,
            lines: KLines::KOnly,
            checksum,
        }
    }

    fn addressing() -> KLineAddressing {
        KLineAddressing {
            tester: DEFAULT_TESTER,
            ecu: ECU,
        }
    }

    // Start communication request, SID 0x81 to the ECU at 0x33 (ISO 14230-2 Annex B
    // example): C1 33 F1 81 66. The checksum is the last byte.
    #[test]
    fn checksum_matches_the_iso_14230_start_communication_example() {
        assert_eq!(checksum(&[0xC1, 0x33, 0xF1, 0x81]), 0x66);
    }

    // The CARB PID 00 request, 68 6A F1 01 00, ends in C4 (ISO 9141-2 example).
    #[test]
    fn checksum_matches_the_carb_pid_zero_request() {
        assert_eq!(checksum(&[0x68, 0x6A, 0xF1, 0x01, 0x00]), 0xC4);
    }

    #[test]
    fn checksum_wraps_mod_256() {
        assert_eq!(checksum(&[0xFF, 0x02]), 0x01);
        assert_eq!(checksum(&[]), 0x00);
    }

    #[test]
    fn physical_request_puts_the_length_in_the_format_byte() {
        assert_eq!(
            encode(FORMAT_PHYSICAL, ECU, DEFAULT_TESTER, &[0x3E, 0x00]).expect("encode"),
            vec![0x82, 0x10, 0xF1, 0x3E, 0x00]
        );
    }

    #[test]
    fn round_trip_covers_the_short_and_length_byte_forms() {
        for len in [1usize, 63, 64, 255] {
            let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let frame = encode(FORMAT_PHYSICAL, ECU, DEFAULT_TESTER, &data).expect("encode");
            let message = parse(&frame).expect("parse");
            assert_eq!(message.data, data, "length {len}");
            assert_eq!(message.target, ECU);
            assert_eq!(message.source, DEFAULT_TESTER);
        }
    }

    #[test]
    fn lengths_above_63_use_a_length_byte_after_the_addresses() {
        let data = vec![0xAA; 64];
        let frame = encode(FORMAT_PHYSICAL, ECU, DEFAULT_TESTER, &data).expect("encode");
        assert_eq!(&frame[..4], &[0x80, 0x10, 0xF1, 0x40]);
        assert_eq!(frame.len(), 4 + 64);

        let frame = encode(FORMAT_PHYSICAL, ECU, DEFAULT_TESTER, &[0xAA; 63]).expect("encode");
        assert_eq!(frame[0], 0xBF);
        assert_eq!(frame.len(), 3 + 63);
    }

    #[test]
    fn encode_refuses_empty_oversized_and_length_carrying_input() {
        assert!(matches!(
            encode(FORMAT_PHYSICAL, ECU, DEFAULT_TESTER, &[]),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(matches!(
            encode(FORMAT_PHYSICAL, ECU, DEFAULT_TESTER, &[0; 256]),
            Err(CoreError::Unsupported { .. })
        ));
        assert!(matches!(
            encode(0x81, ECU, DEFAULT_TESTER, &[1]),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(matches!(
            encode(0x00, ECU, DEFAULT_TESTER, &[1]),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn carb_frames_have_no_length_byte_and_are_limited_to_seven_data_bytes() {
        let frame = encode(
            FORMAT_CARB_REQUEST,
            CARB_FUNCTIONAL_TARGET,
            DEFAULT_TESTER,
            &[0x01, 0x00],
        )
        .expect("encode");
        assert_eq!(frame, vec![0x68, 0x6A, 0xF1, 0x01, 0x00]);
        assert_eq!(
            parse(&[0x48, 0x6B, 0x10, 0x41, 0x00, 0xBE])
                .expect("parse")
                .data,
            vec![0x41, 0x00, 0xBE]
        );
        assert!(matches!(
            encode(
                FORMAT_CARB_REQUEST,
                CARB_FUNCTIONAL_TARGET,
                DEFAULT_TESTER,
                &[0; 8]
            ),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn parse_rejects_a_length_that_does_not_match_the_bytes() {
        // Format says two data bytes, three arrived.
        assert!(matches!(
            parse(&[0x82, 0x10, 0xF1, 0x3E, 0x00, 0x01]),
            Err(CoreError::Protocol { .. })
        ));
        // Format says three data bytes, two arrived.
        assert!(matches!(
            parse(&[0x83, 0x10, 0xF1, 0x3E, 0x00]),
            Err(CoreError::Protocol { .. })
        ));
        // Length byte says 5, only 2 arrived.
        assert!(matches!(
            parse(&[0x80, 0x10, 0xF1, 0x05, 0x3E, 0x00]),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn parse_rejects_zero_length_and_missing_length_bytes() {
        assert!(matches!(
            parse(&[0x80, 0x10, 0xF1, 0x00]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse(&[0x80, 0x10, 0xF1]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(parse(&[]), Err(CoreError::Protocol { .. })));
        assert!(matches!(
            parse(&[0x00, 0x10, 0xF1, 0x01, 0x00]),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn strip_checksum_accepts_a_good_sum_and_rejects_a_bad_one() {
        let good = [0xC1, 0x33, 0xF1, 0x81, 0x66];
        assert_eq!(strip_checksum(&good).expect("good"), &good[..4]);

        let bad = [0xC1, 0x33, 0xF1, 0x81, 0x67];
        assert!(matches!(
            strip_checksum(&bad),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            strip_checksum(&[]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            strip_checksum(&[0x00]),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn link_refuses_a_bus_that_is_not_k_line() {
        let mut transport = ScriptedKLine::new(BusKind::J1850Vpw, Framing::AdapterFramed);
        assert!(matches!(
            KLineLink::new(&mut transport, &Bus::J1850Vpw, addressing()),
            Err(CoreError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn link_refuses_a_transport_without_the_bus() {
        let mut transport = ScriptedKLine::new(BusKind::Iso9141, Framing::AdapterFramed);
        assert!(matches!(
            KLineLink::new(&mut transport, &kwp(true), addressing()),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn link_refuses_a_bus_framed_by_the_core_or_a_rate_outside_the_declared_range() {
        let mut raw = ScriptedKLine::new(BusKind::Iso14230, Framing::RawFrames);
        assert!(matches!(
            KLineLink::new(&mut raw, &kwp(true), addressing()),
            Err(CoreError::Unsupported { .. })
        ));

        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        let fast = Bus::Iso14230 {
            bitrate_bps: 15_626,
            lines: KLines::KOnly,
            checksum: true,
            init: KwpInit::FiveBaud,
        };
        assert!(matches!(
            KLineLink::new(&mut transport, &fast, addressing()),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn link_refuses_tester_and_ecu_with_the_same_address() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        let same = KLineAddressing {
            tester: ECU,
            ecu: ECU,
        };
        assert!(matches!(
            KLineLink::new(&mut transport, &kwp(true), same),
            Err(CoreError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn with_checksum_enabled_the_link_sends_header_and_data_only() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        KLineLink::new(&mut transport, &kwp(true), addressing())
            .expect("link")
            .send(&[0x3E, 0x00])
            .expect("send");
        assert_eq!(transport.sent, vec![vec![0x82, 0x10, 0xF1, 0x3E, 0x00]]);
    }

    #[test]
    fn with_checksum_disabled_the_link_appends_the_checksum() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        KLineLink::new(&mut transport, &kwp(false), addressing())
            .expect("link")
            .send(&[0x3E, 0x00])
            .expect("send");
        // 82 + 10 + F1 + 3E + 00 = 0x1C1, so the checksum is C1.
        assert_eq!(
            transport.sent,
            vec![vec![0x82, 0x10, 0xF1, 0x3E, 0x00, 0xC1]]
        );
    }

    #[test]
    fn carb_request_goes_to_the_functional_target() {
        let mut transport = ScriptedKLine::new(BusKind::Iso9141, Framing::AdapterFramed);
        KLineLink::new(&mut transport, &carb(true), addressing())
            .expect("link")
            .send(&[0x01, 0x00])
            .expect("send");
        assert_eq!(transport.sent, vec![vec![0x68, 0x6A, 0xF1, 0x01, 0x00]]);

        let mut checked = ScriptedKLine::new(BusKind::Iso9141, Framing::AdapterFramed);
        KLineLink::new(&mut checked, &carb(false), addressing())
            .expect("link")
            .send(&[0x01, 0x00])
            .expect("send");
        assert_eq!(checked.sent, vec![vec![0x68, 0x6A, 0xF1, 0x01, 0x00, 0xC4]]);
    }

    #[test]
    fn receive_strips_the_header_and_returns_the_data() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        transport.push(&[0x82, 0xF1, 0x10, 0x7E, 0x00]);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x7E, 0x00])
        );
    }

    #[test]
    fn receive_skips_other_ecus_other_testers_and_echoes() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        transport.push(&[0x82, 0xF1, 0x11, 0x7E, 0x00]);
        transport.push(&[0x82, 0xF2, 0x10, 0x7E, 0x00]);
        let mut echo = frame(&[0x82, 0x10, 0xF1, 0x3E, 0x00]);
        echo.echo = true;
        transport.inbox.push_back(echo);
        transport.push(&[0x82, 0xF1, 0x10, 0x7E, 0x00]);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x7E, 0x00])
        );
    }

    #[test]
    fn receive_with_checksum_disabled_verifies_and_strips_the_checksum() {
        let body = [0x82, 0xF1, 0x10, 0x7E, 0x00];
        let mut good = body.to_vec();
        good.push(checksum(&body));
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        let mut bad = good.clone();
        bad[5] ^= 0x01;
        transport.push(&bad);
        transport.push(&good);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(false), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x7E, 0x00])
        );
    }

    #[test]
    fn receive_reads_a_carb_response_from_the_ecu_named_in_its_third_byte() {
        let mut transport = ScriptedKLine::new(BusKind::Iso9141, Framing::AdapterFramed);
        transport.push(&[0x48, 0x6B, 0x11, 0x41, 0x00]);
        transport.push(&[0x48, 0x6B, 0x10, 0x41, 0x00, 0xBE]);
        assert_eq!(
            KLineLink::new(&mut transport, &carb(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x41, 0x00, 0xBE])
        );
    }

    #[test]
    fn idle_receive_returns_none() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            None
        );
    }

    #[test]
    fn a_bus_error_is_reported_as_a_transport_error() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        let mut error = frame(&[]);
        error.error_indication = true;
        transport.inbox.push_back(error);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10)),
            Err(CoreError::Transport {
                reason: TransportReason::Other,
            })
        );
    }

    #[test]
    fn a_malformed_frame_from_this_ecu_is_a_protocol_error() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        transport.push(&[0x82, 0xF1, 0x10, 0x7E]);
        assert!(matches!(
            KLineLink::new(&mut transport, &kwp(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn a_message_round_trips_between_two_links() {
        let request = vec![0x3E, 0x00];
        let mut tester = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        KLineLink::new(&mut tester, &kwp(false), addressing())
            .expect("link")
            .send(&request)
            .expect("send");

        // The ECU sees the tester's frame and answers with its header swapped.
        let heard = tester.sent[0].clone();
        assert_eq!(heard[1], ECU);
        let mut reply = vec![0x80 | request.len() as u8, DEFAULT_TESTER, ECU, 0x7E, 0x00];
        reply.push(checksum(&reply));
        let mut ecu = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        ecu.push(&reply);
        assert_eq!(
            KLineLink::new(&mut ecu, &kwp(false), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x7E, 0x00])
        );
    }

    #[test]
    fn receive_skips_a_reply_from_another_ecu_with_different_data() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        transport.push(&[0x82, 0xF1, 0x11, 0xDE, 0xAD]);
        transport.push(&[0x82, 0xF1, 0x10, 0x7E, 0x00]);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x7E, 0x00])
        );
    }

    #[test]
    fn receive_skips_a_frame_addressed_to_another_tester_with_different_data() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        transport.push(&[0x82, 0xF2, 0x10, 0xDE, 0xAD]);
        transport.push(&[0x82, 0xF1, 0x10, 0x7E, 0x00]);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x7E, 0x00])
        );
    }

    #[test]
    fn carb_reply_with_another_target_byte_is_skipped() {
        let mut transport = ScriptedKLine::new(BusKind::Iso9141, Framing::AdapterFramed);
        transport.push(&[0x48, 0xF1, 0x10, 0xDE, 0xAD]);
        transport.push(&[0x48, 0x6B, 0x10, 0x41, 0x00, 0xBE]);
        assert_eq!(
            KLineLink::new(&mut transport, &carb(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x41, 0x00, 0xBE])
        );
    }

    #[test]
    fn receive_with_checksum_disabled_skips_a_frame_whose_checksum_fails() {
        let bad_body = [0x82, 0xF1, 0x10, 0xDE, 0xAD];
        let mut bad = bad_body.to_vec();
        bad.push(checksum(&bad_body) ^ 0x01);
        let good_body = [0x82, 0xF1, 0x10, 0x7E, 0x00];
        let mut good = good_body.to_vec();
        good.push(checksum(&good_body));
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        transport.push(&bad);
        transport.push(&good);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(false), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x7E, 0x00])
        );
    }

    #[test]
    fn buffer_overflow_is_reported_as_a_transport_error() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        let mut overflow = frame(&[0x82, 0xF1, 0x10, 0x7E, 0x00]);
        overflow.buffer_overflow = true;
        transport.inbox.push_back(overflow);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10)),
            Err(CoreError::Transport {
                reason: TransportReason::Other,
            })
        );
    }

    #[test]
    fn echo_frames_are_skipped_even_when_their_header_looks_like_a_reply() {
        let mut transport = ScriptedKLine::new(BusKind::Iso14230, Framing::AdapterFramed);
        let mut echo = frame(&[0x82, 0xF1, 0x10, 0xDE, 0xAD]);
        echo.echo = true;
        transport.inbox.push_back(echo);
        transport.push(&[0x82, 0xF1, 0x10, 0x7E, 0x00]);
        assert_eq!(
            KLineLink::new(&mut transport, &kwp(true), addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x7E, 0x00])
        );
    }

    #[test]
    fn parse_reads_the_carb_request_format_byte() {
        let message = parse(&[0x68, 0x6A, 0xF1, 0x01, 0x00]).expect("parse");
        assert_eq!(message.format, FORMAT_CARB_REQUEST);
        assert_eq!(message.target, CARB_FUNCTIONAL_TARGET);
        assert_eq!(message.source, DEFAULT_TESTER);
        assert_eq!(message.data, vec![0x01, 0x00]);
    }

    #[test]
    fn parse_rejects_carb_format_bytes_other_than_the_two_defined_ones() {
        assert!(matches!(
            parse(&[0x58, 0x6B, 0x10, 0x41, 0x00]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse(&[0x78, 0x6B, 0x10, 0x41, 0x00]),
            Err(CoreError::Protocol { .. })
        ));
    }
}
