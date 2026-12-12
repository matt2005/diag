// SPDX-License-Identifier: GPL-3.0-only
//! A request and response exchange over a [`Transport`], with no I/O of its own.
//!
//! `Session::call` encodes a [`Request`], splits it into fragments, sends them
//! through the transport, collects the response fragments and decodes the
//! [`Response`]. The transport is the caller's: it sends one encoded frame and
//! returns one whole encoded frame, so the byte-stream resync the firmware does
//! on its side belongs there. This crate implements no transport.
//!
//! Every frame the session sends passes `check_host_frame` first, so a frame
//! the firmware would silently drop is an error here and is never sent. The
//! exchange follows `j2534_wire.c`: a MORE fragment is acknowledged by the
//! device with an ACK frame carrying the byte count so far (checked here), the
//! last fragment is answered with the first response fragment, and each later
//! response fragment is asked for with a FETCH at the next offset. A request
//! the device holds, a `Read` with a timeout, is answered later, so the
//! transport's `receive` must wait longer than the request's timeout.
//!
//! A non-zero `Response.status` is a result for the caller, not an error here.
//! Errors are framing, fragment, protobuf and transport failures. Nothing is
//! retried.
//!
//! Only requests from the table in `operation` can be passed in, because
//! [`Request`] has no other variant, and a `Queue` is checked against the
//! allow-list in `allow` before it is encoded.

use crate::fragment::{
    FragmentError, HostFrameError, Reassembler, check_host_frame, fetch_frame, fragment_request,
    wake_frame,
};
use crate::frame::{FLAG_ACK, FLAG_RESPONSE, Frame, FrameError};
use crate::protobuf::{ProtoError, Request, Response};

/// Why a transport call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    /// No frame arrived in time.
    Timeout,
    /// The link is gone.
    Closed,
}

/// Carries whole encoded frames to and from the device.
pub trait Transport {
    /// Sends one encoded frame.
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError>;
    /// Returns the next whole encoded frame from the device.
    fn receive(&mut self) -> Result<Vec<u8>, TransportError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    Frame(FrameError),
    Fragment(FragmentError),
    /// A frame the firmware would drop; never sent.
    Host(HostFrameError),
    Proto(ProtoError),
    Transport(TransportError),
    /// The device did not acknowledge a request fragment as expected: wrong
    /// flags, operation, sequence or byte count, or a payload.
    BadAck,
    /// `wake` before any request was sent.
    NothingToWake,
}

impl From<FrameError> for SessionError {
    fn from(error: FrameError) -> Self {
        SessionError::Frame(error)
    }
}

impl From<FragmentError> for SessionError {
    fn from(error: FragmentError) -> Self {
        SessionError::Fragment(error)
    }
}

impl From<HostFrameError> for SessionError {
    fn from(error: HostFrameError) -> Self {
        SessionError::Host(error)
    }
}

impl From<ProtoError> for SessionError {
    fn from(error: ProtoError) -> Self {
        SessionError::Proto(error)
    }
}

impl From<TransportError> for SessionError {
    fn from(error: TransportError) -> Self {
        SessionError::Transport(error)
    }
}

/// The encoded frames of one request, in the order they are sent.
pub fn request_frames(sequence: u32, request: &Request) -> Result<Vec<Vec<u8>>, SessionError> {
    let payload = request.encode()?;
    fragment_request(request.operation(), sequence, &payload)?
        .iter()
        .map(|frame| -> Result<Vec<u8>, SessionError> {
            check_host_frame(frame)?;
            Ok(frame.encode()?)
        })
        .collect()
}

/// The bytes of several requests back to back, with sequences counting up from
/// `first_sequence`. This is for inspecting or logging a script. On a real link
/// the host sends a frame only once the previous one is answered, so the stream
/// is never written in one piece.
pub fn build_stream(first_sequence: u32, requests: &[Request]) -> Result<Vec<u8>, SessionError> {
    let mut out = Vec::new();
    let mut sequence = first_sequence;
    for request in requests {
        for frame in request_frames(sequence, request)? {
            out.extend_from_slice(&frame);
        }
        sequence = sequence.wrapping_add(1);
    }
    Ok(out)
}

/// One link to a device: a transport and the next sequence number.
pub struct Session<T> {
    transport: T,
    sequence: u32,
    /// Operation and sequence of the last request sent, for `wake`.
    last: Option<(u8, u32)>,
}

impl<T: Transport> Session<T> {
    pub fn new(transport: T, first_sequence: u32) -> Self {
        Session {
            transport,
            sequence: first_sequence,
            last: None,
        }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// The transport, for a caller that sets its wait or drains it between calls.
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    /// Sends `request` and returns the decoded response.
    pub fn call(&mut self, request: &Request) -> Result<Response, SessionError> {
        let payload = request.encode()?;
        let bytes = self.exchange(request.operation(), &payload)?;
        Ok(Response::decode(&bytes)?)
    }

    /// Sends the WAKE frame that ends the request the device is holding, such
    /// as a `Read` waiting for traffic. It has no answer; the held request's
    /// response arrives on the `call` that is waiting for it. Fails if no
    /// request has been sent.
    pub fn wake(&mut self) -> Result<(), SessionError> {
        let (operation, sequence) = self.last.ok_or(SessionError::NothingToWake)?;
        self.send(&wake_frame(operation, sequence))
    }

    fn send(&mut self, frame: &Frame) -> Result<(), SessionError> {
        check_host_frame(frame)?;
        self.transport.send(&frame.encode()?)?;
        Ok(())
    }

    fn exchange(&mut self, operation: u8, payload: &[u8]) -> Result<Vec<u8>, SessionError> {
        let sequence = self.sequence;
        self.sequence = self.sequence.wrapping_add(1);
        self.last = Some((operation, sequence));

        let frames = fragment_request(operation, sequence, payload)?;
        let mut sent = 0;
        for (index, frame) in frames.iter().enumerate() {
            self.send(frame)?;
            sent += frame.payload.len();
            if index + 1 < frames.len() {
                self.expect_ack(operation, sequence, sent)?;
            }
        }

        let mut reassembler = Reassembler::new(operation, sequence);
        loop {
            let frame = Frame::decode(&self.transport.receive()?)?;
            if let Some(response) = reassembler.push(&frame)? {
                return Ok(response);
            }
            self.send(&fetch_frame(operation, sequence, reassembler.received())?)?;
        }
    }

    fn expect_ack(
        &mut self,
        operation: u8,
        sequence: u32,
        sent: usize,
    ) -> Result<(), SessionError> {
        let ack = Frame::decode(&self.transport.receive()?)?;
        if ack.flags != FLAG_RESPONSE | FLAG_ACK
            || ack.operation != operation
            || ack.sequence != sequence
            || usize::from(ack.fragment_offset) != sent
            || !ack.payload.is_empty()
        {
            return Err(SessionError::BadAck);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fragment::RPC_MAX;
    use crate::frame::{FLAG_FETCH, FLAG_MORE, FLAG_WAKE};
    use crate::operation::{self, status};
    use crate::protobuf::{Connect, Filter, FilterType, Message, Read};
    use std::collections::VecDeque;

    /// A device that applies the receive rules of `process_frame` in
    /// `j2534_wire.c` and answers each request with the next scripted response.
    /// The expected request bytes and the responses are written by hand in the
    /// tests, not produced by the encoders under test.
    struct Peer {
        /// (operation, expected request payload, response payload).
        script: VecDeque<(u8, Vec<u8>, Vec<u8>)>,
        out: VecDeque<Vec<u8>>,
        request: Vec<u8>,
        assembling: bool,
        operation: u8,
        sequence: u32,
        response: Vec<u8>,
        ready: bool,
        /// Every frame the host sent, decoded.
        seen: Vec<Frame>,
        /// Request payloads that completed.
        completed: Vec<Vec<u8>>,
    }

    impl Peer {
        fn new(script: Vec<(u8, Vec<u8>, Vec<u8>)>) -> Self {
            Peer {
                script: script.into(),
                out: VecDeque::new(),
                request: Vec::new(),
                assembling: false,
                operation: 0,
                sequence: 0,
                response: Vec::new(),
                ready: false,
                seen: Vec::new(),
                completed: Vec::new(),
            }
        }

        fn respond(&mut self, flags: u16, offset: usize, payload: &[u8]) {
            let frame = Frame {
                operation: self.operation,
                flags: FLAG_RESPONSE | flags,
                sequence: self.sequence,
                fragment_offset: offset as u16,
                payload: payload.to_vec(),
            };
            self.out.push_back(frame.encode().unwrap());
        }

        fn send_response_fragment(&mut self, offset: usize) {
            if offset > self.response.len() {
                return;
            }
            let end = (offset + 1024).min(self.response.len());
            let more = if end < self.response.len() {
                FLAG_MORE
            } else {
                0
            };
            let data = self.response[offset..end].to_vec();
            self.respond(more, offset, &data);
        }
    }

    impl Transport for Peer {
        fn send(&mut self, bytes: &[u8]) -> Result<(), TransportError> {
            let frame = Frame::decode(bytes).expect("host frames are well formed");
            self.seen.push(frame.clone());
            if frame.flags == FLAG_FETCH {
                if frame.payload.is_empty()
                    && self.ready
                    && frame.sequence == self.sequence
                    && frame.operation == self.operation
                {
                    self.send_response_fragment(usize::from(frame.fragment_offset));
                }
                return Ok(());
            }
            if frame.flags == FLAG_WAKE {
                return Ok(());
            }
            // The firmware drops anything else with a flag besides MORE.
            if frame.flags & !FLAG_MORE != 0 {
                return Ok(());
            }
            if frame.fragment_offset == 0 {
                self.request.clear();
                self.sequence = frame.sequence;
                self.operation = frame.operation;
                self.assembling = true;
                self.ready = false;
            }
            if !self.assembling
                || frame.sequence != self.sequence
                || frame.operation != self.operation
                || usize::from(frame.fragment_offset) != self.request.len()
            {
                return Ok(());
            }
            self.request.extend_from_slice(&frame.payload);
            if frame.flags & FLAG_MORE != 0 {
                let len = self.request.len();
                self.respond(FLAG_ACK, len, &[]);
                return Ok(());
            }
            self.assembling = false;
            let (operation, expected, response) = self
                .script
                .pop_front()
                .expect("a scripted exchange is left");
            assert_eq!(self.operation, operation);
            assert_eq!(self.request, expected);
            self.completed.push(self.request.clone());
            self.response = response;
            self.ready = true;
            self.send_response_fragment(0);
            Ok(())
        }

        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            self.out.pop_front().ok_or(TransportError::Timeout)
        }
    }

    // Hand-written request bytes, from the field numbers in j2534.proto.
    const OPEN: [u8; 2] = [0x12, 0x00];
    const CONNECT_CAN_500K: [u8; 16] = [
        0x22, 0x0E, // Request.connect, 14 bytes
        0x08, 0x01, // device = 1
        0x10, 0x05, // protocol = 5 (CAN)
        0x20, 0xA0, 0xC2, 0x1E, // baudrate = 500000
        0x28, 0x01, // connector = 1
        0x32, 0x02, 0x06, 0x0E, // pins = [6, 14], packed
    ];
    const FILTER_PASS_ALL: [u8; 18] = [
        0x52, 0x10, // Request.start_filter, 16 bytes
        0x08, 0x02, // channel = 2
        0x10, 0x01, // type = 1 (pass)
        0x22, 0x04, 0, 0, 0, 0, // mask
        0x2A, 0x04, 0, 0, 0, 0, // pattern
    ];
    const READ_100MS: [u8; 6] = [0x32, 0x04, 0x08, 0x02, 0x10, 0x64];

    fn scripted_session() -> Session<Peer> {
        let response_with_message = vec![
            0x18, 0x01, // count = 1
            0x22, 0x11, // message, 17 bytes
            0x08, 0x05, 0x18, 0x02, 0x28, 0xE8, 0x07, 0x30, 0x04, 0x3A, 0x06, 0x00, 0x00, 0x07,
            0xE8, 0x01, 0x02,
        ];
        Session::new(
            Peer::new(vec![
                (1, OPEN.to_vec(), vec![0x10, 0x01]),
                (3, CONNECT_CAN_500K.to_vec(), vec![0x10, 0x02]),
                (9, FILTER_PASS_ALL.to_vec(), vec![0x10, 0x03]),
                (5, READ_100MS.to_vec(), response_with_message),
                (5, READ_100MS.to_vec(), vec![0x08, 0x10]),
                (4, vec![0x2A, 0x02, 0x08, 0x02], vec![]),
                (2, vec![0x1A, 0x02, 0x08, 0x01], vec![]),
            ]),
            100,
        )
    }

    fn connect() -> Request {
        Request::Connect(Connect {
            device: 1,
            protocol: 5,
            connector: 1,
            baudrate: 500_000,
            pins: vec![6, 14],
            ..Connect::default()
        })
    }

    fn filter() -> Request {
        Request::StartFilter(Filter {
            channel: 2,
            filter_type: FilterType::Pass,
            flags: 0,
            mask: vec![0; 4],
            pattern: vec![0; 4],
        })
    }

    fn read() -> Request {
        Request::Read(Read {
            id: 2,
            timeout_ms: 100,
            max_messages: 0,
        })
    }

    #[test]
    fn scripted_connect_filter_read_session() {
        let mut session = scripted_session();

        let open = session.call(&Request::Open).unwrap();
        assert_eq!((open.status, open.id), (status::OK, 1));

        let channel = session.call(&connect()).unwrap();
        assert_eq!((channel.status, channel.id), (status::OK, 2));

        let pass = session.call(&filter()).unwrap();
        assert_eq!((pass.status, pass.id), (status::OK, 3));

        let received = session.call(&read()).unwrap();
        assert_eq!((received.status, received.count), (status::OK, 1));
        assert_eq!(
            received.message,
            Some(Message {
                protocol: 5,
                handle: 0,
                rx_status: 2,
                tx_flags: 0,
                timestamp_us: 1000,
                extra_data_index: 4,
                data: vec![0x00, 0x00, 0x07, 0xE8, 0x01, 0x02],
            })
        );

        // A second read finds nothing: a status answer, not an error.
        let empty = session.call(&read()).unwrap();
        assert_eq!((empty.status, empty.message), (status::EMPTY, None));

        assert_eq!(
            session.call(&Request::Disconnect { id: 2 }).unwrap().status,
            0
        );
        assert_eq!(session.call(&Request::Close { id: 1 }).unwrap().status, 0);

        let peer = session.into_transport();
        assert!(peer.script.is_empty());
        // Sequences count up from 100, one request each, one frame each.
        let sequences: Vec<u32> = peer.seen.iter().map(|f| f.sequence).collect();
        assert_eq!(sequences, [100, 101, 102, 103, 104, 105, 106]);
        assert!(peer.seen.iter().all(|f| f.flags == 0));
        let operations: Vec<u8> = peer.seen.iter().map(|f| f.operation).collect();
        assert_eq!(operations, [1, 3, 9, 5, 5, 4, 2]);
    }

    #[test]
    fn every_operation_sent_is_in_the_table() {
        let mut session = scripted_session();
        for request in [
            Request::Open,
            connect(),
            filter(),
            read(),
            read(),
            Request::Disconnect { id: 2 },
            Request::Close { id: 1 },
        ] {
            session.call(&request).unwrap();
        }
        for frame in &session.transport().seen {
            assert!(operation::lookup(frame.operation).is_some());
        }
    }

    #[test]
    fn stream_is_the_concatenated_frames() {
        let stream = build_stream(7, &[Request::Open, read()]).unwrap();
        let first = Frame {
            operation: 1,
            flags: 0,
            sequence: 7,
            fragment_offset: 0,
            payload: OPEN.to_vec(),
        }
        .encode()
        .unwrap();
        let second = Frame {
            operation: 5,
            flags: 0,
            sequence: 8,
            fragment_offset: 0,
            payload: READ_100MS.to_vec(),
        }
        .encode()
        .unwrap();
        assert_eq!(stream, [first, second].concat());
        // Sequence numbers wrap.
        let wrapped = build_stream(u32::MAX, &[Request::Open, Request::Open]).unwrap();
        let frames: Vec<Frame> = {
            let one = wrapped.len() / 2;
            [&wrapped[..one], &wrapped[one..]]
                .iter()
                .map(|b| Frame::decode(b).unwrap())
                .collect()
        };
        assert_eq!((frames[0].sequence, frames[1].sequence), (u32::MAX, 0));
    }

    /// SIMULATED: the VIN read sequence through a scripted peer, with the request bytes
    /// written by hand. No firmware answered these.
    #[test]
    fn scripted_vin_read_sequence() {
        use crate::allow::PROTOCOL_ISO15765;
        use crate::protobuf::{LogicalConnect, Queue};
        let version_text = {
            let mut out = vec![0x42, 0x0F];
            out.extend_from_slice(b"OpenDIAG 1.0.0!");
            out
        };
        let mut session = Session::new(
            Peer::new(vec![
                (12, vec![0x6A, 0x02, 0x08, 0x01], version_text),
                (
                    18,
                    vec![
                        0x9A, 0x01, 0x11, 0x08, 0x02, 0x10, 0x80, 0x04, 0x32, 0x04, 0, 0, 0x07,
                        0xE0, 0x3A, 0x04, 0, 0, 0x07, 0xE8,
                    ],
                    vec![0x10, 0x04],
                ),
                (
                    15,
                    vec![
                        0x82, 0x01, 0x0F, 0x08, 0x04, 0x12, 0x0B, 0x08, 0x80, 0x04, 0x3A, 0x06, 0,
                        0, 0x07, 0xDF, 0x09, 0x02,
                    ],
                    vec![],
                ),
            ]),
            1,
        );
        let version = session.call(&Request::Version { id: 1 }).unwrap();
        assert_eq!(version.text, "OpenDIAG 1.0.0!");
        let logical = session
            .call(&Request::LogicalConnect(LogicalConnect {
                physical: 2,
                protocol: PROTOCOL_ISO15765,
                local_address: vec![0, 0, 0x07, 0xE0],
                remote_address: vec![0, 0, 0x07, 0xE8],
                ..LogicalConnect::default()
            }))
            .unwrap();
        assert_eq!((logical.status, logical.id), (status::OK, 4));
        // OBD mode 09 PID 02 (VIN) to the functional ID.
        let queue = Queue {
            channel: 4,
            message: Message {
                protocol: PROTOCOL_ISO15765,
                data: vec![0, 0, 0x07, 0xDF, 0x09, 0x02],
                ..Message::default()
            },
        };
        assert!(session.call(&Request::Queue(queue)).is_ok());
    }

    /// SIMULATED: a refused `Queue` is an error before any frame is sent.
    #[test]
    fn refused_queue_is_not_sent() {
        use crate::allow::{PROTOCOL_ISO15765, TransmitRefusal};
        use crate::protobuf::Queue;
        let mut session = Session::new(Peer::new(Vec::new()), 1);
        for (data, refusal) in [
            // WriteDataByIdentifier to a physical ID.
            (
                vec![0, 0, 0x07, 0xE0, 0x2E, 0xF1, 0x90],
                TransmitRefusal::Service,
            ),
            // The allowed read to an ID that is not on the list.
            (
                vec![0, 0, 0x07, 0xE8, 0x22, 0xF1, 0x90],
                TransmitRefusal::Id,
            ),
        ] {
            let request = Request::Queue(Queue {
                channel: 4,
                message: Message {
                    protocol: PROTOCOL_ISO15765,
                    data,
                    ..Message::default()
                },
            });
            assert_eq!(
                session.call(&request).unwrap_err(),
                SessionError::Proto(ProtoError::Transmit(refusal))
            );
            assert!(request_frames(1, &request).is_err());
            assert!(build_stream(1, &[request]).is_err());
        }
        assert!(session.transport().seen.is_empty());
    }

    #[test]
    fn invalid_request_is_not_sent() {
        let mut session = scripted_session();
        let bad = Request::StartFilter(Filter {
            channel: 2,
            filter_type: FilterType::Pass,
            flags: 0,
            mask: Vec::new(),
            pattern: Vec::new(),
        });
        assert_eq!(
            session.call(&bad).unwrap_err(),
            SessionError::Proto(ProtoError::BadValue)
        );
        assert!(session.transport().seen.is_empty());
    }

    #[test]
    fn multi_fragment_exchange_with_acks_and_fetch() {
        let mut session = Session::new(Peer::new(Vec::new()), 1);
        let request: Vec<u8> = (0..2500u32).map(|i| (i % 251) as u8).collect();
        let response: Vec<u8> = (0..3000u32).map(|i| (i % 241) as u8).collect();
        session
            .transport
            .script
            .push_back((7, request.clone(), response.clone()));
        let got = session.exchange(7, &request).unwrap();
        assert_eq!(got, response);
        let peer = session.into_transport();
        // 3 request fragments, then FETCH at 1024 and 2048.
        let kinds: Vec<(u16, u16, usize)> = peer
            .seen
            .iter()
            .map(|f| (f.flags, f.fragment_offset, f.payload.len()))
            .collect();
        assert_eq!(
            kinds,
            [
                (FLAG_MORE, 0, 1024),
                (FLAG_MORE, 1024, 1024),
                (0, 2048, 452),
                (FLAG_FETCH, 1024, 0),
                (FLAG_FETCH, 2048, 0),
            ]
        );
    }

    #[test]
    fn oversize_request_refused_before_sending() {
        let mut session = Session::new(Peer::new(Vec::new()), 1);
        let result = session.exchange(7, &vec![0; RPC_MAX + 1]);
        assert_eq!(
            result,
            Err(SessionError::Fragment(FragmentError::TooLarge(RPC_MAX + 1)))
        );
        assert!(session.transport().seen.is_empty());
    }

    #[test]
    fn bad_ack_refused() {
        // An ACK for the wrong byte count.
        struct Wrong(Vec<u8>);
        impl Transport for Wrong {
            fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
                Ok(())
            }
            fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
                Ok(self.0.clone())
            }
        }
        let ack = |flags: u16, offset: u16, payload: Vec<u8>| {
            Frame {
                operation: 7,
                flags,
                sequence: 1,
                fragment_offset: offset,
                payload,
            }
            .encode()
            .unwrap()
        };
        let request = vec![0; 1500];
        for bytes in [
            ack(FLAG_RESPONSE | FLAG_ACK, 1000, vec![]),
            ack(FLAG_RESPONSE, 1024, vec![]),
            ack(FLAG_RESPONSE | FLAG_ACK, 1024, vec![1]),
            ack(FLAG_RESPONSE | FLAG_ACK | FLAG_MORE, 1024, vec![]),
            ack(FLAG_ACK, 1024, vec![]),
        ] {
            let mut session = Session::new(Wrong(bytes), 1);
            assert_eq!(session.exchange(7, &request), Err(SessionError::BadAck));
        }
    }

    #[test]
    fn transport_and_frame_errors_surface() {
        struct Silent;
        impl Transport for Silent {
            fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
                Ok(())
            }
            fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
                Err(TransportError::Timeout)
            }
        }
        let mut session = Session::new(Silent, 1);
        assert_eq!(
            session.call(&Request::Open),
            Err(SessionError::Transport(TransportError::Timeout))
        );

        struct Garbage;
        impl Transport for Garbage {
            fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
                Ok(())
            }
            fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
                Ok(vec![0; 30])
            }
        }
        let mut session = Session::new(Garbage, 1);
        assert_eq!(
            session.call(&Request::Open),
            Err(SessionError::Frame(FrameError::BadMagic))
        );
    }

    #[test]
    fn wrong_response_identity_refused() {
        struct Echo {
            operation: u8,
            sequence: u32,
        }
        impl Transport for Echo {
            fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
                Ok(())
            }
            fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
                Ok(Frame {
                    operation: self.operation,
                    flags: FLAG_RESPONSE,
                    sequence: self.sequence,
                    fragment_offset: 0,
                    payload: vec![],
                }
                .encode()
                .unwrap())
            }
        }
        let mut session = Session::new(
            Echo {
                operation: 2,
                sequence: 1,
            },
            1,
        );
        assert_eq!(
            session.call(&Request::Open),
            Err(SessionError::Fragment(FragmentError::WrongOperation))
        );
        let mut session = Session::new(
            Echo {
                operation: 1,
                sequence: 2,
            },
            1,
        );
        assert_eq!(
            session.call(&Request::Open),
            Err(SessionError::Fragment(FragmentError::WrongSequence))
        );
    }

    #[test]
    fn firmware_reject_is_a_status_not_an_error() {
        // reject_request() in j2534_wire.c answers bytes 8, MSG.
        let mut session = Session::new(
            Peer::new(vec![(1, OPEN.to_vec(), vec![8, status::MSG as u8])]),
            1,
        );
        assert_eq!(session.call(&Request::Open).unwrap().status, status::MSG);
    }

    #[test]
    fn wake_names_the_last_request() {
        let mut session = Session::new(Peer::new(Vec::new()), 40);
        assert_eq!(session.wake(), Err(SessionError::NothingToWake));
        session
            .transport
            .script
            .push_back((1, OPEN.to_vec(), vec![0x10, 0x01]));
        session.call(&Request::Open).unwrap();
        session.wake().unwrap();
        let last = session.transport().seen.last().unwrap();
        assert_eq!(
            (
                last.flags,
                last.operation,
                last.sequence,
                last.payload.len()
            ),
            (FLAG_WAKE, 1, 40, 0)
        );
    }
}
