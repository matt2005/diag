// SPDX-License-Identifier: GPL-3.0-only
//! The J2534 [`Api`] over the OpenDIAG firmware's binary link, with no driver library.
//!
//! [`WireApi`] sends each call as one request of `opencardev-j2534-wire` through a
//! [`Session`], so [`J2534Transport`](super::J2534Transport) and the identity gate run on a
//! host that has only the adapter's byte stream (Android). The calls the VIN read needs map
//! one to one:
//!
//! | `Api` call | wire request | notes |
//! |---|---|---|
//! | `open` | `Open` | the name is not sent; the link has one device |
//! | `close` | `Close` | |
//! | `read_version` | `Version` | see below |
//! | `connect` | `Connect` | CAN only |
//! | `disconnect` | `Disconnect` | |
//! | `logical_connect` | `LogicalConnect` | ISO 15765 only |
//! | `logical_disconnect` | `LogicalDisconnect` | |
//! | `start_msg_filter` | `StartFilter` | pass filters only |
//! | `queue_msgs` | `Queue`, one per message | checked against the allow-list first |
//! | `read_msgs` | `Read`, at most one message | |
//!
//! Every other call (`set_config`, `stop_msg_filter`, `five_baud_init`, `fast_init`,
//! `read_pin_voltage_mv`) is not on the wire allow-list and returns `ERR_NOT_SUPPORTED`
//! without sending anything. Nothing is faked: in particular `set_config` does not succeed
//! quietly, so a connect that asks for echo fails and releases its channel, and a connect
//! without echo never calls it. A protocol the allow-list does not carry (anything but CAN
//! for `connect`, anything but ISO 15765 for `logical_connect`) is refused with
//! `ERR_PROTOCOL_ID_NOT_SUPPORTED` before anything is sent. A `Queue` the allow-list refuses
//! is `ERR_MSG_NOT_ALLOWED`, and no frame leaves the host for it.
//!
//! The wire status codes are the J2534 ones, so a non-zero status is returned as it is.
//! Failures of the link itself map to `ERR_DEVICE_NOT_CONNECTED` (the stream closed),
//! `ERR_TIMEOUT` (no answer) and `ERR_FAILED` (framing or protobuf), with the detail in
//! [`Api::last_error`].
//!
//! `ISO15765` is `0x200` (`PROTOCOL_ISO15765_LOGICAL`) on the wire as well as in the
//! transport: the firmware compares the protocol of a logical connect and of a queued
//! message with its channel protocol `J2534_ISOTP`, which is `0x200`, so the numbers are
//! passed through unchanged, as the J2534 driver does.
//!
//! `read_version` answers the firmware's own text. The other two strings of the J2534 call
//! describe the host layer, because there is no driver here to supply them: the DLL string
//! names this crate and the API string is [`API_VERSION`]. The identity gate decides on all
//! three, so it still refuses a device whose text is not OpenDIAG firmware at the pinned wire
//! revision.
//!
//! The byte stream behind the session must wait longer than the `Read` timeout before it
//! reports `TransportError::Timeout` (see `opencardev_j2534_wire::session`).
//!
//! Evidence for this module is host-only: a scripted peer, no adapter.

use opencardev_j2534_wire::operation::status;
use opencardev_j2534_wire::protobuf::{
    Connect, Filter, FilterType, LogicalConnect, Message, ProtoError, Queue, Read, Request,
    Response,
};
use opencardev_j2534_wire::session::{
    Session, SessionError, Transport as WireTransport, TransportError,
};

use super::api::{Api, ConnectRequest, Iso15765Descriptor, RawMessage, Version};
use super::constants::{
    ERR_DEVICE_NOT_CONNECTED, ERR_FAILED, ERR_FILTER_TYPE_NOT_SUPPORTED, ERR_INVALID_MSG,
    ERR_MSG_NOT_ALLOWED, ERR_NOT_SUPPORTED, ERR_PROTOCOL_ID_NOT_SUPPORTED, ERR_TIMEOUT,
    FILTER_PASS, PROTOCOL_CAN, PROTOCOL_ISO15765_LOGICAL, Status, TX_FLAG_ISO15765_ADDR_TYPE,
};
use crate::opendiag_fw::API_VERSION;

/// The sequence number of the first request. The device takes any start.
const FIRST_SEQUENCE: u32 = 1;

/// The DLL string of `read_version`: this host layer stands where the driver library would.
const HOST_LAYER: &str = concat!("OpenDIAG ", env!("CARGO_PKG_VERSION"));

/// The J2534 [`Api`] over a wire [`Session`]. See the module documentation for what each
/// call sends.
pub struct WireApi<T: WireTransport> {
    session: Session<T>,
    /// Why the last call failed, when the wire status alone does not say. Cleared by every call.
    detail: String,
}

impl<T: WireTransport> WireApi<T> {
    pub fn new(transport: T) -> Self {
        Self {
            session: Session::new(transport, FIRST_SEQUENCE),
            detail: String::new(),
        }
    }

    /// The byte stream, for a caller that sets its wait or drains it between calls.
    pub fn transport_mut(&mut self) -> &mut T {
        self.session.transport_mut()
    }

    /// Sends `request`. A non-zero status is `Err`, except the ones in `accepted`, which are
    /// answers for the caller (a read that found nothing).
    fn exchange(&mut self, request: &Request, accepted: &[u32]) -> Result<Response, Status> {
        self.detail.clear();
        let response = self
            .session
            .call(request)
            .map_err(|error| self.session_failure(error))?;
        if response.status == status::OK || accepted.contains(&response.status) {
            Ok(response)
        } else {
            Err(response.status)
        }
    }

    fn session_failure(&mut self, error: SessionError) -> Status {
        let (code, detail) = match error {
            SessionError::Transport(TransportError::Closed) => (
                ERR_DEVICE_NOT_CONNECTED,
                "the link to the adapter closed".to_string(),
            ),
            SessionError::Transport(TransportError::Timeout) => (
                ERR_TIMEOUT,
                "the adapter did not answer in time".to_string(),
            ),
            // The allow-list refused the message before anything was encoded.
            SessionError::Proto(ProtoError::Transmit(refusal)) => {
                (ERR_MSG_NOT_ALLOWED, refusal.message().to_string())
            }
            SessionError::Proto(ProtoError::NotAllowed) => (
                ERR_NOT_SUPPORTED,
                "the request is not on the wire allow-list".to_string(),
            ),
            SessionError::Proto(error @ (ProtoError::TooLong | ProtoError::BadValue)) => {
                (ERR_INVALID_MSG, format!("{error:?}"))
            }
            other => (ERR_FAILED, format!("{other:?}")),
        };
        self.detail = detail;
        code
    }

    /// `ERR_NOT_SUPPORTED` for a call that has no request on the wire. Nothing is sent.
    fn not_on_the_wire(&mut self, call: &str) -> Status {
        self.detail = format!("{call} is not on the wire allow-list");
        ERR_NOT_SUPPORTED
    }

    /// A protocol the wire carries here, or `ERR_PROTOCOL_ID_NOT_SUPPORTED`. Nothing is sent.
    fn refuse_protocol(&mut self, call: &str, protocol_id: u32) -> Status {
        self.detail = format!("{call} is not on the wire allow-list for protocol {protocol_id:#x}");
        ERR_PROTOCOL_ID_NOT_SUPPORTED
    }
}

/// An address of a channel descriptor as the wire carries it: 4 CAN ID bytes, and the extended
/// address byte only when the address-type flag is set (`main/j2534.c` checks the length).
fn address(bytes: &[u8; 5], tx_flags: u32) -> Vec<u8> {
    let length = 4 + usize::from(tx_flags & TX_FLAG_ISO15765_ADDR_TYPE != 0);
    bytes[..length].to_vec()
}

fn raw_message(message: Message) -> RawMessage {
    RawMessage {
        protocol_id: message.protocol,
        rx_status: message.rx_status,
        tx_flags: message.tx_flags,
        timestamp_us: message.timestamp_us,
        data: message.data,
    }
}

impl<T: WireTransport> Api for WireApi<T> {
    fn open(&mut self, _name: &str) -> Result<u32, Status> {
        Ok(self.exchange(&Request::Open, &[])?.id)
    }

    fn close(&mut self, device: u32) -> Result<(), Status> {
        self.exchange(&Request::Close { id: device }, &[])
            .map(|_| ())
    }

    fn read_version(&mut self, device: u32) -> Result<Version, Status> {
        let response = self.exchange(&Request::Version { id: device }, &[])?;
        Ok(Version {
            firmware: response.text,
            dll: HOST_LAYER.to_string(),
            api: API_VERSION.to_string(),
        })
    }

    fn connect(&mut self, device: u32, request: &ConnectRequest) -> Result<u32, Status> {
        // The VIN read needs CAN, and the wire link drives nothing else.
        if request.protocol_id != PROTOCOL_CAN {
            return Err(self.refuse_protocol("connect", request.protocol_id));
        }
        let connect = Connect {
            device,
            protocol: request.protocol_id,
            flags: request.flags,
            baudrate: request.baud_rate,
            connector: request.connector,
            pins: request.pins.clone(),
        };
        Ok(self.exchange(&Request::Connect(connect), &[])?.id)
    }

    fn disconnect(&mut self, channel: u32) -> Result<(), Status> {
        self.exchange(&Request::Disconnect { id: channel }, &[])
            .map(|_| ())
    }

    fn logical_connect(
        &mut self,
        physical: u32,
        protocol_id: u32,
        flags: u32,
        descriptor: &Iso15765Descriptor,
    ) -> Result<u32, Status> {
        if protocol_id != PROTOCOL_ISO15765_LOGICAL {
            return Err(self.refuse_protocol("logical_connect", protocol_id));
        }
        let logical = LogicalConnect {
            physical,
            protocol: protocol_id,
            flags,
            local_flags: descriptor.local_tx_flags,
            remote_flags: descriptor.remote_tx_flags,
            local_address: address(&descriptor.local_address, descriptor.local_tx_flags),
            remote_address: address(&descriptor.remote_address, descriptor.remote_tx_flags),
            legacy_channel: false,
        };
        Ok(self.exchange(&Request::LogicalConnect(logical), &[])?.id)
    }

    fn logical_disconnect(&mut self, channel: u32) -> Result<(), Status> {
        self.exchange(&Request::LogicalDisconnect { id: channel }, &[])
            .map(|_| ())
    }

    /// Reads at most one message per call: the request leaves `max_messages` at zero, because
    /// batching needs the device's capabilities first. A wait that ends with nothing queued
    /// (`TIMEOUT`, `EMPTY`) and a queue overflow are answers, as they are for a driver.
    fn read_msgs(
        &mut self,
        channel: u32,
        max: usize,
        timeout_ms: u32,
    ) -> Result<Vec<RawMessage>, Status> {
        if max == 0 {
            return Ok(Vec::new());
        }
        let read = Read {
            id: channel,
            timeout_ms,
            max_messages: 0,
        };
        let accepted = [status::TIMEOUT, status::EMPTY, status::OVERFLOW];
        let response = self.exchange(&Request::Read(read), &accepted)?;
        Ok(response.message.map(raw_message).into_iter().collect())
    }

    /// Sends each message as one `Queue`. Every message is checked against the allow-list
    /// before the first is sent, so a refused one leaves nothing on the link.
    fn queue_msgs(&mut self, channel: u32, messages: &[RawMessage]) -> Result<usize, Status> {
        let requests: Vec<Request> = messages
            .iter()
            .map(|message| {
                Request::Queue(Queue {
                    channel,
                    message: Message {
                        protocol: message.protocol_id,
                        tx_flags: message.tx_flags,
                        data: message.data.clone(),
                        ..Message::default()
                    },
                })
            })
            .collect();
        self.detail.clear();
        for request in &requests {
            if let Err(error) = request.encode() {
                return Err(self.session_failure(SessionError::Proto(error)));
            }
        }
        for request in &requests {
            self.exchange(request, &[])?;
        }
        Ok(requests.len())
    }

    fn start_msg_filter(
        &mut self,
        channel: u32,
        filter_type: u32,
        mask: &RawMessage,
        pattern: &RawMessage,
    ) -> Result<u32, Status> {
        if filter_type != FILTER_PASS {
            self.detail = format!("filter type {filter_type:#x} is not on the wire allow-list");
            return Err(ERR_FILTER_TYPE_NOT_SUPPORTED);
        }
        let filter = Filter {
            channel,
            filter_type: FilterType::Pass,
            flags: mask.tx_flags,
            mask: mask.data.clone(),
            pattern: pattern.data.clone(),
        };
        Ok(self.exchange(&Request::StartFilter(filter), &[])?.id)
    }

    fn stop_msg_filter(&mut self, _channel: u32, _filter_id: u32) -> Result<(), Status> {
        Err(self.not_on_the_wire("stop_msg_filter"))
    }

    fn five_baud_init(&mut self, _channel: u32, _address: u8) -> Result<[u8; 2], Status> {
        Err(self.not_on_the_wire("five_baud_init"))
    }

    fn fast_init(&mut self, _channel: u32, _request: &RawMessage) -> Result<Vec<u8>, Status> {
        Err(self.not_on_the_wire("fast_init"))
    }

    /// Always `ERR_NOT_SUPPORTED`, with nothing sent: the VIN read sets no channel
    /// parameter, so the wire link has no SET_CONFIG.
    fn set_config(&mut self, _channel: u32, _parameter: u32, _value: u32) -> Result<(), Status> {
        Err(self.not_on_the_wire("set_config"))
    }

    fn read_pin_voltage_mv(&mut self, _device: u32, _pin: u32) -> Result<u32, Status> {
        Err(self.not_on_the_wire("read_pin_voltage_mv"))
    }

    fn last_error(&mut self) -> String {
        self.detail.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::time::Duration;

    use super::super::constants::TX_FLAG_ISO15765_FRAME_PAD;

    use opencardev_core::{Bus, CanIdWidth, CoreError, IsoTpAddressing, Transport};
    use opencardev_j2534_wire::frame::{FLAG_RESPONSE, Frame};
    use opencardev_link::AdapterIsoTpLink;
    use opencardev_services::exchange::Timing;

    use super::*;
    use crate::j2534::constants::{ERR_BUFFER_EMPTY, ERR_RESOURCE_CONFLICT};
    use crate::opendiag_fw::{self, IdentifiedTransport};
    use crate::vin_read::read_vin_did;

    /// Every request frame the host sent: operation and payload, shared so a test can read it
    /// after the transport is dropped.
    type Log = Rc<RefCell<Vec<(u8, Vec<u8>)>>>;

    /// A device that checks each request against the next scripted one, byte for byte, and
    /// answers with the scripted response. The requests are written by hand in the tests, not
    /// produced by the encoder under test, and every one must also decode on the device side,
    /// where the allow-list runs again. All requests here fit one fragment.
    struct Peer {
        /// (operation, expected request payload, response payload).
        script: VecDeque<(u8, Vec<u8>, Vec<u8>)>,
        out: VecDeque<Vec<u8>>,
        log: Log,
        /// When set, a `Read` is checked for its channel and `max_messages` and its `timeout_ms`
        /// must not exceed this bound. A read's wait shrinks with the clock, so its exact bytes
        /// would flake. Every other request is still compared byte for byte.
        read_timeout_bound: Option<u32>,
    }

    impl Peer {
        fn new(script: Vec<(u8, Vec<u8>, Vec<u8>)>) -> (Self, Log) {
            let log = Log::default();
            let peer = Peer {
                script: script.into(),
                out: VecDeque::new(),
                log: Rc::clone(&log),
                read_timeout_bound: None,
            };
            (peer, log)
        }
    }

    impl WireTransport for Peer {
        fn send(&mut self, bytes: &[u8]) -> Result<(), TransportError> {
            let frame = Frame::decode(bytes).expect("host frames are well formed");
            assert_eq!(frame.flags, 0, "one whole request fragment");
            self.log
                .borrow_mut()
                .push((frame.operation, frame.payload.clone()));
            let (operation, expected, response) = self
                .script
                .pop_front()
                .expect("a scripted exchange is left");
            assert_eq!(frame.operation, operation);
            match self.read_timeout_bound {
                Some(bound) if operation == OP_READ => {
                    assert!(
                        read_within(&frame.payload, &expected, bound),
                        "{:?}",
                        frame.payload
                    );
                }
                _ => assert_eq!(frame.payload, expected),
            }
            Request::decode(frame.operation, &frame.payload).expect("the device accepts it");
            let answer = Frame {
                operation: frame.operation,
                flags: FLAG_RESPONSE,
                sequence: frame.sequence,
                fragment_offset: 0,
                payload: response,
            };
            self.out.push_back(answer.encode().unwrap());
            Ok(())
        }

        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            self.out.pop_front().ok_or(TransportError::Timeout)
        }
    }

    /// A stream whose `receive` always fails with `error`.
    struct Failing(TransportError);

    impl WireTransport for Failing {
        fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }
        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            Err(self.0)
        }
    }

    // Request payloads, from the field numbers in j2534.proto.
    const OPEN: [u8; 2] = [0x12, 0x00];
    const CLOSE_1: [u8; 4] = [0x1A, 0x02, 0x08, 0x01];
    const VERSION_1: [u8; 4] = [0x6A, 0x02, 0x08, 0x01];
    const CONNECT_CAN_500K: [u8; 16] = [
        0x22, 0x0E, 0x08, 0x01, 0x10, 0x05, 0x20, 0xA0, 0xC2, 0x1E, 0x28, 0x01, 0x32, 0x02, 0x06,
        0x0E,
    ];
    const FILTER_PASS_ALL_2: [u8; 18] = [
        0x52, 0x10, 0x08, 0x02, 0x10, 0x01, 0x22, 0x04, 0, 0, 0, 0, 0x2A, 0x04, 0, 0, 0, 0,
    ];
    /// Logical channel over physical 2: local 0x7E8, remote 0x7E0.
    const LOGICAL_CONNECT_7E8_7E0: [u8; 22] = [
        0x9A, 0x01, 0x13, 0x08, 0x02, 0x10, 0x80, 0x04, 0x28, 0x40, 0x32, 0x04, 0, 0, 0x07, 0xE8,
        0x3A, 0x04, 0, 0, 0x07, 0xE0,
    ];
    const DISCONNECT_2: [u8; 4] = [0x2A, 0x02, 0x08, 0x02];
    const LOGICAL_DISCONNECT_3: [u8; 5] = [0xA2, 0x01, 0x02, 0x08, 0x03];
    /// OBD mode 09 PID 02 to the functional ID, on channel 4.
    const QUEUE_VIN_FUNCTIONAL_4: [u8; 18] = [
        0x82, 0x01, 0x0F, 0x08, 0x04, 0x12, 0x0B, 0x08, 0x80, 0x04, 0x3A, 0x06, 0, 0, 0x07, 0xDF,
        0x09, 0x02,
    ];
    /// Service 0x22, DID F190, to 0x7E0, on channel 3.
    const QUEUE_READ_DID_3: [u8; 21] = [
        0x82, 0x01, 0x12, 0x08, 0x03, 0x12, 0x0E, 0x08, 0x80, 0x04, 0x20, 0x40, 0x3A, 0x07, 0, 0,
        0x07, 0xE0, 0x22, 0xF1, 0x90,
    ];
    const READ_NOW_3: [u8; 4] = [0x32, 0x02, 0x08, 0x03];
    const READ_100MS_3: [u8; 6] = [0x32, 0x04, 0x08, 0x03, 0x10, 0x64];

    /// Operation bytes (`Request.command` field minus one).
    const OP_OPEN: u8 = 1;
    const OP_CLOSE: u8 = 2;
    const OP_CONNECT: u8 = 3;
    const OP_DISCONNECT: u8 = 4;
    const OP_START_FILTER: u8 = 9;
    const OP_VERSION: u8 = 12;
    const OP_QUEUE: u8 = 15;
    const OP_LOGICAL_CONNECT: u8 = 18;
    const OP_LOGICAL_DISCONNECT: u8 = 19;
    const OP_READ: u8 = 5;

    /// The wire of a `Read` request: the channel and `max_messages` of `expected` must match, and
    /// the `timeout_ms` of `payload` must be no more than `bound`.
    fn read_within(payload: &[u8], expected: &[u8], bound: u32) -> bool {
        let (Ok(Request::Read(actual)), Ok(Request::Read(want))) = (
            Request::decode(OP_READ, payload),
            Request::decode(OP_READ, expected),
        ) else {
            return false;
        };
        actual.id == want.id
            && actual.max_messages == want.max_messages
            && actual.timeout_ms <= bound
    }

    const FIRMWARE_TEXT: &str = "OpenDIAG v1.0.5; protobuf wire 4; J2534 05.00 subset";

    /// `Response.id`.
    fn id(value: u8) -> Vec<u8> {
        vec![0x10, value]
    }

    /// `Response.status` only.
    fn status_only(code: u8) -> Vec<u8> {
        vec![0x08, code]
    }

    /// `Response.text`.
    fn text(value: &str) -> Vec<u8> {
        let mut out = vec![0x42, u8::try_from(value.len()).expect("a short text")];
        out.extend_from_slice(value.as_bytes());
        out
    }

    /// One received message on protocol 0x200: timestamp 1000 us, data `00 00 07 E8 62 F1 90`.
    fn read_answer() -> Vec<u8> {
        read_reply(&[0x00, 0x00, 0x07, 0xE8, 0x62, 0xF1, 0x90])
    }

    /// A `Read` answer with one message on protocol 0x200 and timestamp 1000 us, whose data is
    /// `data` (the CAN ID first, as the adapter frames it). The lengths follow from `data`.
    fn read_reply(data: &[u8]) -> Vec<u8> {
        let mut message = vec![0x08, 0x80, 0x04, 0x28, 0xE8, 0x07, 0x3A];
        message.push(u8::try_from(data.len()).expect("a short message"));
        message.extend_from_slice(data);
        let mut out = vec![0x18, 0x01, 0x22];
        out.push(u8::try_from(message.len()).expect("a short message"));
        out.extend(message);
        out
    }

    fn operations(log: &Log) -> Vec<u8> {
        log.borrow()
            .iter()
            .map(|(operation, _)| *operation)
            .collect()
    }

    fn api(script: Vec<(u8, Vec<u8>, Vec<u8>)>) -> (WireApi<Peer>, Log) {
        let (peer, log) = Peer::new(script);
        (WireApi::new(peer), log)
    }

    fn descriptor() -> Iso15765Descriptor {
        Iso15765Descriptor {
            local_tx_flags: 0,
            remote_tx_flags: TX_FLAG_ISO15765_FRAME_PAD,
            local_address: [0, 0, 0x07, 0xE8, 0],
            remote_address: [0, 0, 0x07, 0xE0, 0],
        }
    }

    fn can_request() -> ConnectRequest {
        ConnectRequest {
            protocol_id: PROTOCOL_CAN,
            flags: 0,
            baud_rate: 500_000,
            connector: 1,
            pins: vec![6, 14],
        }
    }

    fn vin_message() -> RawMessage {
        RawMessage {
            protocol_id: PROTOCOL_ISO15765_LOGICAL,
            data: vec![0, 0, 0x07, 0xDF, 0x09, 0x02],
            ..RawMessage::default()
        }
    }

    fn iso_tp_bus() -> Bus {
        Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id: 0x7E8,
                transmit_id: 0x7E0,
                extended: None,
            },
        }
    }

    fn raw_can_bus() -> Bus {
        Bus::RawCan {
            id_width: CanIdWidth::Bits11,
            bitrate_bps: 500_000,
        }
    }

    /// SIMULATED: a scripted peer. Each VIN-path call sends the request in the table above,
    /// and the answer comes back as the `Api` value.
    #[test]
    fn each_vin_path_call_maps_to_its_wire_request_and_back() {
        let (mut api, log) = api(vec![
            (OP_OPEN, OPEN.to_vec(), id(1)),
            (OP_VERSION, VERSION_1.to_vec(), text(FIRMWARE_TEXT)),
            (OP_CONNECT, CONNECT_CAN_500K.to_vec(), id(2)),
            (OP_LOGICAL_CONNECT, LOGICAL_CONNECT_7E8_7E0.to_vec(), id(3)),
            (OP_QUEUE, QUEUE_READ_DID_3.to_vec(), vec![]),
            (OP_QUEUE, QUEUE_VIN_FUNCTIONAL_4.to_vec(), vec![]),
            (5, READ_100MS_3.to_vec(), read_answer()),
            (5, READ_100MS_3.to_vec(), status_only(0x10)),
            (OP_LOGICAL_DISCONNECT, LOGICAL_DISCONNECT_3.to_vec(), vec![]),
            (OP_DISCONNECT, DISCONNECT_2.to_vec(), vec![]),
            (OP_CLOSE, CLOSE_1.to_vec(), vec![]),
        ]);

        assert_eq!(api.open("J2534-1:"), Ok(1));
        assert_eq!(
            api.read_version(1),
            Ok(Version {
                firmware: FIRMWARE_TEXT.to_string(),
                dll: format!("OpenDIAG {}", env!("CARGO_PKG_VERSION")),
                api: "05.00".to_string(),
            })
        );
        assert_eq!(api.connect(1, &can_request()), Ok(2));
        assert_eq!(
            api.logical_connect(2, PROTOCOL_ISO15765_LOGICAL, 0, &descriptor()),
            Ok(3)
        );
        // A DID read to a physical ID and the functional VIN request, both on the
        // ISO 15765 protocol ID, which the wire carries unchanged.
        let did = RawMessage {
            protocol_id: PROTOCOL_ISO15765_LOGICAL,
            tx_flags: TX_FLAG_ISO15765_FRAME_PAD,
            data: vec![0, 0, 0x07, 0xE0, 0x22, 0xF1, 0x90],
            ..RawMessage::default()
        };
        assert_eq!(api.queue_msgs(3, &[did]), Ok(1));
        assert_eq!(api.queue_msgs(4, &[vin_message()]), Ok(1));
        assert_eq!(
            api.read_msgs(3, 1, 100),
            Ok(vec![RawMessage {
                protocol_id: PROTOCOL_ISO15765_LOGICAL,
                rx_status: 0,
                tx_flags: 0,
                timestamp_us: 1000,
                data: vec![0, 0, 0x07, 0xE8, 0x62, 0xF1, 0x90],
            }])
        );
        // Nothing queued is an answer, not an error.
        assert_eq!(api.read_msgs(3, 1, 100), Ok(Vec::new()));
        assert_eq!(api.logical_disconnect(3), Ok(()));
        assert_eq!(api.disconnect(2), Ok(()));
        assert_eq!(api.close(1), Ok(()));

        assert_eq!(operations(&log).len(), 11);
    }

    /// SIMULATED: a scripted peer. A raw CAN channel's pass-all filter is a wire `StartFilter`.
    #[test]
    fn a_pass_filter_is_a_start_filter_and_another_type_is_refused() {
        let (mut api, log) = api(vec![(OP_START_FILTER, FILTER_PASS_ALL_2.to_vec(), id(5))]);
        let zeros = RawMessage {
            protocol_id: PROTOCOL_CAN,
            data: vec![0; 4],
            ..RawMessage::default()
        };
        assert_eq!(api.start_msg_filter(2, FILTER_PASS, &zeros, &zeros), Ok(5));
        // BLOCK_FILTER and FLOW_CONTROL_FILTER are not carried.
        for filter_type in [0x02, 0x03] {
            assert_eq!(
                api.start_msg_filter(2, filter_type, &zeros, &zeros),
                Err(ERR_FILTER_TYPE_NOT_SUPPORTED)
            );
        }
        assert_eq!(log.borrow().len(), 1);
    }

    /// SIMULATED: a scripted peer. A device status comes back as the `Api` error, as it is.
    #[test]
    fn a_device_status_is_returned_as_it_is() {
        let (mut api, _log) = api(vec![(
            OP_CONNECT,
            CONNECT_CAN_500K.to_vec(),
            status_only(0x14),
        )]);
        assert_eq!(api.connect(1, &can_request()), Err(ERR_RESOURCE_CONFLICT));
        // Without a description, the transport names the status.
        assert_eq!(api.last_error(), "");
    }

    /// SIMULATED: nothing is faked. Every call that is not on the wire answers
    /// `ERR_NOT_SUPPORTED` and sends no frame, `set_config` first.
    #[test]
    fn calls_off_the_allow_list_are_not_supported_and_send_nothing() {
        let (mut api, log) = api(Vec::new());
        let message = RawMessage::default();

        assert_eq!(api.set_config(2, 0x31, 1), Err(ERR_NOT_SUPPORTED));
        assert_eq!(api.last_error(), "set_config is not on the wire allow-list");
        assert_eq!(api.stop_msg_filter(2, 1), Err(ERR_NOT_SUPPORTED));
        assert_eq!(api.five_baud_init(2, 0x33), Err(ERR_NOT_SUPPORTED));
        assert_eq!(api.fast_init(2, &message), Err(ERR_NOT_SUPPORTED));
        assert_eq!(api.read_pin_voltage_mv(1, 16), Err(ERR_NOT_SUPPORTED));
        assert!(log.borrow().is_empty());
    }

    /// SIMULATED: only CAN connects and only ISO 15765 connects logically; nothing is sent
    /// for another protocol.
    #[test]
    fn other_protocols_are_refused_before_anything_is_sent() {
        let (mut api, log) = api(Vec::new());
        for protocol_id in [0x01, 0x02, 0x03, 0x04] {
            let request = ConnectRequest {
                protocol_id,
                pins: vec![7],
                ..can_request()
            };
            assert_eq!(api.connect(1, &request), Err(ERR_PROTOCOL_ID_NOT_SUPPORTED));
        }
        // Only the J2534 ISO 15765 ID connects a logical channel: the old wire number 6 is refused.
        for protocol_id in [PROTOCOL_CAN, 6] {
            assert_eq!(
                api.logical_connect(2, protocol_id, 0, &descriptor()),
                Err(ERR_PROTOCOL_ID_NOT_SUPPORTED)
            );
        }
        assert!(log.borrow().is_empty());
    }

    /// SIMULATED: a `Queue` the allow-list refuses is an error before any frame is sent,
    /// and a batch with one refused message sends none of it.
    #[test]
    fn a_refused_queue_is_an_error_before_any_frame() {
        let (mut api, log) = api(Vec::new());
        let message = |data: Vec<u8>| RawMessage {
            protocol_id: PROTOCOL_ISO15765_LOGICAL,
            data,
            ..RawMessage::default()
        };
        // WriteDataByIdentifier, and a read to an ID off the list.
        for data in [
            vec![0, 0, 0x07, 0xE0, 0x2E, 0xF1, 0x90, 0x41],
            vec![0, 0, 0x07, 0xE8, 0x22, 0xF1, 0x90],
        ] {
            assert_eq!(
                api.queue_msgs(3, &[message(data)]),
                Err(ERR_MSG_NOT_ALLOWED)
            );
            assert!(!api.last_error().is_empty());
        }
        let allowed = message(vec![0, 0, 0x07, 0xDF, 0x09, 0x02]);
        let write = message(vec![0, 0, 0x07, 0xE0, 0x2E, 0xF1, 0x90]);
        assert_eq!(
            api.queue_msgs(3, &[allowed, write]),
            Err(ERR_MSG_NOT_ALLOWED)
        );
        // Raw CAN (protocol 5) is not an ISO 15765 message either.
        let raw = RawMessage {
            protocol_id: PROTOCOL_CAN,
            data: vec![0, 0, 0x07, 0xDF, 0x09, 0x02],
            ..RawMessage::default()
        };
        assert_eq!(api.queue_msgs(3, &[raw]), Err(ERR_MSG_NOT_ALLOWED));
        assert!(log.borrow().is_empty());
    }

    /// SIMULATED: failures of the link map to the J2534 codes the transport reads.
    #[test]
    fn link_failures_map_to_status_codes() {
        let mut api = WireApi::new(Failing(TransportError::Closed));
        assert_eq!(api.open(""), Err(ERR_DEVICE_NOT_CONNECTED));
        assert_eq!(api.last_error(), "the link to the adapter closed");

        let mut api = WireApi::new(Failing(TransportError::Timeout));
        assert_eq!(api.read_msgs(3, 1, 0), Err(ERR_TIMEOUT));
        assert_eq!(api.last_error(), "the adapter did not answer in time");
        assert_eq!(
            api.read_msgs(3, 0, 0),
            Ok(Vec::new()),
            "max 0 reads nothing"
        );

        // A device that answers with a Read status that means "no message" is not an error;
        // BUFFER_EMPTY is the same code as the wire's EMPTY.
        assert_eq!(ERR_BUFFER_EMPTY, status::EMPTY);
    }

    /// The scripted exchange that opens an identified device (`Open`, `Version`).
    fn identified_open() -> Vec<(u8, Vec<u8>, Vec<u8>)> {
        vec![
            (OP_OPEN, OPEN.to_vec(), id(1)),
            (OP_VERSION, VERSION_1.to_vec(), text(FIRMWARE_TEXT)),
        ]
    }

    /// SIMULATED: the VIN path through `J2534Transport` over the wire, with echo off. The
    /// identity is read, the ISO 15765 channel opens, a DID read goes out and the answer comes
    /// back, and no `Ioctl` (operation 14) is ever sent.
    #[test]
    fn the_transport_connects_and_exchanges_over_the_wire_without_set_config() {
        let mut script = identified_open();
        script.extend([
            (OP_CONNECT, CONNECT_CAN_500K.to_vec(), id(2)),
            (OP_LOGICAL_CONNECT, LOGICAL_CONNECT_7E8_7E0.to_vec(), id(3)),
            (OP_QUEUE, QUEUE_READ_DID_3.to_vec(), vec![]),
            (5, READ_NOW_3.to_vec(), read_answer()),
            (OP_LOGICAL_DISCONNECT, LOGICAL_DISCONNECT_3.to_vec(), vec![]),
            (OP_DISCONNECT, DISCONNECT_2.to_vec(), vec![]),
            (OP_CLOSE, CLOSE_1.to_vec(), vec![]),
        ]);
        let (peer, log) = Peer::new(script);
        {
            let (transport, identification) =
                opendiag_fw::open(WireApi::new(peer), "").expect("open");
            assert!(identification.is_identified());
            let mut transport = IdentifiedTransport::admit(transport, &identification)
                .expect("identified")
                .transport;

            transport.connect(&iso_tp_bus()).expect("connect");
            transport
                .send(&[0, 0, 0x07, 0xE0, 0x22, 0xF1, 0x90])
                .expect("send");
            let frame = transport
                .receive(Duration::ZERO)
                .expect("receive")
                .expect("a frame");
            assert_eq!(frame.bytes, vec![0, 0, 0x07, 0xE8, 0x62, 0xF1, 0x90]);
            assert!(!frame.echo);
            transport.disconnect();
        }
        // The drop closed the device, and nothing but the scripted requests went out.
        assert_eq!(
            operations(&log),
            [1, 12, 3, 18, 15, 5, 19, 4, 2],
            "no Ioctl (operation 14) among them"
        );
    }

    /// SIMULATED: a scripted peer, host only. No adapter, ECU or bus was used. The DID 0xF190
    /// VIN read (`vin_read::read_vin_did`) runs over `AdapterIsoTpLink` on the identified
    /// `J2534Transport`: the ISO 15765 channel opens, the request is queued with its CAN ID in
    /// front, and the reply comes back as one adapter-framed message that is checked into a VIN.
    /// The synthetic VIN is the repository's test value.
    #[test]
    fn the_vin_read_over_the_wire_returns_the_vin() {
        const VIN: &str = "1HGCM82633A004352";
        let mut reply = vec![0x00, 0x00, 0x07, 0xE8, 0x62, 0xF1, 0x90];
        reply.extend_from_slice(VIN.as_bytes());

        let mut script = identified_open();
        script.extend([
            (OP_CONNECT, CONNECT_CAN_500K.to_vec(), id(2)),
            (OP_LOGICAL_CONNECT, LOGICAL_CONNECT_7E8_7E0.to_vec(), id(3)),
            (OP_QUEUE, QUEUE_READ_DID_3.to_vec(), vec![]),
            (OP_READ, READ_NOW_3.to_vec(), read_reply(&reply)),
            (OP_LOGICAL_DISCONNECT, LOGICAL_DISCONNECT_3.to_vec(), vec![]),
            (OP_DISCONNECT, DISCONNECT_2.to_vec(), vec![]),
            (OP_CLOSE, CLOSE_1.to_vec(), vec![]),
        ]);
        let (mut peer, log) = Peer::new(script);
        // The read waits the default P2 (1000 ms), less the time already spent.
        peer.read_timeout_bound = Some(1000);
        {
            let (transport, identification) =
                opendiag_fw::open(WireApi::new(peer), "").expect("open");
            assert!(identification.is_identified());
            let mut transport = IdentifiedTransport::admit(transport, &identification)
                .expect("identified")
                .transport;

            let bus = iso_tp_bus();
            transport.connect(&bus).expect("connect");
            let mut link = AdapterIsoTpLink::new(&mut transport, &bus).expect("link");
            let vin = read_vin_did(&mut link, Timing::default()).expect("a VIN");
            assert_eq!(vin, VIN);
            transport.disconnect();
        }
        // Nothing but the scripted requests went out, and the drop closed the device.
        assert_eq!(operations(&log), [1, 12, 3, 18, 15, 5, 19, 4, 2]);
    }

    /// SIMULATED: a raw CAN connect with echo off sends the channel's pass filter and no
    /// `SET_CONFIG`.
    #[test]
    fn a_raw_can_connect_without_echo_never_calls_set_config() {
        let mut script = identified_open();
        script.extend([
            (OP_CONNECT, CONNECT_CAN_500K.to_vec(), id(2)),
            (OP_START_FILTER, FILTER_PASS_ALL_2.to_vec(), id(5)),
            (OP_DISCONNECT, DISCONNECT_2.to_vec(), vec![]),
            (OP_CLOSE, CLOSE_1.to_vec(), vec![]),
        ]);
        let (peer, log) = Peer::new(script);
        {
            let (mut transport, _) = opendiag_fw::open(WireApi::new(peer), "").expect("open");
            transport.connect(&raw_can_bus()).expect("connect");
        }
        assert_eq!(operations(&log), [1, 12, 3, 9, 4, 2]);
    }

    /// SIMULATED: with echo on, `set_config` is refused as not supported, so the connect fails
    /// with that status and the channel it opened is released. Nothing is sent for the setting.
    #[test]
    fn a_connect_that_asks_for_echo_fails_and_releases_the_channel() {
        let mut script = identified_open();
        script.extend([
            (OP_CONNECT, CONNECT_CAN_500K.to_vec(), id(2)),
            (OP_START_FILTER, FILTER_PASS_ALL_2.to_vec(), id(5)),
            (OP_DISCONNECT, DISCONNECT_2.to_vec(), vec![]),
            (OP_CLOSE, CLOSE_1.to_vec(), vec![]),
        ]);
        let (peer, log) = Peer::new(script);
        {
            let (mut transport, _) = opendiag_fw::open(WireApi::new(peer), "").expect("open");
            transport.set_echo(true);

            assert_eq!(
                transport.connect(&raw_can_bus()),
                Err(CoreError::Adapter {
                    code: ERR_NOT_SUPPORTED,
                    description: "ERR_NOT_SUPPORTED: set_config is not on the wire allow-list"
                        .to_string(),
                })
            );
            assert_eq!(transport.send(&[0x3E]), Err(CoreError::SessionClosed));
        }
        assert_eq!(operations(&log), [1, 12, 3, 9, 4, 2]);
    }

    /// SIMULATED: a write request handed to `send` is refused by the allow-list, and no
    /// `Queue` frame is sent.
    #[test]
    fn a_write_request_sent_through_the_transport_never_reaches_the_link() {
        let mut script = identified_open();
        script.extend([
            (OP_CONNECT, CONNECT_CAN_500K.to_vec(), id(2)),
            (OP_LOGICAL_CONNECT, LOGICAL_CONNECT_7E8_7E0.to_vec(), id(3)),
            (OP_LOGICAL_DISCONNECT, LOGICAL_DISCONNECT_3.to_vec(), vec![]),
            (OP_DISCONNECT, DISCONNECT_2.to_vec(), vec![]),
            (OP_CLOSE, CLOSE_1.to_vec(), vec![]),
        ]);
        let (peer, log) = Peer::new(script);
        {
            let (mut transport, _) = opendiag_fw::open(WireApi::new(peer), "").expect("open");
            transport.connect(&iso_tp_bus()).expect("connect");

            let refused = transport.send(&[0, 0, 0x07, 0xE0, 0x2E, 0xF1, 0x90, 0x41]);
            assert!(
                matches!(refused, Err(CoreError::Adapter { code, .. }) if code == ERR_MSG_NOT_ALLOWED),
                "{refused:?}"
            );
        }
        assert!(!operations(&log).contains(&OP_QUEUE));
    }

    /// SIMULATED: the identity gate over the wire. A device whose text is not OpenDIAG firmware
    /// at the pinned wire revision is refused by `admit`, and nothing connects: the link only
    /// saw `Open`, `Version` and the `Close` of the drop. A transport that skips `admit` still
    /// has the empty capability set and connects no bus.
    #[test]
    fn an_unidentified_device_is_refused_before_anything_connects() {
        let other = "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset";
        for bypass_admit in [false, true] {
            let (peer, log) = Peer::new(vec![
                (OP_OPEN, OPEN.to_vec(), id(1)),
                (OP_VERSION, VERSION_1.to_vec(), text(other)),
                (OP_CLOSE, CLOSE_1.to_vec(), vec![]),
            ]);
            let (mut transport, identification) =
                opendiag_fw::open(WireApi::new(peer), "").expect("open");
            assert!(!identification.is_identified());

            if bypass_admit {
                assert!(matches!(
                    transport.connect(&iso_tp_bus()),
                    Err(CoreError::Unsupported { .. })
                ));
            } else {
                assert!(IdentifiedTransport::admit(transport, &identification).is_err());
            }
            assert_eq!(operations(&log).first(), Some(&OP_OPEN));
            assert!(
                !operations(&log).iter().any(|operation| matches!(
                    *operation,
                    OP_CONNECT | OP_LOGICAL_CONNECT | OP_QUEUE | OP_START_FILTER
                )),
                "{:?}",
                operations(&log)
            );
        }
    }
}
