// SPDX-License-Identifier: GPL-3.0-only
//! A listen-only J2534 session over a `ByteStream`: switch the adapter to its J2534 frontend,
//! check its wire revision, open a listen-only CAN channel with pass filters, read, close
//! everything and leave the adapter for the caller to release.
//!
//! Only these RPCs are ever sent: Capabilities, Open, Connect, StartFilter (pass), Read,
//! Disconnect and Close. `check_allowed` refuses everything else before a byte is written, and
//! the wire crate has no request that transmits. Every Connect carries the listen-only flag
//! (`J2534_CONNECT_LISTEN_ONLY`, `opendiag-firmware/main/j2534.h`); `connect_request` is the
//! only place a Connect is built and `check_allowed` refuses one without the bit.
//!
//! The firmware's connect handler (`connect_channel` in `j2534.c`) accepts only the raw CAN
//! protocol on a physical channel, so the channel is protocol 5 (CAN), not 6 (ISO 15765): the
//! messages are CAN frames, a 4-byte big-endian ID then the payload.
//!
//! Leaving J2534 mode is not done here: the firmware reverts the link to ELM327 when the
//! client disconnects (`opendiag-firmware/docs/manual.md`, "Switching modes"), so the caller
//! closes the stream after the call. This module sends no command for it.
//!
//! Host tests use scripted streams only. Nothing here has run against an adapter.

use std::time::{Duration, Instant};

use opencardev_core::{CoreError, TransportReason};
use opencardev_elm327::ByteStream;
use opencardev_j2534_wire::operation::{Rpc, status};
use opencardev_j2534_wire::protobuf::{
    BATCH_MAX, Connect, Filter, FilterType, Message, Read, Request, Response,
};
use opencardev_j2534_wire::session::{Session, SessionError, TransportError};

use crate::config::MonitorConfig;
use crate::format::{MonitorFrame, StopReason, Summary};
use crate::stream::{StreamTransport, identify_and_switch};

/// `J2534_CONNECT_LISTEN_ONLY` in `opendiag-firmware/main/j2534.h`: the adapter does not
/// acknowledge frames, send error frames or transmit.
pub const CONNECT_LISTEN_ONLY: u32 = 0x4000_0000;

/// `J2534_CAN_BOTH`: the channel receives 11-bit and 29-bit identifiers.
const CAN_ID_BOTH: u32 = 0x0000_0800;

/// `J2534_29BIT`: in a message's receive status, and in a filter's flags.
const CAN_29BIT_ID: u32 = 0x0000_0100;

/// `J2534_RX_OVERFLOW`: frames were lost before this message.
const RX_OVERFLOW: u32 = 64;

/// The wire revisions the firmware may report before anything is connected: a set, not a range.
/// `CONNECT_LISTEN_ONLY` was read from revision 3 and revision 4 keeps it; a firmware at any
/// other revision may give the bit another meaning, so it never gets a Connect. A test pins this
/// to the transports crate's `PROFILE_WIRE_REVISIONS`.
pub const ACCEPTED_WIRE_REVISIONS: [u32; 2] = [3, 4];

/// The first revision that can answer a `Read` with several frames. A device reporting it, and a
/// `read_batch_max` above 1, is read in batches; at any other accepted revision, or without
/// `read_batch_max`, every `Read` asks for one message, exactly as revision 3 does.
const BATCH_WIRE_REVISION: u32 = 4;

/// `J2534_CAN`, the only protocol the firmware connects on a physical channel.
const PROTOCOL_CAN: u32 = 5;
/// The OBD-II connector and its CAN pins, as `connect_channel` requires.
const CONNECTOR: u32 = 1;
const CAN_PINS: [u32; 2] = [6, 14];

/// The bit rate of the single-message read, which is not configurable.
const READ_BITRATE_BPS: u32 = 500_000;

/// The firmware holds a `Read` for at most this long.
pub const MAX_READ_TIMEOUT_MS: u32 = 30_000;

/// The highest 11-bit CAN ID.
const MAX_STANDARD_ID: u32 = 0x7FF;

/// How long each drain read waits, used to drop a late reply before the next request.
const DRAIN_WAIT: Duration = Duration::from_millis(20);

/// How long one `Read` of a capture is held. A stop request or a limit is noticed at least
/// this often on a quiet bus.
const CAPTURE_SLICE_MS: u32 = 200;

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

/// One message from the single-message read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadMessage {
    /// The CAN ID, from the first four bytes of the message data.
    pub id: u32,
    /// The adapter's receive timestamp, in microseconds.
    pub timestamp_us: u32,
    /// The data after the CAN ID.
    pub data: Vec<u8>,
}

/// Where a capture's frames go. The capture stops when either method returns `false`.
pub trait Sink {
    /// One captured frame. Return `false` to stop the capture.
    fn frame(&mut self, frame: &MonitorFrame) -> bool;

    /// Called after every read that returned nothing, so a stop request is noticed on a quiet
    /// bus. Return `false` to stop the capture.
    fn idle(&mut self) -> bool {
        true
    }
}

/// Which identifier widths the channel receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ids {
    /// 11-bit only. Flags are the listen-only bit alone.
    Standard,
    /// 11-bit and 29-bit (`CAN_ID_BOTH`).
    Both,
}

/// The Connect this module sends. The listen-only bit is set here and checked again in
/// `check_allowed`; there is no parameter to clear it.
pub(crate) fn connect_request(device: u32, bitrate_bps: u32, ids: Ids) -> Request {
    let flags = match ids {
        Ids::Standard => CONNECT_LISTEN_ONLY,
        Ids::Both => CONNECT_LISTEN_ONLY | CAN_ID_BOTH,
    };
    Request::Connect(Connect {
        device,
        protocol: PROTOCOL_CAN,
        flags,
        baudrate: bitrate_bps,
        connector: CONNECTOR,
        pins: CAN_PINS.to_vec(),
    })
}

/// A pass filter that lets one 11-bit ID through: mask 0xFFFFFFFF, pattern the ID.
pub(crate) fn pass_filter(channel: u32, id: u32) -> Request {
    Request::StartFilter(Filter {
        channel,
        filter_type: FilterType::Pass,
        flags: 0,
        mask: vec![0xFF; 4],
        pattern: id.to_be_bytes().to_vec(),
    })
}

/// A pass filter that lets every frame of one width through: mask and pattern all zero. The
/// firmware matches a filter's width flag against the frame's (`filter_accepts`), so a
/// capture of both widths needs one of each.
pub(crate) fn pass_all(channel: u32, flags: u32) -> Request {
    Request::StartFilter(Filter {
        channel,
        filter_type: FilterType::Pass,
        flags,
        mask: vec![0; 4],
        pattern: vec![0; 4],
    })
}

/// The last gate before a request is encoded: the read-only set, with listen-only Connects and
/// pass filters.
pub(crate) fn check_allowed(request: &Request) -> Result<(), CoreError> {
    match request {
        Request::Capabilities
        | Request::Open
        | Request::Close { .. }
        | Request::Disconnect { .. }
        | Request::Read(_) => Ok(()),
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

fn core_error<S: ByteStream>(transport: &mut StreamTransport<S>, error: SessionError) -> CoreError {
    let protocol = |what| CoreError::Protocol { what };
    match error {
        SessionError::Transport(TransportError::Timeout) => CoreError::Timeout,
        SessionError::Transport(TransportError::Closed) => {
            transport.take_failure().unwrap_or(CoreError::Transport {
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

/// One session: the wire session, and what it has opened and still has to close.
pub(crate) struct Exchange<S: ByteStream> {
    link: Session<StreamTransport<S>>,
    timing: Timing,
    device: Option<u32>,
    channel: Option<u32>,
    /// A `Read` was sent and its answer has not come.
    read_pending: bool,
    /// How many frames a capture's `Read` asks for: 1 until the capabilities say the device
    /// batches (`check_wire`).
    batch_max: u32,
    /// The receive buffer the device granted the channel (`Response.rx_queue_bytes` of the
    /// Connect), 0 when it did not say.
    rx_queue_bytes: u32,
}

impl<S: ByteStream> Exchange<S> {
    pub(crate) fn new(stream: S, timing: &Timing) -> Self {
        Self {
            link: Session::new(StreamTransport::new(stream), 1),
            timing: *timing,
            device: None,
            channel: None,
            read_pending: false,
            batch_max: 1,
            rx_queue_bytes: 0,
        }
    }

    fn call(&mut self, request: &Request, wait: Duration) -> Result<Response, CoreError> {
        check_allowed(request)?;
        self.link.transport_mut().set_wait(wait);
        match self.link.call(request) {
            Ok(response) => Ok(response),
            Err(error) => Err(core_error(self.link.transport_mut(), error)),
        }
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

    /// The identity gate: the adapter must report one of the accepted wire revisions before
    /// anything is opened. It fails closed: a reply with no capabilities, or another revision,
    /// stops here. It also decides how a capture reads: in batches only at revision 4 and when
    /// the device offers more than one frame per `Read`.
    fn check_wire(&mut self) -> Result<(), CoreError> {
        let response = self.call_ok(&Request::Capabilities)?;
        match response.capabilities {
            Some(capabilities) if ACCEPTED_WIRE_REVISIONS.contains(&capabilities.wire_version) => {
                self.batch_max = if capabilities.wire_version >= BATCH_WIRE_REVISION {
                    capabilities.read_batch_max.clamp(1, BATCH_MAX as u32)
                } else {
                    1
                };
                Ok(())
            }
            _ => Err(CoreError::Unsupported {
                capability: "monitoring needs OpenDIAG firmware at J2534 wire revision 3 or 4",
            }),
        }
    }

    /// Opens the device and a listen-only CAN channel on it, after the wire check. Returns the
    /// channel.
    fn open_channel(&mut self, bitrate_bps: u32, ids: Ids) -> Result<u32, CoreError> {
        self.check_wire()?;
        self.device = Some(self.call_ok(&Request::Open)?.id);
        let device = self.device.unwrap_or_default();
        let connected = self.call_ok(&connect_request(device, bitrate_bps, ids))?;
        self.rx_queue_bytes = connected.rx_queue_bytes;
        self.channel = Some(connected.id);
        Ok(self.channel.unwrap_or_default())
    }

    /// One `Read` that the device holds for up to `timeout_ms`. `max_messages` is how many
    /// frames it may answer with; 1 asks for the single-message form of revision 3 and is sent
    /// as no field at all.
    fn read(
        &mut self,
        channel: u32,
        timeout_ms: u32,
        max_messages: u32,
    ) -> Result<Response, CoreError> {
        // The device holds the read for up to `timeout_ms`, so wait longer than that.
        let wait = self.timing.read_margin + Duration::from_millis(u64::from(timeout_ms));
        self.read_pending = true;
        let response = self.call(
            &Request::Read(Read {
                id: channel,
                timeout_ms,
                max_messages: if max_messages > 1 { max_messages } else { 0 },
            }),
            wait,
        )?;
        self.read_pending = false;
        Ok(response)
    }

    /// Ends a held read, drops what is left in the stream, then Disconnect and Close for
    /// whatever was opened. Both are tried even if the first fails; the first error is
    /// returned.
    fn close(&mut self) -> Result<(), CoreError> {
        if self.read_pending {
            // Ends the held request; a late answer to it is dropped below.
            let _ = self.link.wake();
            self.read_pending = false;
        }
        self.link.transport_mut().discard_pending(DRAIN_WAIT);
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

    /// Runs `body`, then closes in order. A dead stream cannot be closed over, so its error
    /// is returned as it is.
    fn run<T>(
        mut self,
        body: impl FnOnce(&mut Self) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let result = body(&mut self);
        if matches!(result, Err(CoreError::Transport { .. })) {
            return result;
        }
        let closed = self.close();
        result.and_then(|value| closed.map(|()| value))
    }
}

/// The messages a successful `Read` answered with, oldest first: the batch of a revision 4 device,
/// or the one message of the single form (a batched request may still be answered in that form, for
/// a message the compact frame cannot carry). A batch longer than the read asked for is refused,
/// and so is a batch from a read that asked for one message, because a device that does that is not
/// speaking the contract.
fn received_messages(response: Response, asked: u32) -> Result<Vec<Message>, CoreError> {
    if response.batch.is_empty() {
        return Ok(response.message.into_iter().collect());
    }
    if asked <= 1 || response.batch.len() > asked as usize {
        return Err(CoreError::Protocol {
            what: "J2534 batch is longer than the read asked for",
        });
    }
    Ok(response
        .batch
        .iter()
        .map(|frame| frame.to_message(PROTOCOL_CAN))
        .collect())
}

/// Splits a message into its CAN ID and data.
fn split_can_message(message: &Message) -> Result<(u32, &[u8]), CoreError> {
    let Some((id, data)) = message.data.split_at_checked(4) else {
        return Err(CoreError::Protocol {
            what: "J2534 message is shorter than its CAN ID",
        });
    };
    Ok((u32::from_be_bytes([id[0], id[1], id[2], id[3]]), data))
}

/// The checks on a single-message read's IDs and timeout, made before a byte is written. A caller that
/// guards the adapter with a flag runs them first, so a refused argument never takes the flag.
pub fn check_read_arguments(
    request_id: u32,
    response_id: u32,
    timeout_ms: u32,
) -> Result<(), CoreError> {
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

/// Reads one message from the CAN bus on the OBD connector at 500 kbit/s, listen-only, through
/// the adapter's J2534 mode, passing only `request_id` and `response_id`. Disconnect and Close
/// are sent for whatever was opened, on success and on error. The adapter stays in J2534 mode
/// until the caller closes the stream. An empty list means nothing arrived in `timeout_ms`.
pub fn read_messages<S: ByteStream>(
    mut stream: S,
    request_id: u32,
    response_id: u32,
    timeout_ms: u32,
    timing: &Timing,
) -> Result<Vec<ReadMessage>, CoreError> {
    // Refused before a byte is written.
    check_read_arguments(request_id, response_id, timeout_ms)?;
    identify_and_switch(&mut stream, timing.switch_wait)?;
    Exchange::new(stream, timing).run(|exchange| {
        let channel = exchange.open_channel(READ_BITRATE_BPS, Ids::Standard)?;
        exchange.call_ok(&pass_filter(channel, request_id))?;
        if response_id != request_id {
            exchange.call_ok(&pass_filter(channel, response_id))?;
        }
        let response = exchange.read(channel, timeout_ms, 1)?;
        match response.status {
            status::OK => {
                let Some(message) = &response.message else {
                    return Ok(Vec::new());
                };
                let (id, data) = split_can_message(message)?;
                Ok(vec![ReadMessage {
                    id,
                    timestamp_us: message.timestamp_us,
                    data: data.to_vec(),
                }])
            }
            // Nothing arrived in time: an answer, not a failure.
            status::EMPTY => Ok(Vec::new()),
            code => Err(status_error(Rpc::Read, code)),
        }
    })
}

/// The adapter's 32-bit microsecond clock, followed across its wraps. Time is counted from
/// the first frame.
#[derive(Default)]
struct Clock {
    last: Option<u32>,
    elapsed_us: u64,
}

impl Clock {
    fn tick(&mut self, timestamp_us: u32) -> u64 {
        if let Some(last) = self.last {
            self.elapsed_us += u64::from(timestamp_us.wrapping_sub(last));
        }
        self.last = Some(timestamp_us);
        self.elapsed_us
    }
}

/// Listens on the OBD-II CAN bus, listen-only, and hands every frame to `sink` until a limit
/// of `config` is reached or the sink stops it. The adapter is switched to J2534 mode, its
/// wire revision is checked, and a listen-only channel is opened with a pass filter for each
/// identifier width. Disconnect and Close are sent on success and on error. The adapter stays
/// in J2534 mode until the caller closes the stream.
///
/// At revision 3 the firmware answers one frame per `Read`, so a bus busier than the link can serve loses
/// frames; the adapter says so and the capture marks it (`MonitorFrame::lost_before`,
/// `Summary::lost`). A capture that lost frames is never reported as complete.
pub fn monitor<S: ByteStream>(
    mut stream: S,
    config: &MonitorConfig,
    timing: &Timing,
    sink: &mut dyn Sink,
) -> Result<Summary, CoreError> {
    identify_and_switch(&mut stream, timing.switch_wait)?;
    Exchange::new(stream, timing).run(|exchange| {
        let channel = exchange.open_channel(config.bitrate_bps(), Ids::Both)?;
        exchange.call_ok(&pass_all(channel, 0))?;
        exchange.call_ok(&pass_all(channel, CAN_29BIT_ID))?;
        let deadline = Instant::now() + Duration::from_secs(u64::from(config.seconds()));
        capture(exchange, channel, config, sink, deadline)
    })
}

pub(crate) fn capture<S: ByteStream>(
    exchange: &mut Exchange<S>,
    channel: u32,
    config: &MonitorConfig,
    sink: &mut dyn Sink,
    deadline: Instant,
) -> Result<Summary, CoreError> {
    let mut clock = Clock::default();
    let mut frames = 0_u32;
    let mut lost = false;
    let mut lost_pending = false;
    let asked = exchange.batch_max;
    let stop = 'capture: loop {
        if frames >= config.max_frames() {
            break StopReason::FrameLimit;
        }
        let now = Instant::now();
        if now >= deadline {
            break StopReason::TimeLimit;
        }
        let remaining_ms = u32::try_from((deadline - now).as_millis()).unwrap_or(u32::MAX);
        let response = exchange.read(channel, CAPTURE_SLICE_MS.min(remaining_ms.max(1)), asked)?;
        match response.status {
            status::OK => {}
            status::EMPTY => {
                if !sink.idle() {
                    break StopReason::Stopped;
                }
                continue;
            }
            // The queue was empty and had overflowed since the last read.
            status::OVERFLOW => {
                lost_pending = true;
                lost = true;
                continue;
            }
            code => return Err(status_error(Rpc::Read, code)),
        }
        // A batch is delivered in order. The frame limit and a stop request are checked before each
        // frame, so the rest of a batch is dropped, not delivered, once either is reached.
        for message in received_messages(response, asked)? {
            if frames >= config.max_frames() {
                break 'capture StopReason::FrameLimit;
            }
            if message.rx_status & RX_OVERFLOW != 0 {
                lost_pending = true;
                lost = true;
            }
            // A message with no data is an indication (start, break or error), not a frame.
            if message.data.is_empty() {
                continue;
            }
            let (id, data) = split_can_message(&message)?;
            let frame = MonitorFrame {
                elapsed_us: clock.tick(message.timestamp_us),
                id,
                extended: message.rx_status & CAN_29BIT_ID != 0,
                data: data.to_vec(),
                lost_before: std::mem::take(&mut lost_pending),
            };
            frames += 1;
            if !sink.frame(&frame) {
                break 'capture StopReason::Stopped;
            }
        }
    };
    Ok(Summary {
        frames,
        lost,
        stop,
        span_us: clock.elapsed_us,
        rx_queue_bytes: exchange.rx_queue_bytes,
    })
}
