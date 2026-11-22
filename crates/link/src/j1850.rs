//! SAE J1850 VPW and PWM message framing (SAE J1850 clause 4 header, CRC of clause 5.4.1).
//!
//! A frame is a three-byte header (priority and type, target, source), a data field of
//! one to eight bytes, and a CRC-8 over everything before it. The whole frame is at most
//! twelve bytes (`J1850_MAX_FRAME`, `main/j1850_common.h`), which leaves eight for data.
//! The CRC is polynomial 0x1D, initial value 0xFF, final XOR 0xFF.
//!
//! The adapter builds and checks the CRC on both J1850 modulations. J2534 offers
//! `CHECKSUM_DISABLED` only on K-Line (`main/j2534.c`, the `allowed` flags), and the
//! firmware appends the CRC on transmit and strips it on receive (`main/j1850_vpw.c`,
//! `main/j1850_pwm.c`, `crc_tx`/`crc_rx` default on). So the link sends and receives
//! header and data. The CRC functions here are for a transport that does not frame the
//! bus itself.

use std::time::{Duration, Instant};

use opencardev_core::{Bus, CoreError, Frame, Framing, Transport, TransportReason};

use crate::MessageLink;

/// Bytes in the three-byte header.
pub const HEADER_LEN: usize = 3;
/// Largest data field: a twelve-byte frame less the header and the CRC.
pub const MAX_DATA: usize = 8;
/// Header bit 4 (`H`): clear for a three-byte header, set for a single-byte one.
pub const HEADER_SINGLE_BYTE: u8 = 0x10;
/// Priority and type byte for a physically addressed request: priority 3, no in-frame
/// response (`K` set), physical addressing (`Y` set). Bit layout from
/// `main/j1850_common.h` (`J1850_HDR_*_BIT`). The value is VERIFY against a captured
/// request from a physically addressed tester.
pub const PHYSICAL_REQUEST_HEADER: u8 = 0x6C;
/// The tester address a scan tool conventionally uses (VERIFY).
pub const DEFAULT_TESTER: u8 = 0xF1;
/// The raw CRC register after a clean frame, before the final XOR (`J1850_CRC_RESIDUE`).
pub const CRC_RESIDUE: u8 = 0xC4;

/// A parsed frame: its header and data field, CRC already removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub header: u8,
    pub target: u8,
    pub source: u8,
    pub data: Vec<u8>,
}

/// The CRC-8 of clause 5.4.1: polynomial 0x1D, initial 0xFF, final XOR 0xFF.
///
/// The check value over `"123456789"` is 0x4B (the CRC catalogue's `CRC-8/SAE-J1850`).
pub fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0xFFu8;
    for byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x1D
            } else {
                crc << 1
            };
        }
    }
    !crc
}

/// Encodes header and data, without a CRC.
pub fn encode(header: u8, target: u8, source: u8, data: &[u8]) -> Result<Vec<u8>, CoreError> {
    if header & HEADER_SINGLE_BYTE != 0 {
        return Err(CoreError::Unsupported {
            capability: "single-byte J1850 headers",
        });
    }
    if data.is_empty() {
        return Err(CoreError::InvalidArgument {
            what: "empty J1850 message",
        });
    }
    if data.len() > MAX_DATA {
        return Err(CoreError::Unsupported {
            capability: "J1850 messages over 8 data bytes",
        });
    }
    let mut out = vec![header, target, source];
    out.extend_from_slice(data);
    Ok(out)
}

/// Parses one frame that has no CRC on it.
pub fn parse(frame: &[u8]) -> Result<Message, CoreError> {
    if frame.len() < HEADER_LEN + 1 {
        return Err(CoreError::Protocol {
            what: "J1850 frame shorter than its header and one data byte",
        });
    }
    if frame[0] & HEADER_SINGLE_BYTE != 0 {
        return Err(CoreError::Unsupported {
            capability: "single-byte J1850 headers",
        });
    }
    if frame.len() - HEADER_LEN > MAX_DATA {
        return Err(CoreError::Protocol {
            what: "J1850 frame longer than twelve bytes",
        });
    }
    Ok(Message {
        header: frame[0],
        target: frame[1],
        source: frame[2],
        data: frame[HEADER_LEN..].to_vec(),
    })
}

/// Appends the CRC to a frame.
pub fn with_crc(frame: &[u8]) -> Vec<u8> {
    let mut out = frame.to_vec();
    out.push(crc8(frame));
    out
}

/// Checks the CRC on the last byte and returns the bytes before it.
pub fn strip_crc(frame: &[u8]) -> Result<&[u8], CoreError> {
    let Some((&received, body)) = frame.split_last() else {
        return Err(CoreError::Protocol {
            what: "empty J1850 frame",
        });
    };
    if body.is_empty() {
        return Err(CoreError::Protocol {
            what: "J1850 frame has no bytes before its CRC",
        });
    }
    if crc8(body) != received {
        return Err(CoreError::Protocol {
            what: "J1850 CRC mismatch",
        });
    }
    Ok(body)
}

/// Where a J1850 link's messages go: this tester and the ECU it talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct J1850Addressing {
    pub tester: u8,
    pub ecu: u8,
}

/// SAE J1850 (VPW or PWM) over one transport. The transport must already be connected
/// on the same `Bus`.
pub struct J1850Link<'t, T: Transport> {
    transport: &'t mut T,
    addressing: J1850Addressing,
    /// Largest data field this bus accepts from the host. PWM is one byte less than
    /// VPW: the adapter refuses a PWM message over ten bytes including its header
    /// (`main/j2534.c`, `validate_message`, the J1850 branch).
    max_data: usize,
}

/// Largest data field the adapter accepts from the host on VPW (eleven bytes with the
/// header, and the CRC is added on the wire).
const VPW_HOST_DATA_MAX: usize = 8;
/// Largest data field the adapter accepts from the host on PWM (`main/j2534.c`).
const PWM_HOST_DATA_MAX: usize = 7;

impl<'t, T: Transport> J1850Link<'t, T> {
    /// Checks the bus and the transport, then returns a link.
    ///
    /// Refuses a bus that is not J1850, a transport that does not declare the bus, and
    /// a transport that frames the bus itself.
    pub fn new(
        transport: &'t mut T,
        bus: &Bus,
        addressing: J1850Addressing,
    ) -> Result<Self, CoreError> {
        let max_data = match bus {
            Bus::J1850Vpw => VPW_HOST_DATA_MAX,
            Bus::J1850Pwm => PWM_HOST_DATA_MAX,
            _ => {
                return Err(CoreError::InvalidArgument {
                    what: "bus is not a J1850 bus",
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
                capability: "adapter-framed J1850 messages",
            });
        }
        Ok(Self {
            transport,
            addressing,
            max_data,
        })
    }

    /// Sends one message. The adapter appends the CRC.
    pub fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
        if payload.len() > self.max_data {
            return Err(CoreError::Unsupported {
                capability: "J1850 messages longer than this bus accepts from the host",
            });
        }
        let frame = encode(
            PHYSICAL_REQUEST_HEADER,
            self.addressing.ecu,
            self.addressing.tester,
            payload,
        )?;
        self.transport.send(&frame)
    }

    /// Waits up to `timeout` for one reply from the ECU to this tester.
    ///
    /// Returns `Ok(None)` when nothing arrives in time. A bus error or an overflow
    /// returns a transport error. Echoes of our own frames and frames for other
    /// addresses are skipped. The adapter has already dropped frames with a bad CRC.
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
    /// A malformed frame is an error only when its header says it is for this tester.
    fn accept(&self, frame: &Frame) -> Result<Option<Vec<u8>>, CoreError> {
        let bytes = &frame.bytes;
        match parse(bytes) {
            Ok(message) if self.is_reply(message.target, message.source) => Ok(Some(message.data)),
            Ok(_) => Ok(None),
            Err(error) if bytes.len() >= HEADER_LEN && self.is_reply(bytes[1], bytes[2]) => {
                Err(error)
            }
            Err(_) => Ok(None),
        }
    }

    fn is_reply(&self, target: u8, source: u8) -> bool {
        target == self.addressing.tester && source == self.addressing.ecu
    }
}

impl<T: Transport> MessageLink for J1850Link<'_, T> {
    fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
        J1850Link::send(self, payload)
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        J1850Link::receive(self, timeout)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use opencardev_core::{BitRates, BusCapability, BusKind, Capabilities};

    use super::*;

    const ECU: u8 = 0x10;

    /// A transport that returns scripted frames and records what was sent.
    struct ScriptedJ1850 {
        capabilities: Capabilities,
        sent: Vec<Vec<u8>>,
        inbox: VecDeque<Frame>,
    }

    impl ScriptedJ1850 {
        fn new(kind: BusKind, framing: Framing, rate: u32) -> Self {
            let rates: &'static [u32] = match rate {
                10_400 => &[10_400],
                _ => &[41_600],
            };
            Self {
                capabilities: Capabilities {
                    buses: vec![BusCapability {
                        kind,
                        framing,
                        bitrates: BitRates::Fixed(rates),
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

    impl Transport for ScriptedJ1850 {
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

    fn addressing() -> J1850Addressing {
        J1850Addressing {
            tester: DEFAULT_TESTER,
            ecu: ECU,
        }
    }

    // The standard check value of the CRC-8/SAE-J1850 catalogue entry (VERIFY against
    // the catalogue; the implementation and this value were derived independently).
    #[test]
    fn crc8_matches_the_catalogue_check_value() {
        assert_eq!(crc8(b"123456789"), 0x4B);
    }

    // Hand derivation: the register starts at FF and the byte 00 leaves it at FF.
    // Eight shifts with polynomial 1D take FF to C4, and the final XOR gives 3B.
    #[test]
    fn crc8_of_a_single_zero_byte_is_derived_by_hand() {
        assert_eq!(crc8(&[0x00]), 0x3B);
    }

    // Hand derivation: FF XOR FF is 00, and eight shifts of 00 stay 00, so the final XOR gives FF.
    #[test]
    fn crc8_of_a_single_ff_byte_is_ff() {
        assert_eq!(crc8(&[0xFF]), 0xFF);
    }

    #[test]
    fn a_frame_with_its_crc_leaves_the_residue() {
        let frame = with_crc(&[0x61, 0x6A, 0xF1, 0x01, 0x00]);
        // Feeding the CRC byte through the register lands on the residue, C4 before
        // the final XOR, which is 3B after it.
        assert_eq!(crc8(&frame), !CRC_RESIDUE);
        assert_eq!(strip_crc(&frame).expect("good"), &frame[..5]);
    }

    #[test]
    fn strip_crc_rejects_a_bad_crc_and_an_empty_frame() {
        let mut frame = with_crc(&[0x61, 0x6A, 0xF1, 0x01, 0x00]);
        let last = frame.len() - 1;
        frame[last] ^= 0x80;
        assert!(matches!(strip_crc(&frame), Err(CoreError::Protocol { .. })));
        assert!(matches!(strip_crc(&[]), Err(CoreError::Protocol { .. })));
        assert!(matches!(
            strip_crc(&[0x00]),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn encode_and_parse_round_trip_at_the_data_limits() {
        for len in [1usize, 8] {
            let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let frame =
                encode(PHYSICAL_REQUEST_HEADER, ECU, DEFAULT_TESTER, &data).expect("encode");
            let message = parse(&frame).expect("parse");
            assert_eq!(message.header, PHYSICAL_REQUEST_HEADER);
            assert_eq!(message.target, ECU);
            assert_eq!(message.source, DEFAULT_TESTER);
            assert_eq!(message.data, data);
        }
    }

    #[test]
    fn encode_refuses_empty_oversized_and_single_byte_headers() {
        assert!(matches!(
            encode(PHYSICAL_REQUEST_HEADER, ECU, DEFAULT_TESTER, &[]),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(matches!(
            encode(PHYSICAL_REQUEST_HEADER, ECU, DEFAULT_TESTER, &[0; 9]),
            Err(CoreError::Unsupported { .. })
        ));
        assert!(matches!(
            encode(0x78, ECU, DEFAULT_TESTER, &[1]),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn parse_rejects_frames_with_no_data_or_too_much_data() {
        assert!(matches!(
            parse(&[0x48, 0xF1, 0x10]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            // Nine data bytes: one more than the twelve-byte frame allows.
            parse(&[0x48, 0xF1, 0x10, 0x41, 0, 0, 0, 0, 0, 0, 0, 0]),
            Err(CoreError::Protocol { .. })
        ));
        assert!(matches!(
            parse(&[0x58, 0xF1, 0x10, 0x41]),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn link_refuses_a_bus_that_is_not_j1850() {
        let mut transport = ScriptedJ1850::new(BusKind::Iso14230, Framing::AdapterFramed, 10_400);
        let bus = Bus::Iso14230 {
            bitrate_bps: 10_400,
            lines: opencardev_core::KLines::KOnly,
            checksum: true,
            init: opencardev_core::KwpInit::FiveBaud,
        };
        assert!(matches!(
            J1850Link::new(&mut transport, &bus, addressing()),
            Err(CoreError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn link_refuses_a_transport_without_the_bus_or_with_the_wrong_framing() {
        let mut missing = ScriptedJ1850::new(BusKind::J1850Pwm, Framing::AdapterFramed, 41_600);
        assert!(matches!(
            J1850Link::new(&mut missing, &Bus::J1850Vpw, addressing()),
            Err(CoreError::Unsupported { .. })
        ));

        let mut raw = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::RawFrames, 10_400);
        assert!(matches!(
            J1850Link::new(&mut raw, &Bus::J1850Vpw, addressing()),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn link_sends_header_and_data_and_leaves_the_crc_to_the_adapter() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing())
            .expect("link")
            .send(&[0x01, 0x00])
            .expect("send");
        assert_eq!(transport.sent, vec![vec![0x6C, 0x10, 0xF1, 0x01, 0x00]]);
    }

    #[test]
    fn link_works_on_pwm_at_its_fixed_rate() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Pwm, Framing::AdapterFramed, 41_600);
        J1850Link::new(&mut transport, &Bus::J1850Pwm, addressing())
            .expect("link")
            .send(&[0x01, 0x00])
            .expect("send");
        assert_eq!(transport.sent.len(), 1);
    }

    #[test]
    fn the_host_data_limit_depends_on_the_modulation() {
        // The adapter refuses a PWM message over ten bytes with its header, so PWM
        // takes seven data bytes from the host and VPW takes eight.
        let mut pwm = ScriptedJ1850::new(BusKind::J1850Pwm, Framing::AdapterFramed, 41_600);
        let mut link = J1850Link::new(&mut pwm, &Bus::J1850Pwm, addressing()).expect("link");
        assert!(matches!(
            link.send(&[0; 8]),
            Err(CoreError::Unsupported { .. })
        ));
        link.send(&[0; 7]).expect("seven bytes");

        let mut vpw = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        J1850Link::new(&mut vpw, &Bus::J1850Vpw, addressing())
            .expect("link")
            .send(&[0; 8])
            .expect("eight bytes");
    }

    #[test]
    fn receive_strips_the_header_and_returns_the_data() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        transport.push(&[0x48, 0xF1, 0x10, 0x41, 0x00, 0xBE]);
        assert_eq!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x41, 0x00, 0xBE])
        );
    }

    #[test]
    fn receive_skips_other_ecus_echoes_and_idle_time() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        transport.push(&[0x48, 0xF1, 0x11, 0x41, 0x00]);
        let mut echo = frame(&[0x6C, 0x10, 0xF1, 0x01, 0x00]);
        echo.echo = true;
        transport.inbox.push_back(echo);
        transport.push(&[0x48, 0xF1, 0x10, 0x41, 0x00]);
        assert_eq!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x41, 0x00])
        );

        let mut idle = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        assert_eq!(
            J1850Link::new(&mut idle, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            None
        );
    }

    #[test]
    fn a_bus_error_is_reported_as_a_transport_error() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        let mut error = frame(&[]);
        error.error_indication = true;
        transport.inbox.push_back(error);
        assert_eq!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10)),
            Err(CoreError::Transport {
                reason: TransportReason::Other,
            })
        );
    }

    #[test]
    fn a_malformed_frame_from_this_ecu_is_a_protocol_error() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        transport.push(&[0x48, 0xF1, 0x10]);
        assert!(matches!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn a_message_round_trips_between_two_links() {
        let mut tester = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        J1850Link::new(&mut tester, &Bus::J1850Vpw, addressing())
            .expect("link")
            .send(&[0x01, 0x00])
            .expect("send");

        // The ECU answers with the header's target and source swapped, and the adapter
        // adds the CRC on the wire, so the ECU's inbox holds the frame with its CRC.
        let heard = &tester.sent[0];
        assert_eq!(heard[1], ECU);
        let reply = with_crc(&[0x48, 0xF1, 0x10, 0x41, 0x00]);
        let mut ecu = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        // The adapter strips the CRC on receive, so the link gets the frame without it.
        ecu.push(&reply[..reply.len() - 1]);
        assert_eq!(
            J1850Link::new(&mut ecu, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x41, 0x00])
        );
    }

    #[test]
    fn receive_skips_a_reply_from_another_ecu_with_different_data() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        transport.push(&[0x48, 0xF1, 0x11, 0xDE, 0xAD]);
        transport.push(&[0x48, 0xF1, 0x10, 0x41, 0x00]);
        assert_eq!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x41, 0x00])
        );
    }

    #[test]
    fn receive_skips_a_frame_addressed_to_another_tester_with_different_data() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        transport.push(&[0x48, 0xF2, 0x10, 0xDE, 0xAD]);
        transport.push(&[0x48, 0xF1, 0x10, 0x41, 0x00]);
        assert_eq!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x41, 0x00])
        );
    }

    #[test]
    fn echo_frames_are_skipped_even_when_their_header_looks_like_a_reply() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        let mut echo = frame(&[0x48, 0xF1, 0x10, 0xDE]);
        echo.echo = true;
        transport.inbox.push_back(echo);
        transport.push(&[0x48, 0xF1, 0x10, 0x41, 0x00]);
        assert_eq!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(vec![0x41, 0x00])
        );
    }

    #[test]
    fn buffer_overflow_is_reported_as_a_transport_error() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        let mut overflow = frame(&[0x48, 0xF1, 0x10, 0x41, 0x00]);
        overflow.buffer_overflow = true;
        transport.inbox.push_back(overflow);
        assert_eq!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing())
                .expect("link")
                .receive(Duration::from_millis(10)),
            Err(CoreError::Transport {
                reason: TransportReason::Other,
            })
        );
    }

    #[test]
    fn link_refuses_tester_and_ecu_with_the_same_address() {
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 10_400);
        let same = J1850Addressing {
            tester: ECU,
            ecu: ECU,
        };
        assert!(matches!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, same),
            Err(CoreError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn link_refuses_a_bus_rate_the_transport_does_not_declare() {
        // The transport declares 41.6 kbit/s for VPW; the bus is 10.4 kbit/s.
        let mut transport = ScriptedJ1850::new(BusKind::J1850Vpw, Framing::AdapterFramed, 41_600);
        assert!(matches!(
            J1850Link::new(&mut transport, &Bus::J1850Vpw, addressing()),
            Err(CoreError::Unsupported { .. })
        ));
    }
}
