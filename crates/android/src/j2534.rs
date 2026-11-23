//! A read-only J2534 session over the `BytePipe`: switch the adapter to its J2534
//! frontend, open a listen-only CAN channel with pass filters, read one message, close
//! everything and leave J2534 mode.
//!
//! Only these RPCs are ever sent: Open, Connect, StartFilter (pass), Read, Disconnect
//! and Close. `check_allowed` refuses everything else before a byte is written, and the
//! wire crate has no request that transmits. Every Connect carries the listen-only flag
//! (`J2534_CONNECT_LISTEN_ONLY`, `opendiag-firmware/main/j2534.h`); `connect_request` is
//! the only place a Connect is built and `check_allowed` refuses one without the bit.
//!
//! The firmware's connect handler (`connect_channel` in `j2534.c`) accepts only the raw
//! CAN protocol on a physical channel, so the channel is protocol 5 (CAN), not 6 (ISO
//! 15765): the messages are CAN frames, a 4-byte big-endian ID then the payload.
//!
//! Leaving J2534 mode is not done here: the firmware reverts the link to ELM327 when
//! the client disconnects (`opendiag-firmware/docs/manual.md`, "Switching modes"), so the
//! caller closes the byte pipe after the call. This module sends no command for it.
//!
//! Host tests use scripted pipes only. Nothing here has run against an adapter.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use opencardev_core::{CoreError, TransportReason};
use opencardev_j2534_wire::frame::{CRC_SIZE, FRAGMENT_MAX, HEADER_SIZE, MAGIC, VERSION};
use opencardev_j2534_wire::operation::{Rpc, status};
use opencardev_j2534_wire::protobuf::{Connect, Filter, FilterType, Read, Request, Response};
use opencardev_j2534_wire::session::{Session, SessionError, Transport, TransportError};

use crate::elm327::Elm327Link;
use crate::{BytePipe, J2534Message};

/// `J2534_CONNECT_LISTEN_ONLY` in `opendiag-firmware/main/j2534.h`: the adapter does not
/// acknowledge frames, send error frames or transmit.
pub const CONNECT_LISTEN_ONLY: u32 = 0x4000_0000;

/// `J2534_CAN`, the only protocol the firmware connects on a physical channel.
const PROTOCOL_CAN: u32 = 5;
const BAUDRATE: u32 = 500_000;
/// The OBD-II connector and its CAN pins, as `connect_channel` requires.
const CONNECTOR: u32 = 1;
const CAN_PINS: [u32; 2] = [6, 14];

/// The firmware holds a `Read` for at most this long.
pub const MAX_READ_TIMEOUT_MS: u32 = 30_000;

/// The highest 11-bit CAN ID.
const MAX_STANDARD_ID: u32 = 0x7FF;

/// Drain reads and their wait, used to drop a late reply before the next request.
const DRAIN_READS: usize = 64;
const DRAIN_WAIT_MS: u32 = 20;

/// Set while a J2534 session is open. The adapter has one link, so a second call must
/// not start another.
pub static SESSION_OPEN: AtomicBool = AtomicBool::new(false);

/// How long each step may take.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// The reply to `AT VIF PASSTHRU`.
    pub switch_wait: Duration,
    /// The reply to an RPC the device answers at once.
    pub reply_wait: Duration,
    /// Added to a `Read`'s `timeout_ms`: the device answers a held read after that time.
    pub read_margin: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            switch_wait: Duration::from_secs(3),
            reply_wait: Duration::from_secs(3),
            read_margin: Duration::from_secs(2),
        }
    }
}

/// Reads one message from the CAN bus on the OBD connector, listen-only. Disconnect and
/// Close are sent for whatever was opened, on success and on error. The adapter stays in
/// J2534 mode until the caller closes the pipe. At most one session runs at a time:
/// `busy` is the flag.
pub fn read_messages(
    pipe: Arc<dyn BytePipe>,
    busy: &AtomicBool,
    request_id: u32,
    response_id: u32,
    timeout_ms: u32,
    timing: &Timing,
) -> Result<Vec<J2534Message>, CoreError> {
    // Refused before the flag is taken and before a byte is written.
    check_arguments(request_id, response_id, timeout_ms)?;
    let _guard = SessionGuard::acquire(busy)?;

    let mut elm = Elm327Link::new(pipe.clone()).with_reply_wait(timing.switch_wait);
    elm.enter_j2534_mode()?;
    run(&pipe, request_id, response_id, timeout_ms, timing)
}

fn check_arguments(request_id: u32, response_id: u32, timeout_ms: u32) -> Result<(), CoreError> {
    if request_id > MAX_STANDARD_ID || response_id > MAX_STANDARD_ID {
        return Err(CoreError::InvalidArgument {
            what: "J2534 read supports 11-bit CAN IDs only",
        });
    }
    if timeout_ms > MAX_READ_TIMEOUT_MS {
        return Err(CoreError::InvalidArgument {
            what: "J2534 read timeout is above 30000 ms",
        });
    }
    Ok(())
}

/// Holds `SESSION_OPEN` (or a test's flag) for the life of one call.
struct SessionGuard<'a>(&'a AtomicBool);

impl<'a> SessionGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Result<Self, CoreError> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| Self(flag))
            .map_err(|_| CoreError::Adapter {
                code: status::IN_USE,
                description: "a J2534 session is already open".to_owned(),
            })
    }
}

impl Drop for SessionGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// State the transport shares with the session that owns it.
#[derive(Default)]
struct Shared {
    /// How long the next `receive` may wait.
    wait_ms: AtomicU32,
    /// Received bytes not yet cut into a frame.
    buffer: Mutex<Vec<u8>>,
    /// Why the pipe failed, since `TransportError` has no room for it.
    failure: Mutex<Option<CoreError>>,
}

impl Shared {
    fn fail(&self, error: CoreError) -> TransportError {
        *lock(&self.failure) = Some(error);
        TransportError::Closed
    }
}

/// What the buffered bytes say about the frame at their start.
enum Header {
    /// Not enough bytes to judge yet.
    Need,
    /// Not the start of a frame: wrong magic or version, or an oversize length.
    Bad,
    /// A well-formed header; the frame's whole length.
    Total(usize),
}

fn header(buffer: &[u8]) -> Header {
    let seen = buffer.len().min(MAGIC.len());
    if buffer[..seen] != MAGIC[..seen] {
        return Header::Bad;
    }
    if buffer.len() > MAGIC.len() && buffer[MAGIC.len()] != VERSION {
        return Header::Bad;
    }
    if buffer.len() < HEADER_SIZE {
        return Header::Need;
    }
    let length = usize::from(u16::from_le_bytes([buffer[14], buffer[15]]));
    if length > FRAGMENT_MAX {
        return Header::Bad;
    }
    Header::Total(HEADER_SIZE + length + CRC_SIZE)
}

/// Carries whole J2534 frames over the byte pipe. A pipe read that returns nothing is
/// not an error while the deadline is open: a held `Read` answers late.
struct PipeTransport {
    pipe: Arc<dyn BytePipe>,
    shared: Arc<Shared>,
}

impl Transport for PipeTransport {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        self.pipe
            .write(frame.to_vec())
            .map_err(|error| self.shared.fail(error.into()))
    }

    /// Returns one whole frame. Bytes that cannot be a frame, or a partial frame left at
    /// the deadline, are handed on as they are so the frame decoder refuses them; only
    /// silence is a timeout.
    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        let wait = Duration::from_millis(u64::from(self.shared.wait_ms.load(Ordering::SeqCst)));
        let deadline = Instant::now() + wait;
        let mut buffer = lock(&self.shared.buffer);
        loop {
            match header(&buffer) {
                Header::Total(total) if buffer.len() >= total => {
                    return Ok(buffer.drain(..total).collect());
                }
                Header::Bad => return Ok(std::mem::take(&mut *buffer)),
                _ => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return if buffer.is_empty() {
                    Err(TransportError::Timeout)
                } else {
                    Ok(std::mem::take(&mut *buffer))
                };
            }
            let remaining = u32::try_from((deadline - now).as_millis()).unwrap_or(u32::MAX);
            let received = self
                .pipe
                .read(remaining)
                .map_err(|error| self.shared.fail(error.into()))?;
            // A drop means a frame may be partial, so the exchange fails.
            if self.pipe.take_dropped_bytes() > 0 {
                buffer.clear();
                return Err(self.shared.fail(CoreError::Transport {
                    reason: TransportReason::Other,
                }));
            }
            if let Some(bytes) = received {
                buffer.extend_from_slice(&bytes);
            }
        }
    }
}

fn core_error(shared: &Shared, error: SessionError) -> CoreError {
    let protocol = |what| CoreError::Protocol { what };
    match error {
        SessionError::Transport(TransportError::Timeout) => CoreError::Timeout,
        SessionError::Transport(TransportError::Closed) => {
            lock(&shared.failure)
                .take()
                .unwrap_or(CoreError::Transport {
                    reason: TransportReason::Disconnected,
                })
        }
        SessionError::Frame(_) => protocol("J2534 frame is short or corrupt"),
        SessionError::Fragment(_) => {
            protocol("J2534 response fragment is out of order or for another request")
        }
        SessionError::Host(_) | SessionError::NothingToWake => {
            protocol("J2534 frame refused before sending")
        }
        SessionError::Proto(_) => protocol("J2534 message is malformed"),
        SessionError::BadAck => protocol("J2534 request fragment was not acknowledged"),
    }
}

/// The Connect this module sends. The listen-only bit is set here and checked again in
/// `check_allowed`; there is no parameter to clear it.
fn connect_request(device: u32) -> Request {
    Request::Connect(Connect {
        device,
        protocol: PROTOCOL_CAN,
        flags: CONNECT_LISTEN_ONLY,
        baudrate: BAUDRATE,
        connector: CONNECTOR,
        pins: CAN_PINS.to_vec(),
    })
}

/// A pass filter that lets one 11-bit ID through: mask 0xFFFFFFFF, pattern the ID.
fn pass_filter(channel: u32, id: u32) -> Request {
    Request::StartFilter(Filter {
        channel,
        filter_type: FilterType::Pass,
        flags: 0,
        mask: vec![0xFF; 4],
        pattern: id.to_be_bytes().to_vec(),
    })
}

/// The last gate before a request is encoded: the read-only set, with listen-only
/// Connects and pass filters. Capabilities is left out because nothing here needs it.
fn check_allowed(request: &Request) -> Result<(), CoreError> {
    match request {
        Request::Open | Request::Close { .. } | Request::Disconnect { .. } | Request::Read(_) => {
            Ok(())
        }
        Request::Connect(connect) if connect.flags & CONNECT_LISTEN_ONLY != 0 => Ok(()),
        Request::StartFilter(filter) if filter.filter_type == FilterType::Pass => Ok(()),
        _ => Err(CoreError::InvalidArgument {
            what: "J2534 request is outside the read-only set",
        }),
    }
}

fn status_error(rpc: Rpc, code: u32) -> CoreError {
    CoreError::Adapter {
        code,
        description: format!("J2534 {} returned status {code}", rpc.entry().name),
    }
}

/// One session: the wire session, and what it has opened and still has to close.
struct Exchange {
    pipe: Arc<dyn BytePipe>,
    link: Session<PipeTransport>,
    shared: Arc<Shared>,
    timing: Timing,
    device: Option<u32>,
    channel: Option<u32>,
    /// A `Read` was sent and its answer has not come.
    read_pending: bool,
}

fn run(
    pipe: &Arc<dyn BytePipe>,
    request_id: u32,
    response_id: u32,
    timeout_ms: u32,
    timing: &Timing,
) -> Result<Vec<J2534Message>, CoreError> {
    let shared = Arc::new(Shared::default());
    let transport = PipeTransport {
        pipe: pipe.clone(),
        shared: shared.clone(),
    };
    let mut exchange = Exchange {
        pipe: pipe.clone(),
        link: Session::new(transport, 1),
        shared,
        timing: *timing,
        device: None,
        channel: None,
        read_pending: false,
    };
    let read = exchange.read(request_id, response_id, timeout_ms);
    // A dead pipe cannot be closed over; anything else is closed in order.
    if matches!(read, Err(CoreError::Transport { .. })) {
        return read;
    }
    let closed = exchange.close();
    read.and_then(|messages| closed.map(|()| messages))
}

impl Exchange {
    fn call(&mut self, request: &Request, wait: Duration) -> Result<Response, CoreError> {
        check_allowed(request)?;
        let wait_ms = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
        self.shared.wait_ms.store(wait_ms, Ordering::SeqCst);
        self.link
            .call(request)
            .map_err(|error| core_error(&self.shared, error))
    }

    /// A call whose answer must be status OK.
    fn call_ok(&mut self, request: &Request) -> Result<Response, CoreError> {
        let rpc = request.rpc();
        let response = self.call(request, self.timing.reply_wait)?;
        if response.status != status::OK {
            return Err(status_error(rpc, response.status));
        }
        Ok(response)
    }

    fn read(
        &mut self,
        request_id: u32,
        response_id: u32,
        timeout_ms: u32,
    ) -> Result<Vec<J2534Message>, CoreError> {
        self.device = Some(self.call_ok(&Request::Open)?.id);
        let device = self.device.unwrap_or_default();
        self.channel = Some(self.call_ok(&connect_request(device))?.id);
        let channel = self.channel.unwrap_or_default();

        self.call_ok(&pass_filter(channel, request_id))?;
        if response_id != request_id {
            self.call_ok(&pass_filter(channel, response_id))?;
        }

        // The device holds the read for up to `timeout_ms`, so wait longer than that.
        let wait = self.timing.read_margin + Duration::from_millis(u64::from(timeout_ms));
        self.read_pending = true;
        let response = self.call(
            &Request::Read(Read {
                id: channel,
                timeout_ms,
            }),
            wait,
        )?;
        self.read_pending = false;
        match response.status {
            status::OK => messages(&response),
            // Nothing arrived in time: an answer, not a failure.
            status::EMPTY => Ok(Vec::new()),
            code => Err(status_error(Rpc::Read, code)),
        }
    }

    /// Ends a held read, drops what is left in the pipe, then Disconnect and Close for
    /// whatever was opened. Both are tried even if the first fails; the first error is
    /// returned.
    fn close(&mut self) -> Result<(), CoreError> {
        if self.read_pending {
            // Ends the held request; a late answer to it is dropped below.
            let _ = self.link.wake();
            self.read_pending = false;
        }
        self.discard_pending();
        let mut first = None;
        if let Some(channel) = self.channel.take()
            && let Err(error) = self.call_ok(&Request::Disconnect { id: channel })
        {
            first.get_or_insert(error);
        }
        if let Some(device) = self.device.take()
            && let Err(error) = self.call_ok(&Request::Close { id: device })
        {
            first.get_or_insert(error);
        }
        first.map_or(Ok(()), Err)
    }

    fn discard_pending(&mut self) {
        lock(&self.shared.buffer).clear();
        for _ in 0..DRAIN_READS {
            if !matches!(self.pipe.read(DRAIN_WAIT_MS), Ok(Some(_))) {
                break;
            }
        }
        let _ = self.pipe.take_dropped_bytes();
    }
}

/// The message of a `Read` response: a 4-byte big-endian CAN ID, then the data.
fn messages(response: &Response) -> Result<Vec<J2534Message>, CoreError> {
    let Some(message) = &response.message else {
        return Ok(Vec::new());
    };
    let Some((id, data)) = message.data.split_at_checked(4) else {
        return Err(CoreError::Protocol {
            what: "J2534 message is shorter than its CAN ID",
        });
    };
    Ok(vec![J2534Message {
        id: u32::from_be_bytes([id[0], id[1], id[2], id[3]]),
        timestamp_us: message.timestamp_us,
        data: data.to_vec(),
    }])
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use opencardev_ffi::FfiError;
    use opencardev_j2534_wire::frame::{FLAG_FETCH, FLAG_RESPONSE, FLAG_WAKE, Frame};

    use super::*;
    use crate::{PipeError, ScanError};

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Event {
        Text(String),
        Rpc { operation: u8, payload: Vec<u8> },
        Wake,
    }

    enum Reply {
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

    enum Step {
        /// A text command the adapter must receive, and its answer.
        Text(&'static str, &'static [u8]),
        /// A request payload for an operation, and the answer.
        Rpc(u8, Vec<u8>, Reply),
    }

    /// A scripted adapter. Text writes and J2534 frames are told apart by the frame
    /// magic. Each write is checked against the next step; with no step left the
    /// adapter is silent. Expected request bytes are written by hand from the proto
    /// field numbers, not produced by the encoder under test.
    struct Device {
        script: Mutex<VecDeque<Step>>,
        chunks: Mutex<VecDeque<Option<Vec<u8>>>>,
        events: Mutex<Vec<Event>>,
        dropped: AtomicU32,
        chunk_size: usize,
    }

    impl Device {
        fn new(script: Vec<Step>, chunk_size: usize) -> Arc<Self> {
            Arc::new(Self {
                script: Mutex::new(script.into()),
                chunks: Mutex::default(),
                events: Mutex::default(),
                dropped: AtomicU32::new(0),
                chunk_size,
            })
        }

        fn events(&self) -> Vec<Event> {
            lock(&self.events).clone()
        }

        fn queue(&self, bytes: &[u8]) {
            let mut chunks = lock(&self.chunks);
            chunks.extend(bytes.chunks(self.chunk_size).map(|c| Some(c.to_vec())));
        }
    }

    fn response_frame(operation: u8, sequence: u32, payload: &[u8]) -> Vec<u8> {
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

    impl BytePipe for Device {
        fn write(&self, bytes: Vec<u8>) -> Result<(), PipeError> {
            if !bytes.starts_with(b"J253") {
                let text = String::from_utf8(bytes).unwrap();
                lock(&self.events).push(Event::Text(text.clone()));
                match lock(&self.script).pop_front() {
                    Some(Step::Text(expected, reply)) => {
                        assert_eq!(text, expected);
                        self.queue(reply);
                    }
                    Some(Step::Rpc(..)) => panic!("text {text:?} where an RPC was scripted"),
                    None => {}
                }
                return Ok(());
            }
            let frame = Frame::decode(&bytes).expect("host frames are well formed");
            if frame.flags == FLAG_WAKE {
                lock(&self.events).push(Event::Wake);
                return Ok(());
            }
            if frame.flags == FLAG_FETCH {
                return Ok(());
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
            Ok(())
        }

        fn read(&self, timeout_ms: u32) -> Result<Option<Vec<u8>>, PipeError> {
            let next = lock(&self.chunks).pop_front().flatten();
            if next.is_none() {
                std::thread::sleep(Duration::from_millis(u64::from(timeout_ms.min(2))));
            }
            Ok(next)
        }

        fn take_dropped_bytes(&self) -> u32 {
            self.dropped.swap(0, Ordering::SeqCst)
        }
    }

    // Request payloads, from `Request` field numbers in j2534.proto: open 2, close 3,
    // connect 4, disconnect 5, read 6, start_filter 10.
    const ENTER: &str = "AT VIF PASSTHRU\r";
    const OPEN: [u8; 2] = [0x12, 0x00];
    const CONNECT: [u8; 22] = [
        0x22, 0x14, // Request.connect, 20 bytes
        0x08, 0x01, // device = 1
        0x10, 0x05, // protocol = 5 (CAN)
        0x18, 0x80, 0x80, 0x80, 0x80, 0x04, // flags = 0x40000000 (listen-only)
        0x20, 0xA0, 0xC2, 0x1E, // baudrate = 500000
        0x28, 0x01, // connector = 1
        0x32, 0x02, 0x06, 0x0E, // pins = [6, 14], packed
    ];
    const FILTER_7E0: [u8; 18] = [
        0x52, 0x10, // Request.start_filter, 16 bytes
        0x08, 0x02, // channel = 2
        0x10, 0x01, // type = 1 (pass)
        0x22, 0x04, 0xFF, 0xFF, 0xFF, 0xFF, // mask
        0x2A, 0x04, 0x00, 0x00, 0x07, 0xE0, // pattern = 0x7E0
    ];
    const FILTER_7E8: [u8; 18] = [
        0x52, 0x10, 0x08, 0x02, 0x10, 0x01, 0x22, 0x04, 0xFF, 0xFF, 0xFF, 0xFF, 0x2A, 0x04, 0x00,
        0x00, 0x07, 0xE8,
    ];
    /// Read { id: 2, timeout_ms: 500 }; 500 is the varint F4 03.
    const READ_500: [u8; 7] = [0x32, 0x05, 0x08, 0x02, 0x10, 0xF4, 0x03];
    const DISCONNECT: [u8; 4] = [0x2A, 0x02, 0x08, 0x02];
    const CLOSE: [u8; 4] = [0x1A, 0x02, 0x08, 0x01];

    // Response payloads, from `Response` field numbers: status 1, id 2, count 3,
    // message 4.
    const ID_1: [u8; 2] = [0x10, 0x01];
    const ID_2: [u8; 2] = [0x10, 0x02];
    const ID_3: [u8; 2] = [0x10, 0x03];
    const ID_4: [u8; 2] = [0x10, 0x04];
    const STATUS_CONFLICT: [u8; 2] = [0x08, 0x14];
    const STATUS_EMPTY: [u8; 2] = [0x08, 0x10];
    const STATUS_FAILED: [u8; 2] = [0x08, 0x07];
    /// count 1; message { protocol 5, rx_status 2, timestamp_us 1000, extra_data_index 4,
    /// data 00 00 07 E8 01 02 }.
    const MESSAGE: [u8; 21] = [
        0x18, 0x01, 0x22, 0x11, 0x08, 0x05, 0x18, 0x02, 0x28, 0xE8, 0x07, 0x30, 0x04, 0x3A, 0x06,
        0x00, 0x00, 0x07, 0xE8, 0x01, 0x02,
    ];

    fn ok(operation: u8, request: &[u8], reply: &[u8]) -> Step {
        Step::Rpc(operation, request.to_vec(), Reply::Payload(reply.to_vec()))
    }

    fn switch() -> Step {
        Step::Text(ENTER, b"OK\r")
    }

    fn opened() -> Vec<Step> {
        vec![
            switch(),
            ok(1, &OPEN, &ID_1),
            ok(3, &CONNECT, &ID_2),
            ok(9, &FILTER_7E0, &ID_3),
            ok(9, &FILTER_7E8, &ID_4),
        ]
    }

    fn closing() -> Vec<Step> {
        vec![ok(4, &DISCONNECT, &[]), ok(2, &CLOSE, &[])]
    }

    fn full(read: Step) -> Vec<Step> {
        let mut script = opened();
        script.push(read);
        script.extend(closing());
        script
    }

    fn rpc(operation: u8, payload: &[u8]) -> Event {
        Event::Rpc {
            operation,
            payload: payload.to_vec(),
        }
    }

    fn timing() -> Timing {
        Timing {
            switch_wait: Duration::from_millis(100),
            reply_wait: Duration::from_millis(100),
            read_margin: Duration::from_millis(100),
        }
    }

    fn run_with(
        device: &Arc<Device>,
        busy: &AtomicBool,
        ids: (u32, u32),
        timeout_ms: u32,
    ) -> Result<Vec<J2534Message>, CoreError> {
        read_messages(device.clone(), busy, ids.0, ids.1, timeout_ms, &timing())
    }

    fn run_ok(device: &Arc<Device>) -> Result<Vec<J2534Message>, CoreError> {
        run_with(device, &AtomicBool::new(false), (0x7E0, 0x7E8), 500)
    }

    fn message_reply() -> Step {
        Step::Rpc(5, READ_500.to_vec(), Reply::Payload(MESSAGE.to_vec()))
    }

    #[test]
    fn the_mode_switch_comes_first_and_nothing_follows_the_close() {
        for size in [1, 7, 1000] {
            let device = Device::new(full(message_reply()), size);
            let messages = run_ok(&device).expect("read");
            assert_eq!(
                messages,
                vec![J2534Message {
                    id: 0x7E8,
                    timestamp_us: 1000,
                    data: vec![0x01, 0x02],
                }],
                "chunk size {size}"
            );
            assert_eq!(
                device.events(),
                vec![
                    Event::Text(ENTER.to_owned()),
                    rpc(1, &OPEN),
                    rpc(3, &CONNECT),
                    rpc(9, &FILTER_7E0),
                    rpc(9, &FILTER_7E8),
                    rpc(5, &READ_500),
                    rpc(4, &DISCONNECT),
                    rpc(2, &CLOSE),
                ]
            );
        }
    }

    #[test]
    fn only_the_read_only_operations_are_ever_written() {
        let device = Device::new(full(message_reply()), 16);
        run_ok(&device).expect("read");
        let mut operations = Vec::new();
        for event in device.events() {
            if let Event::Rpc { operation, payload } = event {
                // The wire crate refuses every write RPC when it decodes a request.
                let request = Request::decode(operation, &payload).expect("a read-only request");
                if let Request::StartFilter(filter) = &request {
                    assert_eq!(filter.filter_type, FilterType::Pass);
                }
                if let Request::Connect(connect) = &request {
                    assert_eq!(connect.flags, 0x4000_0000);
                }
                operations.push(operation);
            }
        }
        // Open, Connect, StartFilter x2, Read, Disconnect, Close.
        assert_eq!(operations, [1, 3, 9, 9, 5, 4, 2]);
    }

    #[test]
    fn connect_carries_the_listen_only_bit_and_no_caller_can_clear_it() {
        let device = Device::new(full(message_reply()), 16);
        run_ok(&device).expect("read");
        let connects: Vec<Vec<u8>> = device
            .events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Rpc {
                    operation: 3,
                    payload,
                } => Some(payload),
                _ => None,
            })
            .collect();
        assert_eq!(connects, vec![CONNECT.to_vec()]);
        // Field 3 (flags) is tag 0x18 and the varint of 0x40000000.
        assert!(
            CONNECT
                .windows(6)
                .any(|w| w == [0x18, 0x80, 0x80, 0x80, 0x80, 0x04])
        );
        assert_eq!(CONNECT_LISTEN_ONLY, 0x4000_0000);

        for device in [0, 1, 7, u32::MAX] {
            match connect_request(device) {
                Request::Connect(connect) => assert_eq!(connect.flags & 0x4000_0000, 0x4000_0000),
                other => panic!("{other:?}"),
            }
        }
        // A Connect without the bit is refused before it is encoded or written.
        for flags in [0, 0x100, 0x0800, !CONNECT_LISTEN_ONLY] {
            let request = Request::Connect(Connect {
                flags,
                ..Connect::default()
            });
            assert!(matches!(
                check_allowed(&request),
                Err(CoreError::InvalidArgument { .. })
            ));
        }
    }

    #[test]
    fn requests_outside_the_read_only_set_are_refused() {
        assert!(check_allowed(&Request::Capabilities).is_err());
        let block = Request::StartFilter(Filter {
            channel: 2,
            filter_type: FilterType::Block,
            flags: 0,
            mask: vec![0xFF; 4],
            pattern: vec![0; 4],
        });
        assert!(check_allowed(&block).is_err());
        for request in [
            Request::Open,
            Request::Close { id: 1 },
            Request::Disconnect { id: 2 },
            Request::Read(Read {
                id: 2,
                timeout_ms: 0,
            }),
            pass_filter(2, 0x7E8),
            connect_request(1),
        ] {
            assert_eq!(check_allowed(&request), Ok(()));
        }
    }

    #[test]
    fn a_refused_argument_writes_nothing_and_takes_no_session() {
        let cases = [
            ((0x800, 0x7E8), 500),
            ((0x7E0, 0x800), 500),
            ((0x18DA_10F1, 0x7E8), 500),
            ((0x7E0, 0x18DA_F110), 500),
            ((0x7E0, 0x7E8), 30_001),
            ((0x7E0, 0x7E8), u32::MAX),
        ];
        for (ids, timeout_ms) in cases {
            let device = Device::new(Vec::new(), 8);
            let busy = AtomicBool::new(false);
            assert!(matches!(
                run_with(&device, &busy, ids, timeout_ms),
                Err(CoreError::InvalidArgument { .. })
            ));
            assert!(device.events().is_empty(), "{ids:x?} {timeout_ms}");
            assert!(!busy.load(Ordering::SeqCst));
        }
        // 30000 is the largest accepted timeout.
        let device = Device::new(Vec::new(), 8);
        let result = run_with(&device, &AtomicBool::new(false), (0x7E0, 0x7E8), 30_000);
        assert_eq!(result, Err(CoreError::Timeout));
    }

    #[test]
    fn the_export_refuses_a_refused_id_before_writing() {
        let device = Device::new(Vec::new(), 8);
        for (request, response, timeout_ms) in [(0x800, 0x7E8, 100), (0x7E0, 0x7E8, 30_001)] {
            assert!(matches!(
                crate::j2534_read_messages(device.clone(), request, response, timeout_ms),
                Err(ScanError::Failed {
                    error: FfiError::InvalidArgument { .. }
                })
            ));
        }
        assert!(device.events().is_empty());
    }

    #[test]
    fn a_second_call_while_one_is_open_is_refused() {
        let busy = AtomicBool::new(false);
        let first = Device::new(Vec::new(), 8);
        let second = Device::new(Vec::new(), 8);
        // The first call is held inside the mode switch by a silent adapter, on this
        // thread, while the second call comes from another.
        let result = std::thread::scope(|scope| {
            let held = scope.spawn(|| run_with(&first, &busy, (0x7E0, 0x7E8), 0));
            while first.events().is_empty() {
                std::thread::yield_now();
            }
            let refused = run_with(&second, &busy, (0x7E0, 0x7E8), 0);
            (held.join().unwrap(), refused)
        });
        assert_eq!(result.0, Err(CoreError::Timeout));
        assert!(matches!(result.1, Err(CoreError::Adapter { code: 14, .. })));
        // The refused call wrote nothing and ran nothing.
        assert!(second.events().is_empty());
        // The flag is released when the first call ends, so a later call goes ahead.
        let later = Device::new(full(message_reply()), 8);
        assert!(run_with(&later, &busy, (0x7E0, 0x7E8), 500).is_ok());
    }

    #[test]
    fn the_session_flag_is_released_after_an_error() {
        let busy = AtomicBool::new(false);
        let device = Device::new(Vec::new(), 8);
        assert!(run_with(&device, &busy, (0x7E0, 0x7E8), 500).is_err());
        assert!(!busy.load(Ordering::SeqCst));
    }

    #[test]
    fn an_error_in_connect_closes_the_device_and_returns_the_error() {
        let device = Device::new(
            vec![
                switch(),
                ok(1, &OPEN, &ID_1),
                ok(3, &CONNECT, &STATUS_CONFLICT),
                ok(2, &CLOSE, &[]),
            ],
            8,
        );
        let result = run_ok(&device);
        assert!(matches!(result, Err(CoreError::Adapter { code: 20, .. })));
        assert_eq!(
            device.events(),
            vec![
                Event::Text(ENTER.to_owned()),
                rpc(1, &OPEN),
                rpc(3, &CONNECT),
                rpc(2, &CLOSE),
            ]
        );
    }

    #[test]
    fn a_silent_adapter_times_out() {
        // No reply to the switch.
        let device = Device::new(Vec::new(), 8);
        assert_eq!(run_ok(&device), Err(CoreError::Timeout));
        assert_eq!(device.events(), vec![Event::Text(ENTER.to_owned())]);

        // Switched, but the device never answers Open.
        let device = Device::new(vec![switch()], 8);
        assert_eq!(run_ok(&device), Err(CoreError::Timeout));
        assert_eq!(
            device.events(),
            vec![Event::Text(ENTER.to_owned()), rpc(1, &OPEN)]
        );
    }

    #[test]
    fn a_silent_read_is_woken_then_disconnected_and_closed() {
        // Read { id: 2, timeout_ms: 50 }; 50 is 0x32.
        const READ_50: [u8; 6] = [0x32, 0x04, 0x08, 0x02, 0x10, 0x32];
        let mut script = opened();
        script.push(Step::Rpc(5, READ_50.to_vec(), Reply::Silent));
        script.extend(closing());
        let device = Device::new(script, 8);
        let result = run_with(&device, &AtomicBool::new(false), (0x7E0, 0x7E8), 50);
        assert_eq!(result, Err(CoreError::Timeout));
        assert_eq!(
            device.events()[5..],
            [
                rpc(5, &READ_50),
                Event::Wake,
                rpc(4, &DISCONNECT),
                rpc(2, &CLOSE),
            ]
        );
    }

    #[test]
    fn a_late_read_answer_is_not_a_timeout() {
        let reply = Reply::Delayed(MESSAGE.to_vec(), 40);
        let device = Device::new(full(Step::Rpc(5, READ_500.to_vec(), reply)), 8);
        let messages = run_ok(&device).expect("read");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, 0x7E8);
    }

    #[test]
    fn an_empty_read_is_an_answer_and_other_statuses_are_errors() {
        let device = Device::new(
            full(Step::Rpc(
                5,
                READ_500.to_vec(),
                Reply::Payload(STATUS_EMPTY.to_vec()),
            )),
            8,
        );
        assert_eq!(run_ok(&device), Ok(vec![]));

        let device = Device::new(full(ok(5, &READ_500, &STATUS_FAILED)), 8);
        assert!(matches!(
            run_ok(&device),
            Err(CoreError::Adapter { code: 7, .. })
        ));
        // Still closed.
        assert!(device.events().contains(&rpc(2, &CLOSE)));
    }

    #[test]
    fn a_message_without_a_can_id_is_a_protocol_error() {
        // count 1; message { data 00 00 07 }.
        let short = [0x18, 0x01, 0x22, 0x05, 0x3A, 0x03, 0x00, 0x00, 0x07];
        let device = Device::new(full(ok(5, &READ_500, &short)), 8);
        assert!(matches!(run_ok(&device), Err(CoreError::Protocol { .. })));
    }

    #[test]
    fn an_adapter_that_refuses_the_switch_gets_no_j2534_frame() {
        let device = Device::new(vec![Step::Text(ENTER, b"?\r\r>")], 8);
        assert!(matches!(run_ok(&device), Err(CoreError::Adapter { .. })));
        assert_eq!(device.events(), vec![Event::Text(ENTER.to_owned())]);
    }

    #[test]
    fn the_switch_reply_may_carry_an_echo_and_arrive_in_pieces() {
        let device = Device::new(
            vec![Step::Text(ENTER, b"ATVIFPASSTHRU\rOK\r")]
                .into_iter()
                .chain(full(message_reply()).into_iter().skip(1))
                .collect(),
            2,
        );
        assert_eq!(run_ok(&device).expect("read").len(), 1);
    }

    #[test]
    fn corrupt_short_and_dropped_frames_are_refused() {
        let good = response_frame(1, 1, &ID_1);
        let mut bad_crc = good.clone();
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 1;
        let mut bad_magic = good.clone();
        bad_magic[0] = b'K';
        let mut bad_length = good.clone();
        bad_length[14..16].copy_from_slice(&1025u16.to_le_bytes());
        for raw in [
            bad_crc,
            bad_magic,
            bad_length,
            good[..10].to_vec(),
            good[..good.len() - 1].to_vec(),
        ] {
            let device = Device::new(
                vec![switch(), Step::Rpc(1, OPEN.to_vec(), Reply::Raw(raw))],
                8,
            );
            assert_eq!(
                run_ok(&device),
                Err(CoreError::Protocol {
                    what: "J2534 frame is short or corrupt"
                })
            );
            // Nothing opened, so nothing to close.
            assert_eq!(device.events().len(), 2);
        }

        let device = Device::new(
            vec![
                switch(),
                Step::Rpc(1, OPEN.to_vec(), Reply::Dropped(ID_1.to_vec())),
            ],
            8,
        );
        assert_eq!(
            run_ok(&device),
            Err(CoreError::Transport {
                reason: TransportReason::Other
            })
        );
    }

    #[test]
    fn two_frames_in_one_chunk_are_cut_apart() {
        let first = response_frame(1, 1, &ID_1);
        let mut shared_chunk = first;
        shared_chunk.extend_from_slice(&response_frame(3, 2, &ID_2));
        let shared = Arc::new(Shared::default());
        let device = Device::new(Vec::new(), 4096);
        device.queue(&shared_chunk);
        shared.wait_ms.store(100, Ordering::SeqCst);
        let mut transport = PipeTransport {
            pipe: device,
            shared,
        };
        let one = transport.receive().unwrap();
        let two = transport.receive().unwrap();
        assert_eq!(Frame::decode(&one).unwrap().operation, 1);
        assert_eq!(Frame::decode(&two).unwrap().operation, 3);
        assert_eq!(transport.receive(), Err(TransportError::Timeout));
    }

    #[test]
    fn the_export_returns_the_messages_after_disconnect_and_close() {
        let device = Device::new(full(message_reply()), 8);
        let result = crate::j2534_read_messages(device.clone(), 0x7E0, 0x7E8, 500);
        assert_eq!(
            result,
            Ok(vec![J2534Message {
                id: 0x7E8,
                timestamp_us: 1000,
                data: vec![0x01, 0x02],
            }])
        );
        // Nothing is written after the Close: leaving J2534 mode is the pipe close.
        let events = device.events();
        assert_eq!(events.len(), 8);
        assert_eq!(events[7], rpc(2, &CLOSE));
    }
}
