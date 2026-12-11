// SPDX-License-Identifier: GPL-3.0-only
//! A scripted adapter for the tests of this crate and of the crates that run the session through
//! their own stream (the Android pipe). Text writes and J2534 frames are told apart by the frame
//! magic. Each write is checked against the next step; with no step left the adapter is silent.
//! Expected request bytes are written by hand from the proto field numbers, not produced by the
//! encoder under test. Simulated evidence only: nothing here is an adapter.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use opencardev_core::CoreError;
use opencardev_elm327::ByteStream;
use opencardev_j2534_wire::frame::{FLAG_FETCH, FLAG_RESPONSE, FLAG_WAKE, Frame};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the adapter was sent, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Text(String),
    Rpc { operation: u8, payload: Vec<u8> },
    Wake,
}

/// How the adapter answers a request.
pub enum Reply {
    /// A Response payload, framed by the device.
    Payload(Vec<u8>),
    /// A Response payload that arrives after this many empty reads.
    Delayed(Vec<u8>, usize),
    /// Bytes sent as they are, for corrupt and short frames.
    Raw(Vec<u8>),
    /// A Response payload with a dropped-byte count reported with it.
    Dropped(Vec<u8>),
    Silent,
}

pub enum Step {
    /// A text command the adapter must receive, and its answer.
    Text(&'static str, &'static [u8]),
    /// A request payload for an operation, and the answer.
    Rpc(u8, Vec<u8>, Reply),
}

pub struct Device {
    /// What the adapter answers to `ATI`. The identity check is the same for every script, so it is
    /// not a step.
    identity: Mutex<Vec<u8>>,
    script: Mutex<VecDeque<Step>>,
    chunks: Mutex<VecDeque<Option<Vec<u8>>>>,
    events: Mutex<Vec<Event>>,
    dropped: AtomicU32,
    chunk_size: usize,
}

impl Device {
    /// A device that answers `script`, cutting each answer into `chunk_size`-byte reads.
    pub fn new(script: Vec<Step>, chunk_size: usize) -> Arc<Self> {
        Arc::new(Self {
            identity: Mutex::new(b"ELM327 v1.5\r\r>".to_vec()),
            script: Mutex::new(script.into()),
            chunks: Mutex::default(),
            events: Mutex::default(),
            dropped: AtomicU32::new(0),
            chunk_size,
        })
    }

    pub fn events(&self) -> Vec<Event> {
        lock(&self.events).clone()
    }

    /// Changes the answer to `ATI`, for a test of an adapter that is not what it should be.
    pub fn set_identity(&self, reply: &[u8]) {
        *lock(&self.identity) = reply.to_vec();
    }

    /// Queues bytes for the host to read, as if the adapter had sent them.
    pub fn queue(&self, bytes: &[u8]) {
        let mut chunks = lock(&self.chunks);
        chunks.extend(bytes.chunks(self.chunk_size).map(|c| Some(c.to_vec())));
    }

    /// The host writes `bytes` to the adapter.
    pub fn write_bytes(&self, bytes: Vec<u8>) {
        if !bytes.starts_with(b"J253") {
            let text = String::from_utf8(bytes).unwrap();
            lock(&self.events).push(Event::Text(text.clone()));
            if text == IDENTIFY {
                let reply = lock(&self.identity).clone();
                self.queue(&reply);
                return;
            }
            match lock(&self.script).pop_front() {
                Some(Step::Text(expected, reply)) => {
                    assert_eq!(text, expected);
                    self.queue(reply);
                }
                Some(Step::Rpc(..)) => panic!("text {text:?} where an RPC was scripted"),
                None => {}
            }
            return;
        }
        let frame = Frame::decode(&bytes).expect("host frames are well formed");
        if frame.flags == FLAG_WAKE {
            lock(&self.events).push(Event::Wake);
            return;
        }
        if frame.flags == FLAG_FETCH {
            return;
        }
        lock(&self.events).push(Event::Rpc {
            operation: frame.operation,
            payload: frame.payload.clone(),
        });
        match lock(&self.script).pop_front() {
            Some(Step::Rpc(operation, request, reply)) => {
                assert_eq!(frame.operation, operation);
                assert_eq!(frame.payload, request);
                let framed =
                    |payload: &[u8]| response_frame(frame.operation, frame.sequence, payload);
                match reply {
                    Reply::Payload(payload) => self.queue(&framed(&payload)),
                    Reply::Delayed(payload, empty_reads) => {
                        lock(&self.chunks).extend(std::iter::repeat_n(None, empty_reads));
                        self.queue(&framed(&payload));
                    }
                    Reply::Raw(bytes) => self.queue(&bytes),
                    Reply::Dropped(payload) => {
                        self.queue(&framed(&payload));
                        self.dropped.store(3, Ordering::SeqCst);
                    }
                    Reply::Silent => {}
                }
            }
            Some(Step::Text(text, _)) => panic!("RPC where text {text:?} was scripted"),
            None => {}
        }
    }

    /// The host reads, waiting at most `timeout` (and never more than 2 ms, to keep tests fast).
    pub fn read_bytes(&self, timeout: Duration) -> Option<Vec<u8>> {
        let next = lock(&self.chunks).pop_front().flatten();
        if next.is_none() {
            std::thread::sleep(timeout.min(Duration::from_millis(2)));
        }
        next
    }

    pub fn take_dropped(&self) -> u32 {
        self.dropped.swap(0, Ordering::SeqCst)
    }
}

/// A `ByteStream` over a scripted device.
pub struct DeviceStream(pub Arc<Device>);

impl ByteStream for DeviceStream {
    fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        self.0.write_bytes(bytes.to_vec());
        Ok(())
    }

    fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        Ok(self.0.read_bytes(timeout))
    }

    fn take_dropped_bytes(&mut self) -> u32 {
        self.0.take_dropped()
    }
}

/// One response frame, as the device frames it.
pub fn response_frame(operation: u8, sequence: u32, payload: &[u8]) -> Vec<u8> {
    Frame {
        operation,
        flags: FLAG_RESPONSE,
        sequence,
        fragment_offset: 0,
        payload: payload.to_vec(),
    }
    .encode()
    .unwrap()
}

// Request payloads, from `Request` field numbers in j2534.proto: capabilities 1, open 2,
// close 3, connect 4, disconnect 5, read 6, start_filter 10.
pub const IDENTIFY: &str = "ATI\r";
pub const ENTER: &str = "AT VIF PASSTHRU\r";
pub const CAPABILITIES: [u8; 2] = [0x0A, 0x00];
pub const OPEN: [u8; 2] = [0x12, 0x00];
pub const CONNECT: [u8; 22] = [
    0x22, 0x14, // Request.connect, 20 bytes
    0x08, 0x01, // device = 1
    0x10, 0x05, // protocol = 5 (CAN)
    0x18, 0x80, 0x80, 0x80, 0x80, 0x04, // flags = 0x40000000 (listen-only)
    0x20, 0xA0, 0xC2, 0x1E, // baudrate = 500000
    0x28, 0x01, // connector = 1
    0x32, 0x02, 0x06, 0x0E, // pins = [6, 14], packed
];
/// The Connect of a capture: listen-only and `CAN_ID_BOTH`, flags 0x40000800.
pub const CONNECT_BOTH: [u8; 22] = [
    0x22, 0x14, 0x08, 0x01, 0x10, 0x05, 0x18, 0x80, 0x90, 0x80, 0x80, 0x04, 0x20, 0xA0, 0xC2, 0x1E,
    0x28, 0x01, 0x32, 0x02, 0x06, 0x0E,
];
pub const FILTER_7E0: [u8; 18] = [
    0x52, 0x10, // Request.start_filter, 16 bytes
    0x08, 0x02, // channel = 2
    0x10, 0x01, // type = 1 (pass)
    0x22, 0x04, 0xFF, 0xFF, 0xFF, 0xFF, // mask
    0x2A, 0x04, 0x00, 0x00, 0x07, 0xE0, // pattern = 0x7E0
];
pub const FILTER_7E8: [u8; 18] = [
    0x52, 0x10, 0x08, 0x02, 0x10, 0x01, 0x22, 0x04, 0xFF, 0xFF, 0xFF, 0xFF, 0x2A, 0x04, 0x00, 0x00,
    0x07, 0xE8,
];
/// A pass filter with a zero mask for 11-bit frames.
pub const FILTER_ALL_11: [u8; 18] = [
    0x52, 0x10, 0x08, 0x02, 0x10, 0x01, 0x22, 0x04, 0x00, 0x00, 0x00, 0x00, 0x2A, 0x04, 0x00, 0x00,
    0x00, 0x00,
];
/// The same for 29-bit frames: flags = 0x100.
pub const FILTER_ALL_29: [u8; 21] = [
    0x52, 0x13, 0x08, 0x02, 0x10, 0x01, 0x18, 0x80, 0x02, 0x22, 0x04, 0x00, 0x00, 0x00, 0x00, 0x2A,
    0x04, 0x00, 0x00, 0x00, 0x00,
];
/// Read { id: 2, timeout_ms: 500 }; 500 is the varint F4 03.
pub const READ_500: [u8; 7] = [0x32, 0x05, 0x08, 0x02, 0x10, 0xF4, 0x03];
/// Read { id: 2, timeout_ms: 200 }; 200 is the varint C8 01.
pub const READ_200: [u8; 7] = [0x32, 0x05, 0x08, 0x02, 0x10, 0xC8, 0x01];
/// Read { id: 2, timeout_ms: 200, max_messages: 32 }; field 3 is the tag 0x18.
pub const READ_200_BATCH_32: [u8; 9] = [0x32, 0x07, 0x08, 0x02, 0x10, 0xC8, 0x01, 0x18, 0x20];
pub const DISCONNECT: [u8; 4] = [0x2A, 0x02, 0x08, 0x02];
pub const CLOSE: [u8; 4] = [0x1A, 0x02, 0x08, 0x01];

// Response payloads, from `Response` field numbers: status 1, id 2, count 3, message 4,
// capabilities 9.
pub const ID_1: [u8; 2] = [0x10, 0x01];
pub const ID_2: [u8; 2] = [0x10, 0x02];
pub const ID_3: [u8; 2] = [0x10, 0x03];
pub const ID_4: [u8; 2] = [0x10, 0x04];
pub const ID_5: [u8; 2] = [0x10, 0x05];

/// Capabilities { wire_version: 4 }: a revision 4 device that offers no batching (no
/// `read_batch_max`).
pub const CAPS_WIRE_4_SINGLE: [u8; 4] = [0x4A, 0x02, 0x08, 0x04];
/// Capabilities { wire_version: 4, read_batch_max: 0 }: a device that reports no batching.
pub const CAPS_WIRE_4_ZERO_BATCH: [u8; 6] = [0x4A, 0x04, 0x08, 0x04, 0x78, 0x00];
/// Capabilities { wire_version: 4, read_batch_max: 32 }: field 15 is the tag 0x78.
pub const CAPS_WIRE_4: [u8; 6] = [0x4A, 0x04, 0x08, 0x04, 0x78, 0x20];
/// Capabilities { wire_version: 5 }: a revision the host does not know.
pub const CAPS_WIRE_5: [u8; 4] = [0x4A, 0x02, 0x08, 0x05];
pub const STATUS_CONFLICT: [u8; 2] = [0x08, 0x14];
pub const STATUS_EMPTY: [u8; 2] = [0x08, 0x10];
pub const STATUS_OVERFLOW: [u8; 2] = [0x08, 0x12];
pub const STATUS_FAILED: [u8; 2] = [0x08, 0x07];
/// count 1; message { protocol 5, rx_status 2, timestamp_us 1000, extra_data_index 4,
/// data 00 00 07 E8 01 02 }.
pub const MESSAGE: [u8; 21] = [
    0x18, 0x01, 0x22, 0x11, 0x08, 0x05, 0x18, 0x02, 0x28, 0xE8, 0x07, 0x30, 0x04, 0x3A, 0x06, 0x00,
    0x00, 0x07, 0xE8, 0x01, 0x02,
];

fn varint(mut value: u32) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// A Read response carrying one CAN frame: count 1 and a message with this receive status,
/// timestamp and `id` then `data`. The id is written big-endian ahead of the data, as the
/// firmware does.
pub fn frame_reply(rx_status: u32, timestamp_us: u32, id: u32, data: &[u8]) -> Vec<u8> {
    let mut message = vec![0x08, 0x05, 0x18];
    message.extend(varint(rx_status));
    message.push(0x28);
    message.extend(varint(timestamp_us));
    message.push(0x3A);
    message.extend(varint(u32::try_from(4 + data.len()).unwrap()));
    message.extend(id.to_be_bytes());
    message.extend(data);
    let mut out = vec![0x18, 0x01, 0x22];
    out.extend(varint(u32::try_from(message.len()).unwrap()));
    out.extend(message);
    out
}

/// A Read response carrying a revision 4 batch: count, then one `RxFrame` per entry of
/// (rx_status, timestamp_us, id, data), oldest first. The id is written big-endian ahead of the
/// data, as the firmware does.
pub fn batch_reply(frames: &[(u32, u32, u32, &[u8])]) -> Vec<u8> {
    let mut out = vec![0x18];
    out.extend(varint(u32::try_from(frames.len()).unwrap()));
    for &(rx_status, timestamp_us, id, data) in frames {
        let mut frame = Vec::new();
        if rx_status != 0 {
            frame.push(0x08);
            frame.extend(varint(rx_status));
        }
        frame.push(0x10);
        frame.extend(varint(timestamp_us));
        frame.push(0x1A);
        frame.extend(varint(u32::try_from(4 + data.len()).unwrap()));
        frame.extend(id.to_be_bytes());
        frame.extend(data);
        out.push(0x62);
        out.extend(varint(u32::try_from(frame.len()).unwrap()));
        out.extend(frame);
    }
    out
}

pub fn ok(operation: u8, request: &[u8], reply: &[u8]) -> Step {
    Step::Rpc(operation, request.to_vec(), Reply::Payload(reply.to_vec()))
}

pub fn switch() -> Step {
    Step::Text(ENTER, b"OK\r")
}

/// The steps up to and including the pass filters of the single-message read.
pub fn opened() -> Vec<Step> {
    vec![
        switch(),
        ok(0, &CAPABILITIES, &CAPS_WIRE_4_SINGLE),
        ok(1, &OPEN, &ID_1),
        ok(3, &CONNECT, &ID_2),
        ok(9, &FILTER_7E0, &ID_3),
        ok(9, &FILTER_7E8, &ID_4),
    ]
}

/// The steps up to and including the pass-all filters of a capture.
pub fn opened_for_capture() -> Vec<Step> {
    vec![
        switch(),
        ok(0, &CAPABILITIES, &CAPS_WIRE_4_SINGLE),
        ok(1, &OPEN, &ID_1),
        ok(3, &CONNECT_BOTH, &ID_2),
        ok(9, &FILTER_ALL_11, &ID_3),
        ok(9, &FILTER_ALL_29, &ID_4),
    ]
}

/// The same as [`opened_for_capture`], for a device that reports `caps` (for example
/// [`CAPS_WIRE_4`]).
pub fn opened_for_capture_with(caps: &[u8]) -> Vec<Step> {
    let mut script = opened_for_capture();
    script[1] = ok(0, &CAPABILITIES, caps);
    script
}

pub fn closing() -> Vec<Step> {
    vec![ok(4, &DISCONNECT, &[]), ok(2, &CLOSE, &[])]
}

pub fn full(read: Step) -> Vec<Step> {
    let mut script = opened();
    script.push(read);
    script.extend(closing());
    script
}

pub fn rpc(operation: u8, payload: &[u8]) -> Event {
    Event::Rpc {
        operation,
        payload: payload.to_vec(),
    }
}
