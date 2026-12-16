// SPDX-License-Identifier: GPL-3.0-only
//! Minimal ELM327 text handling over a `ByteStream`: reply framing at the `>` prompt,
//! echo and `SEARCHING...` removal, a functional mode 01 request, and a read-only
//! ReadDataByIdentifier (0x22) to one ECU. Only what those reads need; this is not the
//! AT command set.
//!
//! Every request first passes the `ATI` identity check (the answer must start with
//! `ELM327`) and the echo, headers and spaces setup, and the link tracks the transmit
//! header it has set, so no caller has to remember to do either.
//!
//! The crate is platform-free (AD-1): it knows nothing of Android, UniFFI, serial ports or
//! USB. The caller supplies the bytes through `ByteStream`.

mod allow_list;
mod protocol;

pub use allow_list::{
    Caution, MAX_COMMAND_LENGTH, MAX_REQUEST_BYTES, TerminalCommand, caution_of,
    check_terminal_command, is_read_only, is_read_only_at_query, squash,
};
pub use protocol::ElmProtocol;

use std::time::{Duration, Instant};

use opencardev_core::{CoreError, TransportReason};
use opencardev_link::{FunctionalMessageLink, FunctionalReply, FunctionalResponder};
use opencardev_services::uds::TesterPresentReply;

/// The 11-bit functional request ID an ELM327 uses by default.
pub const FUNCTIONAL_ID: u32 = 0x7DF;

/// ReadDataByIdentifier. The only service this module sends to a single ECU; the request
/// is built from this constant alone, so no caller can pick another service byte.
const SERVICE_READ_DATA_BY_IDENTIFIER: u8 = 0x22;
const SERVICE_TESTER_PRESENT: u8 = 0x3E;
/// OBD mode 01 (current data), read one PID at a time by `read_pid`.
const SERVICE_OBD_CURRENT_DATA: u8 = 0x01;
/// OBD mode 09 (request vehicle information) and its PID 02, the VIN.
const SERVICE_OBD_VEHICLE_INFO: u8 = 0x09;
const VIN_PID: u8 = 0x02;
/// Mode 01 PID 00 (supported PIDs), the request `find_protocol` lets AUTO search with.
const PROTOCOL_PROBE_REQUEST: &str = "0100";

/// The first byte of a negative response, and the code that asks the tester to wait.
const NEGATIVE_RESPONSE: u8 = 0x7F;
const RESPONSE_PENDING: u8 = 0x78;

/// Response-pending replies accepted before a read times out (as `Timing::default`).
const MAX_PENDING: u32 = 10;

/// The refusal for a port whose `ATI` answer does not start with `ELM327`. The same text
/// the desktop transport uses, so one wording covers both.
pub const NOT_ELM327: &str = "the port did not identify as an ELM327";

/// `ATI` gave no usable answer (`?`, `NO DATA`, nothing but the echo).
const NO_IDENTITY: CoreError = CoreError::Protocol {
    what: "ELM327 did not identify itself",
};

/// The highest 11-bit CAN ID.
const MAX_STANDARD_ID: u32 = 0x7FF;

/// How long one command may take. The first OBD request makes the ELM327 search for
/// the protocol, which takes seconds, so the service's P2 is not enough.
const DEFAULT_REPLY_WAIT: Duration = Duration::from_secs(8);

/// How long the line must stay quiet after a `>` before a resynchronisation is done.
const RESYNC_QUIET: Duration = Duration::from_millis(100);

/// How long a resynchronisation may take before it is reported as a protocol failure.
/// The desktop transport uses the same 2 seconds.
const RESYNC_LIMIT: Duration = Duration::from_secs(2);

/// The byte stream an `Elm327Link` talks over.
///
/// This is not the Android `BytePipe`. A `BytePipe` is `&self`, `Send + Sync` and shared
/// as `Arc<dyn BytePipe>` with Kotlin, and it counts time in `u32` milliseconds. A
/// `ByteStream` is owned by exactly one link: every method takes `&mut self`, so the
/// type system serialises the write, read and drop-count calls of one exchange, and time
/// is a `Duration`. An adapter over a shared pipe converts the timeout once, without
/// overflow, and cannot stop another holder of the same pipe from calling it.
pub trait ByteStream: Send {
    /// Writes all of `bytes` to the adapter.
    fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError>;

    /// Waits up to `timeout` for received bytes. `None` means nothing arrived.
    fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError>;

    /// How many received bytes were dropped since the last call, then resets the count.
    /// The link polls it after every read; a non-zero count fails the exchange. A stream
    /// that cannot drop bytes returns 0.
    fn take_dropped_bytes(&mut self) -> u32;
}

/// A borrowed stream is a stream, so a caller can run one exchange on it (the `ATI` identity check,
/// say) and keep the stream for the next.
impl<S: ByteStream + ?Sized> ByteStream for &mut S {
    fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        (**self).write(bytes)
    }

    fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        (**self).read(timeout)
    }

    fn take_dropped_bytes(&mut self) -> u32 {
        (**self).take_dropped_bytes()
    }
}

/// What an ELM327 reports about itself, from read-only queries. Optional fields are
/// `None` when the adapter did not answer that query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterInfo {
    /// `ATI`, for example `ELM327 v1.5`.
    pub version: String,
    /// `AT@1`, the device description.
    pub device_description: Option<String>,
    /// `ATDP`, the protocol in use, for example `ISO 15765-4 (CAN 11/500)`.
    pub protocol: Option<String>,
    /// `ATDPN`, the protocol number, for example `A6`.
    pub protocol_number: Option<String>,
    /// `ATRV`, the battery voltage the adapter reads, for example `12.6V`.
    pub battery_volts: Option<String>,
}

/// Collects received bytes and cuts them into replies. A reply ends at the `>`
/// prompt; its lines are split on CR or LF, trimmed, and empty lines dropped.
#[derive(Debug, Default)]
pub struct ReplyFramer {
    buffer: Vec<u8>,
}

impl ReplyFramer {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Discards partial data, after a dropped run of bytes or before a new command.
    pub fn clear(&mut self) {
        self.buffer.clear();
    }

    /// The lines of the next complete reply, or `None` until a `>` has arrived.
    pub fn next_reply(&mut self) -> Option<Vec<String>> {
        let end = self.buffer.iter().position(|&b| b == b'>')?;
        let text: Vec<u8> = self.buffer.drain(..=end).collect();
        let text = String::from_utf8_lossy(&text[..end]);
        Some(
            text.split(['\r', '\n'])
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect(),
        )
    }
}

/// What this link knows about the adapter's transmit header and receive filter.
///
/// The link owns its stream, so this is only ever changed by the link's own commands.
/// It is set to `Unknown` before an `ATSH`, `ATCRA` or `ATAR` is attempted, because a
/// write the stream reports as failed may still have reached the adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeaderState {
    /// Not known to be the functional header: a fresh link, or an addressing command
    /// was attempted and the restore has not completed since.
    Unknown,
    /// `ATAR` and `ATSH7DF` both answered `OK` since the last addressing command.
    Functional,
}

/// An ELM327 adapter behind a byte stream.
pub struct Elm327Link<S: ByteStream> {
    stream: S,
    framer: ReplyFramer,
    reply_wait: Duration,
    /// `ATDPN` has answered 6 once on this link; it is not read again.
    protocol_verified: bool,
    /// `ATDPN` named another protocol. Every later bus request on this link fails with
    /// this error before anything is written.
    protocol_refused: Option<CoreError>,
    /// `ATE0`, `ATH1` and `ATS1` have all answered `OK` on this link. The reply parsing
    /// needs headers on and echo off, so no request reaches the bus before this.
    setup_done: bool,
    header: HeaderState,
    /// The `ATI` answer that passed `verify_identity`. The link owns its stream, so the
    /// answer cannot change under it and is read once. A failed `ATI` is not stored.
    identity: Option<String>,
    /// A command timed out or bytes were lost, so the stream may still hold part of an
    /// old reply. The next command resynchronises first (`resync`).
    desynced: bool,
}

impl<S: ByteStream> Elm327Link<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            framer: ReplyFramer::default(),
            reply_wait: DEFAULT_REPLY_WAIT,
            protocol_verified: false,
            protocol_refused: None,
            setup_done: false,
            header: HeaderState::Unknown,
            identity: None,
            desynced: false,
        }
    }

    /// Overrides how long one command may take.
    pub fn with_reply_wait(mut self, wait: Duration) -> Self {
        self.reply_wait = wait;
        self
    }

    /// The `ATI` identity check, then echo off, headers on (to learn which ECU answered)
    /// and spaces on (`ensure_setup`), then the addressing every functional request
    /// assumes (`restore_functional`). Each setting must answer `OK`. A port that does
    /// not identify as an ELM327 is refused with `ATI` the only byte sent.
    ///
    /// `ATAR` and `ATSH7DF` put back automatic receive filtering and the functional
    /// request ID. Another client may have changed the addressing before this one, so
    /// this always sends them, even on a link that believes it is already functional.
    /// The bus paths do not depend on it: every request runs the same setup itself, and
    /// a functional request sets the header first unless this link has confirmed it.
    /// A failure part way leaves the header unknown and keeps what succeeded; a later
    /// request resumes at the first stage that failed.
    ///
    /// The protocol is not set: as in the desktop transport (D4), the adapter stays on
    /// its AUTO setting, and no `ATSP` or `ATTP` is sent. What AUTO found is checked
    /// instead with `ATDPN` after a bus request (`verify_protocol`), and anything but
    /// ISO 15765-4 CAN 11/500 is refused.
    pub fn initialise(&mut self) -> Result<(), CoreError> {
        self.ensure_setup()?;
        self.restore_functional()
    }

    /// The whole DID read on a link that has not been set up: the IDs are checked first (11-bit
    /// only, so a refused ID writes nothing at all), then `initialise`, then
    /// `read_data_by_identifier`. The Android app and the desktop GUI both read a DID through
    /// this, so they cannot differ in what they check or send.
    pub fn initialise_and_read_did(
        &mut self,
        request_id: u32,
        response_id: u32,
        did: u16,
    ) -> Result<Vec<u8>, CoreError> {
        check_standard_ids(request_id, response_id)?;
        self.initialise()?;
        self.read_data_by_identifier(request_id, response_id, did)
    }

    /// The identity check, then echo off, headers on, spaces on, once per link.
    /// `exchange` parses with headers on and echo off, so a link that has not run this
    /// must not reach the bus, and nothing is written to a port that is not an ELM327
    /// beyond the `ATI`. A failure leaves `setup_done` false and the next call starts
    /// again at `ATE0` (the identity, once passed, is kept).
    fn ensure_setup(&mut self) -> Result<(), CoreError> {
        self.verify_identity()?;
        if !self.setup_done {
            for command in ["ATE0", "ATH1", "ATS1"] {
                self.set(command)?;
            }
            self.setup_done = true;
        }
        Ok(())
    }

    /// Puts the adapter back on automatic receive filtering and the functional request
    /// ID. The only code that sends `ATAR` and `ATSH7DF`. The state is `Unknown` until
    /// both have answered `OK`, so a failure here is not forgotten: the next functional
    /// request tries again.
    fn restore_functional(&mut self) -> Result<(), CoreError> {
        self.header = HeaderState::Unknown;
        self.set("ATAR")?;
        self.set(&format!("ATSH{FUNCTIONAL_ID:03X}"))?;
        self.header = HeaderState::Functional;
        Ok(())
    }

    /// The `ATI` answer is the identity check (`verify_identity`): an answer that does not
    /// start with `ELM327` is refused with `NOT_ELM327`, and a missing or refused one
    /// with "did not identify itself". `AT@1`, `ATDP`, `ATDPN` and `ATRV` are read-only
    /// queries too and optional, because clones and older firmware often leave them out.
    /// None of them changes the adapter's settings or sends anything on the bus. An
    /// optional query that times out or is refused (`?`) is left as `None` and the call
    /// goes on; a transport failure (a closed or broken link) still fails it.
    pub fn identify(&mut self) -> Result<AdapterInfo, CoreError> {
        let version = self.verify_identity()?.to_owned();
        Ok(AdapterInfo {
            version,
            device_description: self.optional_query("AT@1")?,
            protocol: self.optional_query("ATDP")?,
            protocol_number: self.optional_query("ATDPN")?,
            battery_volts: self.optional_query("ATRV")?,
        })
    }

    /// Reads `ATI` once per link and requires the first reply line that is not the echo
    /// and not `OK` to start with `ELM327`, case-sensitively, as the desktop transport
    /// does, so a clone refused there is refused here. Every entry point that writes to
    /// the adapter (`ensure_setup`, which `initialise` and `exchange` call, and
    /// `identify`) goes through this, so none can send more than `ATI` to another device.
    /// A refusal or a failure is not cached: the next call sends `ATI` again.
    pub fn verify_identity(&mut self) -> Result<&str, CoreError> {
        if self.identity.is_none() {
            let version = self.query("ATI")?.ok_or(NO_IDENTITY)?;
            check_identity_answer(Some(&version))?;
            self.identity = Some(version);
        }
        self.identity.as_deref().ok_or(NO_IDENTITY)
    }

    /// `query` for an answer the caller can do without: a timeout becomes `None`. Any
    /// other error (a transport failure, a dropped byte) is still returned.
    fn optional_query(&mut self, command: &str) -> Result<Option<String>, CoreError> {
        optional_answer(self.query(command))
    }

    /// The first reply line of one command, or `None` for a missing, `NO DATA` or error reply.
    fn query(&mut self, command: &str) -> Result<Option<String>, CoreError> {
        Ok(query_answer(self.raw_query(command)?))
    }

    /// The first reply line of one command other than `OK`, as the adapter sent it
    /// (`?` included), or `None` when there is none.
    fn raw_query(&mut self, command: &str) -> Result<Option<String>, CoreError> {
        Ok(self.command(command)?.into_iter().find(|line| line != "OK"))
    }

    /// The `ATDPN` check, the Android twin of the desktop transport's `verify_protocol`
    /// (`crates/transports/src/elm327/transport.rs`). It runs after every completed bus
    /// request until 6 has been read once. `brought_data` says whether the reply held
    /// any ECU frame. After ECU data anything but 6 refuses; after `NO DATA`, `0` or `A0`
    /// (AUTO has not found a protocol yet) is not an error and is checked again on the
    /// next request. A refusal covers that reply and every later request on this link,
    /// and names the protocol AUTO reached in the adapter's own `ATDP` words.
    fn verify_protocol(&mut self, brought_data: bool) -> Result<(), CoreError> {
        if self.protocol_verified {
            return Ok(());
        }
        let number = self.raw_query("ATDPN")?;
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
                let described = self.raw_query("ATDP").ok().flatten();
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

    /// Sends one command and returns the reply lines, without the echo of the command
    /// and without `SEARCHING...`.
    fn command(&mut self, command: &str) -> Result<Vec<String>, CoreError> {
        if self.desynced {
            self.resync()?;
        }
        self.framer.clear();
        // Bytes dropped before this command cannot belong to its reply.
        let _ = self.stream.take_dropped_bytes();
        self.stream.write(format!("{command}\r").as_bytes())?;
        self.read_reply(command)
    }

    /// Brings the stream back to a prompt after a timeout or lost bytes. Sends a bare CR,
    /// the one write that is not a command, as the desktop transport does, and reads
    /// until a `>` is the last thing received and the line has then been quiet for
    /// `RESYNC_QUIET`. Fails if that does not happen within `RESYNC_LIMIT`; the link stays
    /// desynced, so the next command tries again.
    fn resync(&mut self) -> Result<(), CoreError> {
        self.framer.clear();
        let _ = self.stream.take_dropped_bytes();
        self.stream.write(b"\r")?;
        let start = Instant::now();
        let mut at_prompt = false;
        while start.elapsed() < RESYNC_LIMIT {
            match self.stream.read(RESYNC_QUIET)? {
                Some(bytes) => {
                    // Everything here is discarded, so a drop needs only a reset.
                    let _ = self.stream.take_dropped_bytes();
                    if let Some(&last) = bytes.iter().rev().find(|b| !b.is_ascii_whitespace()) {
                        at_prompt = last == b'>';
                    }
                }
                None if at_prompt => {
                    self.desynced = false;
                    return Ok(());
                }
                None => {}
            }
        }
        Err(CoreError::Protocol {
            what: "ELM327 did not resynchronise after a timeout or lost bytes",
        })
    }

    /// Waits for the next reply at the `>` prompt and returns its lines, minus the
    /// echo of `command` and `SEARCHING...`. Writes nothing, so it also collects a
    /// later reply to a command already sent (pass `""` as `command` then).
    fn read_reply(&mut self, command: &str) -> Result<Vec<String>, CoreError> {
        let deadline = Instant::now() + self.reply_wait;
        loop {
            let now = Instant::now();
            if now >= deadline {
                self.desynced = true;
                return Err(CoreError::Timeout);
            }
            let received = self.stream.read(deadline - now)?;
            // A drop means a reply may be partial, so it is an error even if a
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
                let echo = squash(command);
                return Ok(lines
                    .into_iter()
                    .filter(|line| squash(line) != echo && !is_searching(line))
                    .collect());
            }
        }
    }

    /// Sends one adapter setting and requires `OK`.
    fn set(&mut self, command: &str) -> Result<(), CoreError> {
        let lines = self.command(command)?;
        check_set_reply(&lines, command)
    }

    /// The one way a request reaches the bus. The DID read, TesterPresent and the
    /// functional request each call this with their own `spec`; none of them writes to
    /// the bus another way, so none can skip the protocol check or the restore. Once,
    /// in order:
    ///
    /// 1. The IDs are checked (11-bit only), and a protocol refused earlier on this link
    ///    fails the call. Both happen before anything is written.
    /// 2. `ensure_setup`: the `ATI` identity check, then echo off, headers on, spaces on.
    ///    A port that is not an ELM327 is refused with `ATI` the only byte sent. Then, with `spec.target`, the adapter is pointed at that ECU
    ///    with `ATSH` and `ATCRA`; without one, the functional header is set first unless
    ///    this link has confirmed it (`restore_functional`), and the call fails with that
    ///    error, sending nothing on the bus, if it cannot be set.
    /// 3. `request` is written and its reply read, waiting up to `spec.wait`. For a DID
    ///    read, later replies are read while the last one was response-pending.
    /// 4. The protocol check (`verify_protocol`), after the whole exchange, so `ATDPN`
    ///    never cuts into a response-pending wait. After ECU data only 6 passes; after
    ///    `NO DATA` only, `0` or `A0` is "not yet"; anything else is refused. A reply
    ///    holding an adapter error line is not a completed exchange (as on the desktop)
    ///    and is not checked. A refusal covers the reply: it is not parsed.
    /// 5. The replies are parsed as `spec.reply` says.
    /// 6. With `spec.target`, `restore_functional` puts the adapter back, on success and
    ///    on error. A failed restore is reported only when everything before it
    ///    succeeded; either way the header stays unknown, and the next functional
    ///    request retries the restore.
    fn exchange(&mut self, request: &str, spec: &ExchangeSpec<'_>) -> Result<Parsed, CoreError> {
        if let Some((request_id, response_id)) = spec.target {
            check_standard_ids(request_id, response_id)?;
        }
        if let Some(error) = &self.protocol_refused {
            return Err(error.clone());
        }
        self.ensure_setup()?;
        let Some((request_id, response_id)) = spec.target else {
            if self.header != HeaderState::Functional {
                self.restore_functional()?;
            }
            return self.exchange_on_bus(request, spec);
        };
        // A link that has not found the bus yet cannot tell an ECU that ignores this
        // request from a bus with nobody on it: AUTO searches with the first request it is
        // given, and a search that hears nothing says UNABLE TO CONNECT: "tried all of the
        // available protocols, and could not detect a compatible one" (ELM327DSL v2.3
        // p. 93), where NO DATA is no response to a request within the `AT ST` time
        // (p. 92). So the bus is found first, with a request every OBD-II vehicle answers.
        if !self.protocol_verified {
            self.find_protocol()?;
        }
        // Unknown before the first write: that write may reach the adapter even when
        // the stream reports it as failed.
        self.header = HeaderState::Unknown;
        let result = self
            .set(&format!("ATSH{request_id:03X}"))
            .and_then(|()| self.set(&format!("ATCRA{response_id:03X}")))
            .and_then(|()| self.exchange_on_bus(request, spec));
        let restored = self.restore_functional();
        let parsed = result?;
        restored?;
        Ok(parsed)
    }

    /// Lets the adapter's AUTO search find the bus with a functional mode 01 PID 00
    /// request, the supported-PID request every OBD-II vehicle answers, and checks the
    /// protocol it found (`verify_protocol`). Read-only. The reply is not used: only the
    /// adapter's state matters, so the physical request that follows runs on a bus that
    /// is already found, and an ECU that stays silent on it is silent (`Silent`, a
    /// timeout) and not a failed search. An adapter error line, `UNABLE TO CONNECT` for
    /// one, fails the call here, with this request named in the message.
    fn find_protocol(&mut self) -> Result<(), CoreError> {
        let spec = ExchangeSpec {
            target: None,
            reply: ReplyKind::Functional { responders: &[] },
            wait: self.reply_wait,
        };
        self.exchange(PROTOCOL_PROBE_REQUEST, &spec).map(|_| ())
    }

    /// Steps 3 to 5 of `exchange`, which is its only caller.
    fn exchange_on_bus(
        &mut self,
        request: &str,
        spec: &ExchangeSpec<'_>,
    ) -> Result<Parsed, CoreError> {
        let saved = self.reply_wait;
        self.reply_wait = spec.wait;
        let replies = self.collect_replies(request, spec);
        self.reply_wait = saved;
        let replies = replies?;
        let unreadable = replies
            .iter()
            .flatten()
            .any(|line| !is_bus_init(line) && adapter_error(line).is_some());
        if !unreadable {
            self.verify_protocol(replies.iter().any(|lines| has_frames(lines)))?;
        }
        spec.reply
            .parse(&replies, spec.target.map(|(_, response_id)| response_id))
            .map_err(|error| name_request(error, request))
    }

    /// Writes `request` and reads its reply, then, for a DID read, each later reply while
    /// the last one was response-pending (`MAX_PENDING` caps them, as in `scan_service_reply`).
    fn collect_replies(
        &mut self,
        request: &str,
        spec: &ExchangeSpec<'_>,
    ) -> Result<Vec<Vec<String>>, CoreError> {
        let mut replies = vec![self.command(request)?];
        if let (ReplyKind::Service { service, echo }, Some((_, response_id))) =
            (spec.reply, spec.target)
        {
            let mut pending = 0;
            loop {
                let before = pending;
                let last = replies.last().map_or(&[][..], Vec::as_slice);
                let waiting = matches!(
                    scan_service_reply(last, response_id, service, echo, &mut pending),
                    Ok(None)
                ) && pending > before;
                if !waiting {
                    break;
                }
                replies.push(self.read_reply("")?);
            }
        }
        Ok(replies)
    }

    /// Runs one terminal command that `check_terminal_command` allowed, and returns the
    /// reply lines as the terminal shows them (echo and `SEARCHING...` removed). There is
    /// no other way to pass text to the adapter from the terminal: `TerminalCommand` can
    /// only be built by the shared allow-list, so a refused command cannot get here.
    ///
    /// An AT query runs after the `ATI` identity check and sends nothing on the bus; an
    /// `ATI` is answered from that check. A request goes through `exchange` on the
    /// functional header, so it gets the identity check, the echo, headers and spaces
    /// setup, the header state and the `ATDPN` protocol check like every other request.
    pub fn terminal_command(
        &mut self,
        command: &TerminalCommand,
    ) -> Result<Vec<String>, CoreError> {
        if !command.is_request() {
            let identity = self.verify_identity()?.to_owned();
            if command.text() == "ATI" {
                return Ok(vec![identity]);
            }
            return self.command(command.text());
        }
        let spec = ExchangeSpec {
            target: None,
            reply: ReplyKind::Raw,
            wait: self.reply_wait,
        };
        match self.exchange(command.text(), &spec)? {
            Parsed::Lines(lines) => Ok(lines),
            _ => Err(WRONG_PARSE),
        }
    }

    /// Reads one data identifier (service 0x22) from the ECU at `request_id` and returns
    /// the data after the DID echo. Read-only: no session, security, write, clear or
    /// reset service is sent. On a link that has not found the bus, a functional mode 01
    /// PID 00 request goes first (`find_protocol`).
    ///
    /// Only 11-bit CAN IDs (0x000 to 0x7FF) are supported for now; anything larger is
    /// refused with `InvalidArgument` before a byte is written. The adapter is pointed
    /// at the ECU with `ATSH` and `ATCRA`, and afterwards, on success and on error,
    /// put back with `ATAR` and `ATSH 7DF` so later mode 01 queries behave as before
    /// (`exchange`). If that restore itself fails (a dead pipe, for instance) the
    /// failure is reported only when the read succeeded. It is not lost: the header stays
    /// unknown, and the next functional request tries the restore again, sending nothing
    /// on the bus if that fails too. A physical request after it still runs, because it
    /// sets its own addressing.
    pub fn read_data_by_identifier(
        &mut self,
        request_id: u32,
        response_id: u32,
        did: u16,
    ) -> Result<Vec<u8>, CoreError> {
        let echo = did.to_be_bytes();
        self.read_service(
            request_id,
            response_id,
            &read_did_request(did),
            SERVICE_READ_DATA_BY_IDENTIFIER,
            &echo,
        )
    }

    /// Reads one OBD mode 01 PID (current data) from the ECU at `request_id`, physically
    /// addressed, and returns the data after the `41 PID` echo. Read-only: only that one
    /// request is sent. Setup, bus finding, the restore afterwards and the ID rules are those
    /// of `read_data_by_identifier`.
    pub fn read_pid(
        &mut self,
        request_id: u32,
        response_id: u32,
        pid: u8,
    ) -> Result<Vec<u8>, CoreError> {
        self.read_service(
            request_id,
            response_id,
            &[SERVICE_OBD_CURRENT_DATA, pid],
            SERVICE_OBD_CURRENT_DATA,
            &[pid],
        )
    }

    /// Reads the VIN (OBD mode 09 PID 02) from the ECU at `request_id`, physically
    /// addressed, and returns the data after the `49 02` echo. Read-only: only that one
    /// request is sent. Setup, bus finding and the restore afterwards are those of
    /// `read_data_by_identifier`, and so are the ID rules: the caller checks them
    /// (`check_standard_ids`) before the link is set up.
    pub fn read_vin_obd(
        &mut self,
        request_id: u32,
        response_id: u32,
    ) -> Result<Vec<u8>, CoreError> {
        self.read_service(
            request_id,
            response_id,
            &[SERVICE_OBD_VEHICLE_INFO, VIN_PID],
            SERVICE_OBD_VEHICLE_INFO,
            &[VIN_PID],
        )
    }

    /// The one physical read behind every `Service` request: sends `request` to the ECU
    /// and returns the data after `service + 0x40` and `echo`.
    fn read_service(
        &mut self,
        request_id: u32,
        response_id: u32,
        request: &[u8],
        service: u8,
        echo: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        // With ELM327 auto formatting on, the adapter adds the ISO-TP length byte, so
        // the wire carries 03 22 HH LL.
        let request: String = request.iter().map(|b| format!("{b:02X}")).collect();
        let spec = ExchangeSpec {
            target: Some((request_id, response_id)),
            reply: ReplyKind::Service { service, echo },
            wait: self.reply_wait,
        };
        match self.exchange(&request, &spec)? {
            Parsed::Data(data) => Ok(data),
            _ => Err(WRONG_PARSE),
        }
    }

    /// Sends TesterPresent (0x3E 0x00) to the ECU at `request_id` and reports what came
    /// back on `response_id`, sorted as `uds::tester_present_reply` sorts it for any other
    /// link. Read-only: TesterPresent is the only service sent to the ECU, after the mode 01
    /// PID 00 request that finds the bus if this link has not found it (`find_protocol`).
    /// The adapter is restored as in `read_data_by_identifier`.
    pub fn tester_present(
        &mut self,
        request_id: u32,
        response_id: u32,
    ) -> Result<TesterPresentReply, CoreError> {
        let spec = ExchangeSpec {
            target: Some((request_id, response_id)),
            reply: ReplyKind::Presence,
            wait: self.reply_wait,
        };
        match self.exchange(&tester_present_request(), &spec)? {
            Parsed::Presence(reply) => Ok(reply),
            _ => Err(WRONG_PARSE),
        }
    }
}

/// The most ECUs one find-ECUs call may check.
pub const MAX_FIND_ECUS: usize = 32;

/// What checking one candidate ECU found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcuProbe {
    pub request_id: u32,
    pub response_id: u32,
    /// What came back on `response_id`. `Silent` whenever there is a `failure`.
    pub reply: TesterPresentReply,
    /// Why this candidate could not be checked (a timeout, an adapter error, a lost link).
    /// `None` when the check completed, whether or not the ECU answered.
    pub failure: Option<CoreError>,
}

impl EcuProbe {
    /// Whether an ECU is there: it answered or refused the request, and the check completed.
    pub fn responded(&self) -> bool {
        self.failure.is_none() && self.reply.responded()
    }
}

impl<S: ByteStream> Elm327Link<S> {
    /// Sends TesterPresent (0x3E 0x00) to each `(request_id, response_id)` candidate in turn
    /// and reports each. Read-only: TesterPresent is the only service sent to an ECU, after one
    /// mode 01 PID 00 request that finds the bus (`find_protocol`). The list must hold
    /// 1 to `MAX_FIND_ECUS` candidates with 11-bit IDs, and every candidate is checked before
    /// anything is sent, so a refused list writes nothing at all. A silent ECU is a result, not
    /// an error. A failure on one candidate is recorded against it and the next is still
    /// checked, so the answers already gathered are kept; the call itself fails only for a
    /// refused list or a failed adapter setup. The Android app and the desktop GUI both use
    /// this.
    pub fn find_ecus(&mut self, candidates: &[(u32, u32)]) -> Result<Vec<EcuProbe>, CoreError> {
        if candidates.is_empty() || candidates.len() > MAX_FIND_ECUS {
            return Err(CoreError::InvalidArgument {
                what: "find-ECUs takes between 1 and 32 candidates",
            });
        }
        for &(request_id, response_id) in candidates {
            check_standard_ids(request_id, response_id)?;
        }
        self.initialise()?;
        // The bus is found once for the whole list. With nobody on it, every candidate
        // gets that same failure and nothing more is sent, instead of one search each.
        let bus = self.find_protocol();
        let mut probes = Vec::with_capacity(candidates.len());
        for &(request_id, response_id) in candidates {
            // Each check sets its own ATSH and ATCRA first, so a failed restore after one
            // candidate does not leave the next pointed at the wrong ECU.
            let checked = match &bus {
                Ok(()) => self.tester_present(request_id, response_id),
                Err(error) => Err(error.clone()),
            };
            let (reply, failure) = match checked {
                Ok(reply) => (reply, None),
                Err(error) => (TesterPresentReply::Silent, Some(error)),
            };
            probes.push(EcuProbe {
                request_id,
                response_id,
                reply,
                failure,
            });
        }
        Ok(probes)
    }
}

/// What differs between the bus requests `Elm327Link::exchange` sends.
struct ExchangeSpec<'a> {
    /// The ECU's request and response IDs for a physical request (`ATSH`, `ATCRA`, and
    /// the restore afterwards), or `None` for a functional request on the 0x7DF header
    /// (set by `restore_functional` when this link has not confirmed it).
    target: Option<(u32, u32)>,
    /// How the reply is read.
    reply: ReplyKind<'a>,
    /// How long the request may take.
    wait: Duration,
}

/// How `exchange` reads a reply. Whether a negative response counts as an answer is
/// part of the kind: for `Presence` it does (the ECU is there); for `Service` it is
/// the error `NegativeResponse`; for `Functional` it stays in that ECU's payload.
#[derive(Clone, Copy)]
enum ReplyKind<'a> {
    /// A read of one service: ISO-TP messages from the target's response ID, with
    /// response-pending followed, and the data after the echo. The positive reply is
    /// `service + 0x40` then `echo`: the DID for ReadDataByIdentifier (0x22), the PID
    /// for a physical mode 09 read.
    Service { service: u8, echo: &'a [u8] },
    /// TesterPresent: the first decisive message from the target's response ID.
    Presence,
    /// A functional mode 01 request: one single-frame payload per listed responder.
    Functional {
        responders: &'a [FunctionalResponder],
    },
    /// A request the terminal typed, already checked by the allow-list: the reply
    /// lines as the adapter sent them, not parsed. An adapter error line (`?`) or
    /// `NO DATA` is text for the user here, not a failed call.
    Raw,
}

/// What `exchange` returns; one variant per `ReplyKind`.
enum Parsed {
    Data(Vec<u8>),
    Presence(TesterPresentReply),
    Replies(Vec<FunctionalReply>),
    Lines(Vec<String>),
}

/// Returned if `exchange` ever answered with a variant its `ReplyKind` does not make.
/// It cannot happen: each kind's `parse` builds exactly one variant.
const WRONG_PARSE: CoreError = CoreError::Protocol {
    what: "ELM327 exchange parsed the reply as another kind",
};

impl ReplyKind<'_> {
    /// Reads the replies of one exchange. `response_id` is the target's, for a
    /// physical request.
    fn parse(self, replies: &[Vec<String>], response_id: Option<u32>) -> Result<Parsed, CoreError> {
        // A physical kind without a target has no response ID to match; nothing does.
        let response_id = response_id.unwrap_or(u32::MAX);
        match self {
            Self::Service { service, echo } => {
                let mut pending = 0;
                for lines in replies {
                    if let Some(data) =
                        scan_service_reply(lines, response_id, service, echo, &mut pending)?
                    {
                        return Ok(Parsed::Data(data));
                    }
                }
                // Nothing from the ECU, or only other IDs.
                Err(CoreError::Timeout)
            }
            Self::Presence => {
                // Response-pending is not decisive: a later message may still answer.
                let mut pending = false;
                // Lines that are not frames (`SEARCHING...`) are not replies.
                let frames: Vec<String> = data_lines(replies)?
                    .into_iter()
                    .filter(|line| parse_frame_line(line).is_ok())
                    .cloned()
                    .collect();
                let messages = match assemble_messages(&frames, response_id) {
                    Ok(messages) => messages,
                    Err(CoreError::Protocol { what }) => {
                        return Ok(Parsed::Presence(TesterPresentReply::Malformed(what)));
                    }
                    Err(other) => return Err(other),
                };
                for message in messages {
                    match TesterPresentReply::from_message(&message) {
                        Some(TesterPresentReply::Refused(RESPONSE_PENDING)) => pending = true,
                        Some(reply) => return Ok(Parsed::Presence(reply)),
                        None => {}
                    }
                }
                Ok(Parsed::Presence(if pending {
                    TesterPresentReply::Refused(RESPONSE_PENDING)
                } else {
                    TesterPresentReply::Silent
                }))
            }
            Self::Raw => Ok(Parsed::Lines(replies.iter().flatten().cloned().collect())),
            Self::Functional { responders } => {
                let lines: Vec<String> = data_lines(replies)?.into_iter().cloned().collect();
                // The responders that sent a frame, in the order they first did. Frames
                // of other IDs are ignored; each ECU's frames assemble on their own.
                let mut ids: Vec<u32> = Vec::new();
                for line in &lines {
                    let (id, _) = parse_frame_line(line)?;
                    if responders.iter().any(|r| r.response_id == id) && !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                let mut found: Vec<FunctionalReply> = Vec::new();
                for id in ids {
                    // An ECU's first message is its answer; an ECU whose frames do not
                    // assemble is reported with that failure.
                    let payload = assemble_messages(&lines, id)
                        .map(|messages| messages.into_iter().next().unwrap_or_default());
                    found.push(FunctionalReply { id, payload });
                }
                Ok(Parsed::Replies(found))
            }
        }
    }
}

/// The lines of the replies that may hold ECU frames: `NO DATA` and `BUS INIT` are
/// dropped, and the first adapter error line fails the exchange.
fn data_lines(replies: &[Vec<String>]) -> Result<Vec<&String>, CoreError> {
    let mut lines = Vec::new();
    for line in replies.iter().flatten() {
        if line == "NO DATA" || is_bus_init(line) {
            continue;
        }
        if let Some(error) = adapter_error(line) {
            return Err(error);
        }
        lines.push(line);
    }
    Ok(lines)
}

/// The TesterPresent request as the ELM327 expects it: the service byte and the
/// sub-function 0x00. The only builder for this request, and it takes no service argument.
fn tester_present_request() -> String {
    format!("{SERVICE_TESTER_PRESENT:02X}00")
}

/// Refuses CAN IDs that do not fit in 11 bits, before anything is sent.
pub fn check_standard_ids(request_id: u32, response_id: u32) -> Result<(), CoreError> {
    if request_id > MAX_STANDARD_ID || response_id > MAX_STANDARD_ID {
        return Err(CoreError::InvalidArgument {
            what: "ELM327 read supports 11-bit CAN IDs only",
        });
    }
    Ok(())
}

/// The ReadDataByIdentifier request: the service byte, then the DID, big-endian. The
/// only request builder here, and it takes no service argument.
fn read_did_request(did: u16) -> [u8; 3] {
    let [high, low] = did.to_be_bytes();
    [SERVICE_READ_DATA_BY_IDENTIFIER, high, low]
}

/// The ISO-TP messages `response_id` sent in the lines of one reply, in the order they
/// completed; frames from other IDs are ignored, so interleaved replies from two ECUs
/// assemble independently (call it once per ID). A single frame is one message; a first
/// frame and its consecutive frames are one. A first frame that never completes, a
/// consecutive frame without a first frame or out of sequence, and a frame type that is
/// not a data frame are refused. An adapter error line fails the call; `NO DATA` and
/// `BUS INIT` lines are skipped.
fn assemble_messages(lines: &[String], response_id: u32) -> Result<Vec<Vec<u8>>, CoreError> {
    let short = || CoreError::Protocol {
        what: "ELM327 reply frame is shorter than its length",
    };
    // A first frame in progress: total length, bytes so far, next sequence number.
    let mut partial: Option<(usize, Vec<u8>, u8)> = None;
    let mut messages = Vec::new();
    for line in lines {
        if line == "NO DATA" || is_bus_init(line) {
            continue;
        }
        if let Some(error) = adapter_error(line) {
            return Err(error);
        }
        let (id, bytes) = parse_frame_line(line)?;
        if id != response_id {
            continue;
        }
        let (&pci, rest) = bytes.split_first().ok_or_else(short)?;
        let message = match pci >> 4 {
            0 => {
                let length = usize::from(pci & 0x0F);
                if length == 0 || rest.len() < length {
                    return Err(short());
                }
                partial = None;
                Some(rest[..length].to_vec())
            }
            1 => {
                let (&low, data) = rest.split_first().ok_or_else(short)?;
                let total = (usize::from(pci & 0x0F) << 8) | usize::from(low);
                // A first frame is only used for messages that do not fit one frame.
                if total < 8 {
                    return Err(CoreError::Protocol {
                        what: "ELM327 first frame has an impossible length",
                    });
                }
                partial = Some((total, data[..data.len().min(total)].to_vec(), 1));
                None
            }
            2 => {
                let Some((total, buffer, next)) = partial.as_mut() else {
                    return Err(CoreError::Protocol {
                        what: "ELM327 consecutive frame without a first frame",
                    });
                };
                if pci & 0x0F != *next {
                    return Err(CoreError::Protocol {
                        what: "ELM327 consecutive frame out of sequence",
                    });
                }
                // The sequence number wraps from 15 to 0.
                *next = (*next + 1) & 0x0F;
                let room = *total - buffer.len();
                buffer.extend_from_slice(&rest[..rest.len().min(room)]);
                if buffer.len() == *total {
                    partial.take().map(|(_, buffer, _)| buffer)
                } else {
                    None
                }
            }
            _ => {
                return Err(CoreError::Protocol {
                    what: "ELM327 reply has an unexpected frame type",
                });
            }
        };
        if let Some(message) = message {
            messages.push(message);
        }
    }
    if partial.is_some() {
        return Err(short());
    }
    Ok(messages)
}

/// Walks the lines of one reply: assembles the ISO-TP messages from `response_id`
/// (other IDs are ignored) and acts on the first decisive one. `Some` is the data after
/// the echo; `None` means no decisive message, with `pending` raised for each
/// response-pending seen. The positive reply is `service + 0x40` then `echo` (the DID, or
/// the PID of a mode 09 request); a negative response names `service`.
fn scan_service_reply(
    lines: &[String],
    response_id: u32,
    service: u8,
    echo: &[u8],
    pending: &mut u32,
) -> Result<Option<Vec<u8>>, CoreError> {
    for message in assemble_messages(lines, response_id)? {
        match message.as_slice() {
            [NEGATIVE_RESPONSE, named, RESPONSE_PENDING, ..] if *named == service => {
                *pending += 1;
                if *pending > MAX_PENDING {
                    return Err(CoreError::Timeout);
                }
            }
            [NEGATIVE_RESPONSE, named, code, ..] if *named == service => {
                return Err(CoreError::NegativeResponse {
                    service,
                    code: *code,
                });
            }
            // A refusal of some other service is not an answer to this request.
            [NEGATIVE_RESPONSE, ..] => {}
            [first, body @ ..] if *first == service + 0x40 => {
                return match body.strip_prefix(echo) {
                    Some(data) => Ok(Some(data.to_vec())),
                    None => Err(CoreError::Protocol {
                        what: "positive response echo differs from request",
                    }),
                };
            }
            _ => {
                return Err(CoreError::Protocol {
                    what: "positive response has the wrong service byte",
                });
            }
        }
    }
    Ok(None)
}

/// Converts an `ATRV` reply such as `12.6V` to volts. Digits and one decimal point, with
/// an optional trailing `V`; anything else is not converted, so a status line is never
/// read as a number.
pub fn parse_battery_volts(raw: &str) -> Option<f64> {
    let text = raw.trim();
    let digits = text
        .strip_suffix('V')
        .or_else(|| text.strip_suffix('v'))
        .unwrap_or(text)
        .trim_end();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    digits.parse::<f64>().ok()
}

/// The adapter's progress report on a slow bus initialisation, `BUS INIT: ...OK` or
/// `BUS INIT: ...ERROR` (`elm327_at.c` prints it before the reply on a non-CAN protocol).
/// It is not data from an ECU, so the request loops skip it rather than parse it as a
/// header line. A failed init is skipped too: the OpenDIAG firmware sends nothing after
/// it, so the reply reads as silence, not as a failed call. An error line that does
/// follow (`?`, `UNABLE TO CONNECT`) still fails the call.
pub fn is_bus_init(line: &str) -> bool {
    line.starts_with("BUS INIT")
}

/// `SEARCHING...`, which AUTO sends before the reply to its first bus request.
pub fn is_searching(line: &str) -> bool {
    line.starts_with("SEARCHING")
}

/// Whether any line of a reply is an ECU frame, from any CAN ID.
fn has_frames(lines: &[String]) -> bool {
    lines.iter().any(|line| parse_frame_line(line).is_ok())
}

/// What an `ATDPN` reply says about the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolCheck {
    /// AUTO has not searched yet, so the number says nothing about the bus.
    NotYetDetected,
    /// ISO 15765-4 CAN 11/500.
    Verified,
    /// Any other answer after a successful exchange.
    Mismatch,
}

/// Classifies an `ATDPN` reply. On AUTO the adapter answers `0` or `A0` until a
/// search has succeeded, and then `A` plus the protocol it found, so a number is only
/// evidence after a successful exchange. Before one, every answer (and no answer) is
/// "not yet detected", never a mismatch. After one, only [`ElmProtocol::Iso15765Can11Bit500`]
/// (with or without the `A`) is accepted; `0`, another protocol, `?` or no answer is a mismatch.
pub fn check_protocol_number(reply: Option<&str>, after_success: bool) -> ProtocolCheck {
    if !after_success {
        return ProtocolCheck::NotYetDetected;
    }
    match reply.and_then(ElmProtocol::from_reply) {
        Some(ElmProtocol::Iso15765Can11Bit500) => ProtocolCheck::Verified,
        _ => ProtocolCheck::Mismatch,
    }
}

/// Classifies an `ATDPN` reply read after a bus request answered only `NO DATA`.
/// Whether AUTO's search succeeded is then not known, so [`ElmProtocol::Automatic`]
/// (AUTO has not found a protocol) is "not yet detected". Any other answer is read as after a
/// successful exchange: 6 is verified, and another protocol, `?` or no answer is a
/// mismatch, so a bus on the wrong protocol is not taken for silence.
pub fn check_protocol_number_after_no_data(reply: Option<&str>) -> ProtocolCheck {
    if reply.and_then(ElmProtocol::from_reply) == Some(ElmProtocol::Automatic) {
        return ProtocolCheck::NotYetDetected;
    }
    check_protocol_number(reply, true)
}

/// What `ATI` must start with before any setup command is written.
const IDENTITY_PREFIX: &str = "ELM327";

/// The rule for a query the caller can do without: a timeout becomes `None`. Any other
/// error (a transport failure, a dropped byte, an adapter error) is returned unchanged.
/// Shared by this link and the desktop transport so both treat a missing answer alike.
pub fn optional_answer(
    result: Result<Option<String>, CoreError>,
) -> Result<Option<String>, CoreError> {
    match result {
        Err(CoreError::Timeout) => Ok(None),
        other => other,
    }
}

/// The first reply line of a query read as an answer: `NO DATA` and adapter error lines
/// (`?`, `CAN ERROR`, `ACT ALERT`, ...) are no answer.
pub fn query_answer(reply: Option<String>) -> Option<String> {
    reply.filter(|line| line != "NO DATA" && adapter_error(line).is_none())
}

/// The reply to an adapter setting: an error line is returned as `Adapter` naming the
/// command that drew it, and a reply with no `OK` is a `Protocol` error.
pub fn check_set_reply(lines: &[String], command: &str) -> Result<(), CoreError> {
    // Names the setting that was refused, so a bare `?` on screen says which one.
    if let Some(line) = lines.iter().find(|line| adapter_error(line).is_some()) {
        return Err(CoreError::Adapter {
            code: 0,
            description: format!("{line} after {command}"),
        });
    }
    if !lines.iter().any(|line| line == "OK") {
        return Err(CoreError::Protocol {
            what: "ELM327 did not answer OK to a setting",
        });
    }
    Ok(())
}

/// The `ATI` identity rule: the answer must start with `ELM327`, case-sensitively. A
/// missing answer or any other text is refused with `NOT_ELM327`.
pub fn check_identity_answer(answer: Option<&str>) -> Result<(), CoreError> {
    match answer {
        Some(version) if version.starts_with(IDENTITY_PREFIX) => Ok(()),
        _ => Err(CoreError::Protocol { what: NOT_ELM327 }),
    }
}

/// The adapter's own error text, such as `?` or `BUS INIT: ...ERROR` or `UNABLE TO CONNECT`.
/// The ELM327 has no numeric status, so `code` is 0 and the text is the description.
/// Public because the Android-only mode switch in `opencardev-android` reads the same
/// error lines without going through `Elm327Link`.
pub fn adapter_error(line: &str) -> Option<CoreError> {
    let is_error = line == "?"
        || line.contains("ERROR")
        || line.starts_with("UNABLE")
        || line.starts_with("BUS BUSY")
        || line == "BUFFER FULL"
        || line == "STOPPED"
        || line == "ACT ALERT"
        || line == "LV RESET";
    is_error.then(|| CoreError::Adapter {
        code: 0,
        description: line.to_owned(),
    })
}

/// Names the request that drew an adapter error line, in the form `check_set_reply` uses
/// for settings (`? after 0100`), so a bare `?` on screen says which request it answered.
/// Any other error is returned as it is.
fn name_request(error: CoreError, request: &str) -> CoreError {
    match error {
        CoreError::Adapter {
            code: 0,
            description,
        } if adapter_error(&description).is_some() => CoreError::Adapter {
            code: 0,
            description: format!("{description} after {request}"),
        },
        other => other,
    }
}

/// One ECU's line with headers and spaces on: `7E8 06 41 00 BE 3E A8 13`. The ID, then
/// the bytes, the first of which is the ISO-TP PCI byte.
fn parse_frame_line(line: &str) -> Result<(u32, Vec<u8>), CoreError> {
    let bad = || CoreError::Protocol {
        what: "ELM327 reply is not a header line",
    };
    let mut tokens = line.split_whitespace();
    let id = tokens.next().filter(|t| t.len() == 3).ok_or_else(bad)?;
    let id = u32::from_str_radix(id, 16).map_err(|_| bad())?;
    let bytes = tokens
        .map(|t| u8::from_str_radix(t, 16).map_err(|_| bad()))
        .collect::<Result<Vec<u8>, _>>()?;
    Ok((id, bytes))
}

impl<S: ByteStream> FunctionalMessageLink for Elm327Link<S> {
    fn request_functional(
        &mut self,
        functional_id: u32,
        payload: &[u8],
        responders: &[FunctionalResponder],
        timeout: Duration,
    ) -> Result<Vec<FunctionalReply>, CoreError> {
        if functional_id != FUNCTIONAL_ID {
            return Err(CoreError::Unsupported {
                capability: "ELM327 functional ID other than 0x7DF",
            });
        }
        let request: String = payload.iter().map(|b| format!("{b:02X}")).collect();
        // The caller's timeout is a floor on the wait, never a cut of the search time.
        // No target: the request goes to the functional ID, which `exchange` sets if
        // this link has not confirmed it. The protocol is checked in `exchange`, also after `NO DATA`, so a bus on another
        // protocol is not read as silence.
        let spec = ExchangeSpec {
            target: None,
            reply: ReplyKind::Functional { responders },
            wait: self.reply_wait.max(timeout),
        };
        match self.exchange(&request, &spec)? {
            Parsed::Replies(replies) => Ok(replies),
            _ => Err(WRONG_PARSE),
        }
    }
}

// The scripted-stream tests below are the framing tests moved from `opencardev-android`.
// Tests that go through the UniFFI exports, `ScanError`, `FfiError` or the services crate
// stayed there, where they also run through the `BytePipe` wrapper.
#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use super::*;

    /// SIMULATED. The conversion accepts digits with an optional trailing V and nothing
    /// else.
    #[test]
    fn battery_volts_accepts_plain_voltages_only() {
        assert_eq!(parse_battery_volts("12.6V"), Some(12.6));
        assert_eq!(parse_battery_volts(" 13.8v "), Some(13.8));
        assert_eq!(parse_battery_volts("0.3V"), Some(0.3));
        assert_eq!(parse_battery_volts("12"), Some(12.0));
        for bad in ["", "V", ".V", "-1V", "+1V", "NaN", "12,6V", "12.6 volts"] {
            assert_eq!(parse_battery_volts(bad), None, "{bad}");
        }
    }

    /// A scripted stream. Each write releases the next scripted reply (the text up to
    /// its `>`), cut into `size`-byte chunks handed out one per read, as an adapter
    /// answers only after a command. `written` records what Rust sent. With no reply
    /// left the stream is silent. The fields are shared, so a test keeps a clone to
    /// inspect after the link has taken ownership of the other.
    #[derive(Clone, Default)]
    struct ScriptedStream {
        replies: Arc<Mutex<VecDeque<Vec<Vec<u8>>>>>,
        chunks: Arc<Mutex<VecDeque<Vec<u8>>>>,
        written: Arc<Mutex<Vec<String>>>,
        dropped: Arc<Mutex<VecDeque<u32>>>,
        /// With `Some(n)`, every write after the first `n` fails as a closed link.
        broken_after: Arc<Mutex<Option<usize>>>,
        /// With `Some(n)`, `ATDPN` is answered `n` out of turn, without using up a
        /// scripted reply, so tests about something else need not script the protocol
        /// check. `None` leaves `ATDPN` to the script like any other command.
        dpn: Arc<Mutex<Option<String>>>,
    }

    impl ScriptedStream {
        /// Answers every `ATDPN` with `number` (see `dpn`).
        fn with_dpn(self, number: &str) -> Self {
            *self.dpn.lock().unwrap() = Some(number.to_owned());
            self
        }

        /// Queues a reply that never comes: the next write releases nothing, so that
        /// command times out. Queued in order with the scripted text.
        fn then_silent(self) -> Self {
            self.replies.lock().unwrap().push_back(Vec::new());
            self
        }

        /// Appends scripted replies after the ones already queued.
        fn then(self, text: &str) -> Self {
            let more = Self::with_chunks(text, 4);
            let more = std::mem::take(&mut *more.replies.lock().unwrap());
            self.replies.lock().unwrap().extend(more);
            self
        }

        fn with_chunks(text: &str, size: usize) -> Self {
            let stream = Self::default();
            let mut rest = text;
            while let Some(end) = rest.find('>') {
                let (reply, tail) = rest.split_at(end + 1);
                stream
                    .replies
                    .lock()
                    .unwrap()
                    .push_back(reply.as_bytes().chunks(size).map(<[u8]>::to_vec).collect());
                rest = tail;
            }
            stream
        }
    }

    impl ByteStream for ScriptedStream {
        fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
            if let Some(limit) = *self.broken_after.lock().unwrap()
                && self.written.lock().unwrap().len() >= limit
            {
                return Err(CoreError::Transport {
                    reason: TransportReason::Disconnected,
                });
            }
            let dpn = self.dpn.lock().unwrap().clone();
            if let Some(number) = dpn.filter(|_| bytes == b"ATDPN\r") {
                self.chunks
                    .lock()
                    .unwrap()
                    .push_back(format!("{number}\r\r>").into_bytes());
            } else if let Some(reply) = self.replies.lock().unwrap().pop_front() {
                self.chunks.lock().unwrap().extend(reply);
            }
            self.written
                .lock()
                .unwrap()
                .push(String::from_utf8(bytes.to_vec()).unwrap());
            Ok(())
        }
        fn read(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
            let next = self.chunks.lock().unwrap().pop_front();
            if next.is_none() {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(next)
        }
        fn take_dropped_bytes(&mut self) -> u32 {
            self.dropped.lock().unwrap().pop_front().unwrap_or(0)
        }
    }

    // Hand-written ELM327 text in the shape the adapter sends; not captured from a
    // device.
    macro_rules! ati {
        () => {
            "ATI\rELM327 v2.3\r\r>"
        };
    }
    macro_rules! echo_headers_spaces {
        () => {
            "ATE0\rOK\r\r>ATH1\rOK\r\r>ATS1\rOK\r\r>"
        };
    }
    const ATI: &str = ati!();
    const ECHO_HEADERS_SPACES: &str = echo_headers_spaces!();
    /// What `ensure_setup` sends before any request, and the replies to it.
    const BASE_SETUP: &str = concat!(ati!(), echo_headers_spaces!());
    const BASE_WRITES: [&str; 4] = ["ATI\r", "ATE0\r", "ATH1\r", "ATS1\r"];
    const SETUP: &str = concat!(
        ati!(),
        echo_headers_spaces!(),
        "ATAR\rOK\r\r>ATSH7DF\rOK\r\r>"
    );
    /// What `initialise` writes, in order. No `ATSP` or `ATTP`: the adapter stays on AUTO.
    const SETUP_WRITES: [&str; 6] = ["ATI\r", "ATE0\r", "ATH1\r", "ATS1\r", "ATAR\r", "ATSH7DF\r"];

    /// `tail` after the writes in `head`.
    fn writes(head: &[&str], tail: &[&str]) -> Vec<String> {
        head.iter().chain(tail).map(|w| (*w).to_owned()).collect()
    }
    const TWO_ECUS: &str =
        "0100\rSEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r7E9 06 41 00 98 18 00 01 \r\r>";

    fn link(stream: ScriptedStream) -> Elm327Link<ScriptedStream> {
        Elm327Link::new(stream).with_reply_wait(Duration::from_millis(200))
    }

    #[test]
    fn initialise_sets_echo_headers_spaces_and_addressing_in_order_and_no_protocol() {
        let stream = ScriptedStream::with_chunks(SETUP, 5);
        assert_eq!(link(stream.clone()).initialise(), Ok(()));
        assert_eq!(*stream.written.lock().unwrap(), SETUP_WRITES);
    }

    #[test]
    fn initialise_fails_when_the_functional_header_is_refused() {
        let text = SETUP.replace("ATSH7DF\rOK", "ATSH7DF\r?");
        let stream = ScriptedStream::with_chunks(&text, 5);
        // Was `Protocol { "ELM327 did not accept a setup command" }`: the restore goes
        // through `set`, which names the refused command.
        assert_eq!(
            link(stream.clone()).initialise(),
            Err(CoreError::Adapter {
                code: 0,
                description: "? after ATSH7DF".to_owned(),
            })
        );
        assert_eq!(*stream.written.lock().unwrap(), SETUP_WRITES);
    }

    // The ATDPN protocol check, as the desktop transport does it.

    #[test]
    fn protocol_numbers_are_classified_as_on_the_desktop() {
        for reply in ["6", "A6", "a6", " A 6 "] {
            assert_eq!(
                check_protocol_number(Some(reply), true),
                ProtocolCheck::Verified,
                "{reply}"
            );
            assert_eq!(
                check_protocol_number_after_no_data(Some(reply)),
                ProtocolCheck::Verified,
                "{reply}"
            );
        }
        for reply in ["0", "A0"] {
            assert_eq!(
                check_protocol_number_after_no_data(Some(reply)),
                ProtocolCheck::NotYetDetected,
                "{reply}"
            );
            // After ECU data, AUTO must have found something: 0 is not 6.
            assert_eq!(
                check_protocol_number(Some(reply), true),
                ProtocolCheck::Mismatch,
                "{reply}"
            );
        }
        for reply in ["7", "A7", "1", "A3", "?", "60"] {
            assert_eq!(
                check_protocol_number(Some(reply), true),
                ProtocolCheck::Mismatch,
                "{reply}"
            );
            assert_eq!(
                check_protocol_number_after_no_data(Some(reply)),
                ProtocolCheck::Mismatch,
                "{reply}"
            );
        }
        assert_eq!(
            check_protocol_number_after_no_data(None),
            ProtocolCheck::Mismatch
        );
        assert_eq!(
            check_protocol_number(Some("7"), false),
            ProtocolCheck::NotYetDetected
        );
    }

    // Moved here from the desktop transport's `reply.rs`, which no longer has its own copy.

    /// SIMULATED: hand-written reply lines.
    #[test]
    fn protocol_number_before_a_successful_exchange_is_not_yet_detected() {
        for reply in [Some("0"), Some("A0"), None, Some("A6"), Some("A7")] {
            assert_eq!(
                check_protocol_number(reply, false),
                ProtocolCheck::NotYetDetected,
                "{reply:?}"
            );
        }
    }

    /// SIMULATED: hand-written reply lines.
    #[test]
    fn protocol_number_after_a_successful_exchange_accepts_only_6() {
        for reply in ["6", "A6", "a6", " A6 "] {
            assert_eq!(
                check_protocol_number(Some(reply), true),
                ProtocolCheck::Verified,
                "{reply}"
            );
        }
        for reply in ["A7", "7", "3", "?", "0", "A0", "A", "AA6", "16"] {
            assert_eq!(
                check_protocol_number(Some(reply), true),
                ProtocolCheck::Mismatch,
                "{reply}"
            );
        }
        assert_eq!(check_protocol_number(None, true), ProtocolCheck::Mismatch);
    }

    /// SIMULATED: hand-written reply lines. After `NO DATA`, `0` and `A0` are not yet
    /// detected, 6 is verified, and any other number, `?` or no answer is a mismatch.
    #[test]
    fn protocol_number_after_no_data_accepts_6_and_waits_on_0() {
        for reply in ["0", "A0", "a0", " A0 "] {
            assert_eq!(
                check_protocol_number_after_no_data(Some(reply)),
                ProtocolCheck::NotYetDetected,
                "{reply}"
            );
        }
        for reply in ["6", "A6", " a6 "] {
            assert_eq!(
                check_protocol_number_after_no_data(Some(reply)),
                ProtocolCheck::Verified,
                "{reply}"
            );
        }
        for reply in ["A2", "2", "A7", "3", "?", "A", "00", "AA0"] {
            assert_eq!(
                check_protocol_number_after_no_data(Some(reply)),
                ProtocolCheck::Mismatch,
                "{reply}"
            );
        }
        assert_eq!(
            check_protocol_number_after_no_data(None),
            ProtocolCheck::Mismatch
        );
    }

    /// SIMULATED: hand-written reply lines.
    #[test]
    fn searching_and_bus_init_lines_are_recognised_by_prefix() {
        assert!(is_searching("SEARCHING..."));
        assert!(is_searching("SEARCHING"));
        assert!(!is_searching("7E8 06 41 00 BE 3E A8 13"));
        assert!(!is_searching("BUS INIT: ...OK"));
        assert!(is_bus_init("BUS INIT: ...OK"));
        assert!(is_bus_init("BUS INIT: ...ERROR"));
        assert!(!is_bus_init("SEARCHING..."));
    }

    const ONE_ECU: &str = "0100\r7E8 06 41 00 BE 3E A8 13 \r\r>";

    fn obd_responder() -> [FunctionalResponder; 1] {
        [FunctionalResponder {
            response_id: 0x7E8,
            flow_control_id: 0x7E0,
        }]
    }

    fn mode_01(link: &mut Elm327Link<ScriptedStream>) -> Result<Vec<FunctionalReply>, CoreError> {
        link.request_functional(
            FUNCTIONAL_ID,
            &[0x01, 0x00],
            &obd_responder(),
            Duration::ZERO,
        )
    }

    #[test]
    fn protocol_6_and_a6_are_accepted_and_checked_only_once() {
        for number in ["6", "A6"] {
            let stream = ScriptedStream::with_chunks(
                &format!("{SETUP}{ONE_ECU}ATDPN\r{number}\r\r>{ONE_ECU}"),
                5,
            );
            let mut link = link(stream.clone());
            assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1), "{number}");
            assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1), "{number}");
            assert_eq!(
                *stream.written.lock().unwrap(),
                writes(&SETUP_WRITES, &["0100\r", "ATDPN\r", "0100\r"]),
                "{number}"
            );
        }
    }

    #[test]
    fn protocol_0_after_no_data_is_not_yet_detected_and_is_checked_again() {
        let stream = ScriptedStream::with_chunks(
            &format!("{SETUP}0100\rNO DATA\r\r>ATDPN\rA0\r\r>{ONE_ECU}ATDPN\rA6\r\r>{ONE_ECU}"),
            5,
        );
        let mut link = link(stream.clone());
        assert_eq!(mode_01(&mut link), Ok(vec![]));
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        assert_eq!(
            *stream.written.lock().unwrap(),
            writes(
                &SETUP_WRITES,
                &["0100\r", "ATDPN\r", "0100\r", "ATDPN\r", "0100\r"]
            )
        );
    }

    #[test]
    fn another_protocol_is_refused_by_name_and_stays_refused() {
        let stream = ScriptedStream::with_chunks(
            &format!("{SETUP}{ONE_ECU}ATDPN\rA3\r\r>ATDP\rAUTO, ISO 9141-2\r\r>"),
            5,
        );
        let mut link = link(stream.clone());
        let refused = CoreError::Adapter {
            code: 0,
            description: "ELM327 protocol A3 (AUTO, ISO 9141-2) is not ISO 15765-4 CAN 11/500 \
                          (6); refused"
                .to_owned(),
        };
        assert_eq!(mode_01(&mut link), Err(refused.clone()));
        // Later requests on this link fail the same way and write nothing.
        assert_eq!(mode_01(&mut link), Err(refused.clone()));
        assert_eq!(
            link.read_data_by_identifier(0x7E0, 0x7E8, 0xF190),
            Err(refused.clone())
        );
        assert_eq!(
            *stream.written.lock().unwrap(),
            writes(&SETUP_WRITES, &["0100\r", "ATDPN\r", "ATDP\r"])
        );
    }

    /// The base method itself, as any new bus path would call it: the check runs even
    /// for a spec whose parse would accept the reply (no responders listed), and after
    /// the refusal nothing else is written, for a functional or a physical spec.
    #[test]
    fn the_base_exchange_cannot_skip_the_check_and_writes_nothing_after_a_refusal() {
        let stream = ScriptedStream::with_chunks(
            &format!("{SETUP}{ONE_ECU}ATDPN\rA7\r\r>ATDP\rAUTO, ISO 15765-4 (CAN 29/500)\r\r>"),
            5,
        );
        let mut link = link(stream.clone());
        let wait = Duration::from_millis(200);
        let functional = ExchangeSpec {
            target: None,
            reply: ReplyKind::Functional { responders: &[] },
            wait,
        };
        let refused = |result: Result<Parsed, CoreError>| {
            matches!(result, Err(CoreError::Adapter { description, .. })
                if description.starts_with("ELM327 protocol A7 (AUTO, ISO 15765-4 (CAN 29/500))"))
        };
        assert!(refused(link.exchange("0100", &functional)));
        let written_at_refusal = stream.written.lock().unwrap().clone();
        assert_eq!(
            written_at_refusal,
            writes(&SETUP_WRITES, &["0100\r", "ATDPN\r", "ATDP\r"])
        );
        let physical = ExchangeSpec {
            target: Some((ECU, ECU_REPLY)),
            reply: ReplyKind::Presence,
            wait,
        };
        assert!(refused(link.exchange("0100", &functional)));
        assert!(refused(link.exchange("3E00", &physical)));
        assert_eq!(*stream.written.lock().unwrap(), written_at_refusal);
    }

    #[test]
    fn another_protocol_after_no_data_is_refused_not_read_as_silence() {
        let stream = ScriptedStream::with_chunks(
            &format!("{SETUP}0100\rNO DATA\r\r>ATDPN\r7\r\r>ATDP\rISO 15765-4 (CAN 29/500)\r\r>"),
            5,
        );
        assert!(matches!(
            mode_01(&mut link(stream)),
            Err(CoreError::Adapter { description, .. })
                if description.starts_with("ELM327 protocol 7 (ISO 15765-4 (CAN 29/500))")
        ));
    }

    #[test]
    fn an_adapter_error_reply_is_not_followed_by_the_protocol_check() {
        let stream =
            ScriptedStream::with_chunks(&format!("{SETUP}0100\rUNABLE TO CONNECT\r\r>"), 5);
        assert!(matches!(
            mode_01(&mut link(stream.clone())),
            Err(CoreError::Adapter { .. })
        ));
        assert_eq!(
            *stream.written.lock().unwrap(),
            writes(&SETUP_WRITES, &["0100\r"])
        );
    }

    #[test]
    fn a_did_read_checks_the_protocol_after_the_probe_and_a_refusal_stops_it_before_any_ecu_is_addressed()
     {
        let stream = ScriptedStream::with_chunks(
            &format!("{BASE_SETUP}{PROBED}ATDPN\rA8\r\r>ATDP\rISO 15765-4 (CAN 11/250)\r\r>"),
            6,
        );
        assert!(matches!(
            read(&stream),
            Err(CoreError::Adapter { description, .. }) if description.starts_with("ELM327 protocol A8")
        ));
        // The bus is checked on the probe, before the ECU's header and receive address
        // are written, and the functional header is the one left in place.
        let written = stream.written.lock().unwrap();
        assert!(
            !written
                .iter()
                .any(|w| w == "ATSH7E0\r" || w == "ATCRA7E8\r")
        );
        assert!(!written.iter().any(|w| w == "22F190\r"));
    }

    #[test]
    fn a_tester_present_checks_the_protocol_once_per_link() {
        let stream = tester_present_pipe("NO DATA").with_dpn("A6");
        let mut link = link(stream.clone());
        assert_eq!(
            link.tester_present(ECU, ECU_REPLY),
            Ok(TesterPresentReply::Silent)
        );
        let written = stream.written.lock().unwrap();
        assert_eq!(written.iter().filter(|w| *w == "ATDPN\r").count(), 1);
    }

    /// SIMULATED. A refused candidate list writes nothing at all, not even the identity check.
    #[test]
    fn find_ecus_refuses_a_bad_list_before_writing() {
        let too_many = vec![(ECU, ECU_REPLY); MAX_FIND_ECUS + 1];
        for candidates in [
            vec![],
            too_many,
            vec![(ECU, ECU_REPLY), (0x18DA_10F1, ECU_REPLY)],
        ] {
            let stream = ScriptedStream::default();

            let result = link(stream.clone()).find_ecus(&candidates);

            assert!(
                matches!(result, Err(CoreError::InvalidArgument { .. })),
                "{result:?}"
            );
            assert!(stream.written.lock().unwrap().is_empty());
        }
    }

    /// SIMULATED. A silent candidate is a result, and the answered one keeps its own entry.
    #[test]
    fn find_ecus_reports_each_candidate_and_counts_the_ones_that_are_there() {
        let reply = frames(ECU_REPLY, &[0x7E, 0x00]);
        let stream = ScriptedStream::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}3E00\r{reply}\r>{RESTORED}"),
            6,
        )
        .with_dpn("6");

        let probes = link(stream).find_ecus(&[(ECU, ECU_REPLY)]).expect("probes");

        assert_eq!(
            probes,
            [EcuProbe {
                request_id: ECU,
                response_id: ECU_REPLY,
                reply: TesterPresentReply::Answered,
                failure: None,
            }]
        );
        assert!(probes[0].responded());
        let silent = EcuProbe {
            reply: TesterPresentReply::Silent,
            ..probes[0].clone()
        };
        let failed = EcuProbe {
            failure: Some(CoreError::Timeout),
            ..silent.clone()
        };
        assert!(!silent.responded());
        assert!(!failed.responded());
    }

    #[test]
    fn framer_yields_the_same_replies_at_every_split_point() {
        let text = format!("{ECHO_HEADERS_SPACES}{RESTORED}{TWO_ECUS}");
        let whole = {
            let mut framer = ReplyFramer::default();
            framer.push(text.as_bytes());
            std::iter::from_fn(|| framer.next_reply()).collect::<Vec<_>>()
        };
        assert_eq!(whole.len(), 6);
        assert_eq!(whole[0], vec!["ATE0", "OK"]);
        assert_eq!(whole[4], vec!["ATSH7DF", "OK"]);
        assert_eq!(
            whole[5],
            vec![
                "0100",
                "SEARCHING...",
                "7E8 06 41 00 BE 3E A8 13",
                "7E9 06 41 00 98 18 00 01"
            ]
        );
        for size in 1..text.len() {
            let mut framer = ReplyFramer::default();
            let mut got = Vec::new();
            for piece in text.as_bytes().chunks(size) {
                framer.push(piece);
                got.extend(std::iter::from_fn(|| framer.next_reply()));
            }
            assert_eq!(got, whole, "chunk size {size}");
        }
    }

    #[test]
    fn framer_holds_a_reply_until_the_prompt() {
        let mut framer = ReplyFramer::default();
        framer.push(b"7E8 06 41 00");
        assert_eq!(framer.next_reply(), None);
        framer.push(b" BE 3E A8 13\r\r>");
        assert_eq!(framer.next_reply().unwrap().len(), 1);
    }

    #[test]
    fn optional_answer_turns_only_a_timeout_into_none() {
        assert_eq!(optional_answer(Err(CoreError::Timeout)), Ok(None));
        assert_eq!(
            optional_answer(Ok(Some("12.6V".to_owned()))),
            Ok(Some("12.6V".to_owned()))
        );
        assert_eq!(optional_answer(Ok(None)), Ok(None));
        for error in [
            CoreError::Transport {
                reason: TransportReason::Disconnected,
            },
            CoreError::Protocol { what: "x" },
            CoreError::Adapter {
                code: 0,
                description: "?".to_owned(),
            },
        ] {
            assert_eq!(optional_answer(Err(error.clone())), Err(error));
        }
    }

    #[test]
    fn query_answer_drops_no_data_and_adapter_error_lines() {
        for line in ["NO DATA", "?", "CAN ERROR", "ACT ALERT"] {
            assert_eq!(query_answer(Some(line.to_owned())), None, "{line}");
        }
        assert_eq!(query_answer(None), None);
        assert_eq!(
            query_answer(Some("12.6V".to_owned())),
            Some("12.6V".to_owned())
        );
    }

    #[test]
    fn check_set_reply_requires_ok_and_names_the_refused_command() {
        let lines = |text: &[&str]| text.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
        assert_eq!(check_set_reply(&lines(&["OK"]), "ATE0"), Ok(()));
        assert_eq!(
            check_set_reply(&lines(&["?"]), "ATH1"),
            Err(CoreError::Adapter {
                code: 0,
                description: "? after ATH1".to_owned(),
            })
        );
        assert_eq!(
            check_set_reply(&lines(&["OK", "?"]), "ATS1"),
            Err(CoreError::Adapter {
                code: 0,
                description: "? after ATS1".to_owned(),
            })
        );
        for reply in [lines(&[]), lines(&["12.6V"])] {
            assert_eq!(
                check_set_reply(&reply, "ATE0"),
                Err(CoreError::Protocol {
                    what: "ELM327 did not answer OK to a setting",
                })
            );
        }
    }

    #[test]
    fn check_identity_answer_requires_elm327_case_sensitively() {
        assert_eq!(check_identity_answer(Some("ELM327 v2.3")), Ok(()));
        let refused = Err(CoreError::Protocol { what: NOT_ELM327 });
        for answer in [Some("elm327"), Some("OBDLink MX"), Some(""), None] {
            assert_eq!(check_identity_answer(answer), refused, "{answer:?}");
        }
    }

    #[test]
    fn identify_reads_the_queries_and_leaves_out_the_ones_that_failed() {
        let stream = ScriptedStream::with_chunks(
            "ATI\rELM327 v1.5\r\r>AT@1\r?\r\r>ATDP\rISO 15765-4 (CAN 11/500)\r\r>ATDPN\rA6\r\r>ATRV\rNO DATA\r\r>",
            4,
        );
        assert_eq!(
            link(stream).identify(),
            Ok(AdapterInfo {
                version: "ELM327 v1.5".to_owned(),
                device_description: None,
                protocol: Some("ISO 15765-4 (CAN 11/500)".to_owned()),
                protocol_number: Some("A6".to_owned()),
                battery_volts: None,
            })
        );
    }

    #[test]
    fn an_adapter_that_does_not_identify_itself_is_a_protocol_error() {
        let stream = ScriptedStream::with_chunks("ATI\r?\r\r>", 4);
        assert_eq!(
            link(stream).identify(),
            Err(CoreError::Protocol {
                what: "ELM327 did not identify itself",
            })
        );
    }

    #[test]
    fn an_optional_query_that_times_out_is_left_out_and_identify_succeeds() {
        // The timed-out AT@1 desynchronises the link, so a bare CR (answered `>`) precedes ATDP.
        let stream = ScriptedStream::with_chunks("ATI\rELM327 v1.5\r\r>", 4)
            .then_silent()
            .then(">")
            .then("ATDP\rISO 15765-4 (CAN 11/500)\r\r>ATDPN\r6\r\r>ATRV\r12.6V\r\r>");
        assert_eq!(
            link(stream.clone()).identify(),
            Ok(AdapterInfo {
                version: "ELM327 v1.5".to_owned(),
                device_description: None,
                protocol: Some("ISO 15765-4 (CAN 11/500)".to_owned()),
                protocol_number: Some("6".to_owned()),
                battery_volts: Some("12.6V".to_owned()),
            })
        );
        assert_eq!(
            *stream.written.lock().unwrap(),
            ["ATI\r", "AT@1\r", "\r", "ATDP\r", "ATDPN\r", "ATRV\r"]
        );
    }

    #[test]
    fn every_optional_query_timing_out_still_identifies_the_adapter() {
        // Each timeout is followed by a resync CR, answered `>`, before the next query.
        let stream = ScriptedStream::with_chunks("ATI\rELM327 v1.5\r\r>", 4)
            .then_silent()
            .then(">")
            .then_silent()
            .then(">")
            .then_silent()
            .then(">")
            .then_silent();
        assert_eq!(
            link(stream).identify(),
            Ok(AdapterInfo {
                version: "ELM327 v1.5".to_owned(),
                device_description: None,
                protocol: None,
                protocol_number: None,
                battery_volts: None,
            })
        );
    }

    #[test]
    fn a_broken_link_during_an_optional_query_still_fails_identify() {
        let stream = ScriptedStream::with_chunks("ATI\rELM327 v1.5\r\r>", 4);
        // ATI goes out; the link closes before AT@1.
        *stream.broken_after.lock().unwrap() = Some(1);
        assert_eq!(
            link(stream).identify(),
            Err(CoreError::Transport {
                reason: TransportReason::Disconnected,
            })
        );
    }

    #[test]
    fn a_timeout_on_the_required_ati_still_fails_identify() {
        let stream = ScriptedStream::default().then_silent();
        assert_eq!(link(stream).identify(), Err(CoreError::Timeout));
    }

    #[test]
    fn a_silent_adapter_times_out() {
        let mut link = link(ScriptedStream::with_chunks("", 1));
        assert_eq!(link.initialise(), Err(CoreError::Timeout));
    }

    #[test]
    fn a_late_reply_after_a_timeout_is_not_taken_as_the_next_answer() {
        // The reply to ATI is released nothing at first, so ATI times out. The `>` that
        // answers the resync CR follows, and then the real ATRV reply.
        let stream = ScriptedStream::default()
            .then_silent()
            .then(">")
            .then("ATRV\r12.6V\r\r>");
        let mut link = link(stream.clone());
        assert_eq!(link.command("ATI"), Err(CoreError::Timeout));
        // The late reply to ATI arrives after the timeout.
        stream
            .chunks
            .lock()
            .unwrap()
            .extend(b"ATI\rELM327 v2.3\r\r>".chunks(4).map(<[u8]>::to_vec));
        assert_eq!(link.command("ATRV"), Ok(vec!["12.6V".to_owned()]));
        assert_eq!(*stream.written.lock().unwrap(), ["ATI\r", "\r", "ATRV\r"]);
    }

    #[test]
    fn dropped_bytes_also_resynchronise_before_the_next_command() {
        let stream = ScriptedStream::with_chunks(ATI, 5)
            .then(">")
            .then("ATRV\r12.6V\r\r>");
        // `command` clears the count once before writing; the read then sees the drop.
        stream.dropped.lock().unwrap().extend([0, 1]);
        let mut link = link(stream.clone());
        assert_eq!(
            link.command("ATI"),
            Err(CoreError::Transport {
                reason: TransportReason::Other,
            })
        );
        assert_eq!(link.command("ATRV"), Ok(vec!["12.6V".to_owned()]));
        assert_eq!(*stream.written.lock().unwrap(), ["ATI\r", "\r", "ATRV\r"]);
    }

    #[test]
    fn a_link_that_has_not_timed_out_sends_no_resync() {
        let stream = ScriptedStream::default().then("ATRV\r12.6V\r\r>");
        let mut link = link(stream.clone());
        assert_eq!(link.command("ATRV"), Ok(vec!["12.6V".to_owned()]));
        assert_eq!(*stream.written.lock().unwrap(), ["ATRV\r"]);
    }

    #[test]
    fn foreign_and_error_lines_are_handled() {
        assert!(matches!(
            assemble_messages(&["CAN ERROR".to_owned()], ECU_REPLY),
            Err(CoreError::Adapter { .. })
        ));
        assert!(adapter_error("CAN ERROR").is_some());
        assert!(adapter_error("7E8 06 41 00").is_none());
        // A single frame whose length byte exceeds the frame is refused.
        assert!(matches!(
            assemble_messages(&["7E8 06 41 00".to_owned()], ECU_REPLY),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn act_alert_and_lv_reset_are_adapter_errors_and_other_unknown_lines_are_not() {
        for line in ["ACT ALERT", "LV RESET"] {
            assert!(matches!(
                adapter_error(line),
                Some(CoreError::Adapter { code: 0, description }) if description == line
            ));
        }
        assert!(adapter_error("SOMETHING ELSE").is_none());
        assert!(adapter_error("SEARCHING...").is_none());
    }

    #[test]
    fn a_request_that_draws_an_adapter_error_is_named_and_other_errors_are_left_alone() {
        let adapter = |text: &str| CoreError::Adapter {
            code: 0,
            description: text.to_owned(),
        };
        assert_eq!(name_request(adapter("?"), "0100"), adapter("? after 0100"));
        assert_eq!(
            name_request(adapter("CAN ERROR"), "0902"),
            adapter("CAN ERROR after 0902")
        );
        // A refusal the link wrote itself is not an adapter line, and a coded refusal is the
        // adapter's own status.
        let protocol = adapter("ELM327 protocol A7 is not ISO 15765-4 CAN 11/500 (6); refused");
        assert_eq!(name_request(protocol.clone(), "0100"), protocol);
        let coded = CoreError::Adapter {
            code: 7,
            description: "?".to_owned(),
        };
        assert_eq!(name_request(coded.clone(), "0100"), coded);
        assert_eq!(name_request(CoreError::Timeout, "0100"), CoreError::Timeout);
    }

    // The ReadDataByIdentifier frames below are hand-built, not captured from a device.

    /// ELM327 header lines for `message` from `id`: a single frame, or a first frame
    /// and consecutive frames whose last one is padded with 0xAA.
    fn frames(id: u32, message: &[u8]) -> String {
        let line = |pci: &[u8], data: &[u8], pad: usize| {
            let mut bytes = pci.to_vec();
            bytes.extend_from_slice(data);
            bytes.resize(pci.len() + data.len() + pad, 0xAA);
            let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02X}")).collect();
            format!("{id:03X} {} \r", hex.join(" "))
        };
        if message.len() <= 7 {
            return line(&[message.len() as u8], message, 0);
        }
        let total = message.len();
        let mut text = line(&[0x10 | (total >> 8) as u8, total as u8], &message[..6], 0);
        for (index, chunk) in message[6..].chunks(7).enumerate() {
            let seq = 0x20 | ((index + 1) & 0x0F) as u8;
            text += &line(&[seq], chunk, 7 - chunk.len());
        }
        text
    }

    const ECU: u32 = 0x7E0;
    const ECU_REPLY: u32 = 0x7E8;
    const RESTORE: [&str; 2] = ["ATAR\r", "ATSH7DF\r"];
    const ADDRESSING: &str = "ATSH7E0\rOK\r\r>ATCRA7E8\rOK\r\r>";
    const RESTORED: &str = "ATAR\rOK\r\r>ATSH7DF\rOK\r\r>";
    /// The mode 01 PID 00 request a physical request starts with on a link that has not found
    /// the bus (`find_protocol`): one ECU answers.
    const PROBE: &str = "0100\rSEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r\r>";
    /// What a physical request on a link past `BASE_SETUP` writes before it addresses the ECU:
    /// the functional header is restored (it is not known yet), then the probe.
    const PROBED: &str = concat!(
        "ATAR\rOK\r\r>ATSH7DF\rOK\r\r>",
        "0100\rSEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r\r>"
    );

    fn read(stream: &ScriptedStream) -> Result<Vec<u8>, CoreError> {
        link(stream.clone()).read_data_by_identifier(ECU, ECU_REPLY, 0xF190)
    }

    /// A stream that answers the addressing commands, then the request with `reply`
    /// (lines, no prompt), then the restore.
    fn did_pipe(reply: &str) -> ScriptedStream {
        ScriptedStream::with_chunks(
            &format!("{BASE_SETUP}{PROBED}{ADDRESSING}22F190\r{reply}\r>{RESTORED}"),
            6,
        )
        .with_dpn("6")
    }

    fn tester_present_pipe(reply: &str) -> ScriptedStream {
        ScriptedStream::with_chunks(
            &format!("{BASE_SETUP}{PROBED}{ADDRESSING}3E00\r{reply}\r>{RESTORED}"),
            6,
        )
        .with_dpn("6")
    }

    #[test]
    fn a_positive_tester_present_reply_means_the_ecu_answered() {
        let pipe = tester_present_pipe(&frames(ECU_REPLY, &[0x7E, 0x00]));
        assert_eq!(
            link(pipe).tester_present(ECU, ECU_REPLY),
            Ok(TesterPresentReply::Answered)
        );
    }

    #[test]
    fn a_negative_reply_keeps_its_code_and_still_counts_as_the_ecu_being_there() {
        let pipe = tester_present_pipe(&frames(ECU_REPLY, &[0x7F, 0x3E, 0x12]));
        let reply = link(pipe).tester_present(ECU, ECU_REPLY);
        assert_eq!(reply, Ok(TesterPresentReply::Refused(0x12)));
        assert!(reply.unwrap().responded());
    }

    #[test]
    fn a_reply_that_breaks_the_protocol_is_malformed_and_does_not_count() {
        let wrong_echo = tester_present_pipe(&frames(ECU_REPLY, &[0x7E, 0x01]));
        let reply = link(wrong_echo).tester_present(ECU, ECU_REPLY).unwrap();
        assert_eq!(
            reply,
            TesterPresentReply::Malformed("positive response echo differs from request")
        );
        assert!(!reply.responded());
        // A first frame is a multi-frame reply, which TesterPresent never sends.
        let multi = tester_present_pipe(&format!("{ECU_REPLY:03X} 10 08 7E 00 00 00 00 00 \r"));
        assert!(matches!(
            link(multi).tester_present(ECU, ECU_REPLY),
            Ok(TesterPresentReply::Malformed(_))
        ));
    }

    #[test]
    fn response_pending_is_waited_through_and_a_later_answer_wins() {
        let pending = frames(ECU_REPLY, &[0x7F, 0x3E, 0x78]);
        let answer = frames(ECU_REPLY, &[0x7E, 0x00]);
        assert_eq!(
            link(tester_present_pipe(&format!("{pending}{answer}"))).tester_present(ECU, ECU_REPLY),
            Ok(TesterPresentReply::Answered)
        );
        assert_eq!(
            link(tester_present_pipe(&pending)).tester_present(ECU, ECU_REPLY),
            Ok(TesterPresentReply::Refused(0x78))
        );
    }

    #[test]
    fn a_silent_ecu_is_reported_as_not_answering_not_as_an_error() {
        let pipe = tester_present_pipe("NO DATA");
        assert_eq!(
            link(pipe).tester_present(ECU, ECU_REPLY),
            Ok(TesterPresentReply::Silent)
        );
    }

    #[test]
    fn a_reply_from_another_id_does_not_count() {
        let pipe = tester_present_pipe(&frames(0x7E9, &[0x7E, 0x00]));
        assert_eq!(
            link(pipe).tester_present(ECU, ECU_REPLY),
            Ok(TesterPresentReply::Silent)
        );
    }

    #[test]
    fn only_addressing_tester_present_and_restore_are_written() {
        let pipe = tester_present_pipe("NO DATA");
        let _ = link(pipe.clone()).tester_present(ECU, ECU_REPLY);
        assert_eq!(
            *pipe.written.lock().unwrap(),
            writes(
                &BASE_WRITES,
                &[
                    // The functional header, then the probe that finds the bus and the
                    // protocol check it is followed by.
                    RESTORE[0],
                    RESTORE[1],
                    "0100\r",
                    "ATDPN\r",
                    "ATSH7E0\r",
                    "ATCRA7E8\r",
                    "3E00\r",
                    RESTORE[0],
                    RESTORE[1]
                ]
            )
        );
    }

    #[test]
    fn a_refused_id_writes_nothing_for_tester_present() {
        let pipe = tester_present_pipe("NO DATA");
        let result = link(pipe.clone()).tester_present(0x800, ECU_REPLY);
        assert!(matches!(result, Err(CoreError::InvalidArgument { .. })));
        assert!(pipe.written.lock().unwrap().is_empty());
    }

    #[test]
    fn a_single_frame_reply_returns_the_data_after_the_did_echo() {
        let pipe = did_pipe(&frames(ECU_REPLY, &[0x62, 0xF1, 0x90, 0x41, 0x42]));
        assert_eq!(read(&pipe), Ok(vec![0x41, 0x42]));
    }

    #[test]
    fn a_multi_frame_reply_is_assembled_in_order_across_the_sequence_wrap() {
        let data: Vec<u8> = (0..120).collect();
        let mut message = vec![0x62, 0xF1, 0x90];
        message.extend_from_slice(&data);
        // 17 consecutive frames: sequence 1 to F, then 0, then 1.
        let pipe = did_pipe(&frames(ECU_REPLY, &message));
        assert_eq!(read(&pipe), Ok(data));
    }

    #[test]
    fn a_first_frame_and_two_consecutive_frames_are_assembled() {
        let message: Vec<u8> = [0x62, 0xF1, 0x90].into_iter().chain(1..=17).collect();
        let pipe = did_pipe(&frames(ECU_REPLY, &message));
        assert_eq!(read(&pipe), Ok((1..=17).collect()));
    }

    #[test]
    fn a_wrong_sequence_number_is_a_protocol_error() {
        let pipe = did_pipe("7E8 10 14 62 F1 90 01 02 03 \r7E8 22 04 05 06 07 08 09 0A \r");
        assert!(matches!(read(&pipe), Err(CoreError::Protocol { .. })));
        // The restore still runs.
        assert_eq!(pipe.written.lock().unwrap().last().unwrap(), RESTORE[1]);
    }

    #[test]
    fn a_reply_shorter_than_its_length_is_a_protocol_error() {
        for reply in [
            "7E8 10 14 62 F1 90 01 02 03 \r7E8 21 04 05 06 07 08 09 0A \r",
            "7E8 10 14 62 F1 90 01 02 03 \r",
            "7E8 06 62 F1 90 41 \r",
        ] {
            assert!(matches!(
                read(&did_pipe(reply)),
                Err(CoreError::Protocol { .. })
            ));
        }
    }

    #[test]
    fn a_wrong_did_echo_is_a_protocol_error() {
        let pipe = did_pipe("7E8 05 62 F1 91 41 42 \r");
        assert!(matches!(read(&pipe), Err(CoreError::Protocol { .. })));
    }

    #[test]
    fn a_reply_from_another_can_id_is_ignored() {
        let pipe = did_pipe(&format!(
            "7E9 05 62 F1 90 99 99 \r{}",
            frames(ECU_REPLY, &[0x62, 0xF1, 0x90, 0x41])
        ));
        assert_eq!(read(&pipe), Ok(vec![0x41]));
    }

    #[test]
    fn a_negative_response_carries_its_code_and_is_not_retried() {
        let pipe = did_pipe("7E8 03 7F 22 33 \r");
        assert_eq!(
            read(&pipe),
            Err(CoreError::NegativeResponse {
                service: 0x22,
                code: 0x33
            })
        );
        let written = pipe.written.lock().unwrap();
        assert_eq!(written.iter().filter(|w| *w == "22F190\r").count(), 1);
        assert_eq!(written[written.len() - 2..], RESTORE);
    }

    #[test]
    fn response_pending_then_data_returns_the_data() {
        let reply = format!(
            "7E8 03 7F 22 78 \r{}",
            frames(ECU_REPLY, &[0x62, 0xF1, 0x90, 7])
        );
        assert_eq!(read(&did_pipe(&reply)), Ok(vec![7]));
    }

    #[test]
    fn response_pending_in_its_own_reply_is_followed_by_the_next_reply() {
        let pipe = did_pipe("7E8 03 7F 22 78 \r");
        // The final reply arrives without another write: release it with the pending
        // one, ahead of the two restore replies.
        {
            let mut replies = pipe.replies.lock().unwrap();
            let index = replies.len() - 3;
            replies[index].push(b"7E8 04 62 F1 90 07 \r\r>".to_vec());
        }
        assert_eq!(read(&pipe), Ok(vec![7]));
    }

    #[test]
    fn endless_response_pending_times_out() {
        let reply = "7E8 03 7F 22 78 \r".repeat(11);
        assert_eq!(read(&did_pipe(&reply)), Err(CoreError::Timeout));
    }

    // Physical mode 09 PID 02 through the same reply kind. Synthetic frames, not captured.

    fn vin_pipe(reply: &str) -> ScriptedStream {
        ScriptedStream::with_chunks(
            &format!("{BASE_SETUP}{PROBED}{ADDRESSING}0902\r{reply}\r>{RESTORED}"),
            6,
        )
        .with_dpn("6")
    }

    fn read_vin(stream: &ScriptedStream) -> Result<Vec<u8>, CoreError> {
        link(stream.clone()).read_vin_obd(ECU, ECU_REPLY)
    }

    #[test]
    fn a_mode_09_positive_reply_returns_the_data_after_the_echo() {
        let vin = b"SYNTHVIN000000001";
        let mut message = vec![0x49, 0x02, 0x01];
        message.extend_from_slice(vin);
        let pipe = vin_pipe(&frames(ECU_REPLY, &message));
        assert_eq!(read_vin(&pipe), Ok([&[0x01][..], vin].concat()));
        // The adapter is put back as after a DID read.
        let written = pipe.written.lock().unwrap();
        assert_eq!(written.iter().filter(|w| *w == "0902\r").count(), 1);
        assert_eq!(written[written.len() - 2..], RESTORE);
    }

    #[test]
    fn a_mode_09_negative_response_names_service_09() {
        let pipe = vin_pipe("7E8 03 7F 09 31 \r");
        assert_eq!(
            read_vin(&pipe),
            Err(CoreError::NegativeResponse {
                service: 0x09,
                code: 0x31
            })
        );
        // A refusal of the DID service is not an answer to a mode 09 request.
        let other = vin_pipe(&format!(
            "7E8 03 7F 22 31 \r{}",
            frames(ECU_REPLY, &[0x49, 0x02, 0x01, 0x41])
        ));
        assert_eq!(read_vin(&other), Ok(vec![0x01, 0x41]));
    }

    #[test]
    fn a_mode_09_response_pending_is_waited_for_then_the_reply_is_returned() {
        let reply = format!(
            "7E8 03 7F 09 78 \r{}",
            frames(ECU_REPLY, &[0x49, 0x02, 0x01, 0x41])
        );
        assert_eq!(read_vin(&vin_pipe(&reply)), Ok(vec![0x01, 0x41]));
    }

    #[test]
    fn a_wrong_mode_09_echo_is_a_protocol_error() {
        let pipe = vin_pipe("7E8 04 49 03 01 41 \r");
        assert!(matches!(read_vin(&pipe), Err(CoreError::Protocol { .. })));
    }

    #[test]
    fn a_silent_adapter_times_out_and_a_no_data_reply_is_silence() {
        assert_eq!(
            read(&ScriptedStream::with_chunks("", 1)),
            Err(CoreError::Timeout)
        );
        assert_eq!(read(&did_pipe("NO DATA\r")), Err(CoreError::Timeout));
    }

    #[test]
    fn an_adapter_error_reply_is_an_error_and_not_data() {
        for text in ["?", "BUFFER FULL", "CAN ERROR"] {
            let pipe = did_pipe(&format!("{text}\r"));
            assert_eq!(
                read(&pipe),
                Err(CoreError::Adapter {
                    code: 0,
                    description: format!("{text} after 22F190")
                })
            );
        }
    }

    #[test]
    fn a_bus_init_line_before_the_reply_is_skipped_by_the_did_read() {
        for progress in ["BUS INIT: ...OK", "BUS INIT: ...ERROR", "BUS INIT: ..."] {
            let reply = format!(
                "{progress}\r{}",
                frames(ECU_REPLY, &[0x62, 0xF1, 0x90, 0x41])
            );
            assert_eq!(read(&did_pipe(&reply)), Ok(vec![0x41]), "{progress}");
        }
    }

    #[test]
    fn bus_init_lines_alone_are_no_frames_for_the_did_read() {
        let lines = [
            "BUS INIT: ...OK".to_owned(),
            "BUS INIT: ...ERROR".to_owned(),
        ];
        let mut pending = 0;
        assert_eq!(
            scan_service_reply(&lines, ECU_REPLY, 0x22, &[0xF1, 0x90], &mut pending),
            Ok(None)
        );
        assert_eq!(pending, 0);
        // As with NO DATA, no reply from the ECU is a timeout of the read, not a
        // protocol error.
        assert_eq!(
            read(&did_pipe("BUS INIT: ...ERROR\r")),
            Err(CoreError::Timeout)
        );
    }

    #[test]
    fn a_bus_init_line_does_not_count_as_a_tester_present_answer_or_error() {
        let pipe = tester_present_pipe("BUS INIT: ...ERROR\r");
        assert_eq!(
            link(pipe).tester_present(ECU, ECU_REPLY),
            Ok(TesterPresentReply::Silent)
        );
    }

    fn functional(text: &str) -> Result<Vec<FunctionalReply>, CoreError> {
        let responders = [FunctionalResponder {
            response_id: ECU_REPLY,
            flow_control_id: ECU,
        }];
        let text = format!("{SETUP}{text}");
        link(ScriptedStream::with_chunks(&text, 5).with_dpn("6")).request_functional(
            FUNCTIONAL_ID,
            &[0x01, 0x00],
            &responders,
            Duration::ZERO,
        )
    }

    #[test]
    fn a_bus_init_line_before_the_reply_is_skipped_by_the_functional_request() {
        assert_eq!(
            functional("0100\rSEARCHING...\rBUS INIT: ...OK\r7E8 06 41 00 BE 3E A8 13 \r\r>"),
            Ok(vec![FunctionalReply {
                id: ECU_REPLY,
                payload: Ok(vec![0x41, 0x00, 0xBE, 0x3E, 0xA8, 0x13]),
            }])
        );
    }

    #[test]
    fn bus_init_lines_alone_are_no_frames_for_the_functional_request() {
        assert_eq!(
            functional("0100\rBUS INIT: ...OK\rBUS INIT: ...ERROR\r\r>"),
            Ok(vec![])
        );
    }

    #[test]
    fn an_error_line_after_bus_init_still_fails_the_functional_request() {
        assert_eq!(
            functional("0100\rBUS INIT: ...ERROR\rUNABLE TO CONNECT\r\r>"),
            Err(CoreError::Adapter {
                code: 0,
                description: "UNABLE TO CONNECT after 0100".to_owned(),
            })
        );
    }

    // The assembler. All frames are hand-built, not captured from a device.

    fn lines(text: &str) -> Vec<String> {
        text.split('\r')
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// A synthetic VIN, not a real vehicle's.
    const VIN: &[u8; 17] = b"1HGCM82633A004352";

    /// The mode 09 PID 02 reply message: service, PID, item count, then the VIN.
    fn vin_message() -> Vec<u8> {
        let mut message = vec![0x49, 0x02, 0x01];
        message.extend_from_slice(VIN);
        message
    }

    #[test]
    fn a_single_frame_assembles_to_one_message() {
        let text = frames(ECU_REPLY, &[0x41, 0x00, 0xBE]);
        assert_eq!(
            assemble_messages(&lines(&text), ECU_REPLY),
            Ok(vec![vec![0x41, 0x00, 0xBE]])
        );
    }

    #[test]
    fn a_first_frame_and_consecutive_frames_assemble_to_one_message() {
        let message = vin_message();
        let text = frames(ECU_REPLY, &message);
        assert!(text.starts_with("7E8 10 14 49 02 01"));
        assert_eq!(
            assemble_messages(&lines(&text), ECU_REPLY),
            Ok(vec![message])
        );
    }

    #[test]
    fn interleaved_frames_from_two_responders_assemble_independently() {
        let first: Vec<u8> = (0..20).collect();
        let second: Vec<u8> = (100..120).collect();
        let a = lines(&frames(0x7E8, &first));
        let b = lines(&frames(0x7E9, &second));
        let mixed: Vec<String> = a
            .iter()
            .zip(&b)
            .flat_map(|(x, y)| [x.clone(), y.clone()])
            .collect();
        assert_eq!(mixed.len(), a.len() * 2);
        assert_eq!(assemble_messages(&mixed, 0x7E8), Ok(vec![first]));
        assert_eq!(assemble_messages(&mixed, 0x7E9), Ok(vec![second]));
        assert_eq!(assemble_messages(&mixed, 0x7EA), Ok(vec![]));
    }

    #[test]
    fn a_missing_consecutive_frame_is_refused() {
        // 20 bytes need a first frame and two consecutive frames; the second is dropped.
        let mut all = lines(&frames(ECU_REPLY, &vin_message()));
        all.pop();
        assert_eq!(
            assemble_messages(&all, ECU_REPLY),
            Err(CoreError::Protocol {
                what: "ELM327 reply frame is shorter than its length"
            })
        );
        // The first of the two consecutive frames dropped: the next is out of sequence.
        let mut all = lines(&frames(ECU_REPLY, &vin_message()));
        all.remove(1);
        assert_eq!(
            assemble_messages(&all, ECU_REPLY),
            Err(CoreError::Protocol {
                what: "ELM327 consecutive frame out of sequence"
            })
        );
    }

    #[test]
    fn an_out_of_sequence_or_orphan_consecutive_frame_is_refused() {
        let out_of_order = lines("7E8 10 14 49 02 01 31 48 47 \r7E8 22 43 4D 38 32 36 33 33 \r");
        assert_eq!(
            assemble_messages(&out_of_order, ECU_REPLY),
            Err(CoreError::Protocol {
                what: "ELM327 consecutive frame out of sequence"
            })
        );
        let orphan = lines("7E8 21 43 4D 38 32 36 33 33 \r");
        assert_eq!(
            assemble_messages(&orphan, ECU_REPLY),
            Err(CoreError::Protocol {
                what: "ELM327 consecutive frame without a first frame"
            })
        );
    }

    #[test]
    fn the_sequence_number_wraps_from_15_to_0() {
        // 6 bytes in the first frame, then 7 per frame: 16 consecutive frames reach
        // sequence 15, and the 17th is sequence 0.
        let message: Vec<u8> = (0..6 + 7 * 16 + 3).map(|n| n as u8).collect();
        let all = lines(&frames(ECU_REPLY, &message));
        assert_eq!(all.len(), 1 + 17);
        assert!(all[15].starts_with("7E8 2F "));
        assert!(all[16].starts_with("7E8 20 "));
        assert_eq!(assemble_messages(&all, ECU_REPLY), Ok(vec![message]));
    }

    #[test]
    fn a_functional_request_returns_a_multi_frame_vin_reply() {
        let responders = [FunctionalResponder {
            response_id: ECU_REPLY,
            flow_control_id: ECU,
        }];
        let text = format!("{SETUP}0902\r{}\r>", frames(ECU_REPLY, &vin_message()));
        let replies = link(ScriptedStream::with_chunks(&text, 5).with_dpn("6"))
            .request_functional(FUNCTIONAL_ID, &[0x09, 0x02], &responders, Duration::ZERO)
            .unwrap();
        assert_eq!(
            replies,
            vec![FunctionalReply {
                id: ECU_REPLY,
                payload: Ok(vin_message()),
            }]
        );
        assert_eq!(&replies[0].payload.as_ref().unwrap()[3..], VIN);
    }

    #[test]
    fn functional_replies_from_two_ecus_assemble_per_responder() {
        let responders = [
            FunctionalResponder {
                response_id: 0x7E8,
                flow_control_id: 0x7E0,
            },
            FunctionalResponder {
                response_id: 0x7E9,
                flow_control_id: 0x7E1,
            },
        ];
        let a = lines(&frames(0x7E8, &vin_message()));
        // The second ECU's reply is a malformed single frame: its failure is its own.
        let text = format!(
            "{SETUP}0902\r{}\r7E9 06 49 02 \r{}\r{}\r>",
            a[0], a[1], a[2]
        );
        let replies = link(ScriptedStream::with_chunks(&text, 5).with_dpn("6"))
            .request_functional(FUNCTIONAL_ID, &[0x09, 0x02], &responders, Duration::ZERO)
            .unwrap();
        assert_eq!(replies.len(), 2);
        assert_eq!(
            (replies[0].id, &replies[0].payload),
            (0x7E8, &Ok(vin_message()))
        );
        assert_eq!(replies[1].id, 0x7E9);
        assert!(matches!(
            replies[1].payload,
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn an_adapter_that_refuses_the_addressing_commands_stops_the_read() {
        let pipe = ScriptedStream::with_chunks(
            &format!("{BASE_SETUP}{PROBED}ATSH7E0\r?\r\r>{RESTORED}"),
            6,
        )
        .with_dpn("6");
        assert_eq!(
            read(&pipe),
            Err(CoreError::Adapter {
                code: 0,
                description: "? after ATSH7E0".to_owned(),
            })
        );
        assert_eq!(
            *pipe.written.lock().unwrap(),
            writes(
                &BASE_WRITES,
                &[
                    RESTORE[0],
                    RESTORE[1],
                    "0100\r",
                    "ATDPN\r",
                    "ATSH7E0\r",
                    RESTORE[0],
                    RESTORE[1]
                ]
            )
        );
    }

    // Header ownership: the link records what it did to the transmit header and
    // receive filter, and finishes or retries the restore itself.

    fn did_reply() -> String {
        frames(ECU_REPLY, &[0x62, 0xF1, 0x90, 0x41])
    }

    /// A functional link on 7DF, then a DID read whose restore answers `ATAR` with `?`.
    /// `then` is scripted after the failed restore.
    fn link_with_a_failed_restore(then: &str) -> (Elm327Link<ScriptedStream>, ScriptedStream) {
        let stream = ScriptedStream::with_chunks(
            &format!(
                "{BASE_SETUP}{PROBED}{ADDRESSING}22F190\r{}\r>ATAR\r?\r\r>{then}",
                did_reply()
            ),
            6,
        )
        .with_dpn("6");
        (link(stream.clone()), stream)
    }

    fn adapter_refused(command: &str) -> CoreError {
        CoreError::Adapter {
            code: 0,
            description: format!("? after {command}"),
        }
    }

    #[test]
    fn a_failed_restore_is_retried_before_the_next_functional_request() {
        let (mut link, stream) = link_with_a_failed_restore(&format!("{RESTORED}{ONE_ECU}"));
        // The read worked; the restore failure is what the call reports.
        assert_eq!(
            link.read_data_by_identifier(ECU, ECU_REPLY, 0xF190),
            Err(adapter_refused("ATAR"))
        );
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        let written = stream.written.lock().unwrap();
        assert_eq!(
            written[written.len() - 3..],
            ["ATAR\r", "ATSH7DF\r", "0100\r"]
        );
    }

    #[test]
    fn a_restore_that_fails_again_refuses_the_request_and_sends_nothing_on_the_bus() {
        let (mut link, stream) =
            link_with_a_failed_restore(&format!("ATAR\r?\r\r>{RESTORED}{ONE_ECU}"));
        let _ = link.read_data_by_identifier(ECU, ECU_REPLY, 0xF190);
        assert_eq!(mode_01(&mut link), Err(adapter_refused("ATAR")));
        // The only 0100 so far is the probe, sent before the ECU was addressed: the refused
        // request sent nothing on the bus.
        let mode_01s = |s: &ScriptedStream| {
            s.written
                .lock()
                .unwrap()
                .iter()
                .filter(|w| *w == "0100\r")
                .count()
        };
        assert_eq!(mode_01s(&stream), 1);
        // No permanent latch: once the adapter answers, the link works again.
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        let written = stream.written.lock().unwrap();
        assert_eq!(
            written[written.len() - 3..],
            ["ATAR\r", "ATSH7DF\r", "0100\r"]
        );
    }

    #[test]
    fn a_failed_read_does_not_hide_a_failed_restore() {
        let stream = ScriptedStream::with_chunks(
            &format!(
                "{BASE_SETUP}{PROBED}{ADDRESSING}22F190\r7E8 03 7F 22 33 \r\r>ATAR\r?\r\r>{RESTORED}{ONE_ECU}"
            ),
            6,
        )
        .with_dpn("6");
        let mut link = link(stream.clone());
        // The read error is the one returned, as before.
        assert_eq!(
            link.read_data_by_identifier(ECU, ECU_REPLY, 0xF190),
            Err(CoreError::NegativeResponse {
                service: 0x22,
                code: 0x33
            })
        );
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        let written = stream.written.lock().unwrap();
        assert_eq!(
            written[written.len() - 3..],
            ["ATAR\r", "ATSH7DF\r", "0100\r"]
        );
    }

    #[test]
    fn a_known_functional_header_is_not_set_again() {
        let stream =
            ScriptedStream::with_chunks(&format!("{SETUP}{ONE_ECU}{ONE_ECU}"), 5).with_dpn("6");
        let mut link = link(stream.clone());
        assert_eq!(link.initialise(), Ok(()));
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        let written = stream.written.lock().unwrap();
        assert_eq!(written.iter().filter(|w| *w == "ATSH7DF\r").count(), 1);
    }

    #[test]
    fn a_header_write_that_the_stream_reports_as_failed_still_marks_the_header_unknown() {
        let stream =
            ScriptedStream::with_chunks(&format!("{SETUP}{ONE_ECU}{RESTORED}{ONE_ECU}"), 5)
                .with_dpn("6");
        let mut link = link(stream.clone());
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        // Setup, header, 0100 and ATDPN are written; the link closes before ATSH7E0.
        let sent = stream.written.lock().unwrap().len();
        *stream.broken_after.lock().unwrap() = Some(sent);
        assert!(matches!(
            link.read_data_by_identifier(ECU, ECU_REPLY, 0xF190),
            Err(CoreError::Transport { .. })
        ));
        // The stream recovers. The link must not trust the old header.
        *stream.broken_after.lock().unwrap() = None;
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        let written = stream.written.lock().unwrap();
        assert_eq!(written[sent..], ["ATAR\r", "ATSH7DF\r", "0100\r"]);
    }

    #[test]
    fn a_refused_atcra_marks_unknown_and_the_restore_runs() {
        let stream = ScriptedStream::with_chunks(
            &format!(
                "{SETUP}{ONE_ECU}ATSH7E0\rOK\r\r>ATCRA7E8\r?\r\r>ATAR\r?\r\r>{RESTORED}{ONE_ECU}"
            ),
            5,
        )
        .with_dpn("6");
        let mut link = link(stream.clone());
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        let sent = stream.written.lock().unwrap().len();
        // The ATCRA refusal is the error; the restore (also refused here) is not lost.
        assert_eq!(
            link.read_data_by_identifier(ECU, ECU_REPLY, 0xF190),
            Err(adapter_refused("ATCRA7E8"))
        );
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        let written = stream.written.lock().unwrap();
        assert_eq!(
            written[sent..],
            [
                "ATSH7E0\r",
                "ATCRA7E8\r",
                "ATAR\r",
                "ATAR\r",
                "ATSH7DF\r",
                "0100\r"
            ]
        );
    }

    #[test]
    fn initialise_failing_at_atsh7df_leaves_the_header_unknown_and_the_next_request_finishes_setup()
    {
        let stream = ScriptedStream::with_chunks(
            &format!("{BASE_SETUP}ATAR\rOK\r\r>ATSH7DF\r?\r\r>{RESTORED}{ONE_ECU}"),
            5,
        )
        .with_dpn("6");
        let mut link = link(stream.clone());
        assert_eq!(link.initialise(), Err(adapter_refused("ATSH7DF")));
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        // ATE0 to ATS1 answered once and are not repeated.
        assert_eq!(
            *stream.written.lock().unwrap(),
            writes(&SETUP_WRITES, &["ATAR\r", "ATSH7DF\r", "0100\r", "ATDPN\r"])
        );
    }

    #[test]
    fn a_functional_request_on_a_fresh_link_sets_the_header_without_initialise() {
        let stream = ScriptedStream::with_chunks(&format!("{SETUP}{ONE_ECU}"), 5).with_dpn("6");
        assert_eq!(mode_01(&mut link(stream.clone())).map(|r| r.len()), Ok(1));
        assert_eq!(
            *stream.written.lock().unwrap(),
            writes(&SETUP_WRITES, &["0100\r", "ATDPN\r"])
        );
    }

    #[test]
    fn a_failed_setup_command_is_retried_by_the_next_request() {
        let stream = ScriptedStream::with_chunks(
            &format!(
                "{ATI}ATE0\rOK\r\r>ATH1\rOK\r\r>ATS1\r?\r\r>\
                 {ECHO_HEADERS_SPACES}{RESTORED}{ONE_ECU}"
            ),
            5,
        )
        .with_dpn("6");
        let mut link = link(stream.clone());
        assert_eq!(mode_01(&mut link), Err(adapter_refused("ATS1")));
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        // Setup starts again at ATE0 (ATI was answered and is not repeated), and
        // nothing reached the bus before it passed.
        assert_eq!(
            *stream.written.lock().unwrap(),
            writes(
                &BASE_WRITES,
                &[
                    "ATE0\r",
                    "ATH1\r",
                    "ATS1\r",
                    "ATAR\r",
                    "ATSH7DF\r",
                    "0100\r",
                    "ATDPN\r"
                ]
            )
        );
    }

    // The ATI identity check.

    /// A port that answers `ATI` as something else, and nothing more.
    const NOT_AN_ELM: &str = "ATI\rSTN1110 v4.0\r\r>";

    fn not_elm327() -> CoreError {
        CoreError::Protocol { what: NOT_ELM327 }
    }

    fn physical_spec(wait: Duration) -> ExchangeSpec<'static> {
        ExchangeSpec {
            target: Some((ECU, ECU_REPLY)),
            reply: ReplyKind::Presence,
            wait,
        }
    }

    fn functional_spec(wait: Duration) -> ExchangeSpec<'static> {
        ExchangeSpec {
            target: None,
            reply: ReplyKind::Functional { responders: &[] },
            wait,
        }
    }

    #[test]
    fn a_non_elm327_ati_answer_refuses_every_entry_point_and_writes_only_ati() {
        type Call = fn(&mut Elm327Link<ScriptedStream>) -> Result<(), CoreError>;
        let calls: [(&str, Call); 5] = [
            ("initialise", |l| l.initialise()),
            ("identify", |l| l.identify().map(drop)),
            ("read_data_by_identifier", |l| {
                l.read_data_by_identifier(ECU, ECU_REPLY, 0xF190).map(drop)
            }),
            ("tester_present", |l| {
                l.tester_present(ECU, ECU_REPLY).map(drop)
            }),
            ("request_functional", |l| mode_01(l).map(drop)),
        ];
        // Matching is case-sensitive, as on the desktop.
        for answer in ["STN1110 v4.0", "elm327 v1.5", "Not an ELM327"] {
            for (name, call) in calls {
                let stream =
                    ScriptedStream::with_chunks(&format!("ATI\r{answer}\r\r>"), 5).with_dpn("6");
                assert_eq!(call(&mut link(stream.clone())), Err(not_elm327()), "{name}");
                assert_eq!(*stream.written.lock().unwrap(), ["ATI\r"], "{name}");
            }
        }
    }

    #[test]
    fn the_base_exchange_checks_identity_first_for_either_spec() {
        let wait = Duration::from_millis(200);
        for spec in [functional_spec(wait), physical_spec(wait)] {
            let stream = ScriptedStream::with_chunks(NOT_AN_ELM, 5);
            let mut link = link(stream.clone());
            assert!(matches!(
                link.exchange("0100", &spec),
                Err(CoreError::Protocol { what: NOT_ELM327 })
            ));
            assert_eq!(*stream.written.lock().unwrap(), ["ATI\r"]);
        }
    }

    #[test]
    fn ati_is_sent_once_per_link() {
        let stream = ScriptedStream::with_chunks(
            &format!(
                "{SETUP}AT@1\rNO DATA\r\r>ATDP\rNO DATA\r\r>ATRV\rNO DATA\r\r>\
                 {ONE_ECU}"
            ),
            5,
        )
        .with_dpn("6");
        let mut link = link(stream.clone());
        assert_eq!(link.initialise(), Ok(()));
        assert!(link.identify().is_ok());
        assert_eq!(mode_01(&mut link).map(|r| r.len()), Ok(1));
        let written = stream.written.lock().unwrap();
        assert_eq!(written.iter().filter(|w| *w == "ATI\r").count(), 1);
    }

    #[test]
    fn a_failed_ati_is_not_remembered_as_a_refusal_or_an_identity() {
        let stream = ScriptedStream::with_chunks(&format!("ATI\r?\r\r>{NOT_AN_ELM}{SETUP}"), 5);
        let mut link = link(stream.clone());
        assert_eq!(link.initialise(), Err(NO_IDENTITY));
        assert_eq!(link.initialise(), Err(not_elm327()));
        assert_eq!(link.initialise(), Ok(()));
        let written = stream.written.lock().unwrap();
        assert_eq!(written.iter().filter(|w| *w == "ATI\r").count(), 3);
    }

    #[test]
    fn an_ati_that_times_out_or_drops_bytes_or_hits_a_broken_link_writes_nothing_more() {
        let silent = ScriptedStream::default().then_silent();
        let dropped = ScriptedStream::with_chunks(ATI, 5);
        // `command` clears the count once before writing; the read then sees the drop.
        dropped.dropped.lock().unwrap().extend([0, 1]);
        let broken = ScriptedStream::with_chunks(ATI, 5);
        *broken.broken_after.lock().unwrap() = Some(0);
        for (stream, expected, written_once) in [
            (silent, CoreError::Timeout, true),
            (
                dropped,
                CoreError::Transport {
                    reason: TransportReason::Other,
                },
                true,
            ),
            (
                broken,
                CoreError::Transport {
                    reason: TransportReason::Disconnected,
                },
                false,
            ),
        ] {
            let mut link = link(stream.clone());
            assert_eq!(link.initialise(), Err(expected));
            // Only ATI went out: no setting and no request follows a failed ATI.
            let written = stream.written.lock().unwrap().clone();
            assert_eq!(written, if written_once { vec!["ATI\r"] } else { vec![] });
        }
    }

    #[test]
    fn an_id_or_protocol_refusal_still_writes_nothing_before_identity() {
        let stream = ScriptedStream::with_chunks(BASE_SETUP, 5);
        let mut link = link(stream.clone());
        assert!(matches!(
            link.tester_present(0x800, ECU_REPLY),
            Err(CoreError::InvalidArgument { .. })
        ));
        link.protocol_refused = Some(CoreError::Adapter {
            code: 0,
            description: "refused".to_owned(),
        });
        let wait = Duration::from_millis(200);
        assert!(link.exchange("0100", &functional_spec(wait)).is_err());
        assert!(link.exchange("3E00", &physical_spec(wait)).is_err());
        assert!(stream.written.lock().unwrap().is_empty());
    }

    // The terminal path: `terminal_command` takes only what the shared allow-list passed.

    fn allowed(command: &str) -> TerminalCommand {
        check_terminal_command(command).expect("on the allow-list")
    }

    #[test]
    fn a_terminal_request_runs_the_identity_setup_header_and_protocol_checks_first() {
        let stream = ScriptedStream::with_chunks(&format!("{SETUP}{TWO_ECUS}"), 5).with_dpn("A6");
        let mut link = link(stream.clone());
        // The reply is the lines the adapter sent, without the echo and SEARCHING....
        assert_eq!(
            link.terminal_command(&allowed("01 00")),
            Ok(vec![
                "7E8 06 41 00 BE 3E A8 13".to_owned(),
                "7E9 06 41 00 98 18 00 01".to_owned(),
            ])
        );
        assert_eq!(
            *stream.written.lock().unwrap(),
            writes(&SETUP_WRITES, &["0100\r", "ATDPN\r"])
        );
    }

    #[test]
    fn every_accepted_request_class_goes_out_as_hex_after_the_checks() {
        for (typed, wire) in [
            ("22 F1 90", "22F190"),
            ("19 02 FF", "1902FF"),
            ("3E 00", "3E00"),
            ("02 0C 00", "020C00"),
            ("03", "03"),
        ] {
            let stream =
                ScriptedStream::with_chunks(&format!("{SETUP}{wire}\r7E8 03 7F 22 31 \r\r>"), 5)
                    .with_dpn("A6");
            let mut link = link(stream.clone());
            assert_eq!(
                link.terminal_command(&allowed(typed)),
                Ok(vec!["7E8 03 7F 22 31".to_owned()]),
                "{typed}"
            );
            let wire_write = format!("{wire}\r");
            assert_eq!(
                *stream.written.lock().unwrap(),
                writes(&SETUP_WRITES, &[wire_write.as_str(), "ATDPN\r"]),
                "{typed}"
            );
        }
    }

    #[test]
    fn an_adapter_error_or_no_data_is_shown_not_raised() {
        for text in ["?", "NO DATA"] {
            let stream =
                ScriptedStream::with_chunks(&format!("{SETUP}0100\r{text}\r\r>"), 5).with_dpn("A0");
            let mut link = link(stream);
            assert_eq!(
                link.terminal_command(&allowed("0100")),
                Ok(vec![text.to_owned()])
            );
        }
    }

    #[test]
    fn a_terminal_request_on_another_protocol_is_refused_and_the_link_stays_refused() {
        let stream = ScriptedStream::with_chunks(&format!("{SETUP}{TWO_ECUS}"), 5)
            .with_dpn("A7")
            .then("ATDP\rAUTO, ISO 15765-4 (CAN 29/500)\r\r>");
        let mut link = link(stream.clone());
        assert!(matches!(
            link.terminal_command(&allowed("0100")),
            Err(CoreError::Adapter { .. })
        ));
        let written = stream.written.lock().unwrap().len();
        assert!(matches!(
            link.terminal_command(&allowed("0100")),
            Err(CoreError::Adapter { .. })
        ));
        assert_eq!(stream.written.lock().unwrap().len(), written);
    }

    #[test]
    fn a_terminal_request_sets_the_functional_header_when_it_is_not_confirmed() {
        // A fresh link, no `initialise`: the header is set before the request.
        let stream = ScriptedStream::with_chunks(&format!("{SETUP}{TWO_ECUS}"), 5).with_dpn("A6");
        let mut link = link(stream.clone());
        link.terminal_command(&allowed("0100")).expect("reply");
        let written = stream.written.lock().unwrap();
        let at = |w: &str| written.iter().position(|x| x == w).expect(w);
        assert!(at("ATI\r") < at("ATE0\r") && at("ATSH7DF\r") < at("0100\r"));
    }

    #[test]
    fn a_terminal_at_query_checks_identity_only_and_ati_is_sent_once() {
        let stream = ScriptedStream::with_chunks(&format!("{ATI}ATRV\r12.6V\r\r>"), 5);
        let mut link = link(stream.clone());
        assert_eq!(
            link.terminal_command(&allowed("AT RV")),
            Ok(vec!["12.6V".to_owned()])
        );
        assert_eq!(
            link.terminal_command(&allowed("ati")),
            Ok(vec!["ELM327 v2.3".to_owned()])
        );
        assert_eq!(*stream.written.lock().unwrap(), ["ATI\r", "ATRV\r"]);
    }

    #[test]
    fn a_terminal_command_on_a_port_that_is_not_an_elm327_writes_only_ati() {
        for command in ["ATRV", "0100"] {
            let stream = ScriptedStream::with_chunks(NOT_AN_ELM, 5);
            let mut link = link(stream.clone());
            assert_eq!(link.terminal_command(&allowed(command)), Err(not_elm327()));
            assert_eq!(*stream.written.lock().unwrap(), ["ATI\r"], "{command}");
        }
    }
}
