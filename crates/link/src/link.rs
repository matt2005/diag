//! ISO 15765-2 over raw CAN frames: segmentation, flow control, and reassembly.
//! Normal and extended addressing are supported, and so is the escaped 32-bit message
//! length for messages over 4095 bytes.
//!
//! The link runs on a transport that declares raw CAN as `RawFrames` (AD-8). It
//! builds the 4-byte CAN ID in front of each frame and strips it on receive (AD-13).
//! Services see complete messages only (AD-6). A transport that segments ISO-TP
//! itself (`AdapterFramed`) is not wrapped by this link.

use std::time::{Duration, Instant};

use opencardev_core::{
    BusKind, CoreError, Frame, Framing, IsoTpAddressing, Transport, TransportReason,
};

use crate::isotp::{
    FlowStatus, MAX_ESCAPED_MESSAGE, Pdu, consecutive_data, encode_consecutive_frame_addressed,
    encode_first_frame_addressed, encode_flow_control_addressed, encode_single_frame_addressed,
    first_frame_data, parse_addressed, single_frame_max, st_min_duration,
};

/// Bytes of CAN identifier in front of each frame's data (AD-13).
const ID_BYTES: usize = 4;
/// Flow-control waits a sender accepts before it gives up (ISO 15765-2 N_WFTmax).
const MAX_FLOW_WAITS: u32 = 10;

/// The longest message this end accepts from a first frame. A longer announced length
/// is answered with an Overflow flow control frame and the transfer is aborted, so a
/// peer cannot make the receiver hold gigabytes.
///
/// 4095 is the largest length a normal (non-escaped) first frame can announce, so by
/// default the receiver refuses every escaped first frame. It is a default, not a
/// protocol limit: change this one constant, or set `LinkSettings::max_receive_length`
/// per link, to accept longer messages, up to `MAX_ESCAPED_MESSAGE`.
pub const MAX_RECEIVE_LENGTH: usize = 4095;

/// How this end receives multi-frame messages, and how long it waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkSettings {
    /// Consecutive frames the sender may send before it waits for another flow
    /// control. Zero means send the whole message without waiting.
    pub block_size: u8,
    /// Separation time asked of the sender, as an STmin byte.
    pub st_min: u8,
    /// How long a sender waits for a flow-control frame (N_Bs).
    pub n_bs: Duration,
    /// How long a receiver waits for each consecutive frame (N_Cr).
    pub n_cr: Duration,
    /// The longest announced message length this end accepts. Defaults to
    /// `MAX_RECEIVE_LENGTH`.
    pub max_receive_length: usize,
}

impl Default for LinkSettings {
    fn default() -> Self {
        Self {
            block_size: 0,
            st_min: 0,
            n_bs: Duration::from_millis(1000),
            n_cr: Duration::from_millis(1000),
            max_receive_length: MAX_RECEIVE_LENGTH,
        }
    }
}

/// Refuses a frame the adapter flagged with an ISO 15765 padding error. The frame
/// is never parsed or reassembled: its data cannot be trusted, and accepting it
/// silently would pass a possibly corrupt diagnostic message to the services.
fn refuse_padding_error(frame: &Frame) -> Result<(), CoreError> {
    if frame.padding_error {
        return Err(CoreError::Protocol {
            what: "ISO 15765 padding error reported by the adapter",
        });
    }
    Ok(())
}

/// Refuses empty messages and messages longer than the escaped 32-bit length can carry.
fn check_send_length(length: usize) -> Result<(), CoreError> {
    if length == 0 {
        return Err(CoreError::InvalidArgument {
            what: "empty ISO-TP message",
        });
    }
    if length > MAX_ESCAPED_MESSAGE {
        return Err(CoreError::Unsupported {
            capability: "ISO-TP messages over 4294967295 bytes",
        });
    }
    Ok(())
}

/// A multi-frame message being received.
struct Reassembly {
    buffer: Vec<u8>,
    length: usize,
    /// The sequence number the next consecutive frame must carry.
    sequence: u8,
    /// Consecutive frames received since the last flow-control frame we sent.
    in_block: u32,
    /// The time by which the next consecutive frame must arrive.
    cr_deadline: Instant,
}

/// ISO-TP over one raw CAN transport. The transport must already be connected.
pub struct IsoTpLink<'t, T: Transport> {
    transport: &'t mut T,
    addressing: IsoTpAddressing,
    settings: LinkSettings,
}

impl<'t, T: Transport> IsoTpLink<'t, T> {
    /// Checks the addressing and the transport, then returns a link with default settings.
    pub fn new(transport: &'t mut T, addressing: IsoTpAddressing) -> Result<Self, CoreError> {
        addressing.validate()?;
        let raw = transport
            .capabilities()
            .buses
            .iter()
            .find(|bus| bus.kind == BusKind::RawCan)
            .ok_or(CoreError::Unsupported {
                capability: BusKind::RawCan.name(),
            })?;
        if raw.framing != Framing::RawFrames {
            return Err(CoreError::Unsupported {
                capability: "raw CAN frames for the ISO-TP link",
            });
        }
        Ok(Self {
            transport,
            addressing,
            settings: LinkSettings::default(),
        })
    }

    pub fn with_settings(mut self, settings: LinkSettings) -> Self {
        self.settings = settings;
        self
    }

    /// The extended address byte this end puts in front of each frame it sends.
    fn tx_address(&self) -> Option<u8> {
        self.addressing.extended.map(|extended| extended.transmit)
    }

    /// The extended address byte the peer puts in front of each frame it sends.
    fn rx_address(&self) -> Option<u8> {
        self.addressing.extended.map(|extended| extended.receive)
    }

    /// Sends one complete message, segmenting it when it does not fit one single frame
    /// (seven bytes, or six with extended addressing). Messages over 4095 bytes use the
    /// escaped 32-bit first-frame length, up to 4294967295 bytes.
    pub fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
        check_send_length(payload.len())?;
        let tx = self.tx_address();
        if payload.len() <= single_frame_max(tx) {
            return self.transmit(encode_single_frame_addressed(tx, payload)?);
        }

        let first = first_frame_data(tx, payload.len());
        self.transmit(encode_first_frame_addressed(
            tx,
            payload.len(),
            &payload[..first],
        ))?;
        let mut offset = first;
        let mut sequence: u8 = 1;
        while offset < payload.len() {
            let (block_size, st_min) = self.await_flow_control()?;
            let mut in_block: u32 = 0;
            while offset < payload.len() && (block_size == 0 || in_block < u32::from(block_size)) {
                // The separation time applies between consecutive frames. The flow
                // control frame that started this block already gave the gap.
                if in_block > 0 {
                    std::thread::sleep(st_min_duration(st_min));
                }
                let end = (offset + consecutive_data(tx)).min(payload.len());
                self.transmit(encode_consecutive_frame_addressed(
                    tx,
                    sequence,
                    &payload[offset..end],
                ))?;
                offset = end;
                sequence = (sequence + 1) % 16;
                in_block += 1;
            }
        }
        Ok(())
    }

    /// Waits up to `timeout` for a complete message from the peer.
    ///
    /// A malformed or out-of-sequence PDU from the peer during reassembly ends the
    /// message with a `Protocol` error. The partial message is discarded, because
    /// ISO 15765-2 leaves recovery to the implementation and resending the rest of
    /// a message cannot be trusted.
    ///
    /// Returns `Ok(None)` when nothing arrives in time. Once a multi-frame message has
    /// started, the wait is governed by N_Cr instead, and the call returns the whole
    /// message or an error. A single frame that arrives during a multi-frame message
    /// ends that message and is returned.
    pub fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        let idle_deadline = Instant::now() + timeout;
        let mut message: Option<Reassembly> = None;
        loop {
            let deadline = message.as_ref().map_or(idle_deadline, |m| m.cr_deadline);
            let frame = match self.next_frame(deadline)? {
                Some(frame) => frame,
                None => {
                    return match message {
                        Some(_) => Err(CoreError::Timeout),
                        None => Ok(None),
                    };
                }
            };
            if frame.error_indication || frame.buffer_overflow {
                if message.is_some() {
                    return Err(CoreError::Transport {
                        reason: TransportReason::Other,
                    });
                }
                // A corrupt frame on an idle bus is dropped, not reported.
                continue;
            }
            refuse_padding_error(&frame)?;
            match parse_addressed(self.rx_address(), &frame.bytes[ID_BYTES..])? {
                Pdu::Single(payload) => return Ok(Some(payload.to_vec())),
                Pdu::First { length, data } => {
                    if length > self.settings.max_receive_length {
                        // ISO 15765-2 flow status 2: tell the sender we cannot take this
                        // length. Any message in progress is dropped with it, and no
                        // buffer is allocated for the announced length.
                        self.transmit(encode_flow_control_addressed(
                            self.tx_address(),
                            FlowStatus::Overflow,
                            0,
                            0,
                        ))?;
                        return Err(CoreError::Protocol {
                            what: "first frame announces a length over the receive limit",
                        });
                    }
                    self.transmit(encode_flow_control_addressed(
                        self.tx_address(),
                        FlowStatus::ContinueToSend,
                        self.settings.block_size,
                        self.settings.st_min,
                    ))?;
                    message = Some(Reassembly {
                        buffer: data.to_vec(),
                        length,
                        sequence: 1,
                        in_block: 0,
                        cr_deadline: Instant::now() + self.settings.n_cr,
                    });
                }
                Pdu::Consecutive { sequence, data } => {
                    // A consecutive frame with no message in progress is stray. Drop it.
                    let Some(state) = message.as_mut() else {
                        continue;
                    };
                    if sequence != state.sequence {
                        return Err(CoreError::Protocol {
                            what: "consecutive frame out of sequence",
                        });
                    }
                    let room = state.length - state.buffer.len();
                    state
                        .buffer
                        .extend_from_slice(&data[..data.len().min(room)]);
                    state.sequence = (sequence + 1) % 16;
                    state.in_block += 1;
                    state.cr_deadline = Instant::now() + self.settings.n_cr;
                    if state.buffer.len() == state.length {
                        return Ok(message.take().map(|done| done.buffer));
                    }
                    if self.settings.block_size > 0
                        && state.in_block == u32::from(self.settings.block_size)
                    {
                        state.in_block = 0;
                        self.transmit(encode_flow_control_addressed(
                            self.tx_address(),
                            FlowStatus::ContinueToSend,
                            self.settings.block_size,
                            self.settings.st_min,
                        ))?;
                    }
                }
                // The peer's flow control answers our sends. Nothing is pending to answer.
                Pdu::FlowControl { .. } => {}
            }
        }
    }

    /// Waits for the peer's flow control that lets the next block go out.
    fn await_flow_control(&mut self) -> Result<(u8, u8), CoreError> {
        let mut waits = 0;
        loop {
            let deadline = Instant::now() + self.settings.n_bs;
            let frame = self.next_frame(deadline)?.ok_or(CoreError::Timeout)?;
            if frame.error_indication || frame.buffer_overflow {
                return Err(CoreError::Transport {
                    reason: TransportReason::Other,
                });
            }
            refuse_padding_error(&frame)?;
            match parse_addressed(self.rx_address(), &frame.bytes[ID_BYTES..])? {
                Pdu::FlowControl {
                    status: FlowStatus::ContinueToSend,
                    block_size,
                    st_min,
                } => return Ok((block_size, st_min)),
                Pdu::FlowControl {
                    status: FlowStatus::Wait,
                    ..
                } => {
                    waits += 1;
                    if waits > MAX_FLOW_WAITS {
                        return Err(CoreError::Protocol {
                            what: "too many flow-control waits",
                        });
                    }
                }
                Pdu::FlowControl {
                    status: FlowStatus::Overflow,
                    ..
                } => {
                    return Err(CoreError::Protocol {
                        what: "receiver reported a flow-control overflow",
                    });
                }
                _ => {
                    return Err(CoreError::Protocol {
                        what: "unexpected frame while waiting for flow control",
                    });
                }
            }
        }
    }

    /// Returns the next frame from the peer, or any frame that carries a bus error,
    /// before `deadline`. `None` means the deadline passed.
    fn next_frame(&mut self, deadline: Instant) -> Result<Option<Frame>, CoreError> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let Some(frame) = self.transport.receive(deadline - now)? else {
                continue;
            };
            if frame.error_indication || frame.buffer_overflow || self.is_from_peer(&frame) {
                return Ok(Some(frame));
            }
        }
    }

    /// A frame belongs to this conversation when it carries the receive identifier and,
    /// with extended addressing, the receive address in its first data byte.
    fn is_from_peer(&self, frame: &Frame) -> bool {
        let Some(data) = frame.bytes.get(ID_BYTES..).filter(|data| !data.is_empty()) else {
            return false;
        };
        let id = u32::from_be_bytes([
            frame.bytes[0],
            frame.bytes[1],
            frame.bytes[2],
            frame.bytes[3],
        ]);
        id == self.addressing.receive_id
            && self.rx_address().is_none_or(|address| data[0] == address)
    }

    /// Sends one 8-byte PDU on the transmit identifier.
    fn transmit(&mut self, pdu: [u8; 8]) -> Result<(), CoreError> {
        let mut data = Vec::with_capacity(ID_BYTES + pdu.len());
        data.extend_from_slice(&self.addressing.transmit_id.to_be_bytes());
        data.extend_from_slice(&pdu);
        self.transport.send(&data)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use opencardev_core::{BitRates, BusCapability, CanIdWidth, Capabilities};

    use super::*;
    use crate::isotp::{
        MAX_MESSAGE, encode_consecutive_frame, encode_first_frame, encode_flow_control,
    };

    const TX: u32 = 0x7E0;
    const RX: u32 = 0x7E8;

    /// A transport that returns scripted frames and records what was sent.
    struct ScriptedCan {
        capabilities: Capabilities,
        sent: Vec<Vec<u8>>,
        inbox: VecDeque<Frame>,
        /// Time each queued frame takes to arrive. A frame that takes longer than the
        /// caller's timeout stays queued and `receive` returns `None`.
        frame_delay: Duration,
    }

    impl ScriptedCan {
        fn new(framing: Framing) -> Self {
            Self {
                capabilities: Capabilities {
                    buses: vec![BusCapability {
                        kind: BusKind::RawCan,
                        framing,
                        bitrates: BitRates::Fixed(&[500_000]),
                    }],
                    ..Capabilities::default()
                },
                sent: Vec::new(),
                inbox: VecDeque::new(),
                frame_delay: Duration::ZERO,
            }
        }

        /// Queues a frame from the peer: `pdu` is the 8-byte CAN data.
        fn push_from_peer(&mut self, pdu: &[u8]) {
            self.inbox.push_back(can(RX, pdu));
        }

        /// The PDU data of every frame sent, with the ID prefix removed.
        fn sent_pdus(&self) -> Vec<Vec<u8>> {
            self.sent
                .iter()
                .map(|frame| frame[ID_BYTES..].to_vec())
                .collect()
        }
    }

    impl Transport for ScriptedCan {
        fn capabilities(&self) -> &Capabilities {
            &self.capabilities
        }

        fn connect(&mut self, _bus: &opencardev_core::Bus) -> Result<(), CoreError> {
            Ok(())
        }

        fn disconnect(&mut self) {}

        fn send(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
            self.sent.push(bytes.to_vec());
            Ok(())
        }

        fn receive(&mut self, timeout: Duration) -> Result<Option<Frame>, CoreError> {
            if self.inbox.is_empty() {
                return Ok(None);
            }
            if self.frame_delay > timeout {
                std::thread::sleep(timeout);
                return Ok(None);
            }
            std::thread::sleep(self.frame_delay);
            Ok(self.inbox.pop_front())
        }
    }

    fn can(id: u32, data: &[u8]) -> Frame {
        let mut bytes = id.to_be_bytes().to_vec();
        bytes.extend_from_slice(data);
        Frame {
            timestamp_ms: 0,
            bytes,
            echo: false,
            error_indication: false,
            buffer_overflow: false,
            padding_error: false,
        }
    }

    fn addressing() -> IsoTpAddressing {
        IsoTpAddressing {
            id_width: CanIdWidth::Bits11,
            receive_id: RX,
            transmit_id: TX,
            extended: None,
        }
    }

    /// Settings that keep the waits short, so timeout tests finish quickly.
    fn quick() -> LinkSettings {
        LinkSettings {
            n_bs: Duration::from_millis(20),
            n_cr: Duration::from_millis(20),
            ..LinkSettings::default()
        }
    }

    /// Extended addressing: this end sends to 0x10 and the peer sends to 0xF1.
    fn extended_addressing() -> IsoTpAddressing {
        IsoTpAddressing {
            extended: Some(opencardev_core::ExtendedAddress {
                receive: 0xF1,
                transmit: 0x10,
            }),
            ..addressing()
        }
    }

    fn cts(block_size: u8) -> [u8; 8] {
        encode_flow_control(FlowStatus::ContinueToSend, block_size, 0)
    }

    #[test]
    fn link_refuses_a_transport_that_frames_isotp_itself() {
        let mut transport = ScriptedCan::new(Framing::AdapterFramed);
        assert!(matches!(
            IsoTpLink::new(&mut transport, addressing()),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn link_accepts_extended_addressing_and_refuses_bad_identifiers() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        assert!(IsoTpLink::new(&mut transport, extended_addressing()).is_ok());
        let wide = IsoTpAddressing {
            transmit_id: 0x800,
            ..addressing()
        };
        assert!(matches!(
            IsoTpLink::new(&mut transport, wide),
            Err(CoreError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn single_frame_send_prefixes_the_transmit_identifier() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&[0x3E, 0x00])
            .expect("send");
        assert_eq!(
            transport.sent,
            vec![vec![
                0x00, 0x00, 0x07, 0xE0, 0x02, 0x3E, 0x00, 0, 0, 0, 0, 0
            ]]
        );
    }

    #[test]
    fn multi_frame_send_waits_for_flow_control_then_sends_consecutive_frames() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&cts(0));
        let payload: Vec<u8> = (1..=20).collect();
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");

        assert_eq!(
            transport.sent_pdus(),
            vec![
                vec![0x10, 0x14, 1, 2, 3, 4, 5, 6],
                vec![0x21, 7, 8, 9, 10, 11, 12, 13],
                vec![0x22, 14, 15, 16, 17, 18, 19, 20],
            ]
        );
    }

    #[test]
    fn send_honours_block_size_by_waiting_for_each_flow_control() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&cts(1));
        transport.push_from_peer(&cts(1));
        let payload: Vec<u8> = (1..=20).collect();
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");

        let pdus = transport.sent_pdus();
        assert_eq!(pdus.len(), 3);
        assert_eq!(pdus[1][0], 0x21);
        assert_eq!(pdus[2][0], 0x22);
    }

    #[test]
    fn flow_control_wait_is_followed_by_the_next_flow_control() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_flow_control(FlowStatus::Wait, 0, 0));
        transport.push_from_peer(&cts(0));
        let payload: Vec<u8> = (1..=10).collect();
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");
        assert_eq!(transport.sent_pdus().len(), 2);
    }

    #[test]
    fn flow_control_overflow_and_too_many_waits_are_protocol_errors() {
        let mut overflow = ScriptedCan::new(Framing::RawFrames);
        overflow.push_from_peer(&encode_flow_control(FlowStatus::Overflow, 0, 0));
        let payload: Vec<u8> = (1..=10).collect();
        assert!(matches!(
            IsoTpLink::new(&mut overflow, addressing())
                .expect("link")
                .send(&payload),
            Err(CoreError::Protocol { .. })
        ));

        let mut waits = ScriptedCan::new(Framing::RawFrames);
        for _ in 0..=MAX_FLOW_WAITS {
            waits.push_from_peer(&encode_flow_control(FlowStatus::Wait, 0, 0));
        }
        assert!(matches!(
            IsoTpLink::new(&mut waits, addressing())
                .expect("link")
                .send(&payload),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn missing_flow_control_times_out() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let payload: Vec<u8> = (1..=10).collect();
        let result = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(quick())
            .send(&payload);
        assert_eq!(result, Err(CoreError::Timeout));
    }

    #[test]
    fn sequence_numbers_wrap_after_fifteen() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&cts(0));
        // First frame (6) plus 16 consecutive frames (7 each) is 118 bytes.
        let payload: Vec<u8> = (0..118).map(|i| i as u8).collect();
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");

        let pdus = transport.sent_pdus();
        assert_eq!(pdus.len(), 17);
        assert_eq!(pdus[15][0], 0x2F);
        assert_eq!(pdus[16][0], 0x20);
    }

    #[test]
    fn send_rejects_empty_and_oversized_messages() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert!(matches!(
            link.send(&[]),
            Err(CoreError::InvalidArgument { .. })
        ));
        // Past 4095 bytes the escaped length applies, so only the 32-bit limit refuses.
        // A payload that large cannot be allocated in a test, so the check runs on the length.
        assert!(check_send_length(MAX_MESSAGE + 1).is_ok());
        assert!(check_send_length(MAX_ESCAPED_MESSAGE).is_ok());
        assert!(matches!(
            check_send_length(0),
            Err(CoreError::InvalidArgument { .. })
        ));
        #[cfg(target_pointer_width = "64")]
        assert!(matches!(
            check_send_length(MAX_ESCAPED_MESSAGE + 1),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn receive_single_frame_ignores_frames_from_other_identifiers() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.inbox.push_back(can(0x7DF, &[0x02, 0x01, 0x0C]));
        transport.push_from_peer(&[0x02, 0x50, 0x01, 0, 0, 0, 0, 0]);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(vec![0x50, 0x01])
        );
    }

    #[test]
    fn idle_receive_returns_none_at_the_timeout() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            None
        );
    }

    #[test]
    fn multi_frame_receive_sends_flow_control_and_reassembles() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        transport.push_from_peer(&encode_consecutive_frame(1, &[7, 8, 9, 10, 11, 12, 13]));
        transport.push_from_peer(&encode_consecutive_frame(2, &[14, 15, 16, 17, 18, 19, 20]));
        let payload: Vec<u8> = (1..=20).collect();
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(payload)
        );
        assert_eq!(transport.sent_pdus(), vec![cts(0).to_vec()]);
        assert_eq!(&transport.sent[0][..4], &TX.to_be_bytes());
    }

    #[test]
    fn receive_with_block_size_asks_for_another_flow_control_each_block() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        transport.push_from_peer(&encode_consecutive_frame(1, &[7, 8, 9, 10, 11, 12, 13]));
        transport.push_from_peer(&encode_consecutive_frame(2, &[14, 15, 16, 17, 18, 19, 20]));
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(LinkSettings {
                block_size: 1,
                ..LinkSettings::default()
            });
        assert!(
            link.receive(Duration::from_millis(10))
                .expect("receive")
                .is_some()
        );
        // One flow control after the first frame, and one after the first block of one.
        // The last block completes the message, so it asks for nothing more.
        assert_eq!(transport.sent_pdus().len(), 2);
    }

    #[test]
    fn out_of_sequence_consecutive_frame_is_a_protocol_error() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        transport.push_from_peer(&encode_consecutive_frame(2, &[7; 7]));
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn a_stalled_multi_frame_message_times_out_on_n_cr() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(quick());
        assert_eq!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Timeout)
        );
    }

    #[test]
    fn a_bus_error_during_reassembly_aborts_the_message() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        let mut error = can(RX, &[]);
        error.error_indication = true;
        transport.inbox.push_back(error);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Transport {
                reason: TransportReason::Other,
            })
        );
    }

    fn padding_error_frame(pdu: &[u8]) -> Frame {
        let mut frame = can(RX, pdu);
        frame.padding_error = true;
        frame
    }

    #[test]
    fn a_single_frame_with_a_padding_error_is_refused() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport
            .inbox
            .push_back(padding_error_frame(&[0x02, 0x50, 0x01, 0, 0, 0, 0, 0]));
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { what }) if what.contains("padding")
        ));
    }

    #[test]
    fn a_consecutive_frame_with_a_padding_error_is_refused_and_not_reassembled() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        transport
            .inbox
            .push_back(padding_error_frame(&encode_consecutive_frame(1, &[7; 7])));
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { what }) if what.contains("padding")
        ));
    }

    #[test]
    fn a_flow_control_frame_with_a_padding_error_is_refused() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.inbox.push_back(padding_error_frame(&cts(0)));
        let payload: Vec<u8> = (1..=10).collect();
        let result = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload);
        assert!(matches!(result, Err(CoreError::Protocol { .. })));
        // Only the first frame went out; no consecutive frame followed the refused flow control.
        assert_eq!(transport.sent_pdus().len(), 1);
    }

    #[test]
    fn a_bus_error_on_an_idle_bus_is_dropped() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let mut error = can(RX, &[]);
        error.error_indication = true;
        transport.inbox.push_back(error);
        transport.push_from_peer(&[0x01, 0x3E, 0, 0, 0, 0, 0, 0]);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(vec![0x3E])
        );
    }

    #[test]
    fn a_single_frame_during_reassembly_replaces_the_partial_message() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        transport.push_from_peer(&[0x01, 0x7F, 0, 0, 0, 0, 0, 0]);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(vec![0x7F])
        );
    }

    #[test]
    fn a_message_round_trips_between_two_links() {
        // Each side's frames become the other side's inbox, with the identifiers swapped.
        let payload: Vec<u8> = (0..100).map(|i| i as u8).collect();
        let mut sender = ScriptedCan::new(Framing::RawFrames);
        sender.push_from_peer(&cts(0));
        IsoTpLink::new(&mut sender, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");

        let mut receiver = ScriptedCan::new(Framing::RawFrames);
        let mirrored = IsoTpAddressing {
            receive_id: TX,
            transmit_id: RX,
            ..addressing()
        };
        for frame in &sender.sent {
            receiver.inbox.push_back(can(TX, &frame[ID_BYTES..]));
        }
        let mut link = IsoTpLink::new(&mut receiver, mirrored).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(payload)
        );
    }

    /// Queues a first frame and the consecutive frames that carry the rest of `payload`.
    fn push_message(transport: &mut ScriptedCan, payload: &[u8]) {
        transport.push_from_peer(&encode_first_frame(payload.len(), &payload[..6]));
        for (index, chunk) in payload[6..].chunks(7).enumerate() {
            transport.push_from_peer(&encode_consecutive_frame(((index + 1) % 16) as u8, chunk));
        }
    }

    #[test]
    fn send_eight_bytes_uses_a_first_frame_and_a_two_byte_consecutive_frame() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&cts(0));
        let payload: Vec<u8> = (1..=8).collect();
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");
        assert_eq!(
            transport.sent_pdus(),
            vec![
                vec![0x10, 0x08, 1, 2, 3, 4, 5, 6],
                vec![0x21, 7, 8, 0, 0, 0, 0, 0],
            ]
        );
    }

    #[test]
    fn send_4095_bytes_is_accepted_and_sequence_wraps_on_the_wire() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&cts(0));
        let payload: Vec<u8> = (0..4095).map(|i| i as u8).collect();
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");

        // Six bytes in the first frame, then 4089 bytes in 585 consecutive frames.
        let pdus = transport.sent_pdus();
        assert_eq!(pdus.len(), 586);
        assert_eq!(&pdus[0][..2], &[0x10 | 0x0F, 0xFF]);
        for (index, pdu) in pdus.iter().enumerate().skip(1) {
            assert_eq!(pdu[0], 0x20 | (index % 16) as u8, "frame {index}");
        }
        assert_eq!(pdus[585][1], payload[4094]);
    }

    #[test]
    fn send_waits_for_each_blocks_flow_control_before_the_next_block() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&cts(1));
        transport.push_from_peer(&encode_flow_control(FlowStatus::Overflow, 0, 0));
        let payload: Vec<u8> = (1..=20).collect();
        let result = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload);
        assert!(matches!(result, Err(CoreError::Protocol { .. })));
        // The first frame and the one consecutive frame that fit in the first block.
        assert_eq!(transport.sent_pdus().len(), 2);
    }

    #[test]
    fn send_applies_separation_time_between_consecutive_frames() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_flow_control(FlowStatus::ContinueToSend, 0, 10));
        let payload: Vec<u8> = (1..=27).collect();
        let started = Instant::now();
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");
        // Three consecutive frames have two gaps of 10 ms between them.
        assert!(started.elapsed() >= Duration::from_millis(20));
    }

    #[test]
    fn receive_sends_flow_control_only_at_block_boundaries() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let payload: Vec<u8> = (1..=34).collect();
        push_message(&mut transport, &payload);
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(LinkSettings {
                block_size: 2,
                ..LinkSettings::default()
            });
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(payload)
        );
        // One flow control after the first frame and one after the second consecutive
        // frame. The fourth consecutive frame completes the message.
        assert_eq!(
            transport.sent_pdus(),
            vec![cts(2).to_vec(), cts(2).to_vec()]
        );
    }

    #[test]
    fn receive_drops_padding_after_the_last_consecutive_frame_data() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(10, &[1, 2, 3, 4, 5, 6]));
        // Four message bytes, then three padding bytes that must not be kept.
        transport.push_from_peer(&[0x21, 7, 8, 9, 10, 0xAA, 0xAA, 0xAA]);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some((1..=10).collect())
        );
    }

    #[test]
    fn receive_eight_byte_message_completes_on_a_two_byte_consecutive_frame() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(8, &[1, 2, 3, 4, 5, 6]));
        transport.push_from_peer(&[0x21, 7, 8, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA]);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some((1..=8).collect())
        );
    }

    #[test]
    fn receive_4095_byte_message_reassembles_across_sequence_wrap() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let payload: Vec<u8> = (0..4095).map(|i| i as u8).collect();
        push_message(&mut transport, &payload);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(payload)
        );
    }

    #[test]
    fn stalled_message_waits_for_n_cr_not_the_call_timeout() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(LinkSettings {
                n_cr: Duration::from_millis(60),
                ..LinkSettings::default()
            });
        let started = Instant::now();
        assert_eq!(
            link.receive(Duration::from_millis(5)),
            Err(CoreError::Timeout)
        );
        assert!(started.elapsed() >= Duration::from_millis(60));
    }

    #[test]
    fn idle_receive_waits_for_the_whole_timeout() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        let started = Instant::now();
        assert_eq!(
            link.receive(Duration::from_millis(30)).expect("receive"),
            None
        );
        assert!(started.elapsed() >= Duration::from_millis(30));
    }

    #[test]
    fn each_consecutive_frame_gets_a_fresh_n_cr_window() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        // Each frame arrives 40 ms after the one before it. The whole message takes
        // about 120 ms, which is longer than N_Cr, so only a per-frame window passes.
        transport.frame_delay = Duration::from_millis(40);
        let payload: Vec<u8> = (1..=20).collect();
        push_message(&mut transport, &payload);
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(LinkSettings {
                n_cr: Duration::from_millis(60),
                ..LinkSettings::default()
            });
        assert_eq!(
            link.receive(Duration::from_millis(200)).expect("receive"),
            Some(payload)
        );
    }

    const EXT_RX: Option<u8> = Some(0xF1);

    /// Queues a complete message from the peer, framed with the given extended address.
    fn push_message_addressed(transport: &mut ScriptedCan, address: Option<u8>, payload: &[u8]) {
        let first = first_frame_data(address, payload.len());
        transport.push_from_peer(&encode_first_frame_addressed(
            address,
            payload.len(),
            &payload[..first],
        ));
        let per_frame = consecutive_data(address);
        for (index, chunk) in payload[first..].chunks(per_frame).enumerate() {
            transport.push_from_peer(&encode_consecutive_frame_addressed(
                address,
                ((index + 1) % 16) as u8,
                chunk,
            ));
        }
    }

    fn mirrored(addressing: IsoTpAddressing) -> IsoTpAddressing {
        IsoTpAddressing {
            receive_id: addressing.transmit_id,
            transmit_id: addressing.receive_id,
            extended: addressing
                .extended
                .map(|e| opencardev_core::ExtendedAddress {
                    receive: e.transmit,
                    transmit: e.receive,
                }),
            ..addressing
        }
    }

    /// Sends `payload` through one link and reassembles it through a mirrored link.
    fn round_trip(addressing: IsoTpAddressing, payload: &[u8]) {
        let mut sender = ScriptedCan::new(Framing::RawFrames);
        sender.push_from_peer(&encode_flow_control_addressed(
            addressing.extended.map(|e| e.receive),
            FlowStatus::ContinueToSend,
            0,
            0,
        ));
        IsoTpLink::new(&mut sender, addressing)
            .expect("link")
            .send(payload)
            .expect("send");

        let mut receiver = ScriptedCan::new(Framing::RawFrames);
        for frame in &sender.sent {
            receiver
                .inbox
                .push_back(can(addressing.transmit_id, &frame[ID_BYTES..]));
        }
        // These payloads go past the default receive limit, so raise it for the round trip.
        let mut link = IsoTpLink::new(&mut receiver, mirrored(addressing))
            .expect("link")
            .with_settings(LinkSettings {
                max_receive_length: MAX_ESCAPED_MESSAGE,
                ..LinkSettings::default()
            });
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(payload.to_vec())
        );
    }

    #[test]
    fn extended_single_frame_send_puts_the_target_address_before_the_pci() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        IsoTpLink::new(&mut transport, extended_addressing())
            .expect("link")
            .send(&[0x3E, 0x00])
            .expect("send");
        assert_eq!(
            transport.sent,
            vec![vec![
                0x00, 0x00, 0x07, 0xE0, 0x10, 0x02, 0x3E, 0x00, 0, 0, 0, 0
            ]]
        );
    }

    #[test]
    fn extended_seven_byte_message_needs_a_first_frame() {
        // A single frame holds six bytes once the address byte takes one.
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_flow_control_addressed(
            EXT_RX,
            FlowStatus::ContinueToSend,
            0,
            0,
        ));
        IsoTpLink::new(&mut transport, extended_addressing())
            .expect("link")
            .send(&[1, 2, 3, 4, 5, 6, 7])
            .expect("send");
        assert_eq!(
            transport.sent_pdus(),
            vec![
                vec![0x10, 0x10, 0x07, 1, 2, 3, 4, 5],
                vec![0x10, 0x21, 6, 7, 0, 0, 0, 0],
            ]
        );
    }

    #[test]
    fn extended_multi_frame_send_carries_the_address_in_every_frame() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_flow_control_addressed(
            EXT_RX,
            FlowStatus::ContinueToSend,
            0,
            0,
        ));
        let payload: Vec<u8> = (1..=20).collect();
        IsoTpLink::new(&mut transport, extended_addressing())
            .expect("link")
            .send(&payload)
            .expect("send");
        assert_eq!(
            transport.sent_pdus(),
            vec![
                vec![0x10, 0x10, 0x14, 1, 2, 3, 4, 5],
                vec![0x10, 0x21, 6, 7, 8, 9, 10, 11],
                vec![0x10, 0x22, 12, 13, 14, 15, 16, 17],
                vec![0x10, 0x23, 18, 19, 20, 0, 0, 0],
            ]
        );
        assert!(
            transport
                .sent
                .iter()
                .all(|frame| frame[..4] == TX.to_be_bytes())
        );
    }

    #[test]
    fn extended_receive_reassembles_and_answers_with_the_target_address() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let payload: Vec<u8> = (1..=20).collect();
        push_message_addressed(&mut transport, EXT_RX, &payload);
        let mut link = IsoTpLink::new(&mut transport, extended_addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(payload)
        );
        assert_eq!(
            transport.sent_pdus(),
            vec![vec![0x10, 0x30, 0, 0, 0, 0, 0, 0]]
        );
    }

    #[test]
    fn extended_receive_ignores_frames_for_another_address() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&[0x99, 0x01, 0x11, 0, 0, 0, 0, 0]);
        transport.push_from_peer(&[0xF1, 0x01, 0x22, 0, 0, 0, 0, 0]);
        let mut link = IsoTpLink::new(&mut transport, extended_addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(vec![0x22])
        );
    }

    #[test]
    fn extended_receive_does_not_read_an_unaddressed_frame_as_extended() {
        // 0x02 is not the receive address, so a normally addressed frame is not ours.
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&[0x02, 0x50, 0x01, 0, 0, 0, 0, 0]);
        let mut link = IsoTpLink::new(&mut transport, extended_addressing()).expect("link");
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            None
        );
    }

    #[test]
    fn extended_send_ignores_flow_control_for_another_address() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_flow_control_addressed(
            Some(0x99),
            FlowStatus::ContinueToSend,
            0,
            0,
        ));
        let payload: Vec<u8> = (1..=10).collect();
        let result = IsoTpLink::new(&mut transport, extended_addressing())
            .expect("link")
            .with_settings(quick())
            .send(&payload);
        assert_eq!(result, Err(CoreError::Timeout));
        assert_eq!(transport.sent_pdus().len(), 1);
    }

    #[test]
    fn extended_messages_round_trip_between_two_links() {
        for length in [5, 6, 7, 100, 4095, 4096, 10_000] {
            let payload: Vec<u8> = (0..length).map(|i| (i * 7) as u8).collect();
            round_trip(extended_addressing(), &payload);
        }
    }

    #[test]
    fn normal_messages_round_trip_across_the_escape_boundary() {
        for length in [7, 4094, 4095, 4096, 4097, 10_000] {
            let payload: Vec<u8> = (0..length).map(|i| (i * 7) as u8).collect();
            round_trip(addressing(), &payload);
        }
    }

    #[test]
    fn send_4096_bytes_uses_the_escaped_first_frame() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&cts(0));
        let payload: Vec<u8> = (0..4096).map(|i| i as u8).collect();
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");

        // Two bytes in the escaped first frame, then 4094 bytes in 585 consecutive frames.
        let pdus = transport.sent_pdus();
        assert_eq!(pdus.len(), 586);
        assert_eq!(pdus[0], vec![0x10, 0x00, 0x00, 0x00, 0x10, 0x00, 0, 1]);
        for (index, pdu) in pdus.iter().enumerate().skip(1) {
            assert_eq!(pdu[0], 0x20 | (index % 16) as u8, "frame {index}");
        }
        // 4094 = 584 * 7 + 6, so the last frame holds six bytes.
        assert_eq!(&pdus[585][1..7], &payload[4090..]);
    }

    #[test]
    fn send_4095_bytes_still_uses_the_twelve_bit_length() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&cts(0));
        let payload = vec![0u8; 4095];
        IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .send(&payload)
            .expect("send");
        assert_eq!(&transport.sent_pdus()[0][..2], &[0x1F, 0xFF]);
    }

    #[test]
    fn extended_send_4096_bytes_uses_the_escaped_first_frame() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_flow_control_addressed(
            EXT_RX,
            FlowStatus::ContinueToSend,
            0,
            0,
        ));
        let payload = vec![0xAB; 4096];
        IsoTpLink::new(&mut transport, extended_addressing())
            .expect("link")
            .send(&payload)
            .expect("send");
        let pdus = transport.sent_pdus();
        assert_eq!(
            pdus[0],
            vec![0x10, 0x10, 0x00, 0x00, 0x00, 0x10, 0x00, 0xAB]
        );
        // One byte in the first frame, then 4095 bytes at six per frame.
        assert_eq!(pdus.len(), 1 + 4095usize.div_ceil(6));
    }

    #[test]
    fn receive_refuses_the_escaped_maximum_length_with_overflow() {
        // Superseded behaviour: this test used to expect the 4 GiB announcement to be
        // accepted and answered with continue-to-send. The receive limit now refuses it.
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame_addressed(
            None,
            MAX_ESCAPED_MESSAGE,
            &[1, 2],
        ));
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(quick());
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { .. })
        ));
        assert_eq!(transport.sent_pdus(), vec![overflow().to_vec()]);
    }

    fn overflow() -> [u8; 8] {
        encode_flow_control(FlowStatus::Overflow, 0, 0)
    }

    #[test]
    fn receive_accepts_a_first_frame_at_exactly_the_limit() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(MAX_RECEIVE_LENGTH, &[1, 2, 3, 4, 5, 6]));
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(quick());
        // The rest never arrives, so the wait is governed by N_Cr, as for any accepted message.
        assert_eq!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Timeout)
        );
        assert_eq!(transport.sent_pdus(), vec![cts(0).to_vec()]);
    }

    #[test]
    fn receive_refuses_a_first_frame_one_byte_over_the_limit_and_does_not_buffer() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame_addressed(
            None,
            MAX_RECEIVE_LENGTH + 1,
            &[1, 2],
        ));
        // A consecutive frame that would continue the refused message.
        transport.push_from_peer(&encode_consecutive_frame(1, &[9; 7]));
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(quick());
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { what }) if what.contains("receive limit")
        ));
        // The reassembly was aborted: the follow-up frame is stray and is dropped,
        // so nothing is returned and no further flow control goes out.
        assert_eq!(link.receive(Duration::from_millis(10)), Ok(None));
        assert_eq!(transport.sent_pdus(), vec![overflow().to_vec()]);
        assert_eq!(&transport.sent[0][..4], &TX.to_be_bytes());
    }

    #[test]
    fn receive_overflow_aborts_a_message_already_in_progress() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        transport.push_from_peer(&encode_first_frame_addressed(None, 100_000, &[1, 2]));
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(quick());
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { .. })
        ));
        assert_eq!(
            transport.sent_pdus(),
            vec![cts(0).to_vec(), overflow().to_vec()]
        );
    }

    #[test]
    fn a_raised_receive_limit_accepts_what_the_default_refuses() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame_addressed(
            None,
            MAX_RECEIVE_LENGTH + 1,
            &[1, 2],
        ));
        let mut link = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .with_settings(LinkSettings {
                max_receive_length: MAX_RECEIVE_LENGTH + 1,
                ..quick()
            });
        assert_eq!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Timeout)
        );
        assert_eq!(transport.sent_pdus(), vec![cts(0).to_vec()]);
    }

    #[test]
    fn extended_receive_overflow_carries_the_target_address() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame_addressed(
            Some(0xF1),
            MAX_RECEIVE_LENGTH + 1,
            &[1],
        ));
        let mut link = IsoTpLink::new(&mut transport, extended_addressing()).expect("link");
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { .. })
        ));
        assert_eq!(
            transport.sent_pdus(),
            vec![vec![0x10, 0x32, 0, 0, 0, 0, 0, 0]]
        );
    }

    #[test]
    fn receive_refuses_an_escaped_length_that_fits_the_short_field() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&[0x10, 0x00, 0x00, 0x00, 0x0F, 0xFF, 1, 2]);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { .. })
        ));
        assert!(transport.sent.is_empty());
    }

    #[test]
    fn extended_receive_refuses_a_padding_error_frame() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport
            .inbox
            .push_back(padding_error_frame(&[0xF1, 0x02, 0x50, 0x01, 0, 0, 0, 0]));
        let mut link = IsoTpLink::new(&mut transport, extended_addressing()).expect("link");
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { what }) if what.contains("padding")
        ));
    }
}
