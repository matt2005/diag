// SPDX-License-Identifier: GPL-3.0-only
//! [`Elm327Transport`]: the core `Transport` port, and `FunctionalMessageLink`, over
//! an ELM327 behind a [`ByteStream`] (D3: both on one type).
//!
//! The ELM327 is request then reply: it answers one command at a time and ends each
//! answer with a `>` prompt. `send` therefore performs the whole exchange and queues
//! the reply's messages; `receive` hands them out one per call. There is one pending
//! reply at most: a `send` while any of its messages is still queued is refused, and
//! a `receive` with nothing queued returns `Ok(None)` once its timeout has passed.
//!
//! Connect order (identity first). `ATI` is sent once per link, first (at open, or by the first
//! `connect` or `identify` on a stream built with `new`), and never again on that
//! link. Its answer must start with `ELM327` before any setup write. Only then `ATE0`, `ATH1` and `ATS1`, each of
//! which must answer `OK`. A port that is not an ELM327 (the OpenDIAG console port,
//! say) receives one read-only query and nothing else. The shared
//! `Elm327Link::initialise` writes the setup first, so it is not used here; the shared
//! crate is unchanged, and Android keeps its own order.
//!
//! Header state. `ATSH` is sent before a request only when the request ID differs
//! from the header the adapter is known to hold; after connect that is unknown, so
//! the first request always sets it. A header other than 0x7DF marks the adapter
//! dirty, and disconnect then restores `ATSH7DF`, best effort, with a short wait.
//! Both are recorded before the `ATSH` write, not after it: a write the stream reports
//! as failed may still have reached the adapter, so the header becomes unknown (and
//! dirty, unless it is 0x7DF) as soon as the write is attempted. Only `OK` or a
//! refusal settles it.
//!
//! Desync. A command that times out, or loses bytes, may still be answered later. The
//! link is then marked desynced, and before its next write it sends a CR, drains the
//! input until the prompt has come and the line has gone quiet, and clears the framer,
//! so a late answer is never read as the next command's. That CR is the one write that
//! is not a `Command`: a busy ELM327 stops at any byte and prompts, an idle one repeats
//! its last command, which was itself on the allow-list. Its answer is drained, not read.
//!
//! Errors, all existing `CoreError` variants (no new core variant):
//!
//! | Cause | Error |
//! |---|---|
//! | no `>` within the reply wait | `Timeout` (link marked desynced) |
//! | the stream reported dropped bytes | `Transport { Other }` (desynced) |
//! | the stream reported a disconnect | `Transport { Disconnected }`, passed through; later calls fail the same way without writing |
//! | any other stream error | passed through (desynced) |
//! | the drain after a desync found no prompt | `Protocol` ("did not resynchronise") |
//! | a bus request answered with only `SEARCHING...` and then `?` | `Protocol` ([`NO_ECU_REPLY`](crate::elm327::NO_ECU_REPLY)); what `?` means there is not established |
//! | an adapter status line (`?`, `CAN ERROR`, ...) | `Adapter { code: 0, description: <the line> }` |
//! | a malformed or truncated reply | `Protocol` |
//! | `ATDPN` other than 6 after a successful exchange, or other than 6, `0` or `A0` after `NO DATA` | `Adapter { code: 0, description: <number and ATDP text> }`, kept for later sends |
//! | a request off the allow-list | `Unsupported` or `InvalidArgument`, before any byte |
//! | a second request while a reply is queued | `Unsupported` |
//!
//! A port that is not found or is busy is a serial-backend error (step 3), not this
//! module's.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use opencardev_core::{
    Bus, CanIdWidth, Capabilities, CoreError, Frame, Transport, TransportReason,
};
use opencardev_elm327::{
    AdapterInfo, ByteStream, FUNCTIONAL_ID, ProtocolCheck, ReplyFramer, check_identity_answer,
    check_protocol_number, check_protocol_number_after_no_data, check_set_reply, is_searching,
    optional_answer, query_answer,
};
use opencardev_link::{FunctionalMessageLink, FunctionalReply, FunctionalResponder};

use super::command::{BusRequest, Command, Header, MAX_REQUEST_BYTES, squash};
use super::profile::elm327_capabilities;
use super::reply::request_messages;

/// The highest 11-bit CAN ID.
const MAX_STANDARD_ID: u32 = 0x7FF;

/// Bytes of CAN ID in front of each message, as in the J2534 ISO 15765 layout.
const ID_BYTES: usize = 4;

/// The longest any one reply may be waited for, whatever the caller asks.
const MAX_REPLY_WAIT: Duration = Duration::from_secs(60);

/// The refusal for a request made while the previous reply is still queued.
const PENDING: CoreError = CoreError::Unsupported {
    capability: "a second ELM327 request while a reply is still queued",
};

/// How long the transport waits. None of the defaults is a measured value; the reply
/// wait matches the shared `Elm327Link`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elm327Timing {
    /// How long one command may take. The first request makes the ELM327 search for
    /// the protocol, which takes seconds, so this is well above an ECU's P2.
    pub reply_wait: Duration,
    /// The reply wait for the header restore on disconnect, which must not hang on a
    /// dead stream.
    pub restore_wait: Duration,
    /// How long the line must stay silent, after a prompt, for a drain to end.
    pub quiet: Duration,
    /// The longest a drain may take before the link is reported as out of sync.
    pub resync_limit: Duration,
}

impl Default for Elm327Timing {
    fn default() -> Self {
        Self {
            reply_wait: Duration::from_secs(8),
            restore_wait: Duration::from_millis(500),
            quiet: Duration::from_millis(200),
            resync_limit: Duration::from_secs(2),
        }
    }
}

/// The open bus. Only the transmit ID is needed: replies are returned for every ID.
#[derive(Debug, Clone, Copy)]
struct Connection {
    transmit_id: u32,
}

/// An ELM327 exposed through the core [`Transport`] port and [`FunctionalMessageLink`].
///
/// Dropping the transport disconnects it, so a changed header is restored even when
/// the session is dropped on an error path.
pub struct Elm327Transport<S: ByteStream> {
    stream: S,
    framer: ReplyFramer,
    capabilities: Capabilities,
    timing: Elm327Timing,
    connection: Option<Connection>,
    /// The messages of the last reply, not yet received.
    pending: VecDeque<Frame>,
    /// The header the adapter is known to hold; `None` when unknown.
    header: Option<u32>,
    /// A header other than 0x7DF may be set in the adapter.
    dirty: bool,
    /// A late answer may still be on its way; drain before the next write.
    desynced: bool,
    /// The stream reported a disconnect; nothing more is written.
    lost: bool,
    /// `ATDPN` has read 6 after a completed exchange (ECU data or `NO DATA`) on this
    /// connection; no later exchange queries it again.
    protocol_verified: bool,
    /// The protocol check failed on this connection; every later request gets this.
    protocol_refused: Option<CoreError>,
    /// The `ATI` answer of this link, once it has passed `check_identity_answer`.
    /// `ATI` is sent once per link: by the port open (`open_elm327_port`, which hands
    /// the answer to `identified`) or, for a stream built with `new`, by the first
    /// `ensure_identity`. Every path that writes setup or a request goes through
    /// `ensure_identity`, so none can run without this being set.
    identity: Option<String>,
    /// The origin of `Frame::timestamp_ms`.
    epoch: Instant,
}

impl<S: ByteStream> Elm327Transport<S> {
    pub fn new(stream: S) -> Self {
        Self::with_timing(stream, Elm327Timing::default())
    }

    pub fn with_timing(stream: S, timing: Elm327Timing) -> Self {
        Self {
            stream,
            framer: ReplyFramer::default(),
            capabilities: elm327_capabilities(),
            timing,
            connection: None,
            pending: VecDeque::new(),
            header: None,
            dirty: false,
            desynced: false,
            lost: false,
            protocol_verified: false,
            protocol_refused: None,
            identity: None,
            epoch: Instant::now(),
        }
    }

    /// A transport over a port whose `ATI` was already answered and checked at open
    /// (`open_elm327_port`), so this link sends no second `ATI`. The answer is checked
    /// again here without a write; one that fails the check is not trusted, and the
    /// first `connect` or `identify` then sends `ATI` and checks the reply itself.
    pub fn identified(stream: S, version: String) -> Self {
        let mut transport = Self::new(stream);
        if check_identity_answer(Some(&version)).is_ok() {
            transport.identity = Some(version);
        }
        transport
    }

    /// Read-only identity queries: `ATI` (sent only if this link has not yet), then
    /// `AT@1`, `ATDP`, `ATDPN` and `ATRV`.
    /// `ATI` must name an ELM327 before the others are written. The others are
    /// optional and `None` when not answered. `ATDPN` is reported as read: before a
    /// successful exchange `0` or `A0` means AUTO has not searched yet, and it is not
    /// checked here. `ATRV` is the adapter's raw text, not a battery verdict.
    pub fn identify(&mut self) -> Result<AdapterInfo, CoreError> {
        let version = self.ensure_identity()?;
        Ok(AdapterInfo {
            version,
            device_description: optional_answer(self.query(&Command::DeviceDescription))?,
            protocol: optional_answer(self.query(&Command::DescribeProtocol))?,
            protocol_number: optional_answer(self.query(&Command::DescribeProtocolNumber))?,
            battery_volts: optional_answer(self.query(&Command::ReadVoltage))?,
        })
    }

    /// The one place `ATI` is sent and checked on this link. Returns the cached answer
    /// when the link already has one, so `ATI` goes out once per link. A failed check
    /// caches nothing: the next call sends `ATI` again, and no setup write follows a
    /// failure because the caller propagates the error. A reconnect over a new stream
    /// is a new link with its own check.
    fn ensure_identity(&mut self) -> Result<String, CoreError> {
        if let Some(version) = &self.identity {
            return Ok(version.clone());
        }
        let answer = self.query(&Command::Identify)?;
        check_identity_answer(answer.as_deref())?;
        let version = answer.unwrap_or_default();
        self.identity = Some(version.clone());
        Ok(version)
    }

    /// The first reply line that is not `OK`, as sent.
    fn raw_query(&mut self, command: &Command) -> Result<Option<String>, CoreError> {
        let wait = self.timing.reply_wait;
        Ok(self
            .exec(command, wait)?
            .into_iter()
            .find(|line| line != "OK"))
    }

    /// As `raw_query`, with `NO DATA` and adapter status lines read as no answer.
    fn query(&mut self, command: &Command) -> Result<Option<String>, CoreError> {
        Ok(query_answer(self.raw_query(command)?))
    }

    /// Sends one adapter setting and requires `OK`.
    fn set(&mut self, command: &Command) -> Result<(), CoreError> {
        let wait = self.timing.reply_wait;
        let lines = self.exec(command, wait)?;
        check_set_reply(&lines, &command.encode())
    }

    /// Writes one command and returns its reply lines, without the echo and
    /// `SEARCHING...`.
    fn exec(&mut self, command: &Command, wait: Duration) -> Result<Vec<String>, CoreError> {
        Ok(self
            .exec_searching(command, wait)?
            .into_iter()
            .filter(|line| !is_searching(line))
            .collect())
    }

    /// As `exec`, with `SEARCHING...` kept, so a bus request can tell a `?` after a
    /// search from a bare one. The only path to `ByteStream::write` apart from the
    /// resync CR.
    fn exec_searching(
        &mut self,
        command: &Command,
        wait: Duration,
    ) -> Result<Vec<String>, CoreError> {
        if self.lost {
            return Err(disconnected());
        }
        let text = command.encode();
        // The encoding must parse back to the same command, so nothing outside the
        // allow-list grammar is ever written, even through a bug in `encode`.
        if Command::parse(&text)? != *command {
            return Err(CoreError::Protocol {
                what: "ELM327 command encoding left the allow-list",
            });
        }
        if self.desynced {
            self.resync()?;
        }
        self.framer.clear();
        // Bytes dropped before this command cannot belong to its reply.
        let _ = self.stream.take_dropped_bytes();
        if let Command::SetHeader(header) = command {
            // Recorded before the write: a write reported as failed (a flush error
            // after the bytes were taken, say) may still have reached the adapter, so
            // it may hold this header whatever the stream or the answer says. Only an
            // `OK` (or a refusal) settles it; see `point_header`.
            self.header = None;
            self.dirty |= header.id() != FUNCTIONAL_ID;
        }
        if let Err(error) = self.stream.write(format!("{text}\r").as_bytes()) {
            self.note(&error);
            return Err(error);
        }
        self.read_reply(&text, wait)
    }

    /// Records what a failed stream call means for the link.
    fn note(&mut self, error: &CoreError) {
        if matches!(
            error,
            CoreError::Transport {
                reason: TransportReason::Disconnected
            }
        ) {
            self.lost = true;
        } else {
            self.desynced = true;
        }
    }

    /// Waits for the next `>` and returns the reply's lines, minus the echo of
    /// `echo`.
    fn read_reply(&mut self, echo: &str, wait: Duration) -> Result<Vec<String>, CoreError> {
        let echo = squash(echo);
        let start = Instant::now();
        loop {
            let elapsed = start.elapsed();
            if elapsed >= wait {
                self.desynced = true;
                return Err(CoreError::Timeout);
            }
            let received = match self.stream.read(wait - elapsed) {
                Ok(received) => received,
                Err(error) => {
                    self.note(&error);
                    return Err(error);
                }
            };
            // A drop means the reply may be partial, so it is an error even if a
            // complete-looking reply follows.
            if self.stream.take_dropped_bytes() > 0 {
                self.framer.clear();
                self.desynced = true;
                return Err(CoreError::Transport {
                    reason: TransportReason::Other,
                });
            }
            if let Some(bytes) = received {
                self.framer.push(&bytes);
            }
            if let Some(lines) = self.framer.next_reply() {
                return Ok(lines
                    .into_iter()
                    .filter(|line| squash(line) != echo)
                    .collect());
            }
        }
    }

    /// Brings the link back to a known prompt after a timeout or lost bytes. Ends when
    /// a `>` was the last thing received and the line has then been quiet for
    /// `quiet`; fails if that does not happen within `resync_limit`.
    fn resync(&mut self) -> Result<(), CoreError> {
        self.framer.clear();
        let _ = self.stream.take_dropped_bytes();
        // The bare CR documented in the module text: never as a command, only here.
        if let Err(error) = self.stream.write(b"\r") {
            self.note(&error);
            return Err(error);
        }
        let start = Instant::now();
        let mut last_byte = start;
        let mut at_prompt = false;
        while start.elapsed() < self.timing.resync_limit {
            let received = match self.stream.read(self.timing.quiet) {
                Ok(received) => received,
                Err(error) => {
                    self.note(&error);
                    return Err(error);
                }
            };
            // Everything here is discarded, so a drop needs no more than resetting.
            let _ = self.stream.take_dropped_bytes();
            match received {
                Some(bytes) if !bytes.is_empty() => {
                    if let Some(&last) = bytes.iter().rev().find(|b| !b.is_ascii_whitespace()) {
                        at_prompt = last == b'>';
                    }
                    last_byte = Instant::now();
                }
                _ if at_prompt && last_byte.elapsed() >= self.timing.quiet => {
                    self.framer.clear();
                    self.desynced = false;
                    return Ok(());
                }
                _ => {}
            }
        }
        Err(CoreError::Protocol {
            what: "ELM327 did not resynchronise after a timeout or lost bytes",
        })
    }

    /// Points the adapter at `header` and records the result. `OK` settles the
    /// header; a refusal (`?`) leaves the adapter as it was; any other failure leaves
    /// it unknown, and dirty if the header was not 0x7DF.
    fn point_header(&mut self, header: Header) -> Result<(), CoreError> {
        let before = (self.header, self.dirty);
        match self.set(&Command::SetHeader(header)) {
            Ok(()) => {
                self.header = Some(header.id());
                self.dirty = header.id() != FUNCTIONAL_ID;
                Ok(())
            }
            Err(error @ CoreError::Adapter { .. }) => {
                (self.header, self.dirty) = before;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// One request and its messages, as (CAN ID, message). The allow-list check comes
    /// before the header, so a refused request writes nothing at all.
    fn exchange(
        &mut self,
        id: u32,
        payload: &[u8],
        wait: Duration,
    ) -> Result<Vec<(u32, Vec<u8>)>, CoreError> {
        if let Some(error) = &self.protocol_refused {
            return Err(error.clone());
        }
        let request = Command::Request(BusRequest::new(payload)?);
        let header = Header::new(id)?;
        if self.header != Some(id) {
            self.point_header(header)?;
        }
        let lines = self.exec_searching(&request, wait.min(MAX_REPLY_WAIT))?;
        let messages = request_messages(&lines)?;
        // Also after `NO DATA`, so a bus on another protocol is not read as silence.
        if !self.protocol_verified {
            self.verify_protocol(!messages.is_empty())?;
        }
        Ok(messages)
    }

    /// The `ATDPN` check, after every completed exchange until 6 has been read once.
    /// After ECU data anything but 6 refuses; after `NO DATA`, `0` or `A0` is "not yet
    /// detected" and is checked again next time (see
    /// [`check_protocol_number_after_no_data`]). A refusal covers the reply and every
    /// later request on this connection, naming the protocol AUTO reached in the
    /// adapter's own `ATDP` words.
    fn verify_protocol(&mut self, brought_data: bool) -> Result<(), CoreError> {
        let number = self.raw_query(&Command::DescribeProtocolNumber)?;
        let check = if brought_data {
            check_protocol_number(number.as_deref(), true)
        } else {
            check_protocol_number_after_no_data(number.as_deref())
        };
        match check {
            ProtocolCheck::Verified => {
                self.protocol_verified = true;
                Ok(())
            }
            ProtocolCheck::NotYetDetected => Ok(()),
            ProtocolCheck::Mismatch => {
                let described = self.raw_query(&Command::DescribeProtocol).ok().flatten();
                let error = CoreError::Adapter {
                    code: 0,
                    description: format!(
                        "ELM327 protocol {} ({}) is not ISO 15765-4 CAN 11/500 (6); refused",
                        number.as_deref().unwrap_or("not reported"),
                        described.as_deref().unwrap_or("ATDP not reported"),
                    ),
                };
                self.protocol_refused = Some(error.clone());
                Err(error)
            }
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl<S: ByteStream> Transport for Elm327Transport<S> {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn connect(&mut self, bus: &Bus) -> Result<(), CoreError> {
        if self.connection.is_some() {
            return Err(CoreError::Unsupported {
                capability: "a second channel on one transport",
            });
        }
        // The session checks first, but the transport must not trust its caller to
        // have done so (AD-7). Everything up to the identity query writes nothing.
        self.capabilities.check(bus)?;
        let Bus::IsoTp { addressing, .. } = *bus else {
            return Err(CoreError::Unsupported {
                capability: bus.kind().name(),
            });
        };
        if addressing.id_width != CanIdWidth::Bits11 {
            return Err(CoreError::Unsupported {
                capability: "29-bit CAN IDs on ELM327",
            });
        }
        if addressing.extended.is_some() {
            return Err(CoreError::Unsupported {
                capability: "ISO-TP extended addressing on ELM327",
            });
        }
        self.ensure_identity()?;
        for command in [Command::EchoOff, Command::HeadersOn, Command::SpacesOn] {
            self.set(&command)?;
        }
        self.header = None;
        self.pending.clear();
        self.protocol_verified = false;
        self.protocol_refused = None;
        self.connection = Some(Connection {
            transmit_id: addressing.transmit_id,
        });
        Ok(())
    }

    fn disconnect(&mut self) {
        // Runs from `Drop`, so it never fails and never waits long: the restore uses
        // the short restore wait, and a lost stream is not written to at all.
        let was_connected = self.connection.take().is_some();
        self.pending.clear();
        self.protocol_verified = false;
        self.protocol_refused = None;
        if !was_connected || !self.dirty || self.lost {
            return;
        }
        let saved = self.timing;
        self.timing.reply_wait = saved.restore_wait;
        self.timing.resync_limit = saved.resync_limit.min(saved.restore_wait);
        self.timing.quiet = saved.quiet.min(saved.restore_wait);
        if let Ok(header) = Header::new(FUNCTIONAL_ID) {
            // Best effort. If it fails the adapter may keep the ECU header until it
            // is power cycled (ATSH is volatile); the next connect sets the header
            // again before its first request.
            let _ = self.point_header(header);
        }
        self.timing = saved;
        self.header = None;
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        let connection = self.connection.ok_or(CoreError::SessionClosed)?;
        if !self.pending.is_empty() {
            return Err(PENDING);
        }
        let (id, payload) = split_message(bytes, connection.transmit_id)?;
        let wait = self.timing.reply_wait;
        let messages = self.exchange(id, payload, wait)?;
        // ELM327 replies carry no adapter timestamp, so this is host time since the
        // transport was made, the same for every message of one reply.
        let timestamp_ms = self.now_ms();
        for (id, message) in messages {
            self.pending.push_back(Frame {
                timestamp_ms,
                bytes: id.to_be_bytes().into_iter().chain(message).collect(),
                echo: false,
                error_indication: false,
                buffer_overflow: false,
                padding_error: false,
            });
        }
        Ok(())
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Frame>, CoreError> {
        if self.connection.is_none() {
            return Err(CoreError::SessionClosed);
        }
        if let Some(frame) = self.pending.pop_front() {
            return Ok(Some(frame));
        }
        // Nothing is owed. An ELM327 sends nothing unasked, so bytes arriving now are
        // a late answer: they are discarded, and the next command drains first.
        let start = Instant::now();
        loop {
            let elapsed = start.elapsed();
            if elapsed >= timeout {
                return Ok(None);
            }
            match self.stream.read(timeout - elapsed) {
                Ok(Some(bytes)) if !bytes.is_empty() => self.desynced = true,
                Ok(_) => {}
                Err(error) => {
                    self.note(&error);
                    return Err(error);
                }
            }
            if self.stream.take_dropped_bytes() > 0 {
                self.desynced = true;
            }
        }
    }
}

impl<S: ByteStream> FunctionalMessageLink for Elm327Transport<S> {
    fn request_functional(
        &mut self,
        functional_id: u32,
        payload: &[u8],
        responders: &[FunctionalResponder],
        timeout: Duration,
    ) -> Result<Vec<FunctionalReply>, CoreError> {
        if self.connection.is_none() {
            return Err(CoreError::SessionClosed);
        }
        if functional_id != FUNCTIONAL_ID {
            return Err(CoreError::Unsupported {
                capability: "ELM327 functional ID other than 0x7DF",
            });
        }
        if !self.pending.is_empty() {
            return Err(PENDING);
        }
        // The caller's timeout is a floor on the wait, never a cut of the protocol
        // search the first request triggers.
        let wait = self.timing.reply_wait.max(timeout);
        let messages = self.exchange(FUNCTIONAL_ID, payload, wait)?;
        let mut replies: Vec<FunctionalReply> = Vec::new();
        for (id, message) in messages {
            // Other IDs, and later messages of an ECU already answered, are ignored.
            if responders.iter().any(|r| r.response_id == id)
                && !replies.iter().any(|reply| reply.id == id)
            {
                replies.push(FunctionalReply {
                    id,
                    payload: Ok(message),
                });
            }
        }
        Ok(replies)
    }
}

impl<S: ByteStream> Drop for Elm327Transport<S> {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn disconnected() -> CoreError {
    CoreError::Transport {
        reason: TransportReason::Disconnected,
    }
}

/// Splits an outgoing message into its CAN ID and request, and checks both before any
/// byte is written: at least one request byte, an 11-bit ID that is the configured
/// transmit ID or 0x7DF, and no more than one single frame of request.
fn split_message(bytes: &[u8], transmit_id: u32) -> Result<(u32, &[u8]), CoreError> {
    let (id, payload) = bytes
        .split_first_chunk::<ID_BYTES>()
        .ok_or_else(too_short)?;
    if payload.is_empty() {
        return Err(too_short());
    }
    let id = u32::from_be_bytes(*id);
    if id > MAX_STANDARD_ID {
        return Err(CoreError::InvalidArgument {
            what: "ELM327 supports 11-bit CAN IDs only",
        });
    }
    if id != transmit_id && id != FUNCTIONAL_ID {
        return Err(CoreError::InvalidArgument {
            what: "CAN ID is neither the connected transmit ID nor 0x7DF",
        });
    }
    if payload.len() > MAX_REQUEST_BYTES {
        return Err(CoreError::Unsupported {
            capability: "ELM327 requests longer than one ISO-TP single frame",
        });
    }
    Ok((id, payload))
}

fn too_short() -> CoreError {
    CoreError::InvalidArgument {
        what: "ELM327 message needs a 4-byte CAN ID and at least one request byte",
    }
}

#[cfg(test)]
mod tests {
    use opencardev_core::{IsoTpAddressing, Session};

    use super::*;
    use crate::elm327::testing::ScriptedStream;

    // All replies below are hand-written ELM327 text in the shape the adapter sends;
    // none is captured from a device. Every test here is SIMULATED evidence.

    const TIMING: Elm327Timing = Elm327Timing {
        reply_wait: Duration::from_millis(100),
        restore_wait: Duration::from_millis(50),
        quiet: Duration::from_millis(5),
        resync_limit: Duration::from_millis(100),
    };

    /// ATI, ATE0, ATH1, ATS1.
    const CONNECT_WRITES: usize = 4;
    const OK: &str = "OK\r\r>";
    const A6: &str = "A6\r\r>";
    const NO_DATA: &str = "NO DATA\r\r>";
    const DID_REQUEST: [u8; 7] = [0x00, 0x00, 0x07, 0xE0, 0x22, 0xF1, 0x90];
    const DID_REPLY: &str = "7E8 06 62 F1 90 41 42 43 \r\r>";
    const DID_REPLY_2: &str = "7E8 06 62 F1 90 51 52 53 \r\r>";
    /// The data after the DID echo in `DID_REPLY` and `DID_REPLY_2`.
    const FIRST: [u8; 3] = [0x41, 0x42, 0x43];
    const SECOND: [u8; 3] = [0x51, 0x52, 0x53];
    const TWO_ECUS: &str =
        "SEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r7E9 06 41 00 98 18 00 01 \r\r>";

    fn iso_tp(receive_id: u32, transmit_id: u32) -> Bus {
        Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id,
                transmit_id,
                extended: None,
            },
        }
    }

    /// A stream that answers the four connect commands.
    fn adapter() -> ScriptedStream {
        ScriptedStream::new()
            .then("ATI\rELM327 v2.3\r\r>")
            .then("ATE0\rOK\r\r>")
            .then(OK)
            .then(OK)
    }

    fn transport(stream: &ScriptedStream) -> Elm327Transport<ScriptedStream> {
        Elm327Transport::with_timing(stream.clone(), TIMING)
    }

    fn connected(stream: &ScriptedStream) -> Elm327Transport<ScriptedStream> {
        let mut transport = transport(stream);
        transport.connect(&iso_tp(0x7E8, 0x7E0)).expect("connect");
        transport
    }

    fn after_connect(stream: &ScriptedStream) -> Vec<String> {
        stream.written()[CONNECT_WRITES..].to_vec()
    }

    fn did_frame(data: &[u8]) -> Vec<u8> {
        [0x00, 0x00, 0x07, 0xE8, 0x62, 0xF1, 0x90]
            .into_iter()
            .chain(data.iter().copied())
            .collect()
    }

    fn received(transport: &mut Elm327Transport<ScriptedStream>) -> Option<Vec<u8>> {
        transport
            .receive(Duration::ZERO)
            .expect("receive")
            .map(|frame| frame.bytes)
    }

    /// SIMULATED. AD-7: buses outside the profile never reach the stream.
    #[test]
    fn an_unsupported_bus_is_refused_before_any_write() {
        let stream = adapter();
        let mut transport = transport(&stream);
        for bus in [
            Bus::RawCan {
                id_width: CanIdWidth::Bits11,
                bitrate_bps: 500_000,
            },
            Bus::J1850Vpw,
            Bus::J1850Pwm,
            Bus::Iso9141 {
                bitrate_bps: 10_400,
                lines: opencardev_core::KLines::KOnly,
                checksum: true,
            },
            Bus::IsoTp {
                bitrate_bps: 250_000,
                addressing: IsoTpAddressing {
                    id_width: CanIdWidth::Bits11,
                    receive_id: 0x7E8,
                    transmit_id: 0x7E0,
                    extended: None,
                },
            },
        ] {
            assert!(
                matches!(transport.connect(&bus), Err(CoreError::Unsupported { .. })),
                "{bus:?}"
            );
        }
        assert!(stream.written().is_empty());
    }

    /// SIMULATED.
    #[test]
    fn a_29_bit_or_extended_bus_is_refused_before_any_write() {
        let stream = adapter();
        let mut transport = transport(&stream);
        let wide = Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits29,
                receive_id: 0x18DA_F110,
                transmit_id: 0x18DA_10F1,
                extended: None,
            },
        };
        let extended = Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id: 0x7E8,
                transmit_id: 0x7E0,
                extended: Some(opencardev_core::ExtendedAddress {
                    receive: 0xF1,
                    transmit: 0x10,
                }),
            },
        };
        assert_eq!(
            transport.connect(&wide),
            Err(CoreError::Unsupported {
                capability: "29-bit CAN IDs on ELM327",
            })
        );
        assert_eq!(
            transport.connect(&extended),
            Err(CoreError::Unsupported {
                capability: "ISO-TP extended addressing on ELM327",
            })
        );
        assert!(stream.written().is_empty());
    }

    /// SIMULATED. Identity first: ATI, then only the three setup commands.
    #[test]
    fn connect_sends_ati_first_then_only_echo_headers_and_spaces() {
        let stream = adapter();
        let _transport = connected(&stream);
        assert_eq!(
            stream.written(),
            vec!["ATI\r", "ATE0\r", "ATH1\r", "ATS1\r"]
        );
    }

    /// SIMULATED. A port that answers ATI with anything but ELM327 gets nothing else.
    #[test]
    fn a_port_that_is_not_an_elm327_receives_only_ati() {
        for reply in ["ATI\r?\r\r>", "OBDLink MX\r\r>", "NO DATA\r\r>", "OK\r\r>"] {
            let stream = ScriptedStream::new().then(reply);
            let mut transport = transport(&stream);
            assert_eq!(
                transport.connect(&iso_tp(0x7E8, 0x7E0)),
                Err(CoreError::Protocol {
                    what: "the port did not identify as an ELM327",
                }),
                "{reply:?}"
            );
            assert_eq!(stream.written(), vec!["ATI\r"]);
            assert_eq!(transport.send(&DID_REQUEST), Err(CoreError::SessionClosed));
        }
    }

    /// SIMULATED. A console port that never prompts: one ATI, then a timeout.
    #[test]
    fn a_silent_port_times_out_after_ati_alone() {
        let stream = ScriptedStream::new().then("");
        let mut transport = transport(&stream);
        assert_eq!(
            transport.connect(&iso_tp(0x7E8, 0x7E0)),
            Err(CoreError::Timeout)
        );
        assert_eq!(stream.written(), vec!["ATI\r"]);
    }

    /// SIMULATED.
    #[test]
    fn a_refused_setup_command_fails_the_connect_and_names_the_command() {
        let stream = ScriptedStream::new()
            .then("ATI\rELM327 v2.3\r\r>")
            .then("ATE0\rOK\r\r>")
            .then("?\r\r>");
        let mut transport = transport(&stream);
        assert_eq!(
            transport.connect(&iso_tp(0x7E8, 0x7E0)),
            Err(CoreError::Adapter {
                code: 0,
                description: "? after ATH1".to_owned(),
            })
        );
        assert_eq!(stream.written(), vec!["ATI\r", "ATE0\r", "ATH1\r"]);
        assert_eq!(transport.send(&DID_REQUEST), Err(CoreError::SessionClosed));
    }

    /// SIMULATED.
    #[test]
    fn a_second_connect_is_refused_without_writing() {
        let stream = adapter();
        let mut transport = connected(&stream);
        assert!(matches!(
            transport.connect(&iso_tp(0x7E8, 0x7E0)),
            Err(CoreError::Unsupported { .. })
        ));
        assert_eq!(stream.written().len(), CONNECT_WRITES);
    }

    /// SIMULATED.
    #[test]
    fn send_and_receive_before_connect_report_a_closed_session() {
        let stream = adapter();
        let mut transport = transport(&stream);
        assert_eq!(transport.send(&DID_REQUEST), Err(CoreError::SessionClosed));
        assert_eq!(
            transport.receive(Duration::ZERO),
            Err(CoreError::SessionClosed)
        );
        assert!(stream.written().is_empty());
    }

    /// SIMULATED. A session opens over the transport; a refused bus never connects.
    #[test]
    fn a_session_opens_over_the_transport_and_refuses_an_unsupported_bus() {
        let stream = adapter();
        assert!(Session::open(transport(&stream), iso_tp(0x7E8, 0x7E0)).is_ok());

        let refused = adapter();
        let result = Session::open(
            transport(&refused),
            Bus::RawCan {
                id_width: CanIdWidth::Bits11,
                bitrate_bps: 500_000,
            },
        );
        assert!(matches!(result, Err(CoreError::Unsupported { .. })));
        assert!(refused.written().is_empty());
    }

    /// SIMULATED.
    #[test]
    fn receive_without_send_returns_none_after_the_timeout() {
        let stream = adapter();
        let mut transport = connected(&stream);
        let start = Instant::now();
        assert_eq!(transport.receive(Duration::from_millis(30)), Ok(None));
        assert!(start.elapsed() >= Duration::from_millis(30));
        assert!(after_connect(&stream).is_empty());
    }

    /// SIMULATED. One pending reply: the second send is refused and writes nothing.
    #[test]
    fn a_second_send_is_refused_while_a_reply_is_queued_and_receive_returns_the_first() {
        let stream = adapter().then(OK).then(DID_REPLY).then(A6);
        let mut transport = connected(&stream);
        transport.send(&DID_REQUEST).expect("send");
        let written = stream.written().len();

        assert_eq!(transport.send(&DID_REQUEST), Err(PENDING));
        assert_eq!(stream.written().len(), written);
        assert_eq!(received(&mut transport), Some(did_frame(&FIRST)));
        assert_eq!(received(&mut transport), None);
    }

    /// SIMULATED. Frame layout: the 4-byte big-endian ID, then the whole message.
    #[test]
    fn several_ecu_replies_become_distinct_frames_with_their_own_ids() {
        let stream = adapter().then(OK).then(TWO_ECUS).then(A6);
        let mut transport = connected(&stream);
        transport
            .send(&[0x00, 0x00, 0x07, 0xDF, 0x01, 0x00])
            .expect("send");

        let first = transport
            .receive(Duration::ZERO)
            .expect("receive")
            .expect("frame");
        assert_eq!(
            first.bytes,
            vec![0x00, 0x00, 0x07, 0xE8, 0x41, 0x00, 0xBE, 0x3E, 0xA8, 0x13]
        );
        assert!(!first.echo && !first.error_indication);
        assert_eq!(
            received(&mut transport),
            Some(vec![
                0x00, 0x00, 0x07, 0xE9, 0x41, 0x00, 0x98, 0x18, 0x00, 0x01
            ])
        );
        assert_eq!(received(&mut transport), None);
        let written = after_connect(&stream);
        assert_eq!(written, vec!["ATSH7DF\r", "0100\r", "ATDPN\r"]);
    }

    /// SIMULATED.
    #[test]
    fn the_first_request_sets_the_header_and_later_ones_reuse_it() {
        let stream = adapter()
            .then(OK)
            .then(DID_REPLY)
            .then(A6)
            .then(DID_REPLY_2);
        let mut transport = connected(&stream);
        transport.send(&DID_REQUEST).expect("first send");
        assert_eq!(received(&mut transport), Some(did_frame(&FIRST)));
        transport.send(&DID_REQUEST).expect("second send");
        assert_eq!(received(&mut transport), Some(did_frame(&SECOND)));
        assert_eq!(
            after_connect(&stream),
            vec!["ATSH7E0\r", "22F190\r", "ATDPN\r", "22F190\r"]
        );
    }

    /// SIMULATED. The adapter sends ISO-TP frames; the transport returns one message.
    #[test]
    fn a_multi_frame_reply_is_reassembled_into_one_frame() {
        let vin = "7E8 10 14 49 02 01 31 47 31 \r7E8 21 4A 43 35 34 34 34 52 \r\
                   7E8 22 37 32 35 32 33 36 37 \r\r>";
        let stream = adapter().then(OK).then(vin).then(A6);
        let mut transport = connected(&stream);
        transport
            .send(&[0x00, 0x00, 0x07, 0xDF, 0x09, 0x02])
            .expect("send");
        let mut expected = vec![0x00, 0x00, 0x07, 0xE8, 0x49, 0x02, 0x01];
        expected.extend_from_slice(b"1G1JC5444R7252367");
        assert_eq!(received(&mut transport), Some(expected));
        assert_eq!(received(&mut transport), None);
    }

    /// SIMULATED. NO DATA on protocol 6 is silence: `Ok`, nothing queued, and the
    /// protocol is checked once and then not again.
    #[test]
    fn no_data_queues_nothing_and_checks_the_protocol_once() {
        let stream = adapter().then(OK).then(NO_DATA).then(A6).then(NO_DATA);
        let mut transport = connected(&stream);
        transport.send(&DID_REQUEST).expect("send");
        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        transport.send(&DID_REQUEST).expect("second send");
        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        assert_eq!(
            after_connect(&stream),
            vec!["ATSH7E0\r", "22F190\r", "ATDPN\r", "22F190\r"]
        );
    }

    /// SIMULATED. F2: NO DATA on another protocol (hand-written `A2`, J1850 VPW in the
    /// ELM327 numbering) is refused with the ATDP text, not read as no ECU, and later
    /// requests are refused without writing. Covers `send` and `request_functional`.
    #[test]
    fn no_data_on_another_protocol_is_refused_not_read_as_silence() {
        let stream = adapter()
            .then(OK)
            .then(NO_DATA)
            .then("A2\r\r>")
            .then("AUTO, SAE J1850 VPW\r\r>");
        let mut transport = connected(&stream);
        let Err(CoreError::Adapter {
            code: 0,
            description,
        }) = transport.send(&DID_REQUEST)
        else {
            panic!("expected a protocol refusal");
        };
        assert!(description.contains("A2"), "{description}");
        assert!(description.contains("AUTO, SAE J1850 VPW"), "{description}");
        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        let written = stream.written().len();
        assert!(matches!(
            transport.send(&DID_REQUEST),
            Err(CoreError::Adapter { .. })
        ));
        assert_eq!(stream.written().len(), written);

        let stream = adapter()
            .then(OK)
            .then("SEARCHING...\rNO DATA\r\r>")
            .then("A2\r\r>")
            .then("AUTO, SAE J1850 VPW\r\r>");
        let mut transport = connected(&stream);
        let wait = TIMING.reply_wait;
        let got =
            transport.request_functional(FUNCTIONAL_ID, &[0x01, 0x00], &all_responders(), wait);
        assert!(matches!(got, Err(CoreError::Adapter { .. })), "{got:?}");
        assert_eq!(
            after_connect(&stream),
            vec!["ATSH7DF\r", "0100\r", "ATDPN\r", "ATDP\r"]
        );
    }

    /// SIMULATED.
    #[test]
    fn echo_searching_and_bus_init_lines_are_not_data() {
        let reply = "22F190\rSEARCHING...\rBUS INIT: ...OK\r7E8 06 62 F1 90 41 42 43 \r\r>";
        let stream = adapter().then(OK).then(reply).then(A6);
        let mut transport = connected(&stream);
        transport.send(&DID_REQUEST).expect("send");
        assert_eq!(received(&mut transport), Some(did_frame(&FIRST)));
        assert_eq!(received(&mut transport), None);
    }

    /// SIMULATED. Each status line is an adapter error carrying the line. `?` after
    /// `SEARCHING...` is the no-ECU-reply case, tested on its own below.
    #[test]
    fn each_adapter_status_line_is_an_error() {
        for line in [
            "UNABLE TO CONNECT",
            "CAN ERROR",
            "BUS BUSY",
            "BUFFER FULL",
            "STOPPED",
            "<DATA ERROR",
            "ACT ALERT",
            "LV RESET",
            "BUS INIT: ...ERROR",
        ] {
            let stream = adapter()
                .then(OK)
                .then(&format!("SEARCHING...\r{line}\r\r>"));
            let mut transport = connected(&stream);
            assert_eq!(
                transport.send(&DID_REQUEST),
                Err(CoreError::Adapter {
                    code: 0,
                    description: line.to_owned(),
                }),
                "{line}"
            );
            assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        }
    }

    /// SIMULATED. Rule 6 boundaries, all refused before any write.
    #[test]
    fn request_length_is_checked_before_any_write() {
        let stream = adapter().then(OK).then(NO_DATA).then(A6);
        let mut transport = connected(&stream);
        for bytes in [&[][..], &[0x00][..], &[0x00, 0x00, 0x07, 0xE0][..]] {
            assert!(
                matches!(
                    transport.send(bytes),
                    Err(CoreError::InvalidArgument { .. })
                ),
                "{bytes:02X?}"
            );
        }
        // Mode 01 with six PIDs is seven request bytes; one more PID makes eight.
        let mut seven: Vec<u8> = vec![0x00, 0x00, 0x07, 0xE0, 0x01, 0x00, 0x20];
        seven.extend_from_slice(&[0x40, 0x60, 0x80, 0xA0]);
        let mut eight = seven.clone();
        eight.push(0xC0);
        let result = transport.send(&eight);
        assert!(matches!(result, Err(CoreError::Unsupported { .. })));
        assert!(after_connect(&stream).is_empty());

        // Seven request bytes is the longest single frame, and is sent.
        transport.send(&seven).expect("seven bytes");
        let written = after_connect(&stream);
        assert_eq!(written, vec!["ATSH7E0\r", "010020406080A0\r", "ATDPN\r"]);
    }

    /// SIMULATED. 0x7FF is the top of 11 bits; 0x800 is refused before any write.
    #[test]
    fn ids_0x7ff_and_0x800_are_handled() {
        let stream = adapter().then(OK).then(NO_DATA).then(A6);
        let mut transport = transport(&stream);
        transport.connect(&iso_tp(0x7E8, 0x7FF)).expect("connect");
        assert!(matches!(
            transport.send(&[0x00, 0x00, 0x08, 0x00, 0x3E, 0x00]),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(after_connect(&stream).is_empty());
        transport
            .send(&[0x00, 0x00, 0x07, 0xFF, 0x3E, 0x00])
            .expect("send to 0x7FF");
        assert_eq!(
            after_connect(&stream),
            vec!["ATSH7FF\r", "3E00\r", "ATDPN\r"]
        );

        let wide = adapter();
        let mut refused = Elm327Transport::with_timing(wide.clone(), TIMING);
        assert!(matches!(
            refused.connect(&iso_tp(0x7E8, 0x800)),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(wide.written().is_empty());
    }

    /// SIMULATED.
    #[test]
    fn an_id_other_than_the_transmit_id_or_0x7df_is_refused() {
        let stream = adapter();
        let mut transport = connected(&stream);
        assert!(matches!(
            transport.send(&[0x00, 0x00, 0x07, 0xE1, 0x3E, 0x00]),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(after_connect(&stream).is_empty());
    }

    /// SIMULATED. A garbled, cut or 29-bit line is a protocol error, never data.
    #[test]
    fn odd_or_malformed_hex_in_a_reply_is_a_protocol_error() {
        for line in [
            "7E8 06 62 F1 9",
            "7E8 6 62 F1 90",
            "7E8 06 62 F1 G0",
            "7E8 +1 62",
            "7E8 06 62 F1 90 41 42 4",
            "7E 06 62 F1 90",
            "800 03 62 F1 90",
            "18DAF110 03 62 F1 90",
            "18 DA F1 10 03 62 F1 90",
            "7E8",
            "OK",
            "7E8 06 62 F1",
            "7E8 10 14 62 F1 90 01 02 03",
        ] {
            let stream = adapter().then(OK).then(&format!("{line}\r\r>"));
            let mut transport = connected(&stream);
            let result = transport.send(&DID_REQUEST);
            assert!(matches!(result, Err(CoreError::Protocol { .. })), "{line}");
            assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        }
    }

    /// SIMULATED. Rule 1: every refused AT command, in several spellings, is refused
    /// on the one write path and nothing reaches the stream.
    #[test]
    fn refused_at_commands_never_reach_the_stream() {
        let stream = adapter();
        let mut transport = connected(&stream);
        for text in [
            "ATD",
            "AT D",
            "at d",
            "ATZ",
            "AT Z",
            "ATWS",
            "ATSP6",
            "AT SP 0",
            "ATSP00",
            "ATTP6",
            "AT TP A6",
            "ATPP0CSV01",
            "ATPPS",
            "ATAL",
            "AT AL",
            "ATCRA7E8",
            "AT CRA 7E8",
            "ATCRA",
            "ATAR",
            "ATSD01",
            "ATCV1250",
            "ATBRD08",
            "ATPC",
            "ATMA",
            "AT PROGV",
            "ATPROGV1",
            "PROGV",
            "PROG V",
            "AT VIF PASSTHRU",
            "ATVIFSLCAN",
            "VIF",
            "V I F",
            "ATSH18DAF110",
            "ATSH800",
            "STDI",
            "ATE1",
            "ATH0",
            "ATS0",
            "ATIB96",
            "ATDPNX",
        ] {
            let result = Command::parse(text)
                .and_then(|command| transport.exec(&command, TIMING.reply_wait));
            assert!(result.is_err(), "{text}");
        }
        assert!(after_connect(&stream).is_empty());
    }

    /// SIMULATED. Rule 1: refused bus requests and malformed hex, through the text path
    /// and through `send`, never reach the stream.
    #[test]
    fn refused_bus_requests_never_reach_the_stream() {
        let stream = adapter();
        let mut transport = connected(&stream);
        for text in [
            "04", "0 4", "0600", "0801", "1101", "14FFFFFF", "2701", "2EF19000", "310100FF",
            "34004400", "3601", "37", "8502", "280301", "2F010003", "1002", "1 0 0 2", "1081",
            "3E01", "3E80", "1904FF", "1906", "22", "22F1", "", " ", "\r", "010", "22F19",
        ] {
            let result = Command::parse(text)
                .and_then(|command| transport.exec(&command, TIMING.reply_wait));
            assert!(result.is_err(), "{text:?}");
        }
        for payload in [
            &[0x04][..],
            &[0x11, 0x01][..],
            &[0x14, 0xFF, 0xFF, 0xFF][..],
            &[0x27, 0x01][..],
            &[0x2E, 0xF1, 0x90, 0x00][..],
            &[0x31, 0x01, 0xFF, 0x00][..],
            &[0x34, 0x00, 0x44][..],
            &[0x36, 0x01][..],
            &[0x37][..],
            &[0x85, 0x02][..],
            &[0x28, 0x03, 0x01][..],
            &[0x2F, 0x01, 0x00, 0x03][..],
            &[0x10, 0x02][..],
            &[0x3E, 0x01][..],
            &[0x19, 0x04, 0x01, 0x02, 0x03][..],
        ] {
            let mut bytes = vec![0x00, 0x00, 0x07, 0xE0];
            bytes.extend_from_slice(payload);
            assert!(transport.send(&bytes).is_err(), "{payload:02X?}");
        }
        let responders = [FunctionalResponder {
            response_id: 0x7E8,
            flow_control_id: 0x7E0,
        }];
        let wait = TIMING.reply_wait;
        let refused = transport.request_functional(FUNCTIONAL_ID, &[0x04], &responders, wait);
        assert!(refused.is_err());
        assert!(after_connect(&stream).is_empty());
    }

    /// SIMULATED. Rule 3: ATDPN other than 6 after a successful exchange refuses the
    /// reply, names the ATDP text, and refuses later requests without writing.
    #[test]
    fn a_protocol_other_than_6_after_success_is_refused_with_the_atdp_text() {
        for number in ["A7", "3", "?", "0", "A0"] {
            let stream = adapter()
                .then(OK)
                .then(DID_REPLY)
                .then(&format!("{number}\r\r>"))
                .then("AUTO, ISO 15765-4 (CAN 29/500)\r\r>");
            let mut transport = connected(&stream);
            let Err(CoreError::Adapter {
                code: 0,
                description,
            }) = transport.send(&DID_REQUEST)
            else {
                panic!("{number}: expected a protocol refusal");
            };
            assert!(description.contains(number), "{description}");
            assert!(
                description.contains("AUTO, ISO 15765-4 (CAN 29/500)"),
                "{description}"
            );
            assert_eq!(transport.receive(Duration::ZERO), Ok(None));

            let written = stream.written().len();
            assert!(matches!(
                transport.send(&DID_REQUEST),
                Err(CoreError::Adapter { .. })
            ));
            assert_eq!(stream.written().len(), written);
        }
    }

    /// SIMULATED. Rule 3: `0` before any success, and `0` after a NO DATA exchange, is
    /// "not yet detected"; the check runs after every completed exchange until 6 is
    /// read, and then not again.
    #[test]
    fn a_late_a6_after_a_no_data_exchange_is_accepted() {
        let stream = adapter()
            .then("OpenDiag\r\r>")
            .then("AUTO\r\r>")
            .then("0\r\r>")
            .then("0.3V\r\r>")
            .then(OK)
            .then(NO_DATA)
            .then("0\r\r>")
            .then(DID_REPLY)
            .then(A6)
            .then(DID_REPLY_2);
        let mut transport = connected(&stream);
        let info = transport.identify().expect("identify");
        assert_eq!(info.protocol_number.as_deref(), Some("0"));
        assert_eq!(info.battery_volts.as_deref(), Some("0.3V"));

        transport.send(&DID_REQUEST).expect("no data");
        assert_eq!(received(&mut transport), None);
        transport.send(&DID_REQUEST).expect("first data");
        assert_eq!(received(&mut transport), Some(did_frame(&FIRST)));
        transport.send(&DID_REQUEST).expect("second data");
        assert_eq!(received(&mut transport), Some(did_frame(&SECOND)));

        let checks = after_connect(&stream)
            .iter()
            .filter(|w| *w == "ATDPN\r")
            .count();
        // One from identify, one after the NO DATA, one after the first data.
        assert_eq!(checks, 3);
    }

    /// SIMULATED. Rule 4: a reply that arrives after its command timed out is drained,
    /// not read as the next command's answer.
    #[test]
    fn a_late_reply_after_a_timeout_is_not_read_as_the_next_answer() {
        let stream = adapter()
            .then(OK)
            // The request times out.
            .then("")
            // The idle adapter repeats the request on the bare CR.
            .then(DID_REPLY)
            .then(DID_REPLY_2)
            .then(A6);
        let mut transport = connected(&stream);
        assert_eq!(transport.send(&DID_REQUEST), Err(CoreError::Timeout));
        // The late answer turns up between the two calls.
        stream.arrive(DID_REPLY);

        transport.send(&DID_REQUEST).expect("send after resync");
        assert_eq!(received(&mut transport), Some(did_frame(&SECOND)));
        assert_eq!(received(&mut transport), None);
        assert_eq!(
            after_connect(&stream),
            vec!["ATSH7E0\r", "22F190\r", "\r", "22F190\r", "ATDPN\r"]
        );
    }

    const PROMPT_ONLY: &str = "\r\r>";

    /// SIMULATED. An optional query that times out is `None`, not an error. The timeout
    /// marks the link desynced, so the next query is preceded by a bare CR.
    #[test]
    fn identify_leaves_out_an_optional_query_that_times_out() {
        let stream = adapter()
            .then("")
            .then(PROMPT_ONLY)
            .then("ISO 15765-4 (CAN 11/500)\r\r>")
            .then(A6)
            .then("12.6V\r\r>");
        let mut transport = connected(&stream);
        let info = transport.identify().expect("identify");
        assert_eq!(info.version, "ELM327 v2.3");
        assert_eq!(info.device_description, None);
        assert_eq!(info.protocol.as_deref(), Some("ISO 15765-4 (CAN 11/500)"));
        assert_eq!(info.protocol_number.as_deref(), Some("A6"));
        assert_eq!(info.battery_volts.as_deref(), Some("12.6V"));
        assert_eq!(
            after_connect(&stream),
            vec!["AT@1\r", "\r", "ATDP\r", "ATDPN\r", "ATRV\r"]
        );
    }

    /// SIMULATED. Every optional query silent, a prompt after each bare CR: all `None`.
    #[test]
    fn identify_with_every_optional_query_silent_returns_four_nones() {
        let stream = adapter()
            .then("")
            .then(PROMPT_ONLY)
            .then("")
            .then(PROMPT_ONLY)
            .then("")
            .then(PROMPT_ONLY)
            .then("");
        let mut transport = connected(&stream);
        let info = transport.identify().expect("identify");
        assert_eq!(info.version, "ELM327 v2.3");
        assert_eq!(info.device_description, None);
        assert_eq!(info.protocol, None);
        assert_eq!(info.protocol_number, None);
        assert_eq!(info.battery_volts, None);
        assert_eq!(
            after_connect(&stream),
            vec!["AT@1\r", "\r", "ATDP\r", "\r", "ATDPN\r", "\r", "ATRV\r"]
        );
    }

    /// SIMULATED. A silent `AT@1` followed by a drain that finds no prompt is a dead
    /// link: `identify` still fails, by name, and writes nothing after the CR.
    #[test]
    fn identify_fails_when_the_drain_after_a_silent_query_finds_no_prompt() {
        let stream = adapter().then("").then("");
        let mut transport = connected(&stream);
        assert_eq!(
            transport.identify(),
            Err(CoreError::Protocol {
                what: "ELM327 did not resynchronise after a timeout or lost bytes",
            })
        );
        assert_eq!(after_connect(&stream), vec!["AT@1\r", "\r"]);
    }

    /// SIMULATED. Only a timeout is rescued: a stream failure on an optional query
    /// still fails `identify`, and nothing more is written.
    #[test]
    fn identify_still_fails_on_a_stream_error_in_an_optional_query() {
        let disconnected = CoreError::Transport {
            reason: TransportReason::Disconnected,
        };
        let stream = adapter();
        // Writes 0-3 are the connect (ATI included), 4 is AT@1.
        stream.fail_write_at(4, disconnected.clone());
        let mut transport = connected(&stream);
        assert_eq!(transport.identify(), Err(disconnected));
        assert_eq!(after_connect(&stream), vec!["AT@1\r"]);
    }

    /// SIMULATED. On a link with no `ATI` yet, a silent `ATI` is a timeout from
    /// `identify`, with `ATI` alone sent. (Old: `identify` after `connect` sent a second
    /// `ATI` and timed out on it; connect already holds the answer now.)
    #[test]
    fn identify_with_a_silent_ati_times_out() {
        let stream = ScriptedStream::new().then("");
        let mut transport = transport(&stream);
        assert_eq!(transport.identify(), Err(CoreError::Timeout));
        assert_eq!(stream.written(), vec!["ATI\r"]);
    }

    /// SIMULATED. `ATI` goes out once per link: connect then identify (twice) writes
    /// it once, and a port opened with its answer (`identified`) writes none.
    #[test]
    fn ati_is_sent_exactly_once_across_open_connect_and_identify() {
        let mut stream = adapter();
        for _ in 0..2 {
            stream = stream
                .then("ELM\r\r>")
                .then("AUTO\r\r>")
                .then("0\r\r>")
                .then("12.6V\r\r>");
        }
        let mut transport = connected(&stream);
        transport.identify().expect("first identify");
        transport.identify().expect("second identify");
        let ati =
            |stream: &ScriptedStream| stream.written().iter().filter(|w| *w == "ATI\r").count();
        assert_eq!(ati(&stream), 1);
        assert_eq!(stream.written()[0], "ATI\r");

        // Open already answered ATI: connect and identify write no ATI at all.
        let stream = ScriptedStream::new()
            .then("ATE0\rOK\r\r>")
            .then(OK)
            .then(OK)
            .then("ELM\r\r>")
            .then("AUTO\r\r>")
            .then("0\r\r>")
            .then("12.6V\r\r>");
        let mut transport = Elm327Transport::identified(stream.clone(), "ELM327 v2.3".to_owned());
        transport.connect(&iso_tp(0x7E8, 0x7E0)).expect("connect");
        assert_eq!(
            transport.identify().map(|i| i.version).ok().as_deref(),
            Some("ELM327 v2.3")
        );
        assert_eq!(ati(&stream), 0);
        assert_eq!(stream.written()[..3], ["ATE0\r", "ATH1\r", "ATS1\r"]);
    }

    /// SIMULATED. An open-time answer that is not an ELM327 is not trusted: the link
    /// sends `ATI`, and a non-ELM327 reply still stops before any setup write.
    #[test]
    fn an_identified_port_with_a_bad_answer_is_checked_again_before_setup() {
        let stream = ScriptedStream::new().then("OBDLink MX\r\r>");
        let mut transport = Elm327Transport::identified(stream.clone(), "OBDLink MX".to_owned());
        assert_eq!(
            transport.connect(&iso_tp(0x7E8, 0x7E0)),
            Err(CoreError::Protocol {
                what: "the port did not identify as an ELM327",
            })
        );
        assert_eq!(stream.written(), vec!["ATI\r"]);
    }

    /// SIMULATED. Rule 4: dropped bytes fail the exchange and the next call drains first.
    #[test]
    fn dropped_bytes_fail_the_exchange_and_the_next_call_drains_first() {
        let stream = adapter()
            .then(OK)
            .then(DID_REPLY)
            .then(STOPPED_PROMPT)
            .then(DID_REPLY_2)
            .then(A6);
        // Write 5 is the request: ATI, ATE0, ATH1, ATS1, ATSH7E0, then 22F190.
        stream.drop_after_write(5, 3);
        let mut transport = connected(&stream);
        assert_eq!(
            transport.send(&DID_REQUEST),
            Err(CoreError::Transport {
                reason: TransportReason::Other,
            })
        );
        transport.send(&DID_REQUEST).expect("send after resync");
        assert_eq!(received(&mut transport), Some(did_frame(&SECOND)));
        assert_eq!(
            after_connect(&stream),
            vec!["ATSH7E0\r", "22F190\r", "\r", "22F190\r", "ATDPN\r"]
        );
    }

    const STOPPED_PROMPT: &str = "STOPPED\r\r>";

    /// SIMULATED. Rule 4: a drain that finds no prompt fails the next call by name and
    /// writes nothing after the CR.
    #[test]
    fn a_failed_drain_fails_the_next_call_with_a_named_error() {
        let stream = adapter().then(OK).then("").then("");
        let mut transport = connected(&stream);
        assert_eq!(transport.send(&DID_REQUEST), Err(CoreError::Timeout));
        assert_eq!(
            transport.send(&DID_REQUEST),
            Err(CoreError::Protocol {
                what: "ELM327 did not resynchronise after a timeout or lost bytes",
            })
        );
        assert_eq!(after_connect(&stream), vec!["ATSH7E0\r", "22F190\r", "\r"]);
    }

    /// SIMULATED. Rule 4: bytes that arrive with nothing owed mark the link, and the
    /// next command drains first.
    #[test]
    fn bytes_arriving_unasked_are_drained_before_the_next_command() {
        let stream = adapter().then(OK).then(OK).then(DID_REPLY).then(A6);
        let mut transport = connected(&stream);
        stream.arrive("7E8 03 41 0D 00 \r\r>");
        assert_eq!(transport.receive(Duration::from_millis(20)), Ok(None));
        transport.send(&DID_REQUEST).expect("send");
        assert_eq!(received(&mut transport), Some(did_frame(&FIRST)));
        assert_eq!(
            after_connect(&stream),
            vec!["\r", "ATSH7E0\r", "22F190\r", "ATDPN\r"]
        );
    }

    /// SIMULATED. Rule 5: nothing changed, nothing written.
    #[test]
    fn disconnect_with_no_header_change_writes_nothing() {
        let stream = adapter().then(OK).then(TWO_ECUS).then(A6);
        let mut transport = connected(&stream);
        transport.disconnect();
        assert!(after_connect(&stream).is_empty());

        let stream = adapter().then(OK).then(TWO_ECUS).then(A6);
        let mut transport = connected(&stream);
        transport
            .send(&[0x00, 0x00, 0x07, 0xDF, 0x01, 0x00])
            .expect("send");
        let written = stream.written().len();
        transport.disconnect();
        drop(transport);
        assert_eq!(stream.written().len(), written);
    }

    /// SIMULATED. Rule 5: an ECU header is put back to 0x7DF, once.
    #[test]
    fn disconnect_restores_the_functional_header_only_when_dirty() {
        let stream = adapter().then(OK).then(DID_REPLY).then(A6).then(OK);
        let mut transport = connected(&stream);
        transport.send(&DID_REQUEST).expect("send");
        transport.disconnect();
        assert_eq!(
            stream.written().last().map(String::as_str),
            Some("ATSH7DF\r")
        );
        let written = stream.written().len();
        drop(transport);
        assert_eq!(stream.written().len(), written);
    }

    /// SIMULATED. Rule 5: a refused ATSH changed nothing, so there is nothing to restore.
    #[test]
    fn a_refused_header_leaves_nothing_to_restore() {
        let stream = adapter().then("?\r\r>");
        let mut transport = connected(&stream);
        assert_eq!(
            transport.send(&DID_REQUEST),
            Err(CoreError::Adapter {
                code: 0,
                description: "? after ATSH7E0".to_owned(),
            })
        );
        transport.disconnect();
        assert_eq!(after_connect(&stream), vec!["ATSH7E0\r"]);
    }

    /// SIMULATED. Rule 5: after the stream reports a disconnect, disconnect writes
    /// nothing and returns at once.
    #[test]
    fn disconnect_after_a_disconnected_error_does_not_hang_or_write() {
        let stream = adapter().then(OK).then(DID_REPLY).then(A6);
        let mut transport = connected(&stream);
        transport.send(&DID_REQUEST).expect("send");
        assert!(received(&mut transport).is_some());
        stream.fail_writes(disconnected());
        assert_eq!(transport.send(&DID_REQUEST), Err(disconnected()));

        let written = stream.written().len();
        let start = Instant::now();
        transport.disconnect();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(stream.written().len(), written);
        // Later calls fail the same way without writing.
        assert_eq!(transport.identify(), Err(disconnected()));
    }

    /// SIMULATED. Rule 5: a restore the adapter never answers is bounded by the
    /// restore wait and does not panic.
    #[test]
    fn a_silent_restore_is_bounded() {
        let stream = adapter().then(OK).then(DID_REPLY).then(A6).then("");
        let mut transport = connected(&stream);
        transport.send(&DID_REQUEST).expect("send");
        let start = Instant::now();
        transport.disconnect();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(
            stream.written().last().map(String::as_str),
            Some("ATSH7DF\r")
        );
    }

    /// SIMULATED.
    #[test]
    fn request_functional_uses_0x7df_only_and_keeps_the_listed_responders() {
        let stream = adapter().then(OK).then(TWO_ECUS).then(A6);
        let mut transport = connected(&stream);
        let responders = [FunctionalResponder {
            response_id: 0x7E8,
            flow_control_id: 0x7E0,
        }];
        let wait = TIMING.reply_wait;
        let refused = transport.request_functional(0x7E0, &[0x01, 0x00], &responders, wait);
        assert!(matches!(refused, Err(CoreError::Unsupported { .. })));
        assert!(after_connect(&stream).is_empty());

        let got = transport.request_functional(FUNCTIONAL_ID, &[0x01, 0x00], &responders, wait);
        assert_eq!(
            got,
            Ok(vec![FunctionalReply {
                id: 0x7E8,
                payload: Ok(vec![0x41, 0x00, 0xBE, 0x3E, 0xA8, 0x13]),
            }])
        );
        // The replies were consumed by the call, not queued for `receive`.
        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
    }

    fn all_responders() -> Vec<FunctionalResponder> {
        (0..8)
            .map(|n| FunctionalResponder {
                response_id: 0x7E8 + n,
                flow_control_id: 0x7E0 + n,
            })
            .collect()
    }

    /// SIMULATED. The bench reply shape of step 6 (`SEARCHING...`, then `?`), written
    /// by hand: a functional request and a bus request both return the named
    /// `NO_ECU_REPLY`, not the adapter's refusal, with nothing queued and no `ATDPN`.
    #[test]
    fn searching_then_question_mark_is_the_no_ecu_reply() {
        let no_ecu = CoreError::Protocol {
            what: crate::elm327::NO_ECU_REPLY,
        };
        let stream = adapter().then(OK).then("SEARCHING...\r?\r\r>");
        let mut transport = connected(&stream);
        let wait = TIMING.reply_wait;
        let got =
            transport.request_functional(FUNCTIONAL_ID, &[0x01, 0x00], &all_responders(), wait);
        assert_eq!(got, Err(no_ecu.clone()));
        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        assert_eq!(after_connect(&stream), vec!["ATSH7DF\r", "0100\r"]);

        let stream = adapter().then(OK).then("22F190\rSEARCHING...\r?\r\r>");
        let mut transport = connected(&stream);
        assert_eq!(transport.send(&DID_REQUEST), Err(no_ecu));
        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        assert_eq!(after_connect(&stream), vec!["ATSH7E0\r", "22F190\r"]);
    }

    /// SIMULATED. A `?` with no `SEARCHING...` before it is still the adapter's
    /// refusal, for a functional request and a bus request.
    #[test]
    fn a_bare_question_mark_is_still_an_adapter_error() {
        let refused = CoreError::Adapter {
            code: 0,
            description: "?".to_owned(),
        };
        let stream = adapter().then(OK).then("?\r\r>");
        let mut transport = connected(&stream);
        let wait = TIMING.reply_wait;
        let got =
            transport.request_functional(FUNCTIONAL_ID, &[0x01, 0x00], &all_responders(), wait);
        assert_eq!(got, Err(refused.clone()));

        let stream = adapter().then(OK).then("?\r\r>");
        let mut transport = connected(&stream);
        assert_eq!(transport.send(&DID_REQUEST), Err(refused));
        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
    }

    /// SIMULATED. `SEARCHING...` then `NO DATA` on protocol 6 is still no frames: `Ok`
    /// and empty, after the protocol check.
    #[test]
    fn searching_then_no_data_is_still_no_frames() {
        let stream = adapter()
            .then(OK)
            .then("SEARCHING...\rNO DATA\r\r>")
            .then(A6);
        let mut transport = connected(&stream);
        let wait = TIMING.reply_wait;
        let got =
            transport.request_functional(FUNCTIONAL_ID, &[0x01, 0x00], &all_responders(), wait);
        assert_eq!(got, Ok(Vec::new()));
        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        assert_eq!(
            after_connect(&stream),
            vec!["ATSH7DF\r", "0100\r", "ATDPN\r"]
        );
    }

    /// SIMULATED. F1: the ATSH write is reported as failed (as after a flush error
    /// with the bytes already taken), so the adapter may hold the new header. The
    /// header is unknown and dirty, and disconnect restores 0x7DF after the resync.
    #[test]
    fn a_failed_header_write_still_marks_the_header_dirty_for_restore() {
        // ATSH7E0 fails; the resync CR then gets a prompt, and the restore gets OK.
        let stream = adapter().then(">").then(OK);
        stream.fail_write_at(
            CONNECT_WRITES,
            CoreError::Transport {
                reason: TransportReason::Other,
            },
        );
        let mut transport = connected(&stream);
        assert_eq!(
            transport.send(&DID_REQUEST),
            Err(CoreError::Transport {
                reason: TransportReason::Other,
            })
        );
        transport.disconnect();
        assert_eq!(after_connect(&stream), vec!["ATSH7E0\r", "\r", "ATSH7DF\r"]);
    }

    /// SIMULATED. F1: after a failed ATSH write the header is unknown, so the next
    /// request to the old header (0x7DF here) sets it again instead of reusing it.
    #[test]
    fn a_failed_header_write_makes_the_next_request_set_the_header_again() {
        let stream = adapter()
            .then(OK)
            .then(TWO_ECUS)
            .then(A6)
            // The resync CR after the failed ATSH7E0.
            .then(">")
            .then(OK)
            .then(TWO_ECUS);
        // Writes 4 to 6 are ATSH7DF, 0100, ATDPN; write 7 is ATSH7E0.
        stream.fail_write_at(
            CONNECT_WRITES + 3,
            CoreError::Transport {
                reason: TransportReason::Other,
            },
        );
        let mut transport = connected(&stream);
        let wait = TIMING.reply_wait;
        let responders = all_responders();
        let first = transport.request_functional(FUNCTIONAL_ID, &[0x01, 0x00], &responders, wait);
        assert_eq!(first.map(|replies| replies.len()), Ok(2));
        assert!(transport.send(&DID_REQUEST).is_err());
        let again = transport.request_functional(FUNCTIONAL_ID, &[0x01, 0x00], &responders, wait);
        assert_eq!(again.map(|replies| replies.len()), Ok(2));
        assert_eq!(
            after_connect(&stream),
            vec![
                "ATSH7DF\r",
                "0100\r",
                "ATDPN\r",
                "ATSH7E0\r",
                "\r",
                "ATSH7DF\r",
                "0100\r",
            ]
        );
    }
}
