//! ISO 15765-2 over raw CAN frames: segmentation, flow control, and reassembly.
//! Normal and extended addressing are supported, and so is the escaped 32-bit message
//! length for messages over 4095 bytes.
//!
//! The link runs on a transport that declares raw CAN as `RawFrames` (AD-8). It
//! builds the 4-byte CAN ID in front of each frame and strips it on receive (AD-13).
//! Services see complete messages only (AD-6). A transport that segments ISO-TP
//! itself (`AdapterFramed`) is not wrapped by this link.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use opencardev_core::{
    BusKind, CanIdWidth, CoreError, Frame, Framing, IsoTpAddressing, Transport, TransportReason,
};

use crate::isotp::{
    FlowStatus, Pdu, consecutive_data, encode_consecutive_frame_addressed,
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

/// The refusal text for a message over `MAX_ESCAPED_MESSAGE` bytes. `CoreError` takes a
/// `&'static str`, so the number is written out; a test checks it against the constant.
const OVERSIZED_MESSAGE: &str = "ISO-TP messages over 4294967295 bytes";

/// Refuses empty messages and messages longer than the escaped 32-bit length can carry.
fn check_send_length(length: usize) -> Result<(), CoreError> {
    if length == 0 {
        return Err(CoreError::InvalidArgument {
            what: "empty ISO-TP message",
        });
    }
    // Same as `length > MAX_ESCAPED_MESSAGE` (which is `u32::MAX`), written as a
    // conversion so it stays valid where usize is 32 bits: there every length fits, and
    // a direct comparison is always false (clippy::absurd_extreme_comparisons).
    if u32::try_from(length).is_err() {
        return Err(CoreError::Unsupported {
            capability: OVERSIZED_MESSAGE,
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

/// An ECU that may answer a functional request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionalResponder {
    /// The CAN ID this ECU answers on (0x7E8 to 0x7EF for OBD-II on 11-bit CAN).
    pub response_id: u32,
    /// The CAN ID to send this ECU's flow control to: its physical request ID
    /// (0x7E0 to 0x7E7 for OBD-II).
    pub flow_control_id: u32,
}

/// What one responder returned for a functional request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionalReply {
    /// The response ID the message arrived on.
    pub id: u32,
    /// The reassembled message, or why this responder was refused.
    pub payload: Result<Vec<u8>, CoreError>,
}

/// The result of one frame for one responder.
enum FunctionalStep {
    Pending,
    Done(Vec<u8>),
    Refused(CoreError),
}

/// The CAN ID in front of a raw frame, or `None` when the frame is too short.
fn frame_id(frame: &Frame) -> Option<u32> {
    let id = frame.bytes.get(..ID_BYTES)?;
    Some(u32::from_be_bytes([id[0], id[1], id[2], id[3]]))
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

    /// Sends one single-frame request on `functional_id`, then collects replies from
    /// any of `responders` until `timeout` has passed, and returns one entry per
    /// responder that answered.
    ///
    /// This is functional addressing (on 11-bit CAN, 0x7DF for OBD-II): several ECUs
    /// may answer, each on its own response ID. Each ID is reassembled on its own, so
    /// a multi-frame reply from one ECU never mixes with another's. Frames from IDs
    /// not in `responders` are ignored. The link's own `receive_id` and `transmit_id`
    /// are not used here, but its extended addresses, settings and padding rule are.
    ///
    /// The request must fit one single frame (seven bytes, or six with extended
    /// addressing). A longer one is refused with a `Protocol` error before anything is
    /// sent, because a multi-frame request would need flow control from every responder.
    /// Flow control for a multi-frame reply goes to that responder's `flow_control_id`,
    /// since the ECUs sit behind different physical request IDs.
    ///
    /// Each responder reports at most once, in the order its message completed or
    /// failed. Frames from a responder that has already reported are ignored. An ECU
    /// that fails does not stop the others, so its entry carries the error:
    /// - a frame with the ISO 15765 padding error flag refuses that ECU (`Protocol`),
    ///   and its data is never parsed;
    /// - a malformed or out-of-sequence PDU, or a length over `max_receive_length`
    ///   (answered with Overflow flow control), refuses that ECU with `Protocol`;
    /// - a bus error flag on that ECU's frame during a multi-frame message gives
    ///   `Transport`, and one on an ECU with no message in progress is dropped;
    /// - a multi-frame message that stalls for N_Cr gives `Timeout`.
    ///
    /// A message in progress when `timeout` passes is still governed by N_Cr, so the
    /// call can run past `timeout` by up to N_Cr. Zero replies is `Ok` with an empty
    /// list. Only argument errors and a failure to send return `Err` for the whole call.
    pub fn request_functional(
        &mut self,
        functional_id: u32,
        payload: &[u8],
        responders: &[FunctionalResponder],
        timeout: Duration,
    ) -> Result<Vec<FunctionalReply>, CoreError> {
        check_send_length(payload.len())?;
        let tx = self.tx_address();
        if payload.len() > single_frame_max(tx) {
            return Err(CoreError::Protocol {
                what: "functional request needs more than one frame",
            });
        }
        self.check_functional_ids(functional_id, responders)?;

        self.transmit_to(functional_id, encode_single_frame_addressed(tx, payload)?)?;
        let idle_deadline = Instant::now() + timeout;

        let mut active: HashMap<u32, Reassembly> = HashMap::new();
        let mut finished: HashSet<u32> = HashSet::new();
        let mut replies = Vec::new();
        loop {
            let now = Instant::now();
            let active_deadline = active.values().map(|m| m.cr_deadline).min();
            let wait_until = active_deadline.unwrap_or(idle_deadline);
            if now >= wait_until {
                if active_deadline.is_none() {
                    return Ok(replies);
                }
                let mut expired: Vec<u32> = active
                    .iter()
                    .filter(|(_, m)| m.cr_deadline <= now)
                    .map(|(id, _)| *id)
                    .collect();
                expired.sort_unstable();
                for id in expired {
                    active.remove(&id);
                    finished.insert(id);
                    replies.push(FunctionalReply {
                        id,
                        payload: Err(CoreError::Timeout),
                    });
                }
                continue;
            }
            let Some(frame) = self.transport.receive(wait_until - now)? else {
                continue;
            };
            let Some(id) = frame_id(&frame) else {
                continue;
            };
            let Some(responder) = responders.iter().find(|r| r.response_id == id).copied() else {
                continue;
            };
            if finished.contains(&id) {
                continue;
            }
            let mut message = active.remove(&id);
            match self.functional_frame(responder, &frame, &mut message)? {
                FunctionalStep::Pending => {}
                FunctionalStep::Done(bytes) => {
                    finished.insert(id);
                    replies.push(FunctionalReply {
                        id,
                        payload: Ok(bytes),
                    });
                }
                FunctionalStep::Refused(error) => {
                    finished.insert(id);
                    replies.push(FunctionalReply {
                        id,
                        payload: Err(error),
                    });
                }
            }
            if let Some(state) = message {
                active.insert(id, state);
            }
        }
    }

    /// Refuses an empty responder list, identifiers wider than the ID width, and a
    /// functional ID that is also a response ID.
    fn check_functional_ids(
        &self,
        functional_id: u32,
        responders: &[FunctionalResponder],
    ) -> Result<(), CoreError> {
        if responders.is_empty() {
            return Err(CoreError::InvalidArgument {
                what: "functional request without responders",
            });
        }
        let limit = match self.addressing.id_width {
            CanIdWidth::Bits11 => 0x7FF,
            CanIdWidth::Bits29 => 0x1FFF_FFFF,
        };
        let too_wide = functional_id > limit
            || responders
                .iter()
                .any(|r| r.response_id > limit || r.flow_control_id > limit);
        if too_wide {
            return Err(CoreError::InvalidArgument {
                what: "CAN identifier wider than its ID width",
            });
        }
        if responders.iter().any(|r| r.response_id == functional_id) {
            return Err(CoreError::InvalidArgument {
                what: "functional identifier is also a response identifier",
            });
        }
        Ok(())
    }

    /// Advances one responder's message with one frame that carries its response ID.
    /// `Err` is a failure to send, which ends the whole call. A fault in the
    /// responder's own data is `Refused`, which ends only that responder.
    fn functional_frame(
        &mut self,
        responder: FunctionalResponder,
        frame: &Frame,
        message: &mut Option<Reassembly>,
    ) -> Result<FunctionalStep, CoreError> {
        let data = &frame.bytes[ID_BYTES..];
        if data.is_empty() || self.rx_address().is_some_and(|address| data[0] != address) {
            return Ok(FunctionalStep::Pending);
        }
        if frame.error_indication || frame.buffer_overflow {
            return Ok(if message.take().is_some() {
                FunctionalStep::Refused(CoreError::Transport {
                    reason: TransportReason::Other,
                })
            } else {
                FunctionalStep::Pending
            });
        }
        if let Err(error) = refuse_padding_error(frame) {
            *message = None;
            return Ok(FunctionalStep::Refused(error));
        }
        let pdu = match parse_addressed(self.rx_address(), data) {
            Ok(pdu) => pdu,
            Err(error) => {
                *message = None;
                return Ok(FunctionalStep::Refused(error));
            }
        };
        match pdu {
            Pdu::Single(payload) => {
                *message = None;
                Ok(FunctionalStep::Done(payload.to_vec()))
            }
            Pdu::First { length, data } => {
                if length > self.settings.max_receive_length {
                    *message = None;
                    self.transmit_to(
                        responder.flow_control_id,
                        encode_flow_control_addressed(
                            self.tx_address(),
                            FlowStatus::Overflow,
                            0,
                            0,
                        ),
                    )?;
                    return Ok(FunctionalStep::Refused(CoreError::Protocol {
                        what: "first frame announces a length over the receive limit",
                    }));
                }
                self.transmit_to(
                    responder.flow_control_id,
                    encode_flow_control_addressed(
                        self.tx_address(),
                        FlowStatus::ContinueToSend,
                        self.settings.block_size,
                        self.settings.st_min,
                    ),
                )?;
                *message = Some(Reassembly {
                    buffer: data.to_vec(),
                    length,
                    sequence: 1,
                    in_block: 0,
                    cr_deadline: Instant::now() + self.settings.n_cr,
                });
                Ok(FunctionalStep::Pending)
            }
            Pdu::Consecutive { sequence, data } => {
                // A consecutive frame with no message in progress is stray.
                let Some(state) = message.as_mut() else {
                    return Ok(FunctionalStep::Pending);
                };
                if sequence != state.sequence {
                    *message = None;
                    return Ok(FunctionalStep::Refused(CoreError::Protocol {
                        what: "consecutive frame out of sequence",
                    }));
                }
                let room = state.length - state.buffer.len();
                state
                    .buffer
                    .extend_from_slice(&data[..data.len().min(room)]);
                state.sequence = (sequence + 1) % 16;
                state.in_block += 1;
                state.cr_deadline = Instant::now() + self.settings.n_cr;
                if state.buffer.len() == state.length {
                    return Ok(message.take().map_or(FunctionalStep::Pending, |done| {
                        FunctionalStep::Done(done.buffer)
                    }));
                }
                if self.settings.block_size > 0
                    && state.in_block == u32::from(self.settings.block_size)
                {
                    state.in_block = 0;
                    self.transmit_to(
                        responder.flow_control_id,
                        encode_flow_control_addressed(
                            self.tx_address(),
                            FlowStatus::ContinueToSend,
                            self.settings.block_size,
                            self.settings.st_min,
                        ),
                    )?;
                }
                Ok(FunctionalStep::Pending)
            }
            Pdu::FlowControl { .. } => Ok(FunctionalStep::Pending),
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
        self.transmit_to(self.addressing.transmit_id, pdu)
    }

    /// Sends one 8-byte PDU on the given identifier.
    fn transmit_to(&mut self, id: u32, pdu: [u8; 8]) -> Result<(), CoreError> {
        let mut data = Vec::with_capacity(ID_BYTES + pdu.len());
        data.extend_from_slice(&id.to_be_bytes());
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
        MAX_ESCAPED_MESSAGE, MAX_MESSAGE, encode_consecutive_frame, encode_first_frame,
        encode_flow_control,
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
        // Only a target with a usize wider than 32 bits can describe a longer message.
        #[cfg(target_pointer_width = "64")]
        assert_eq!(
            check_send_length(MAX_ESCAPED_MESSAGE + 1),
            Err(CoreError::Unsupported {
                capability: OVERSIZED_MESSAGE,
            })
        );
        assert_eq!(MAX_ESCAPED_MESSAGE as u64, u64::from(u32::MAX));
        assert_eq!(
            OVERSIZED_MESSAGE,
            format!("ISO-TP messages over {MAX_ESCAPED_MESSAGE} bytes")
        );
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
    fn a_first_frame_with_a_padding_error_is_refused_without_flow_control() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport
            .inbox
            .push_back(padding_error_frame(&encode_first_frame(
                20,
                &[1, 2, 3, 4, 5, 6],
            )));
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert!(matches!(
            link.receive(Duration::from_millis(10)),
            Err(CoreError::Protocol { what }) if what.contains("padding")
        ));
        // A refused first frame is never answered, so the peer cannot start sending.
        assert!(transport.sent_pdus().is_empty());
    }

    #[test]
    fn a_refused_padding_error_frame_leaves_no_partial_message_behind() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.push_from_peer(&encode_first_frame(20, &[1, 2, 3, 4, 5, 6]));
        transport
            .inbox
            .push_back(padding_error_frame(&encode_consecutive_frame(1, &[7; 7])));
        transport.push_from_peer(&[0x01, 0x3E, 0, 0, 0, 0, 0, 0]);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        assert!(link.receive(Duration::from_millis(10)).is_err());
        // The next message stands alone: nothing of the discarded one is carried over.
        assert_eq!(
            link.receive(Duration::from_millis(10)).expect("receive"),
            Some(vec![0x3E])
        );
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

    const FUNCTIONAL: u32 = 0x7DF;
    const ECU_A: u32 = 0x7E8;
    const ECU_B: u32 = 0x7E9;

    fn responders() -> [FunctionalResponder; 2] {
        [
            FunctionalResponder {
                response_id: ECU_A,
                flow_control_id: 0x7E0,
            },
            FunctionalResponder {
                response_id: ECU_B,
                flow_control_id: 0x7E1,
            },
        ]
    }

    fn from_ecu(transport: &mut ScriptedCan, id: u32, pdu: &[u8]) {
        transport.inbox.push_back(can(id, pdu));
    }

    fn collect(
        transport: &mut ScriptedCan,
        settings: LinkSettings,
        timeout_ms: u64,
    ) -> Result<Vec<FunctionalReply>, CoreError> {
        IsoTpLink::new(transport, addressing())
            .expect("link")
            .with_settings(settings)
            .request_functional(
                FUNCTIONAL,
                &[0x01, 0x00],
                &responders(),
                Duration::from_millis(timeout_ms),
            )
    }

    fn reply(id: u32, payload: &[u8]) -> FunctionalReply {
        FunctionalReply {
            id,
            payload: Ok(payload.to_vec()),
        }
    }

    #[test]
    fn functional_request_goes_out_as_one_single_frame_on_the_functional_id() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        from_ecu(
            &mut transport,
            ECU_A,
            &[0x06, 0x41, 0x00, 0xBE, 0x1F, 0xA8, 0x13],
        );
        let replies = collect(&mut transport, quick(), 10).expect("collect");
        assert_eq!(
            transport.sent,
            vec![vec![
                0x00, 0x00, 0x07, 0xDF, 0x02, 0x01, 0x00, 0, 0, 0, 0, 0
            ]]
        );
        assert_eq!(
            replies,
            vec![reply(ECU_A, &[0x41, 0x00, 0xBE, 0x1F, 0xA8, 0x13])]
        );
    }

    #[test]
    fn functional_collects_replies_from_two_ids() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        from_ecu(&mut transport, ECU_B, &[0x03, 0x41, 0x00, 0x01, 0, 0, 0, 0]);
        from_ecu(&mut transport, ECU_A, &[0x03, 0x41, 0x00, 0x02, 0, 0, 0, 0]);
        let replies = collect(&mut transport, quick(), 10).expect("collect");
        assert_eq!(
            replies,
            vec![
                reply(ECU_B, &[0x41, 0x00, 0x01]),
                reply(ECU_A, &[0x41, 0x00, 0x02])
            ]
        );
    }

    #[test]
    fn functional_keeps_a_multi_frame_reply_apart_from_another_ecus_single_frame() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let payload: Vec<u8> = (1..=20).collect();
        from_ecu(
            &mut transport,
            ECU_A,
            &encode_first_frame(20, &payload[..6]),
        );
        from_ecu(&mut transport, ECU_B, &[0x02, 0x41, 0x0C, 0, 0, 0, 0, 0]);
        from_ecu(
            &mut transport,
            ECU_A,
            &encode_consecutive_frame(1, &payload[6..13]),
        );
        from_ecu(
            &mut transport,
            ECU_A,
            &encode_consecutive_frame(2, &payload[13..]),
        );
        let replies = collect(&mut transport, quick(), 10).expect("collect");
        assert_eq!(
            replies,
            vec![reply(ECU_B, &[0x41, 0x0C]), reply(ECU_A, &payload)]
        );
        // Flow control went to ECU A's own request ID, once, after the request.
        assert_eq!(transport.sent.len(), 2);
        assert_eq!(&transport.sent[1][..4], &0x7E0u32.to_be_bytes());
        assert_eq!(&transport.sent[1][ID_BYTES..], &cts(0));
    }

    #[test]
    fn functional_interleaved_multi_frame_replies_from_two_ids_stay_separate() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let a: Vec<u8> = (1..=10).collect();
        let b: Vec<u8> = (101..=110).collect();
        from_ecu(&mut transport, ECU_A, &encode_first_frame(10, &a[..6]));
        from_ecu(&mut transport, ECU_B, &encode_first_frame(10, &b[..6]));
        from_ecu(&mut transport, ECU_B, &encode_consecutive_frame(1, &b[6..]));
        from_ecu(&mut transport, ECU_A, &encode_consecutive_frame(1, &a[6..]));
        let replies = collect(&mut transport, quick(), 10).expect("collect");
        assert_eq!(replies, vec![reply(ECU_B, &b), reply(ECU_A, &a)]);
        let flow_targets: Vec<&[u8]> = transport.sent[1..].iter().map(|f| &f[..4]).collect();
        assert_eq!(
            flow_targets,
            vec![&0x7E0u32.to_be_bytes()[..], &0x7E1u32.to_be_bytes()[..]]
        );
    }

    #[test]
    fn functional_ignores_ids_outside_the_response_set_and_repeat_replies() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        from_ecu(&mut transport, 0x7EA, &[0x02, 0x41, 0x99, 0, 0, 0, 0, 0]);
        from_ecu(&mut transport, ECU_A, &[0x02, 0x41, 0x01, 0, 0, 0, 0, 0]);
        // Even a padding error on an unlisted ID is not this call's business.
        transport.inbox.push_back(padding_error_frame_on(
            0x7EB,
            &[0x02, 0x41, 0x98, 0, 0, 0, 0, 0],
        ));
        from_ecu(&mut transport, ECU_A, &[0x02, 0x41, 0x02, 0, 0, 0, 0, 0]);
        let replies = collect(&mut transport, quick(), 10).expect("collect");
        assert_eq!(replies, vec![reply(ECU_A, &[0x41, 0x01])]);
    }

    fn padding_error_frame_on(id: u32, pdu: &[u8]) -> Frame {
        let mut frame = can(id, pdu);
        frame.padding_error = true;
        frame
    }

    #[test]
    fn functional_padding_error_refuses_that_ecu_and_still_reports_the_others() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let payload: Vec<u8> = (1..=20).collect();
        from_ecu(
            &mut transport,
            ECU_A,
            &encode_first_frame(20, &payload[..6]),
        );
        from_ecu(&mut transport, ECU_B, &[0x02, 0x41, 0x0C, 0, 0, 0, 0, 0]);
        transport.inbox.push_back(padding_error_frame_on(
            ECU_A,
            &encode_consecutive_frame(1, &payload[6..13]),
        ));
        // ECU A's later frames are not reassembled after it was refused.
        from_ecu(
            &mut transport,
            ECU_A,
            &encode_consecutive_frame(2, &payload[13..]),
        );
        let replies = collect(&mut transport, quick(), 10).expect("collect");
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0], reply(ECU_B, &[0x41, 0x0C]));
        assert_eq!(replies[1].id, ECU_A);
        assert!(matches!(
            &replies[1].payload,
            Err(CoreError::Protocol { what }) if what.contains("padding")
        ));
    }

    #[test]
    fn functional_padding_error_on_a_single_frame_is_refused_not_returned() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.inbox.push_back(padding_error_frame_on(
            ECU_A,
            &[0x02, 0x41, 0x0C, 0, 0, 0, 0, 0],
        ));
        let replies = collect(&mut transport, quick(), 10).expect("collect");
        assert!(matches!(
            replies.as_slice(),
            [FunctionalReply { id: ECU_A, payload: Err(CoreError::Protocol { what }) }]
                if what.contains("padding")
        ));
    }

    #[test]
    fn functional_collection_with_no_replies_ends_at_the_timeout() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let started = Instant::now();
        let replies = collect(&mut transport, quick(), 30).expect("collect");
        assert!(replies.is_empty());
        assert!(started.elapsed() >= Duration::from_millis(30));
    }

    #[test]
    fn functional_collection_keeps_listening_for_other_ids_until_the_timeout() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        transport.frame_delay = Duration::from_millis(10);
        from_ecu(&mut transport, ECU_A, &[0x02, 0x41, 0x01, 0, 0, 0, 0, 0]);
        from_ecu(&mut transport, ECU_B, &[0x02, 0x41, 0x02, 0, 0, 0, 0, 0]);
        let replies = collect(&mut transport, quick(), 100).expect("collect");
        assert_eq!(replies.len(), 2);
    }

    #[test]
    fn functional_stalled_multi_frame_reply_times_out_alone() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        from_ecu(
            &mut transport,
            ECU_A,
            &encode_first_frame(20, &[1, 2, 3, 4, 5, 6]),
        );
        from_ecu(&mut transport, ECU_B, &[0x02, 0x41, 0x0C, 0, 0, 0, 0, 0]);
        let replies = collect(&mut transport, quick(), 5).expect("collect");
        assert_eq!(
            replies,
            vec![
                reply(ECU_B, &[0x41, 0x0C]),
                FunctionalReply {
                    id: ECU_A,
                    payload: Err(CoreError::Timeout)
                }
            ]
        );
    }

    #[test]
    fn functional_out_of_sequence_frame_refuses_only_that_ecu() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        from_ecu(
            &mut transport,
            ECU_A,
            &encode_first_frame(20, &[1, 2, 3, 4, 5, 6]),
        );
        from_ecu(&mut transport, ECU_A, &encode_consecutive_frame(2, &[7; 7]));
        from_ecu(&mut transport, ECU_B, &[0x02, 0x41, 0x0C, 0, 0, 0, 0, 0]);
        let replies = collect(&mut transport, quick(), 10).expect("collect");
        assert!(matches!(
            replies.as_slice(),
            [
                FunctionalReply {
                    id: ECU_A,
                    payload: Err(CoreError::Protocol { .. })
                },
                FunctionalReply {
                    id: ECU_B,
                    payload: Ok(_)
                },
            ]
        ));
    }

    #[test]
    fn functional_request_longer_than_one_frame_is_refused_before_sending() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let result = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .request_functional(
                FUNCTIONAL,
                &[1, 2, 3, 4, 5, 6, 7, 8],
                &responders(),
                Duration::from_millis(10),
            );
        assert!(matches!(
            result,
            Err(CoreError::Protocol { what }) if what.contains("more than one frame")
        ));
        assert!(transport.sent.is_empty());

        // Seven bytes fit a normal single frame, but not one with an address byte.
        let seven = [1, 2, 3, 4, 5, 6, 7];
        let ok = IsoTpLink::new(&mut transport, addressing())
            .expect("link")
            .request_functional(FUNCTIONAL, &seven, &responders(), Duration::from_millis(1));
        assert_eq!(ok, Ok(Vec::new()));
        let mut extended = ScriptedCan::new(Framing::RawFrames);
        let refused = IsoTpLink::new(&mut extended, extended_addressing())
            .expect("link")
            .request_functional(FUNCTIONAL, &seven, &responders(), Duration::from_millis(1));
        assert!(matches!(refused, Err(CoreError::Protocol { .. })));
        assert!(extended.sent.is_empty());
    }

    #[test]
    fn functional_extended_addressing_prefixes_the_request_and_filters_replies() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        from_ecu(&mut transport, ECU_A, &[0x99, 0x01, 0x11, 0, 0, 0, 0, 0]);
        from_ecu(&mut transport, ECU_A, &[0xF1, 0x01, 0x22, 0, 0, 0, 0, 0]);
        let replies = IsoTpLink::new(&mut transport, extended_addressing())
            .expect("link")
            .with_settings(quick())
            .request_functional(
                FUNCTIONAL,
                &[0x3E],
                &responders(),
                Duration::from_millis(10),
            )
            .expect("collect");
        assert_eq!(
            transport.sent,
            vec![vec![
                0x00, 0x00, 0x07, 0xDF, 0x10, 0x01, 0x3E, 0, 0, 0, 0, 0
            ]]
        );
        assert_eq!(replies, vec![reply(ECU_A, &[0x22])]);
    }

    #[test]
    fn functional_flow_control_follows_block_size_and_the_receive_limit() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let payload: Vec<u8> = (1..=27).collect();
        from_ecu(
            &mut transport,
            ECU_A,
            &encode_first_frame(27, &payload[..6]),
        );
        // ECU B announces a length over the limit and is told Overflow on its own ID.
        from_ecu(
            &mut transport,
            ECU_B,
            &encode_first_frame_addressed(None, MAX_RECEIVE_LENGTH + 1, &[1, 2]),
        );
        for (index, chunk) in payload[6..].chunks(7).enumerate() {
            from_ecu(
                &mut transport,
                ECU_A,
                &encode_consecutive_frame((index + 1) as u8, chunk),
            );
        }
        let settings = LinkSettings {
            block_size: 2,
            ..quick()
        };
        let replies = collect(&mut transport, settings, 10).expect("collect");
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[1], reply(ECU_A, &payload));
        assert!(matches!(
            replies[0].payload,
            Err(CoreError::Protocol { .. })
        ));
        assert_eq!(replies[0].id, ECU_B);
        // Flow control: A's first frame, B's overflow, then A's block boundary.
        let flow: Vec<(u32, Vec<u8>)> = transport.sent[1..]
            .iter()
            .map(|f| {
                (
                    u32::from_be_bytes([f[0], f[1], f[2], f[3]]),
                    f[ID_BYTES..].to_vec(),
                )
            })
            .collect();
        assert_eq!(
            flow,
            vec![
                (0x7E0, cts(2).to_vec()),
                (0x7E1, overflow().to_vec()),
                (0x7E0, cts(2).to_vec()),
            ]
        );
    }

    #[test]
    fn functional_refuses_bad_arguments_before_sending() {
        let mut transport = ScriptedCan::new(Framing::RawFrames);
        let mut link = IsoTpLink::new(&mut transport, addressing()).expect("link");
        let timeout = Duration::from_millis(1);
        assert!(matches!(
            link.request_functional(FUNCTIONAL, &[], &responders(), timeout),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(matches!(
            link.request_functional(FUNCTIONAL, &[1], &[], timeout),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(matches!(
            link.request_functional(ECU_A, &[1], &responders(), timeout),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(matches!(
            link.request_functional(0x800, &[1], &responders(), timeout),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(transport.sent.is_empty());
    }
}
