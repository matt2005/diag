//! Minimal ELM327 text handling over a `ByteStream`: reply framing at the `>` prompt,
//! echo and `SEARCHING...` removal, a functional mode 01 request, and a read-only
//! ReadDataByIdentifier (0x22) to one ECU. Only what those reads need; this is not the
//! AT command set.
//!
//! The crate is platform-free (AD-1): it knows nothing of Android, UniFFI, serial ports or
//! USB. The caller supplies the bytes through `ByteStream`.

use std::time::{Duration, Instant};

use opencardev_core::{CoreError, TransportReason};
use opencardev_link::{FunctionalMessageLink, FunctionalReply, FunctionalResponder};

/// The 11-bit functional request ID an ELM327 uses by default.
const FUNCTIONAL_ID: u32 = 0x7DF;

/// ReadDataByIdentifier. The only service this module sends to a single ECU; the request
/// is built from this constant alone, so no caller can pick another service byte.
const SERVICE_READ_DATA_BY_IDENTIFIER: u8 = 0x22;
const SERVICE_TESTER_PRESENT: u8 = 0x3E;

/// The first byte of a negative response, and the code that asks the tester to wait.
const NEGATIVE_RESPONSE: u8 = 0x7F;
const RESPONSE_PENDING: u8 = 0x78;

/// Response-pending replies accepted before a read times out (as `Timing::default`).
const MAX_PENDING: u32 = 10;

/// The highest 11-bit CAN ID.
const MAX_STANDARD_ID: u32 = 0x7FF;

/// How long one command may take. On protocol AUTO the first OBD request makes the
/// ELM327 search for the protocol, which takes seconds, so the service's P2 is not
/// enough. `initialise` now fixes the protocol, but the wait is kept for an adapter
/// that is slow to open the bus.
const DEFAULT_REPLY_WAIT: Duration = Duration::from_secs(8);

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

fn compact(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// An ELM327 adapter behind a byte stream.
pub struct Elm327Link<S: ByteStream> {
    stream: S,
    framer: ReplyFramer,
    reply_wait: Duration,
}

impl<S: ByteStream> Elm327Link<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            framer: ReplyFramer::default(),
            reply_wait: DEFAULT_REPLY_WAIT,
        }
    }

    /// Overrides how long one command may take.
    pub fn with_reply_wait(mut self, wait: Duration) -> Self {
        self.reply_wait = wait;
        self
    }

    /// Echo off, headers on (to learn which ECU answered), spaces on, then the addressing
    /// and the protocol every request here assumes. Each must answer `OK`.
    ///
    /// `ATAR` and `ATSH7DF` put back automatic receive filtering and the functional
    /// request ID. A physical request (`read_data_by_identifier`, `tester_present`) points
    /// the adapter at one ECU and restores it afterwards, but that restore can fail, and
    /// another client may have changed the addressing before this one. Setting it here
    /// means a functional request is never sent on a physical ID or filtered to one
    /// reply ID left over from an earlier call.
    ///
    /// `ATSP6` fixes ISO 15765-4 CAN, 11-bit IDs, 500 kbit/s, so the adapter does not
    /// search its AUTO protocol list, which would try other buses (and their wake-up or
    /// initialisation traffic) before CAN. The consequence: a vehicle that is not on
    /// CAN 11/500 (J1850, ISO 9141, KWP2000, or CAN 29-bit or 250 kbit/s) will not
    /// answer anything on this path. It is the only protocol the reply parser handles
    /// anyway (11-bit IDs only). The OpenDIAG firmware keeps no EEPROM, so `ATSP` is not
    /// stored there (`elm327_at.c`, the `SP`/`TP` case); on another ELM327 it may become
    /// the stored default.
    pub fn initialise(&mut self) -> Result<(), CoreError> {
        let functional_header = format!("ATSH{FUNCTIONAL_ID:03X}");
        for command in ["ATE0", "ATH1", "ATS1", "ATAR", &functional_header, "ATSP6"] {
            let lines = self.command(command)?;
            if !lines.iter().any(|line| line == "OK") {
                return Err(CoreError::Protocol {
                    what: "ELM327 did not accept a setup command",
                });
            }
        }
        Ok(())
    }

    /// Read-only identity queries: `ATI`, `AT@1`, `ATDP`, `ATDPN` and `ATRV`. None of them
    /// changes the adapter's settings or sends anything on the bus. `ATI` must answer;
    /// the others are optional, because clones and older firmware often leave them out.
    /// An optional query that times out or is refused (`?`) is left as `None` and the
    /// call goes on; a transport failure (a closed or broken link) still fails it.
    pub fn identify(&mut self) -> Result<AdapterInfo, CoreError> {
        let version = self.query("ATI")?.ok_or(CoreError::Protocol {
            what: "ELM327 did not identify itself",
        })?;
        Ok(AdapterInfo {
            version,
            device_description: self.optional_query("AT@1")?,
            protocol: self.optional_query("ATDP")?,
            protocol_number: self.optional_query("ATDPN")?,
            battery_volts: self.optional_query("ATRV")?,
        })
    }

    /// `query` for an answer the caller can do without: a timeout becomes `None`. Any
    /// other error (a transport failure, a dropped byte) is still returned.
    fn optional_query(&mut self, command: &str) -> Result<Option<String>, CoreError> {
        match self.query(command) {
            Err(CoreError::Timeout) => Ok(None),
            other => other,
        }
    }

    /// The first reply line of one command, or `None` for a missing, `NO DATA` or error reply.
    fn query(&mut self, command: &str) -> Result<Option<String>, CoreError> {
        let reply = self.command(command)?.into_iter().find(|line| line != "OK");
        Ok(reply.filter(|line| line != "NO DATA" && adapter_error(line).is_none()))
    }

    /// Sends one command and returns the reply lines, without the echo of the command
    /// and without `SEARCHING...`.
    fn command(&mut self, command: &str) -> Result<Vec<String>, CoreError> {
        self.framer.clear();
        // Bytes dropped before this command cannot belong to its reply.
        let _ = self.stream.take_dropped_bytes();
        self.stream.write(format!("{command}\r").as_bytes())?;
        self.read_reply(command)
    }

    /// Waits for the next reply at the `>` prompt and returns its lines, minus the
    /// echo of `command` and `SEARCHING...`. Writes nothing, so it also collects a
    /// later reply to a command already sent (pass `""` as `command` then).
    fn read_reply(&mut self, command: &str) -> Result<Vec<String>, CoreError> {
        let deadline = Instant::now() + self.reply_wait;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(CoreError::Timeout);
            }
            let received = self.stream.read(deadline - now)?;
            // A drop means a reply may be partial, so it is an error even if a
            // complete-looking reply follows.
            if self.stream.take_dropped_bytes() > 0 {
                self.framer.clear();
                return Err(CoreError::Transport {
                    reason: TransportReason::Other,
                });
            }
            if let Some(bytes) = received {
                self.framer.push(&bytes);
            }
            if let Some(lines) = self.framer.next_reply() {
                let echo = compact(command);
                return Ok(lines
                    .into_iter()
                    .filter(|line| compact(line) != echo && !line.starts_with("SEARCHING"))
                    .collect());
            }
        }
    }

    /// Sends one adapter setting and requires `OK`.
    fn set(&mut self, command: &str) -> Result<(), CoreError> {
        let lines = self.command(command)?;
        // Names the setting that was refused, so a bare `?` on screen says which one.
        if let Some(line) = lines.iter().find(|line| adapter_error(line).is_some()) {
            return Err(CoreError::Adapter {
                code: 0,
                description: format!("{line} after {command}"),
            });
        }
        if !lines.iter().any(|line| line == "OK") {
            return Err(CoreError::Protocol {
                what: "ELM327 did not accept an addressing command",
            });
        }
        Ok(())
    }

    /// Reads one data identifier (service 0x22) from the ECU at `request_id` and returns
    /// the data after the DID echo. Read-only: no session, security, write, clear or
    /// reset service is sent.
    ///
    /// Only 11-bit CAN IDs (0x000 to 0x7FF) are supported for now; anything larger is
    /// refused with `InvalidArgument` before a byte is written. The adapter is pointed
    /// at the ECU with `ATSH` and `ATCRA`, and afterwards, on success and on error,
    /// put back with `ATAR` and `ATSH 7DF` so later mode 01 queries behave as before.
    /// If that restore itself fails (a dead pipe, for instance) the failure is reported
    /// only when the read succeeded. A failed restore does not carry over to a later
    /// request made after `initialise`, which sets `ATAR` and `ATSH 7DF` again.
    pub fn read_data_by_identifier(
        &mut self,
        request_id: u32,
        response_id: u32,
        did: u16,
    ) -> Result<Vec<u8>, CoreError> {
        check_standard_ids(request_id, response_id)?;
        let result = self.read_did_exchange(request_id, response_id, did);
        let restored = self
            .set("ATAR")
            .and_then(|()| self.set(&format!("ATSH{FUNCTIONAL_ID:03X}")));
        let data = result?;
        restored?;
        Ok(data)
    }

    fn read_did_exchange(
        &mut self,
        request_id: u32,
        response_id: u32,
        did: u16,
    ) -> Result<Vec<u8>, CoreError> {
        self.set(&format!("ATSH{request_id:03X}"))?;
        self.set(&format!("ATCRA{response_id:03X}"))?;
        // With ELM327 auto formatting on, the adapter adds the ISO-TP length byte, so
        // the wire carries 03 22 HH LL.
        let request: String = read_did_request(did)
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect();
        let mut lines = self.command(&request)?;
        let mut pending = 0;
        loop {
            match scan_did_reply(&lines, response_id, did, &mut pending)? {
                Some(data) => return Ok(data),
                // Response-pending: the final reply is still to come.
                None if pending > 0 => lines = self.read_reply("")?,
                // Nothing from the ECU, or only other IDs.
                None => return Err(CoreError::Timeout),
            }
        }
    }

    /// Sends TesterPresent (0x3E 0x00) to the ECU at `request_id` and reports whether
    /// anything answered on `response_id`. A positive or a negative reply both count,
    /// because an ECU that refuses the request is still there. Read-only: TesterPresent
    /// is the only service sent. The adapter is restored as in `read_data_by_identifier`.
    pub fn tester_present(&mut self, request_id: u32, response_id: u32) -> Result<bool, CoreError> {
        check_standard_ids(request_id, response_id)?;
        let result = self.tester_present_exchange(request_id, response_id);
        let restored = self
            .set("ATAR")
            .and_then(|()| self.set(&format!("ATSH{FUNCTIONAL_ID:03X}")));
        let answered = result?;
        restored?;
        Ok(answered)
    }

    fn tester_present_exchange(
        &mut self,
        request_id: u32,
        response_id: u32,
    ) -> Result<bool, CoreError> {
        self.set(&format!("ATSH{request_id:03X}"))?;
        self.set(&format!("ATCRA{response_id:03X}"))?;
        let lines = self.command(&tester_present_request())?;
        for line in &lines {
            if line == "NO DATA" || is_bus_init(line) {
                continue;
            }
            if let Some(error) = adapter_error(line) {
                return Err(error);
            }
            if let Ok((id, _)) = parse_frame_line(line)
                && id == response_id
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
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

/// Walks the lines of one reply: assembles the ISO-TP messages from `response_id`
/// (other IDs are ignored) and acts on the first decisive one. `Some` is the data after
/// the DID echo; `None` means no decisive message, with `pending` raised for each
/// response-pending seen.
fn scan_did_reply(
    lines: &[String],
    response_id: u32,
    did: u16,
    pending: &mut u32,
) -> Result<Option<Vec<u8>>, CoreError> {
    let short = || CoreError::Protocol {
        what: "ELM327 reply frame is shorter than its length",
    };
    // A first frame in progress: total length, bytes so far, next sequence number.
    let mut partial: Option<(usize, Vec<u8>, u8)> = None;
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
        let Some(message) = message else { continue };
        match message.as_slice() {
            [
                NEGATIVE_RESPONSE,
                SERVICE_READ_DATA_BY_IDENTIFIER,
                RESPONSE_PENDING,
                ..,
            ] => {
                *pending += 1;
                if *pending > MAX_PENDING {
                    return Err(CoreError::Timeout);
                }
            }
            [NEGATIVE_RESPONSE, SERVICE_READ_DATA_BY_IDENTIFIER, code, ..] => {
                return Err(CoreError::NegativeResponse {
                    service: SERVICE_READ_DATA_BY_IDENTIFIER,
                    code: *code,
                });
            }
            // A refusal of some other service is not an answer to this request.
            [NEGATIVE_RESPONSE, ..] => {}
            [first, body @ ..] if *first == SERVICE_READ_DATA_BY_IDENTIFIER + 0x40 => {
                return match body.strip_prefix(&did.to_be_bytes()) {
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
    if partial.is_some() {
        return Err(short());
    }
    Ok(None)
}

/// The adapter's progress report on a slow bus initialisation, `BUS INIT: ...OK` or
/// `BUS INIT: ...ERROR` (`elm327_at.c` prints it before the reply on a non-CAN protocol).
/// It is not data from an ECU, so the request loops skip it rather than parse it as a
/// header line. A failed init is skipped too: the OpenDIAG firmware sends nothing after
/// it, so the reply reads as silence, not as a failed call. An error line that does
/// follow (`?`, `UNABLE TO CONNECT`) still fails the call.
fn is_bus_init(line: &str) -> bool {
    line.starts_with("BUS INIT")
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
        || line == "STOPPED";
    is_error.then(|| CoreError::Adapter {
        code: 0,
        description: line.to_owned(),
    })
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

/// The functional mode 01 form of `parse_frame_line`: only single frames are handled,
/// so the payload is the data after the PCI byte.
fn parse_ecu_line(line: &str) -> Result<(u32, Result<Vec<u8>, CoreError>), CoreError> {
    let (id, bytes) = parse_frame_line(line)?;
    let payload = match bytes.split_first() {
        Some((pci, rest)) if pci >> 4 == 0 && rest.len() >= usize::from(pci & 0x0F) => {
            Ok(rest[..usize::from(pci & 0x0F)].to_vec())
        }
        Some((pci, _)) if pci >> 4 == 0 => Err(CoreError::Protocol {
            what: "ELM327 single frame is shorter than its length",
        }),
        _ => Err(CoreError::Protocol {
            what: "ELM327 multi-frame replies are not supported",
        }),
    };
    Ok((id, payload))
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
        let saved = self.reply_wait;
        self.reply_wait = saved.max(timeout);
        let lines = self.command(&request);
        self.reply_wait = saved;

        let mut replies: Vec<FunctionalReply> = Vec::new();
        for line in lines? {
            if line == "NO DATA" || is_bus_init(&line) {
                continue;
            }
            if let Some(error) = adapter_error(&line) {
                return Err(error);
            }
            let (id, payload) = parse_ecu_line(&line)?;
            // Ignore other IDs and later frames of an ECU already answered.
            if responders.iter().any(|r| r.response_id == id)
                && !replies.iter().any(|reply| reply.id == id)
            {
                replies.push(FunctionalReply { id, payload });
            }
        }
        Ok(replies)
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
    }

    impl ScriptedStream {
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
            if let Some(reply) = self.replies.lock().unwrap().pop_front() {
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
    const SETUP: &str = "ATE0\rOK\r\r>ATH1\rOK\r\r>ATS1\rOK\r\r>\
                         ATAR\rOK\r\r>ATSH7DF\rOK\r\r>ATSP6\rOK\r\r>";
    /// What `initialise` writes, in order.
    const SETUP_WRITES: [&str; 6] = [
        "ATE0\r",
        "ATH1\r",
        "ATS1\r",
        "ATAR\r",
        "ATSH7DF\r",
        "ATSP6\r",
    ];
    const TWO_ECUS: &str =
        "0100\rSEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r7E9 06 41 00 98 18 00 01 \r\r>";

    fn link(stream: ScriptedStream) -> Elm327Link<ScriptedStream> {
        Elm327Link::new(stream).with_reply_wait(Duration::from_millis(200))
    }

    #[test]
    fn initialise_sets_echo_headers_spaces_addressing_and_protocol_in_order() {
        let stream = ScriptedStream::with_chunks(SETUP, 5);
        assert_eq!(link(stream.clone()).initialise(), Ok(()));
        assert_eq!(*stream.written.lock().unwrap(), SETUP_WRITES);
    }

    #[test]
    fn initialise_fails_when_the_protocol_is_refused() {
        let text = SETUP.replace("ATSP6\rOK", "ATSP6\r?");
        let stream = ScriptedStream::with_chunks(&text, 5);
        assert_eq!(
            link(stream.clone()).initialise(),
            Err(CoreError::Protocol {
                what: "ELM327 did not accept a setup command",
            })
        );
        assert_eq!(*stream.written.lock().unwrap(), SETUP_WRITES);
    }

    #[test]
    fn framer_yields_the_same_replies_at_every_split_point() {
        let text = format!("{SETUP}{TWO_ECUS}");
        let whole = {
            let mut framer = ReplyFramer::default();
            framer.push(text.as_bytes());
            std::iter::from_fn(|| framer.next_reply()).collect::<Vec<_>>()
        };
        assert_eq!(whole.len(), 7);
        assert_eq!(whole[0], vec!["ATE0", "OK"]);
        assert_eq!(whole[5], vec!["ATSP6", "OK"]);
        assert_eq!(
            whole[6],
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
        let stream = ScriptedStream::with_chunks("ATI\rELM327 v1.5\r\r>", 4)
            .then_silent()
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
            ["ATI\r", "AT@1\r", "ATDP\r", "ATDPN\r", "ATRV\r"]
        );
    }

    #[test]
    fn every_optional_query_timing_out_still_identifies_the_adapter() {
        let stream = ScriptedStream::with_chunks("ATI\rELM327 v1.5\r\r>", 4)
            .then_silent()
            .then_silent()
            .then_silent()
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
    fn multi_frame_and_foreign_lines_are_handled() {
        assert!(matches!(
            parse_ecu_line("7E8 10 14 49 02 01 31 47 31"),
            Ok((0x7E8, Err(CoreError::Protocol { .. })))
        ));
        assert!(parse_ecu_line("CAN ERROR").is_err());
        assert!(adapter_error("CAN ERROR").is_some());
        assert!(adapter_error("7E8 06 41 00").is_none());
        assert!(matches!(
            parse_ecu_line("7E8 06 41 00"),
            Ok((0x7E8, Err(CoreError::Protocol { .. })))
        ));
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

    fn read(stream: &ScriptedStream) -> Result<Vec<u8>, CoreError> {
        link(stream.clone()).read_data_by_identifier(ECU, ECU_REPLY, 0xF190)
    }

    /// A stream that answers the addressing commands, then the request with `reply`
    /// (lines, no prompt), then the restore.
    fn did_pipe(reply: &str) -> ScriptedStream {
        ScriptedStream::with_chunks(&format!("{ADDRESSING}22F190\r{reply}\r>{RESTORED}"), 6)
    }

    fn tester_present_pipe(reply: &str) -> ScriptedStream {
        ScriptedStream::with_chunks(&format!("{ADDRESSING}3E00\r{reply}\r>{RESTORED}"), 6)
    }

    #[test]
    fn a_positive_tester_present_reply_means_the_ecu_answered() {
        let pipe = tester_present_pipe(&frames(ECU_REPLY, &[0x7E, 0x00]));
        assert_eq!(link(pipe).tester_present(ECU, ECU_REPLY), Ok(true));
    }

    #[test]
    fn a_negative_reply_still_counts_as_the_ecu_being_there() {
        let pipe = tester_present_pipe(&frames(ECU_REPLY, &[0x7F, 0x3E, 0x12]));
        assert_eq!(link(pipe).tester_present(ECU, ECU_REPLY), Ok(true));
    }

    #[test]
    fn a_silent_ecu_is_reported_as_not_answering_not_as_an_error() {
        let pipe = tester_present_pipe("NO DATA");
        assert_eq!(link(pipe).tester_present(ECU, ECU_REPLY), Ok(false));
    }

    #[test]
    fn a_reply_from_another_id_does_not_count() {
        let pipe = tester_present_pipe(&frames(0x7E9, &[0x7E, 0x00]));
        assert_eq!(link(pipe).tester_present(ECU, ECU_REPLY), Ok(false));
    }

    #[test]
    fn only_addressing_tester_present_and_restore_are_written() {
        let pipe = tester_present_pipe("NO DATA");
        let _ = link(pipe.clone()).tester_present(ECU, ECU_REPLY);
        assert_eq!(
            *pipe.written.lock().unwrap(),
            vec!["ATSH7E0\r", "ATCRA7E8\r", "3E00\r", RESTORE[0], RESTORE[1]]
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
                    description: text.to_owned()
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
            scan_did_reply(&lines, ECU_REPLY, 0xF190, &mut pending),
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
        assert_eq!(link(pipe).tester_present(ECU, ECU_REPLY), Ok(false));
    }

    fn functional(text: &str) -> Result<Vec<FunctionalReply>, CoreError> {
        let responders = [FunctionalResponder {
            response_id: ECU_REPLY,
            flow_control_id: ECU,
        }];
        link(ScriptedStream::with_chunks(text, 5)).request_functional(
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
                description: "UNABLE TO CONNECT".to_owned(),
            })
        );
    }

    #[test]
    fn an_adapter_that_refuses_the_addressing_commands_stops_the_read() {
        let pipe = ScriptedStream::with_chunks(&format!("ATSH7E0\r?\r\r>{RESTORED}"), 6);
        assert_eq!(
            read(&pipe),
            Err(CoreError::Adapter {
                code: 0,
                description: "? after ATSH7E0".to_owned(),
            })
        );
        assert_eq!(
            *pipe.written.lock().unwrap(),
            vec!["ATSH7E0\r", RESTORE[0], RESTORE[1]]
        );
    }
}
