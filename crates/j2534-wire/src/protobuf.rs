// SPDX-License-Identifier: GPL-3.0-only
//! Minimal protobuf for the J2534 link, following `protocol/j2534.proto`.
//!
//! The reader handles varints (at most 10 bytes), length-delimited fields and
//! fixed 32 and 64-bit fields, and the message decoders skip field numbers they
//! do not know. Groups and the reserved wire types are refused, as is any
//! truncated field.
//!
//! A `uint32` field follows nanopb's `pb_decode_varint32` (checked in
//! `components/nanopb/upstream/pb_decode.c`): a value above `u32::MAX` is
//! refused, with the two exceptions nanopb makes. A negative `int32` sent
//! sign-extended to 64 bits, and a value with bits 31 to 34 set and nothing
//! above, are accepted and cut to their low 32 bits. Zero-padded long varints
//! are accepted. A `bool` goes through the same rule.
//!
//! Repeated `uint32` fields are read packed or unpacked, as nanopb reads them.
//! They are written packed, which is what proto3 and nanopb produce.
//! `Connect.pins` holds two at most (`j2534.options`), and a longer list is
//! refused at encode time because nanopb would fail the whole request.
//!
//! Requests: [`Request`] covers only the RPCs in [`crate::operation::TABLE`]:
//! `capabilities`, `open`, `close`, `connect`, `disconnect`, `read`,
//! `start_filter` with a pass or block filter, `version`, `logical_connect`,
//! `logical_disconnect` and `queue`. There is no `ioctl`: the VIN read sets no
//! channel parameter, so SET_CONFIG is not on the allow-list and every `ioctl`
//! (field 15) is refused with `NotAllowed`, because a parameter such as the data
//! rate, a J1962 pin or the programming voltage could change how the adapter
//! drives the bus. `queue` only carries a message that passes [`crate::allow::check_transmit`],
//! which is checked before the request is encoded and again when it is decoded
//! (`Transmit`). Every other `Request` command writes to a bus, changes a pin or
//! the programming voltage, or is simply unused (`Periodic`, `Repeat`,
//! `FastInit`, `Voltage`, `Select` and the rest). No encoder exists for them,
//! and [`Request::decode`] refuses their field numbers with `NotAllowed`.
//!
//! Responses: [`Response`] decodes status, id, count, message (a received
//! [`Message`]), the frames of a batched read ([`RxFrame`]), text, data, channels,
//! capabilities, millivolts and
//! repeat_active. `Response.config` is skipped, because only `Ioctl` produces
//! it.

use crate::allow::{PROTOCOL_ISO15765, TransmitRefusal, check_transmit};
use crate::operation::Rpc;

/// `Connect.pins` capacity (`j2534.options`).
pub const CONNECT_PINS_MAX: usize = 2;
/// `LogicalConnect.local_address` and `remote_address` capacity (`j2534.options`).
pub const LOGICAL_ADDRESS_MAX: usize = 5;
/// `Filter.mask` and `Filter.pattern` capacity (`j2534.options`).
pub const FILTER_BYTES_MAX: usize = 12;
/// `Message.data` capacity (`j2534.options`).
pub const MESSAGE_DATA_MAX: usize = 4128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtoError {
    /// The input ended inside a field.
    Truncated,
    /// A varint longer than 10 bytes or more than 64 bits.
    VarintOverflow,
    /// A `uint32` field held a value above `u32::MAX` that nanopb also refuses.
    ValueTooLarge,
    /// A group or reserved wire type, or field number 0.
    BadTag,
    /// A known field with the wrong wire type.
    WrongWireType,
    /// A `string` field that is not UTF-8.
    BadText,
    /// A request command outside the table, including every RPC that writes, or
    /// an `Ioctl` of any id, or a `LogicalConnect` that is not
    /// ISO 15765.
    NotAllowed,
    /// A `Queue` whose message fails the allow-list in [`crate::allow`].
    Transmit(TransmitRefusal),
    /// The request has no command field.
    MissingCommand,
    /// The request has more than one command field.
    ExtraCommand,
    /// The command field does not match the operation byte.
    CommandMismatch,
    /// A list or byte string longer than the firmware's capacity.
    TooLong,
    /// A value the firmware would refuse outright, such as an empty filter.
    BadValue,
}

/// A field value, by wire type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value<'a> {
    Varint(u64),
    Fixed64(u64),
    Bytes(&'a [u8]),
    Fixed32(u32),
}

pub fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_tag(out: &mut Vec<u8>, field: u32, wire_type: u8) {
    put_varint(out, u64::from(field) << 3 | u64::from(wire_type));
}

/// Writes a `uint32` field. Zero is omitted, as proto3 does.
pub fn put_u32(out: &mut Vec<u8>, field: u32, value: u32) {
    if value != 0 {
        put_tag(out, field, 0);
        put_varint(out, u64::from(value));
    }
}

/// Writes a length-delimited field, even when `data` is empty.
pub fn put_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    put_tag(out, field, 2);
    put_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

/// Reads one varint from the start of `buf`; returns it and the bytes used.
pub fn read_varint(buf: &[u8]) -> Result<(u64, usize), ProtoError> {
    let mut value = 0u64;
    for (i, &byte) in buf.iter().enumerate() {
        if i == 10 {
            return Err(ProtoError::VarintOverflow);
        }
        let bits = u64::from(byte & 0x7F);
        if i == 9 && bits > 1 {
            return Err(ProtoError::VarintOverflow);
        }
        value |= bits << (7 * i);
        if byte & 0x80 == 0 {
            return Ok((value, i + 1));
        }
    }
    Err(ProtoError::Truncated)
}

/// Walks the fields of one message.
pub struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf }
    }

    /// Returns the next field number and value, or `None` at the end.
    pub fn next_field(&mut self) -> Result<Option<(u32, Value<'a>)>, ProtoError> {
        if self.buf.is_empty() {
            return Ok(None);
        }
        let (tag, used) = read_varint(self.buf)?;
        let field = u32::try_from(tag >> 3).map_err(|_| ProtoError::BadTag)?;
        if field == 0 {
            return Err(ProtoError::BadTag);
        }
        let rest = &self.buf[used..];
        let (value, used) = match tag & 7 {
            0 => {
                let (v, n) = read_varint(rest)?;
                (Value::Varint(v), n)
            }
            1 => {
                let b: [u8; 8] = rest
                    .get(..8)
                    .and_then(|s| s.try_into().ok())
                    .ok_or(ProtoError::Truncated)?;
                (Value::Fixed64(u64::from_le_bytes(b)), 8)
            }
            2 => {
                let (len, n) = read_varint(rest)?;
                let len = usize::try_from(len).map_err(|_| ProtoError::Truncated)?;
                let end = n.checked_add(len).ok_or(ProtoError::Truncated)?;
                let data = rest.get(n..end).ok_or(ProtoError::Truncated)?;
                (Value::Bytes(data), end)
            }
            5 => {
                let b: [u8; 4] = rest
                    .get(..4)
                    .and_then(|s| s.try_into().ok())
                    .ok_or(ProtoError::Truncated)?;
                (Value::Fixed32(u32::from_le_bytes(b)), 4)
            }
            _ => return Err(ProtoError::BadTag),
        };
        self.buf = &rest[used..];
        Ok(Some((field, value)))
    }
}

/// The value nanopb's `pb_decode_varint32` stores for a decoded varint.
///
/// Above `u32::MAX` it keeps only two shapes, each cut to its low 32 bits: a
/// sign-extended negative `int32` (bits 31 to 63 all set), and a five-byte
/// varint whose fifth byte has bits 3 to 6 set (bits 31 to 34 set, nothing
/// above). Anything else is "varint overflow" there and refused here.
fn varint_to_u32(v: u64) -> Result<u32, ProtoError> {
    if let Ok(small) = u32::try_from(v) {
        return Ok(small);
    }
    match v >> 31 {
        0xF | 0x1_FFFF_FFFF => Ok(v as u32),
        _ => Err(ProtoError::ValueTooLarge),
    }
}

fn as_u32(value: Value<'_>) -> Result<u32, ProtoError> {
    match value {
        Value::Varint(v) => varint_to_u32(v),
        _ => Err(ProtoError::WrongWireType),
    }
}

fn as_bool(value: Value<'_>) -> Result<bool, ProtoError> {
    Ok(as_u32(value)? != 0)
}

fn as_bytes(value: Value<'_>) -> Result<&[u8], ProtoError> {
    match value {
        Value::Bytes(b) => Ok(b),
        _ => Err(ProtoError::WrongWireType),
    }
}

/// Appends a repeated `uint32`, accepting packed or unpacked encodings.
fn push_u32s(out: &mut Vec<u32>, value: Value<'_>) -> Result<(), ProtoError> {
    match value {
        Value::Varint(_) => out.push(as_u32(value)?),
        Value::Bytes(mut packed) => {
            while !packed.is_empty() {
                let (v, n) = read_varint(packed)?;
                out.push(varint_to_u32(v)?);
                packed = &packed[n..];
            }
        }
        _ => return Err(ProtoError::WrongWireType),
    }
    Ok(())
}

/// `Request` command field numbers used here.
const REQUEST_CAPABILITIES: u32 = 1;
const REQUEST_OPEN: u32 = 2;
const REQUEST_CLOSE: u32 = 3;
const REQUEST_CONNECT: u32 = 4;
const REQUEST_DISCONNECT: u32 = 5;
const REQUEST_READ: u32 = 6;
const REQUEST_START_FILTER: u32 = 10;
const REQUEST_VERSION: u32 = 13;
const REQUEST_QUEUE: u32 = 16;
const REQUEST_LOGICAL_CONNECT: u32 = 19;
const REQUEST_LOGICAL_DISCONNECT: u32 = 20;

/// `Request { capabilities: Empty }`.
pub fn encode_capabilities_request() -> Vec<u8> {
    let mut out = Vec::new();
    put_bytes(&mut out, REQUEST_CAPABILITIES, &[]);
    out
}

/// `Request { open: Empty }`.
pub fn encode_open_request() -> Vec<u8> {
    let mut out = Vec::new();
    put_bytes(&mut out, REQUEST_OPEN, &[]);
    out
}

fn encode_target_request(command: u32, id: u32) -> Vec<u8> {
    let mut target = Vec::new();
    put_u32(&mut target, 1, id);
    let mut out = Vec::new();
    put_bytes(&mut out, command, &target);
    out
}

/// `Request { close: Target { id } }`.
pub fn encode_close_request(id: u32) -> Vec<u8> {
    encode_target_request(REQUEST_CLOSE, id)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Connect {
    pub device: u32,
    pub protocol: u32,
    pub flags: u32,
    pub baudrate: u32,
    pub connector: u32,
    pub pins: Vec<u32>,
}

/// `Request { connect: Connect }`. Pins are written packed.
pub fn encode_connect_request(connect: &Connect) -> Vec<u8> {
    let mut body = Vec::new();
    put_u32(&mut body, 1, connect.device);
    put_u32(&mut body, 2, connect.protocol);
    put_u32(&mut body, 3, connect.flags);
    put_u32(&mut body, 4, connect.baudrate);
    put_u32(&mut body, 5, connect.connector);
    if !connect.pins.is_empty() {
        let mut packed = Vec::new();
        for &pin in &connect.pins {
            put_varint(&mut packed, u64::from(pin));
        }
        put_bytes(&mut body, 6, &packed);
    }
    let mut out = Vec::new();
    put_bytes(&mut out, REQUEST_CONNECT, &body);
    out
}

/// `Read` in `j2534.proto`: read from a channel, waiting on the device for up to
/// `timeout_ms` (zero answers at once; the device caps it at 30 s). With
/// `max_messages` 0 or 1 the device answers one message; above 1 a revision 4 device
/// answers up to that many frames already received (`Response::batch`). Set it only
/// after `Capabilities::read_batch_max` says the device batches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Read {
    pub id: u32,
    pub timeout_ms: u32,
    pub max_messages: u32,
}

/// Filter types the firmware accepts (`FILTER_PASS`, `FILTER_BLOCK`). Flow
/// control filters are not accepted by it and cannot be built here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterType {
    Pass = 1,
    Block = 2,
}

impl FilterType {
    fn from_u32(value: u32) -> Result<Self, ProtoError> {
        match value {
            1 => Ok(FilterType::Pass),
            2 => Ok(FilterType::Block),
            _ => Err(ProtoError::BadValue),
        }
    }
}

/// `Filter` in `j2534.proto`. `mask` and `pattern` must be the same non-zero
/// length, at most 12 bytes; the firmware answers `MSG` otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub channel: u32,
    pub filter_type: FilterType,
    pub flags: u32,
    pub mask: Vec<u8>,
    pub pattern: Vec<u8>,
}

/// `LogicalConnect` in `j2534.proto`: opens a logical channel over the physical
/// channel `physical`. Only ISO 15765 (`protocol` 0x200) is accepted. Addresses are at
/// most 5 bytes each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogicalConnect {
    pub physical: u32,
    pub protocol: u32,
    pub flags: u32,
    pub local_flags: u32,
    pub remote_flags: u32,
    pub local_address: Vec<u8>,
    pub remote_address: Vec<u8>,
    pub legacy_channel: bool,
}

/// `Queue` in `j2534.proto`: transmits one message on `channel`. It can only be
/// encoded or decoded when `message` passes [`check_transmit`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Queue {
    pub channel: u32,
    pub message: Message,
}

/// A request of the subset in [`crate::operation::TABLE`]. The only variant that
/// transmits is `Queue`, and it is refused unless its message is on the
/// allow-list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Capabilities,
    Open,
    Close {
        id: u32,
    },
    Connect(Connect),
    Disconnect {
        id: u32,
    },
    Read(Read),
    StartFilter(Filter),
    /// `version` takes the device id and answers in `Response::text`.
    Version {
        id: u32,
    },
    Queue(Queue),
    LogicalConnect(LogicalConnect),
    LogicalDisconnect {
        id: u32,
    },
}

impl Request {
    pub fn rpc(&self) -> Rpc {
        match self {
            Request::Capabilities => Rpc::Capabilities,
            Request::Open => Rpc::Open,
            Request::Close { .. } => Rpc::Close,
            Request::Connect(_) => Rpc::Connect,
            Request::Disconnect { .. } => Rpc::Disconnect,
            Request::Read(_) => Rpc::Read,
            Request::StartFilter(_) => Rpc::StartFilter,
            Request::Version { .. } => Rpc::Version,
            Request::Queue(_) => Rpc::Queue,
            Request::LogicalConnect(_) => Rpc::LogicalConnect,
            Request::LogicalDisconnect { .. } => Rpc::LogicalDisconnect,
        }
    }

    /// The operation byte of the request frame.
    pub fn operation(&self) -> u8 {
        self.rpc().operation()
    }

    /// Encodes the `Request` message, or refuses a value the firmware would
    /// refuse as a whole.
    pub fn encode(&self) -> Result<Vec<u8>, ProtoError> {
        match self {
            Request::Capabilities => Ok(encode_capabilities_request()),
            Request::Open => Ok(encode_open_request()),
            Request::Close { id } => Ok(encode_close_request(*id)),
            Request::Connect(connect) => {
                if connect.pins.len() > CONNECT_PINS_MAX {
                    return Err(ProtoError::TooLong);
                }
                Ok(encode_connect_request(connect))
            }
            Request::Disconnect { id } => Ok(encode_target_request(REQUEST_DISCONNECT, *id)),
            Request::Read(read) => {
                let mut body = Vec::new();
                put_u32(&mut body, 1, read.id);
                put_u32(&mut body, 2, read.timeout_ms);
                put_u32(&mut body, 3, read.max_messages);
                let mut out = Vec::new();
                put_bytes(&mut out, REQUEST_READ, &body);
                Ok(out)
            }
            Request::StartFilter(filter) => {
                if filter.mask.len() > FILTER_BYTES_MAX || filter.pattern.len() > FILTER_BYTES_MAX {
                    return Err(ProtoError::TooLong);
                }
                if filter.mask.is_empty() || filter.mask.len() != filter.pattern.len() {
                    return Err(ProtoError::BadValue);
                }
                let mut body = Vec::new();
                put_u32(&mut body, 1, filter.channel);
                put_u32(&mut body, 2, filter.filter_type as u32);
                put_u32(&mut body, 3, filter.flags);
                put_bytes(&mut body, 4, &filter.mask);
                put_bytes(&mut body, 5, &filter.pattern);
                let mut out = Vec::new();
                put_bytes(&mut out, REQUEST_START_FILTER, &body);
                Ok(out)
            }
            Request::Version { id } => Ok(encode_target_request(REQUEST_VERSION, *id)),
            Request::Queue(queue) => {
                // The allow-list runs before a single byte is written.
                check_queue(queue)?;
                let mut body = Vec::new();
                put_u32(&mut body, 1, queue.channel);
                put_bytes(&mut body, 2, &encode_message(&queue.message));
                let mut out = Vec::new();
                put_bytes(&mut out, REQUEST_QUEUE, &body);
                Ok(out)
            }
            Request::LogicalConnect(logical) => {
                check_logical_connect(logical)?;
                let mut body = Vec::new();
                put_u32(&mut body, 1, logical.physical);
                put_u32(&mut body, 2, logical.protocol);
                put_u32(&mut body, 3, logical.flags);
                put_u32(&mut body, 4, logical.local_flags);
                put_u32(&mut body, 5, logical.remote_flags);
                if !logical.local_address.is_empty() {
                    put_bytes(&mut body, 6, &logical.local_address);
                }
                if !logical.remote_address.is_empty() {
                    put_bytes(&mut body, 7, &logical.remote_address);
                }
                put_u32(&mut body, 8, u32::from(logical.legacy_channel));
                let mut out = Vec::new();
                put_bytes(&mut out, REQUEST_LOGICAL_CONNECT, &body);
                Ok(out)
            }
            Request::LogicalDisconnect { id } => {
                Ok(encode_target_request(REQUEST_LOGICAL_DISCONNECT, *id))
            }
        }
    }

    /// Decodes a `Request` that arrived with `operation`. This is the
    /// device-side view, used by scripted peers in tests: it refuses a command
    /// outside the table (`NotAllowed`, which includes every write RPC), an
    /// `Ioctl` of any id, a `Queue` that fails the allow-list
    /// (`Transmit`), a payload with no command or more than one, and a command
    /// that is not `operation + 1`, as the firmware's `which_command` check does.
    pub fn decode(operation: u8, buf: &[u8]) -> Result<Self, ProtoError> {
        let mut reader = Reader::new(buf);
        let mut found = None;
        while let Some((field, value)) = reader.next_field()? {
            // Refuse an unlisted command before looking at its wire type.
            if !matches!(
                field,
                REQUEST_CAPABILITIES
                    | REQUEST_OPEN
                    | REQUEST_CLOSE
                    | REQUEST_CONNECT
                    | REQUEST_DISCONNECT
                    | REQUEST_READ
                    | REQUEST_START_FILTER
                    | REQUEST_VERSION
                    | REQUEST_QUEUE
                    | REQUEST_LOGICAL_CONNECT
                    | REQUEST_LOGICAL_DISCONNECT
            ) {
                return Err(ProtoError::NotAllowed);
            }
            let body = as_bytes(value)?;
            let request = match field {
                REQUEST_CAPABILITIES => {
                    check_message(body)?;
                    Request::Capabilities
                }
                REQUEST_OPEN => {
                    check_message(body)?;
                    Request::Open
                }
                REQUEST_CLOSE => Request::Close {
                    id: decode_target(body)?,
                },
                REQUEST_CONNECT => Request::Connect(decode_connect(body)?),
                REQUEST_DISCONNECT => Request::Disconnect {
                    id: decode_target(body)?,
                },
                REQUEST_READ => Request::Read(decode_read(body)?),
                REQUEST_START_FILTER => Request::StartFilter(decode_filter(body)?),
                REQUEST_VERSION => Request::Version {
                    id: decode_target(body)?,
                },
                REQUEST_QUEUE => Request::Queue(decode_queue(body)?),
                REQUEST_LOGICAL_CONNECT => Request::LogicalConnect(decode_logical_connect(body)?),
                REQUEST_LOGICAL_DISCONNECT => Request::LogicalDisconnect {
                    id: decode_target(body)?,
                },
                _ => return Err(ProtoError::NotAllowed),
            };
            if found.replace(request).is_some() {
                return Err(ProtoError::ExtraCommand);
            }
        }
        let request = found.ok_or(ProtoError::MissingCommand)?;
        if request.operation() != operation {
            return Err(ProtoError::CommandMismatch);
        }
        Ok(request)
    }
}

/// Walks a message to check it is well formed, ignoring its fields (`Empty`).
fn check_message(buf: &[u8]) -> Result<(), ProtoError> {
    let mut reader = Reader::new(buf);
    while reader.next_field()?.is_some() {}
    Ok(())
}

fn decode_target(buf: &[u8]) -> Result<u32, ProtoError> {
    let mut id = 0;
    let mut reader = Reader::new(buf);
    while let Some((field, value)) = reader.next_field()? {
        if field == 1 {
            id = as_u32(value)?;
        }
    }
    Ok(id)
}

fn decode_connect(buf: &[u8]) -> Result<Connect, ProtoError> {
    let mut out = Connect::default();
    let mut reader = Reader::new(buf);
    while let Some((field, value)) = reader.next_field()? {
        match field {
            1 => out.device = as_u32(value)?,
            2 => out.protocol = as_u32(value)?,
            3 => out.flags = as_u32(value)?,
            4 => out.baudrate = as_u32(value)?,
            5 => out.connector = as_u32(value)?,
            6 => push_u32s(&mut out.pins, value)?,
            _ => {}
        }
        if out.pins.len() > CONNECT_PINS_MAX {
            return Err(ProtoError::TooLong);
        }
    }
    Ok(out)
}

fn decode_read(buf: &[u8]) -> Result<Read, ProtoError> {
    let mut out = Read::default();
    let mut reader = Reader::new(buf);
    while let Some((field, value)) = reader.next_field()? {
        match field {
            1 => out.id = as_u32(value)?,
            2 => out.timeout_ms = as_u32(value)?,
            3 => out.max_messages = as_u32(value)?,
            _ => {}
        }
    }
    Ok(out)
}

fn decode_filter(buf: &[u8]) -> Result<Filter, ProtoError> {
    let (mut channel, mut kind, mut flags) = (0, 0, 0);
    let (mut mask, mut pattern) = (Vec::new(), Vec::new());
    let mut reader = Reader::new(buf);
    while let Some((field, value)) = reader.next_field()? {
        match field {
            1 => channel = as_u32(value)?,
            2 => kind = as_u32(value)?,
            3 => flags = as_u32(value)?,
            4 => mask = as_bytes(value)?.to_vec(),
            5 => pattern = as_bytes(value)?.to_vec(),
            _ => {}
        }
    }
    if mask.len() > FILTER_BYTES_MAX || pattern.len() > FILTER_BYTES_MAX {
        return Err(ProtoError::TooLong);
    }
    Ok(Filter {
        channel,
        filter_type: FilterType::from_u32(kind)?,
        flags,
        mask,
        pattern,
    })
}

/// The allow-list for a `Queue`, shared by encode and decode so neither can skip it.
fn check_queue(queue: &Queue) -> Result<(), ProtoError> {
    check_transmit(&queue.message).map_err(ProtoError::Transmit)
}

fn check_logical_connect(logical: &LogicalConnect) -> Result<(), ProtoError> {
    if logical.protocol != PROTOCOL_ISO15765 {
        return Err(ProtoError::NotAllowed);
    }
    if logical.local_address.len() > LOGICAL_ADDRESS_MAX
        || logical.remote_address.len() > LOGICAL_ADDRESS_MAX
    {
        return Err(ProtoError::TooLong);
    }
    Ok(())
}

fn encode_message(message: &Message) -> Vec<u8> {
    let mut out = Vec::new();
    put_u32(&mut out, 1, message.protocol);
    put_u32(&mut out, 2, message.handle);
    put_u32(&mut out, 3, message.rx_status);
    put_u32(&mut out, 4, message.tx_flags);
    put_u32(&mut out, 5, message.timestamp_us);
    put_u32(&mut out, 6, message.extra_data_index);
    put_bytes(&mut out, 7, &message.data);
    out
}

fn decode_queue(buf: &[u8]) -> Result<Queue, ProtoError> {
    let mut out = Queue::default();
    let mut reader = Reader::new(buf);
    while let Some((field, value)) = reader.next_field()? {
        match field {
            1 => out.channel = as_u32(value)?,
            2 => out.message = Message::decode(as_bytes(value)?)?,
            _ => {}
        }
    }
    check_queue(&out)?;
    Ok(out)
}

fn decode_logical_connect(buf: &[u8]) -> Result<LogicalConnect, ProtoError> {
    let mut out = LogicalConnect::default();
    let mut reader = Reader::new(buf);
    while let Some((field, value)) = reader.next_field()? {
        match field {
            1 => out.physical = as_u32(value)?,
            2 => out.protocol = as_u32(value)?,
            3 => out.flags = as_u32(value)?,
            4 => out.local_flags = as_u32(value)?,
            5 => out.remote_flags = as_u32(value)?,
            6 => out.local_address = as_bytes(value)?.to_vec(),
            7 => out.remote_address = as_bytes(value)?.to_vec(),
            8 => out.legacy_channel = as_bool(value)?,
            _ => {}
        }
    }
    check_logical_connect(&out)?;
    Ok(out)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtocolLimit {
    pub protocol: u32,
    pub max_tx_data: u32,
    pub max_rx_data: u32,
    pub max_repeat_data: u32,
}

impl ProtocolLimit {
    pub fn decode(buf: &[u8]) -> Result<Self, ProtoError> {
        let mut out = ProtocolLimit::default();
        let mut reader = Reader::new(buf);
        while let Some((field, value)) = reader.next_field()? {
            match field {
                1 => out.protocol = as_u32(value)?,
                2 => out.max_tx_data = as_u32(value)?,
                3 => out.max_rx_data = as_u32(value)?,
                4 => out.max_repeat_data = as_u32(value)?,
                _ => {}
            }
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub wire_version: u32,
    pub api_version: u32,
    pub physical_channels: u32,
    pub logical_channels: u32,
    pub filters_per_channel: u32,
    pub periodic_per_channel: u32,
    pub fragment_bytes: u32,
    pub rpc_bytes: u32,
    pub rx_queue_bytes: u32,
    pub tx_queue_messages: u32,
    pub protocols: Vec<ProtocolLimit>,
    pub full_j2534_compliance: bool,
    pub fast_init_max_data: u32,
    pub repeat_per_channel: u32,
    /// Most frames one batched `Read` may return (revision 4). 0 or absent: the device
    /// does not batch.
    pub read_batch_max: u32,
    /// The smallest receive ring any channel is granted (revision 4), in bytes.
    pub rx_queue_min_bytes: u32,
}

impl Capabilities {
    pub fn decode(buf: &[u8]) -> Result<Self, ProtoError> {
        let mut out = Capabilities::default();
        let mut reader = Reader::new(buf);
        while let Some((field, value)) = reader.next_field()? {
            match field {
                1 => out.wire_version = as_u32(value)?,
                2 => out.api_version = as_u32(value)?,
                3 => out.physical_channels = as_u32(value)?,
                4 => out.logical_channels = as_u32(value)?,
                5 => out.filters_per_channel = as_u32(value)?,
                6 => out.periodic_per_channel = as_u32(value)?,
                7 => out.fragment_bytes = as_u32(value)?,
                8 => out.rpc_bytes = as_u32(value)?,
                9 => out.rx_queue_bytes = as_u32(value)?,
                10 => out.tx_queue_messages = as_u32(value)?,
                11 => out.protocols.push(ProtocolLimit::decode(as_bytes(value)?)?),
                12 => out.full_j2534_compliance = as_bool(value)?,
                13 => out.fast_init_max_data = as_u32(value)?,
                14 => out.repeat_per_channel = as_u32(value)?,
                15 => out.read_batch_max = as_u32(value)?,
                16 => out.rx_queue_min_bytes = as_u32(value)?,
                _ => {}
            }
        }
        Ok(out)
    }
}

/// A message as the device reports it (`Message` in `j2534.proto`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    pub protocol: u32,
    pub handle: u32,
    pub rx_status: u32,
    pub tx_flags: u32,
    pub timestamp_us: u32,
    pub extra_data_index: u32,
    pub data: Vec<u8>,
}

impl Message {
    /// Decodes a `Message`; data over 4128 bytes is refused as nanopb would.
    pub fn decode(buf: &[u8]) -> Result<Self, ProtoError> {
        let mut out = Message::default();
        let mut reader = Reader::new(buf);
        while let Some((field, value)) = reader.next_field()? {
            match field {
                1 => out.protocol = as_u32(value)?,
                2 => out.handle = as_u32(value)?,
                3 => out.rx_status = as_u32(value)?,
                4 => out.tx_flags = as_u32(value)?,
                5 => out.timestamp_us = as_u32(value)?,
                6 => out.extra_data_index = as_u32(value)?,
                7 => {
                    let data = as_bytes(value)?;
                    if data.len() > MESSAGE_DATA_MAX {
                        return Err(ProtoError::TooLong);
                    }
                    out.data = data.to_vec();
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

/// `RxFrame.data` capacity (`j2534.options`): a 4-byte CAN ID and up to 8 data bytes.
pub const RX_FRAME_DATA_MAX: usize = 12;
/// `Response.batch` capacity (`j2534.options`).
pub const BATCH_MAX: usize = 64;

/// One received CAN frame in the compact form a batched `Read` carries (`RxFrame` in
/// `j2534.proto`, revision 4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RxFrame {
    pub rx_status: u32,
    pub timestamp_us: u32,
    /// The 4-byte big-endian CAN ID, then 0 to 8 data bytes, as `Message::data` has them.
    pub data: Vec<u8>,
    /// A bus error indication: the message it stands for has `extra_data_index` 0.
    pub indication: bool,
}

impl RxFrame {
    pub fn decode(buf: &[u8]) -> Result<Self, ProtoError> {
        let mut out = RxFrame::default();
        let mut reader = Reader::new(buf);
        while let Some((field, value)) = reader.next_field()? {
            match field {
                1 => out.rx_status = as_u32(value)?,
                2 => out.timestamp_us = as_u32(value)?,
                3 => {
                    let data = as_bytes(value)?;
                    if data.len() > RX_FRAME_DATA_MAX {
                        return Err(ProtoError::TooLong);
                    }
                    out.data = data.to_vec();
                }
                4 => out.indication = as_bool(value)?,
                _ => {}
            }
        }
        Ok(out)
    }

    /// The `Message` this frame stands for on a channel of `protocol`, as the contract of
    /// revision 4 defines it: no handle, no transmit flags, and `extra_data_index` 0 for an
    /// indication, else the length of the data.
    pub fn to_message(&self, protocol: u32) -> Message {
        Message {
            protocol,
            handle: 0,
            rx_status: self.rx_status,
            tx_flags: 0,
            timestamp_us: self.timestamp_us,
            extra_data_index: if self.indication {
                0
            } else {
                u32::try_from(self.data.len()).unwrap_or(u32::MAX)
            },
            data: self.data.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u32,
    pub id: u32,
    pub count: u32,
    /// The received message of a `Read`, when the device sent one.
    pub message: Option<Message>,
    /// The frames of a batched `Read`, oldest first (revision 4). Empty on any other
    /// answer, where `message` is used.
    pub batch: Vec<RxFrame>,
    /// On `Connect`: the receive ring the device granted the channel, in bytes (revision 4).
    pub rx_queue_bytes: u32,
    pub data: Vec<u8>,
    pub channels: Vec<u32>,
    pub text: String,
    pub capabilities: Option<Capabilities>,
    pub millivolts: u32,
    pub repeat_active: bool,
}

impl Response {
    pub fn decode(buf: &[u8]) -> Result<Self, ProtoError> {
        let mut out = Response::default();
        let mut reader = Reader::new(buf);
        while let Some((field, value)) = reader.next_field()? {
            match field {
                1 => out.status = as_u32(value)?,
                2 => out.id = as_u32(value)?,
                3 => out.count = as_u32(value)?,
                4 => out.message = Some(Message::decode(as_bytes(value)?)?),
                6 => out.data = as_bytes(value)?.to_vec(),
                7 => push_u32s(&mut out.channels, value)?,
                8 => {
                    out.text = std::str::from_utf8(as_bytes(value)?)
                        .map_err(|_| ProtoError::BadText)?
                        .to_owned();
                }
                9 => out.capabilities = Some(Capabilities::decode(as_bytes(value)?)?),
                10 => out.millivolts = as_u32(value)?,
                11 => out.repeat_active = as_bool(value)?,
                12 => {
                    if out.batch.len() == BATCH_MAX {
                        return Err(ProtoError::TooLong);
                    }
                    out.batch.push(RxFrame::decode(as_bytes(value)?)?);
                }
                13 => out.rx_queue_bytes = as_u32(value)?,
                _ => {}
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_round_trip() {
        for value in [0u64, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            let mut buf = Vec::new();
            put_varint(&mut buf, value);
            assert_eq!(read_varint(&buf), Ok((value, buf.len())));
        }
        let mut buf = Vec::new();
        put_varint(&mut buf, 300);
        assert_eq!(buf, [0xAC, 0x02]);
    }

    #[test]
    fn varint_refusals() {
        assert_eq!(read_varint(&[]), Err(ProtoError::Truncated));
        assert_eq!(read_varint(&[0x80]), Err(ProtoError::Truncated));
        assert_eq!(read_varint(&[0x80; 11]), Err(ProtoError::VarintOverflow));
        let mut too_big = [0xFF; 10];
        too_big[9] = 0x02;
        assert_eq!(read_varint(&too_big), Err(ProtoError::VarintOverflow));
    }

    #[test]
    fn status_reply_matches_firmware_reject() {
        // reject_request() in j2534_wire.c writes bytes 8, code.
        let response = Response::decode(&[8, 0x1E]).unwrap();
        assert_eq!(response.status, 0x1E);
    }

    #[test]
    fn unknown_fields_are_skipped() {
        let mut buf = Vec::new();
        put_u32(&mut buf, 1, 5);
        put_u32(&mut buf, 99, 7);
        put_bytes(&mut buf, 98, b"xyz");
        // Field 97, fixed32.
        buf.extend_from_slice(&[0x8D, 0x06, 1, 2, 3, 4]);
        put_u32(&mut buf, 2, 9);
        let response = Response::decode(&buf).unwrap();
        assert_eq!((response.status, response.id), (5, 9));
    }

    #[test]
    fn truncated_length_delimited_refused() {
        // Field 6 (data) claims 5 bytes and carries 2.
        assert_eq!(
            Response::decode(&[0x32, 5, 1, 2]),
            Err(ProtoError::Truncated)
        );
        assert_eq!(Response::decode(&[0x32]), Err(ProtoError::Truncated));
        assert_eq!(Response::decode(&[0x08]), Err(ProtoError::Truncated));
    }

    #[test]
    fn every_prefix_of_a_response_is_safe() {
        let mut caps = Vec::new();
        put_u32(&mut caps, 1, 1);
        put_bytes(&mut caps, 11, &[8, 6, 16, 0x80, 0x08]);
        let mut buf = Vec::new();
        put_u32(&mut buf, 1, 3);
        put_bytes(&mut buf, 9, &caps);
        put_bytes(&mut buf, 8, b"ok");
        assert!(Response::decode(&buf).is_ok());
        for end in 0..buf.len() {
            let _ = Response::decode(&buf[..end]);
        }
        // A cut inside the nested message is refused.
        assert!(Response::decode(&buf[..buf.len() - 1]).is_err());
    }

    #[test]
    fn bad_tags_and_types_refused() {
        assert_eq!(Response::decode(&[0x00, 0x00]), Err(ProtoError::BadTag));
        assert_eq!(Response::decode(&[0x0B]), Err(ProtoError::BadTag));
        // status sent as length-delimited.
        assert_eq!(
            Response::decode(&[0x0A, 0x00]),
            Err(ProtoError::WrongWireType)
        );
        // status above u32::MAX.
        let mut buf = vec![0x08];
        put_varint(&mut buf, u64::from(u32::MAX) + 1);
        assert_eq!(Response::decode(&buf), Err(ProtoError::ValueTooLarge));
    }

    #[test]
    fn capabilities_decode() {
        let mut limit = Vec::new();
        put_u32(&mut limit, 1, 6);
        put_u32(&mut limit, 2, 4128);
        let mut caps = Vec::new();
        put_u32(&mut caps, 1, 1);
        put_u32(&mut caps, 7, 1024);
        put_u32(&mut caps, 8, 4608);
        put_bytes(&mut caps, 11, &limit);
        put_u32(&mut caps, 12, 1);
        let mut buf = Vec::new();
        put_bytes(&mut buf, 9, &caps);
        let response = Response::decode(&buf).unwrap();
        let caps = response.capabilities.unwrap();
        assert_eq!(caps.wire_version, 1);
        assert_eq!((caps.fragment_bytes, caps.rpc_bytes), (1024, 4608));
        assert!(caps.full_j2534_compliance);
        assert_eq!(caps.protocols[0].protocol, 6);
        assert_eq!(caps.protocols[0].max_tx_data, 4128);
    }

    #[test]
    fn channels_packed_and_unpacked() {
        let mut buf = Vec::new();
        put_bytes(&mut buf, 7, &[1, 0x80, 0x01]);
        put_u32(&mut buf, 7, 9);
        assert_eq!(Response::decode(&buf).unwrap().channels, [1, 128, 9]);
    }

    fn sample_requests() -> Vec<Request> {
        vec![
            Request::Capabilities,
            Request::Open,
            Request::Close { id: 1 },
            Request::Connect(Connect {
                device: 1,
                protocol: 5,
                connector: 1,
                baudrate: 500_000,
                pins: vec![6, 14],
                ..Connect::default()
            }),
            Request::Disconnect { id: 2 },
            Request::Read(Read {
                id: 2,
                timeout_ms: 100,
                max_messages: 0,
            }),
            Request::StartFilter(Filter {
                channel: 2,
                filter_type: FilterType::Pass,
                flags: 0,
                mask: vec![0xFF, 0xFF, 0xFF, 0xFF],
                pattern: vec![0, 0, 0x07, 0xE8],
            }),
            Request::Version { id: 1 },
            Request::Queue(vin_queue()),
            Request::LogicalConnect(logical_connect()),
            Request::LogicalDisconnect { id: 3 },
        ]
    }

    /// ReadDataByIdentifier F190 (the VIN DID) to 0x7E0, padded, on channel 3.
    fn vin_queue() -> Queue {
        Queue {
            channel: 3,
            message: Message {
                protocol: PROTOCOL_ISO15765,
                tx_flags: 0x40,
                data: vec![0, 0, 0x07, 0xE0, 0x22, 0xF1, 0x90],
                ..Message::default()
            },
        }
    }

    fn logical_connect() -> LogicalConnect {
        LogicalConnect {
            physical: 2,
            protocol: PROTOCOL_ISO15765,
            local_address: vec![0, 0, 0x07, 0xE0],
            remote_address: vec![0, 0, 0x07, 0xE8],
            ..LogicalConnect::default()
        }
    }

    #[test]
    fn every_table_entry_round_trips() {
        let requests = sample_requests();
        assert_eq!(requests.len(), crate::operation::TABLE.len());
        for entry in &crate::operation::TABLE {
            let request = requests
                .iter()
                .find(|r| r.rpc() == entry.rpc)
                .expect("a sample for every entry");
            assert_eq!(request.operation(), entry.operation);
            let bytes = request.encode().unwrap();
            // The first byte is the command tag: field number, length-delimited.
            assert_eq!(bytes[0], (entry.rpc.command_field() as u8) << 3 | 2);
            assert_eq!(
                Request::decode(entry.operation, &bytes).as_ref(),
                Ok(request)
            );
            // The same payload under any other operation byte is refused.
            for other in 0..=255u8 {
                if other != entry.operation {
                    assert_eq!(
                        Request::decode(other, &bytes),
                        Err(ProtoError::CommandMismatch)
                    );
                }
            }
        }
    }

    #[test]
    fn read_disconnect_filter_bytes_by_hand() {
        // Request.read = 6: tag 0x32; Read.id = 1, timeout_ms = 2.
        let read = Request::Read(Read {
            id: 2,
            timeout_ms: 100,
            max_messages: 0,
        });
        assert_eq!(read.encode().unwrap(), [0x32, 0x04, 0x08, 0x02, 0x10, 0x64]);
        // Request.disconnect = 5: tag 0x2A.
        assert_eq!(
            Request::Disconnect { id: 2 }.encode().unwrap(),
            [0x2A, 0x02, 0x08, 0x02]
        );
        // Request.start_filter = 10: tag 0x52; type 1 (pass); mask field 4,
        // pattern field 5.
        let filter = Request::StartFilter(Filter {
            channel: 2,
            filter_type: FilterType::Pass,
            flags: 0,
            mask: vec![0; 4],
            pattern: vec![0; 4],
        });
        assert_eq!(
            filter.encode().unwrap(),
            [
                0x52, 0x10, 0x08, 0x02, 0x10, 0x01, 0x22, 0x04, 0, 0, 0, 0, 0x2A, 0x04, 0, 0, 0, 0
            ]
        );
    }

    #[test]
    fn commands_outside_the_subset_cannot_be_decoded() {
        // Request fields: start_periodic 8, stop_periodic 9, stop_filter 11,
        // voltage 12, last_error 14, select 21, fast_init 22, start_repeat 23,
        // query_repeat 24, stop_repeat 25. Ioctl 15, queue 16 and
        // logical_connect 19 are in the subset now and have their own tests.
        for field in [8u32, 9, 11, 12, 14, 21, 22, 23, 24, 25] {
            let mut bytes = Vec::new();
            put_bytes(&mut bytes, field, &[]);
            let operation = (field - 1) as u8;
            assert_eq!(
                Request::decode(operation, &bytes),
                Err(ProtoError::NotAllowed),
                "field {field}"
            );
            // Refused before the wire type is looked at.
            let mut varint = Vec::new();
            put_u32(&mut varint, field, 1);
            assert_eq!(
                Request::decode(operation, &varint),
                Err(ProtoError::NotAllowed)
            );
        }
    }

    #[test]
    fn request_shape_refusals() {
        assert_eq!(Request::decode(0, &[]), Err(ProtoError::MissingCommand));
        let mut two = encode_capabilities_request();
        two.extend_from_slice(&encode_open_request());
        assert_eq!(Request::decode(0, &two), Err(ProtoError::ExtraCommand));
        // A command field with a varint instead of a message.
        assert_eq!(
            Request::decode(0, &[0x08, 0x01]),
            Err(ProtoError::WrongWireType)
        );
        assert_eq!(
            Request::decode(0, &[0x0A, 0x05, 0x00]),
            Err(ProtoError::Truncated)
        );
        // Filter type 3 (flow control) is not one the firmware takes.
        let mut body = Vec::new();
        put_u32(&mut body, 2, 3);
        let mut bytes = Vec::new();
        put_bytes(&mut bytes, REQUEST_START_FILTER, &body);
        assert_eq!(Request::decode(9, &bytes), Err(ProtoError::BadValue));
    }

    #[test]
    fn request_encode_refusals() {
        let pins = Request::Connect(Connect {
            pins: vec![1, 2, 3],
            ..Connect::default()
        });
        assert_eq!(pins.encode(), Err(ProtoError::TooLong));
        let filter = |mask: usize, pattern: usize| {
            Request::StartFilter(Filter {
                channel: 1,
                filter_type: FilterType::Block,
                flags: 0,
                mask: vec![0; mask],
                pattern: vec![0; pattern],
            })
        };
        assert_eq!(filter(0, 0).encode(), Err(ProtoError::BadValue));
        assert_eq!(filter(4, 3).encode(), Err(ProtoError::BadValue));
        assert_eq!(filter(13, 13).encode(), Err(ProtoError::TooLong));
        assert!(filter(12, 12).encode().is_ok());
    }

    #[test]
    fn nanopb_uint32_rule() {
        // Above u32::MAX is refused, as pb_decode_varint32 refuses it.
        assert_eq!(
            varint_to_u32(u64::from(u32::MAX) + 1),
            Err(ProtoError::ValueTooLarge)
        );
        assert_eq!(varint_to_u32(0x1_FFFF_FFFF), Err(ProtoError::ValueTooLarge));
        // A negative int32 sent as ten bytes is cut to 32 bits, as nanopb does.
        let mut negative = vec![0x08];
        negative.extend_from_slice(&[0xFF; 9]);
        negative.push(0x01);
        assert_eq!(Response::decode(&negative).unwrap().status, u32::MAX);
        // So is a five-byte varint with bits 31 to 34 set.
        let five = [0x08, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F];
        assert_eq!(Response::decode(&five).unwrap().status, u32::MAX);
        // Bit 32 alone is refused.
        let bit32 = [0x08, 0x80, 0x80, 0x80, 0x80, 0x10];
        assert_eq!(Response::decode(&bit32), Err(ProtoError::ValueTooLarge));
        // A zero padded to six bytes is fine.
        let padded = [0x08, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00];
        assert_eq!(Response::decode(&padded).unwrap().status, 0);
        // bool fields follow the same rule.
        let mut flag = vec![0x58];
        put_varint(&mut flag, 1 << 32);
        assert_eq!(Response::decode(&flag), Err(ProtoError::ValueTooLarge));
    }

    #[test]
    fn packed_pins_overflow_refused() {
        // Request.connect with three packed pins.
        let mut body = Vec::new();
        put_bytes(&mut body, 6, &[6, 14, 3]);
        let mut bytes = Vec::new();
        put_bytes(&mut bytes, REQUEST_CONNECT, &body);
        assert_eq!(Request::decode(3, &bytes), Err(ProtoError::TooLong));
        // Unpacked pins are read too.
        let mut body = Vec::new();
        put_u32(&mut body, 6, 6);
        put_u32(&mut body, 6, 14);
        let mut bytes = Vec::new();
        put_bytes(&mut bytes, REQUEST_CONNECT, &body);
        match Request::decode(3, &bytes) {
            Ok(Request::Connect(connect)) => assert_eq!(connect.pins, [6, 14]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn response_message_by_hand() {
        // Response { count: 1, message: Message { protocol: 5, rx_status: 2,
        // timestamp_us: 1000, extra_data_index: 4, data: 00 00 07 E8 01 02 },
        // field 99 (unknown) }. Bytes written from the proto field numbers.
        let bytes = [
            0x18, 0x01, // count = 1
            0x22, 0x11, // message, 17 bytes
            0x08, 0x05, // protocol = 5
            0x18, 0x02, // rx_status = 2
            0x28, 0xE8, 0x07, // timestamp_us = 1000
            0x30, 0x04, // extra_data_index = 4
            0x3A, 0x06, 0x00, 0x00, 0x07, 0xE8, 0x01, 0x02, // data
            0x98, 0x06, 0x07, // field 99, varint 7: skipped
        ];
        let response = Response::decode(&bytes).unwrap();
        assert_eq!(response.status, 0);
        assert_eq!(response.count, 1);
        assert_eq!(
            response.message,
            Some(Message {
                protocol: 5,
                handle: 0,
                rx_status: 2,
                tx_flags: 0,
                timestamp_us: 1000,
                extra_data_index: 4,
                data: vec![0, 0, 0x07, 0xE8, 1, 2],
            })
        );
    }

    #[test]
    fn response_message_refusals() {
        // An empty message field is present, with every value zero.
        let response = Response::decode(&[0x22, 0x00]).unwrap();
        assert_eq!(response.message, Some(Message::default()));
        // A cut inside the message.
        assert_eq!(
            Response::decode(&[0x22, 0x03, 0x08, 0x05]),
            Err(ProtoError::Truncated)
        );
        assert_eq!(
            Response::decode(&[0x22, 0x02, 0x3A, 0x05]),
            Err(ProtoError::Truncated)
        );
        // protocol sent as length-delimited.
        assert_eq!(
            Response::decode(&[0x22, 0x02, 0x0A, 0x00]),
            Err(ProtoError::WrongWireType)
        );
        // Data over 4128 bytes.
        let mut message = Vec::new();
        put_bytes(&mut message, 7, &vec![0; MESSAGE_DATA_MAX + 1]);
        let mut bytes = Vec::new();
        put_bytes(&mut bytes, 4, &message);
        assert_eq!(Response::decode(&bytes), Err(ProtoError::TooLong));
        let mut message = Vec::new();
        put_bytes(&mut message, 7, &vec![0; MESSAGE_DATA_MAX]);
        let mut bytes = Vec::new();
        put_bytes(&mut bytes, 4, &message);
        assert!(Response::decode(&bytes).is_ok());
    }

    #[test]
    fn request_encoders() {
        assert_eq!(encode_capabilities_request(), [0x0A, 0x00]);
        assert_eq!(encode_open_request(), [0x12, 0x00]);
        assert_eq!(encode_close_request(2), [0x1A, 0x02, 0x08, 0x02]);
        let connect = Connect {
            device: 1,
            protocol: 6,
            baudrate: 500_000,
            pins: vec![6, 14],
            ..Connect::default()
        };
        assert_eq!(
            encode_connect_request(&connect),
            [
                0x22, 0x0C, 0x08, 0x01, 0x10, 0x06, 0x20, 0xA0, 0xC2, 0x1E, 0x32, 0x02, 0x06, 0x0E
            ]
        );
    }

    // ---- the VIN read requests --------------------------------------------------------

    /// SIMULATED: the four added requests, with bytes written by hand from the field
    /// numbers in `j2534.proto` (version 13, queue 16, logical_connect 19,
    /// logical_disconnect 20).
    #[test]
    fn vin_read_requests_by_hand() {
        assert_eq!(
            Request::Version { id: 1 }.encode().unwrap(),
            [0x6A, 0x02, 0x08, 0x01]
        );
        assert_eq!(
            Request::LogicalDisconnect { id: 3 }.encode().unwrap(),
            [0xA2, 0x01, 0x02, 0x08, 0x03]
        );
        // Queue { channel: 3, message: { protocol 0x200, tx_flags 0x40, data } }. 0x200 is
        // the varint 0x80 0x04.
        assert_eq!(
            Request::Queue(vin_queue()).encode().unwrap(),
            [
                0x82, 0x01, 0x12, 0x08, 0x03, 0x12, 0x0E, 0x08, 0x80, 0x04, 0x20, 0x40, 0x3A, 0x07,
                0, 0, 0x07, 0xE0, 0x22, 0xF1, 0x90
            ]
        );
        // LogicalConnect { physical 2, protocol 0x200, local 00 00 07 E0, remote 00 00 07 E8 }.
        assert_eq!(
            Request::LogicalConnect(logical_connect()).encode().unwrap(),
            [
                0x9A, 0x01, 0x11, 0x08, 0x02, 0x10, 0x80, 0x04, 0x32, 0x04, 0, 0, 0x07, 0xE0, 0x3A,
                0x04, 0, 0, 0x07, 0xE8
            ]
        );
    }

    /// SIMULATED: the operation byte of each is its field number minus one.
    #[test]
    fn vin_read_requests_use_the_proto_field_numbers() {
        for (request, field) in [
            (Request::Version { id: 1 }, 13),
            (Request::Queue(vin_queue()), 16),
            (Request::LogicalConnect(logical_connect()), 19),
            (Request::LogicalDisconnect { id: 1 }, 20),
        ] {
            assert_eq!(u32::from(request.operation()) + 1, field);
            let bytes = request.encode().unwrap();
            let mut reader = Reader::new(&bytes);
            let (found, _) = reader.next_field().unwrap().unwrap();
            assert_eq!(found, field);
        }
    }

    /// SIMULATED: the whole `Queue` allow-list is applied to encode, and a refused request
    /// yields no bytes.
    #[test]
    fn queue_is_checked_before_encoding() {
        let with = |edit: &dyn Fn(&mut Queue)| {
            let mut queue = vin_queue();
            edit(&mut queue);
            Request::Queue(queue).encode()
        };
        let refused = |refusal| Err(ProtoError::Transmit(refusal));
        assert!(with(&|_| {}).is_ok());
        // A write service, a session service, security access and a clear.
        for service in [0x2Eu8, 0x10, 0x27, 0x14, 0x11, 0x31, 0x34, 0x3E, 0x04] {
            assert_eq!(
                with(&|q| q.message.data[4] = service),
                refused(TransmitRefusal::Service),
                "service {service:#x}"
            );
        }
        assert_eq!(
            with(&|q| q.message.data.truncate(6)),
            refused(TransmitRefusal::Length)
        );
        assert_eq!(
            with(&|q| q.message.data.push(0)),
            refused(TransmitRefusal::Length)
        );
        assert_eq!(
            with(&|q| q.message.data[3] = 0xE8),
            refused(TransmitRefusal::Id)
        );
        assert_eq!(
            with(&|q| q.message.protocol = 5),
            refused(TransmitRefusal::Protocol)
        );
        assert_eq!(
            with(&|q| q.message.tx_flags = 0x80),
            refused(TransmitRefusal::Flags)
        );
        // A DID read to the functional ID is refused, whatever its width flag.
        assert_eq!(
            with(&|q| q.message.data[3] = 0xDF),
            refused(TransmitRefusal::ReadNotPhysical)
        );
        assert_eq!(
            with(&|q| {
                q.message.tx_flags |= 0x100;
                q.message.data = vec![0x18, 0xDB, 0x33, 0xF1, 0x22, 0xF1, 0x90];
            }),
            refused(TransmitRefusal::ReadNotPhysical)
        );
        // OBD mode 09 PID 02 to the functional ID is accepted.
        assert!(with(&|q| q.message.data = vec![0, 0, 0x07, 0xDF, 0x09, 0x02]).is_ok());
    }

    /// SIMULATED: the device-side decoder applies the same list, so a scripted peer never
    /// accepts a request the host would not send.
    #[test]
    fn queue_decode_applies_the_allow_list() {
        let queue_bytes = |message: &[u8]| {
            let mut body = Vec::new();
            put_u32(&mut body, 1, 3);
            put_bytes(&mut body, 2, message);
            let mut out = Vec::new();
            put_bytes(&mut out, REQUEST_QUEUE, &body);
            out
        };
        let message = |protocol: u32, data: &[u8]| {
            let mut out = Vec::new();
            put_u32(&mut out, 1, protocol);
            put_bytes(&mut out, 7, data);
            out
        };
        let good = queue_bytes(&message(
            PROTOCOL_ISO15765,
            &[0, 0, 0x07, 0xE0, 0x22, 0xF1, 0x90],
        ));
        assert!(matches!(Request::decode(15, &good), Ok(Request::Queue(_))));
        let broadcast = queue_bytes(&message(
            PROTOCOL_ISO15765,
            &[0, 0, 0x07, 0xDF, 0x22, 0xF1, 0x90],
        ));
        assert_eq!(
            Request::decode(15, &broadcast),
            Err(ProtoError::Transmit(TransmitRefusal::ReadNotPhysical))
        );
        let mode_09 = queue_bytes(&message(PROTOCOL_ISO15765, &[0, 0, 0x07, 0xDF, 0x09, 0x02]));
        assert!(matches!(
            Request::decode(15, &mode_09),
            Ok(Request::Queue(_))
        ));
        let write = queue_bytes(&message(
            PROTOCOL_ISO15765,
            &[0, 0, 0x07, 0xE0, 0x2E, 0xF1, 0x90],
        ));
        assert_eq!(
            Request::decode(15, &write),
            Err(ProtoError::Transmit(TransmitRefusal::Service))
        );
        let bad_id = queue_bytes(&message(
            PROTOCOL_ISO15765,
            &[0, 0, 0x07, 0xE8, 0x22, 0xF1, 0x90],
        ));
        assert_eq!(
            Request::decode(15, &bad_id),
            Err(ProtoError::Transmit(TransmitRefusal::Id))
        );
        // No message at all is a message with protocol 0.
        let mut empty = Vec::new();
        put_bytes(&mut empty, REQUEST_QUEUE, &[]);
        assert_eq!(
            Request::decode(15, &empty),
            Err(ProtoError::Transmit(TransmitRefusal::Protocol))
        );
        // Good bytes under another operation byte are still a mismatch.
        assert_eq!(Request::decode(14, &good), Err(ProtoError::CommandMismatch));
    }

    /// SIMULATED: no ioctl can be built, and every ioctl is refused on decode. SET_CONFIG
    /// would let a client change the data rate, the J1962 pins or the programming voltage,
    /// and the VIN read sets no parameter, so it is not on the allow-list.
    #[test]
    fn no_ioctl_is_allowed() {
        // `Ioctl` is field 15 of `Request` in `j2534.proto`.
        let ioctl = |id: u32, parameter: Option<(u32, u32)>| {
            let mut body = Vec::new();
            put_u32(&mut body, 1, 2);
            put_u32(&mut body, 2, id);
            if let Some((parameter, value)) = parameter {
                let mut item = Vec::new();
                put_u32(&mut item, 1, parameter);
                put_u32(&mut item, 2, value);
                put_bytes(&mut body, 3, &item);
            }
            let mut out = Vec::new();
            put_bytes(&mut out, 15, &body);
            out
        };
        // SET_CONFIG 2 with the parameters it could be misused with: DATA_RATE 1, the
        // J1962 pin selection 0x0B to 0x0D, ECHO_PHYSICAL_CHANNEL_TX 0x31 and the
        // programming voltage; then GET_CONFIG 1, READ_VBATT 3, FIVE_BAUD_INIT 4,
        // FAST_INIT 5, CLEAR_TX_QUEUE 7, CLEAR_FILTERS 10, READ_PROG_VOLTAGE 14 and 0.
        let requests = [
            ioctl(2, None),
            ioctl(2, Some((1, 500_000))),
            ioctl(2, Some((0x0B, 1))),
            ioctl(2, Some((0x31, 1))),
            ioctl(2, Some((0x0C, 12_000))),
            ioctl(1, None),
            ioctl(3, None),
            ioctl(4, None),
            ioctl(5, None),
            ioctl(7, None),
            ioctl(10, None),
            ioctl(14, None),
            ioctl(0, None),
            ioctl(0x8000_0001, None),
        ];
        for bytes in requests {
            assert_eq!(
                Request::decode(14, &bytes),
                Err(ProtoError::NotAllowed),
                "{bytes:02x?}"
            );
        }
    }

    /// SIMULATED: a logical channel is ISO 15765 only, with addresses of at most 5 bytes.
    #[test]
    fn logical_connect_is_iso15765_only() {
        let with = |edit: &dyn Fn(&mut LogicalConnect)| {
            let mut logical = logical_connect();
            edit(&mut logical);
            Request::LogicalConnect(logical).encode()
        };
        assert!(with(&|_| {}).is_ok());
        for protocol in [0u32, 1, 2, 3, 4, 5, 7, 0x8000] {
            assert_eq!(
                with(&|l| l.protocol = protocol),
                Err(ProtoError::NotAllowed)
            );
        }
        assert!(with(&|l| l.local_address = vec![0; LOGICAL_ADDRESS_MAX]).is_ok());
        assert_eq!(
            with(&|l| l.remote_address = vec![0; LOGICAL_ADDRESS_MAX + 1]),
            Err(ProtoError::TooLong)
        );
        // The device-side decoder refuses the same, and reads every field back.
        let full = LogicalConnect {
            physical: 2,
            protocol: PROTOCOL_ISO15765,
            flags: 0x100,
            local_flags: 0x40,
            remote_flags: 0x80,
            local_address: vec![1, 2, 3, 4, 5],
            remote_address: vec![6, 7],
            legacy_channel: true,
        };
        let bytes = Request::LogicalConnect(full.clone()).encode().unwrap();
        assert_eq!(
            Request::decode(18, &bytes),
            Ok(Request::LogicalConnect(full))
        );
        let mut body = Vec::new();
        put_u32(&mut body, 2, 5);
        let mut bytes = Vec::new();
        put_bytes(&mut bytes, REQUEST_LOGICAL_CONNECT, &body);
        assert_eq!(Request::decode(18, &bytes), Err(ProtoError::NotAllowed));
        let mut body = Vec::new();
        put_u32(&mut body, 2, PROTOCOL_ISO15765);
        put_bytes(&mut body, 6, &[0; LOGICAL_ADDRESS_MAX + 1]);
        let mut bytes = Vec::new();
        put_bytes(&mut bytes, REQUEST_LOGICAL_CONNECT, &body);
        assert_eq!(Request::decode(18, &bytes), Err(ProtoError::TooLong));
    }

    // ---- revision 4: the batched read -------------------------------------------------

    fn rx_frame(rx_status: u32, timestamp_us: u32, data: &[u8], indication: bool) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, 1, rx_status);
        put_u32(&mut out, 2, timestamp_us);
        put_bytes(&mut out, 3, data);
        put_u32(&mut out, 4, u32::from(indication));
        out
    }

    /// SIMULATED: `Read.max_messages` is field 3, and zero is left out so a
    /// single-message request is byte for byte what it was.
    #[test]
    fn read_max_messages_is_field_3_and_zero_is_omitted() {
        let read = |max_messages| {
            Request::Read(Read {
                id: 2,
                timeout_ms: 100,
                max_messages,
            })
        };
        assert_eq!(
            read(0).encode().unwrap(),
            [0x32, 0x04, 0x08, 0x02, 0x10, 0x64]
        );
        assert_eq!(
            read(32).encode().unwrap(),
            [0x32, 0x06, 0x08, 0x02, 0x10, 0x64, 0x18, 0x20]
        );
        let bytes = read(32).encode().unwrap();
        assert_eq!(Request::decode(read(32).operation(), &bytes), Ok(read(32)));
    }

    /// SIMULATED: the new capability fields are read, and a device that has none leaves them 0.
    #[test]
    fn capabilities_carry_the_batch_limits() {
        let mut caps = Vec::new();
        put_u32(&mut caps, 1, 4);
        put_u32(&mut caps, 15, 32);
        put_u32(&mut caps, 16, 8192);
        let decoded = Capabilities::decode(&caps).unwrap();
        assert_eq!(
            (
                decoded.wire_version,
                decoded.read_batch_max,
                decoded.rx_queue_min_bytes
            ),
            (4, 32, 8192)
        );
        let old = Capabilities::decode(&[0x08, 0x03]).unwrap();
        assert_eq!((old.read_batch_max, old.rx_queue_min_bytes), (0, 0));
    }

    /// SIMULATED: a batch decodes in order, with the loss bit, a 29-bit ID and an indication.
    #[test]
    fn a_batch_decodes_in_order() {
        let first = rx_frame(0, 1000, &[0, 0, 7, 0xE8, 1, 2], false);
        let second = rx_frame(64, 1500, &[0x98, 0xDA, 0xF1, 0x10], false);
        let third = rx_frame(0x20, 2000, &[0, 0, 0, 0], true);
        let mut buf = Vec::new();
        put_u32(&mut buf, 1, 0);
        put_u32(&mut buf, 3, 3);
        for frame in [&first, &second, &third] {
            put_bytes(&mut buf, 12, frame);
        }
        put_u32(&mut buf, 13, 65_536);
        let response = Response::decode(&buf).unwrap();
        assert_eq!(response.message, None);
        assert_eq!(response.rx_queue_bytes, 65_536);
        assert_eq!(response.batch.len(), 3);
        assert_eq!(response.batch[0].timestamp_us, 1000);
        assert_eq!(response.batch[1].rx_status, 64);
        assert!(response.batch[2].indication);
    }

    /// SIMULATED: the contract's rule for rebuilding a message from a frame.
    #[test]
    fn a_frame_becomes_the_message_the_contract_says() {
        let frame = RxFrame::decode(&rx_frame(64, 1500, &[0, 0, 7, 0xE8, 1, 2], false)).unwrap();
        assert_eq!(
            frame.to_message(5),
            Message {
                protocol: 5,
                handle: 0,
                rx_status: 64,
                tx_flags: 0,
                timestamp_us: 1500,
                extra_data_index: 6,
                data: vec![0, 0, 7, 0xE8, 1, 2],
            }
        );
        let indication = RxFrame::decode(&rx_frame(0, 5, &[0, 0, 0, 0], true)).unwrap();
        assert_eq!(indication.to_message(5).extra_data_index, 0);
    }

    /// SIMULATED: a frame over 12 data bytes, and a batch over 64 frames, are refused as
    /// nanopb would refuse them.
    #[test]
    fn oversize_frames_and_batches_are_refused() {
        assert_eq!(
            RxFrame::decode(&rx_frame(0, 0, &[0; RX_FRAME_DATA_MAX + 1], false)),
            Err(ProtoError::TooLong)
        );
        assert!(RxFrame::decode(&rx_frame(0, 0, &[0; RX_FRAME_DATA_MAX], false)).is_ok());
        let frame = rx_frame(0, 0, &[0, 0, 7, 0xE8], false);
        let mut buf = Vec::new();
        for _ in 0..BATCH_MAX {
            put_bytes(&mut buf, 12, &frame);
        }
        assert_eq!(Response::decode(&buf).unwrap().batch.len(), BATCH_MAX);
        put_bytes(&mut buf, 12, &frame);
        assert_eq!(Response::decode(&buf), Err(ProtoError::TooLong));
    }

    /// SIMULATED: every prefix of a batched answer is safe to decode.
    #[test]
    fn every_prefix_of_a_batch_is_safe() {
        let mut buf = Vec::new();
        put_u32(&mut buf, 3, 2);
        put_bytes(&mut buf, 12, &rx_frame(64, 9, &[0, 0, 7, 0xE8, 1], false));
        put_bytes(&mut buf, 12, &rx_frame(0, 10, &[0, 0, 7, 0xE9], false));
        for end in 0..buf.len() {
            let _ = Response::decode(&buf[..end]);
        }
    }
}
