// SPDX-License-Identifier: GPL-3.0-only
//! The byte stream under the J2534 binary link: the switch from ELM327 text to the link, and
//! the cutting of the received bytes into whole frames. Written once over `ByteStream`, so the
//! Android pipe and the desktop serial port run the same code.

use std::time::{Duration, Instant};

use opencardev_core::{CoreError, TransportReason};
use opencardev_elm327::{ByteStream, Elm327Link, adapter_error};
use opencardev_j2534_wire::frame::{CRC_SIZE, FRAGMENT_MAX, HEADER_SIZE, MAGIC, VERSION};
use opencardev_j2534_wire::session::{Transport, TransportError};

/// The documented command that selects the J2534 frontend. The firmware drops the spaces
/// before it matches, so this is the form the manual gives.
const ENTER_PASSTHRU: &[u8] = b"AT VIF PASSTHRU\r";

/// Reads spent clearing left-over input before a request.
const DRAIN_READS: usize = 64;

/// Drops what is waiting on the stream, so a late reply is not mistaken for the next
/// request's answer. Each read waits up to `wait`; the loop stops at the first read that
/// returns nothing (or fails), or after `DRAIN_READS`. Then the drop count is cleared, since
/// those bytes were thrown away on purpose.
pub(crate) fn drain<S: ByteStream>(stream: &mut S, wait: Duration) {
    for _ in 0..DRAIN_READS {
        if !matches!(stream.read(wait), Ok(Some(_))) {
            break;
        }
    }
    let _ = stream.take_dropped_bytes();
}

/// What one deadline-bounded read produced.
pub(crate) enum Chunk {
    /// The deadline had already passed; nothing was read.
    Expired,
    /// A read finished before the deadline: bytes, or `None` for a quiet stream.
    Bytes(Option<Vec<u8>>),
}

/// One read that waits no longer than `deadline`. A failed read is its error, and so is a
/// read after which the stream reports dropped bytes, because a message cut by a drop cannot
/// be trusted (`Transport`, `Other`). The deadline loop around it is the caller's, since what
/// an expired deadline means differs per caller.
pub(crate) fn read_chunk<S: ByteStream>(
    stream: &mut S,
    deadline: Instant,
) -> Result<Chunk, CoreError> {
    let now = Instant::now();
    if now >= deadline {
        return Ok(Chunk::Expired);
    }
    let received = stream.read(deadline - now)?;
    if stream.take_dropped_bytes() > 0 {
        return Err(CoreError::Transport {
            reason: TransportReason::Other,
        });
    }
    Ok(Chunk::Bytes(received))
}

/// Switches the adapter's data link to the J2534 binary frontend with `AT VIF PASSTHRU` and
/// requires `OK` (`opendiag-firmware/docs/at_commands.md`), waiting up to `reply_wait`.
///
/// The firmware answers `OK\r` and nothing else: no second CR and no `>` prompt
/// (`elm327_at_command_handler` in `elm327_at.c`), so this does not use the ELM327 link's
/// command path, which waits for the prompt. A line only counts once its terminator has
/// arrived. After `OK` the stream carries J2534 frames, not ELM327 text. A `Timeout` or a
/// transport error leaves it unknown whether the adapter switched.
///
/// This is the only place that sends the command, and it lives in this crate, not in the
/// ELM327 one: the ELM327 transport must not be able to send it.
pub(crate) fn enter_passthrough<S: ByteStream>(
    stream: &mut S,
    reply_wait: Duration,
) -> Result<(), CoreError> {
    // Left-over replies must not be mistaken for this command's `OK`.
    drain(stream, Duration::ZERO);
    stream.write(ENTER_PASSTHRU)?;
    let deadline = Instant::now() + reply_wait;
    let mut text: Vec<u8> = Vec::new();
    loop {
        let Chunk::Bytes(received) = read_chunk(stream, deadline)? else {
            return Err(CoreError::Timeout);
        };
        if let Some(bytes) = received {
            text.extend_from_slice(&bytes);
        }
        let Some(end) = text.iter().rposition(|&b| b == b'\r' || b == b'\n') else {
            continue;
        };
        let complete = String::from_utf8_lossy(&text[..end]);
        // An echo of the command, if echo is on, is neither OK nor an error.
        for line in complete
            .split(['\r', '\n'])
            .map(|line| line.trim().trim_start_matches('>').trim())
            .filter(|line| !line.is_empty())
        {
            if line == "OK" {
                return Ok(());
            }
            if let Some(error) = adapter_error(line) {
                return Err(error);
            }
        }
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

/// Carries whole J2534 frames over the byte stream. A read that returns nothing is not an
/// error while the deadline is open: a held `Read` answers late. `send` and `receive` write
/// to and read from the adapter's stream, so they put bytes on the adapter's link; use it
/// only after the adapter is in J2534 mode (see [`identify_and_switch`]).
pub struct StreamTransport<S> {
    stream: S,
    /// How long the next `receive` may wait.
    wait: Duration,
    /// Received bytes not yet cut into a frame.
    buffer: Vec<u8>,
    /// Why the stream failed, since `TransportError` has no room for it.
    failure: Option<CoreError>,
}

impl<S: ByteStream> StreamTransport<S> {
    /// Wraps `stream`; sends nothing until `send` is called.
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            wait: Duration::ZERO,
            buffer: Vec::new(),
            failure: None,
        }
    }

    /// Sets how long the next `receive` may wait.
    pub fn set_wait(&mut self, wait: Duration) {
        self.wait = wait;
    }

    /// The failure that closed the transport, once.
    pub fn take_failure(&mut self) -> Option<CoreError> {
        self.failure.take()
    }

    /// Drops what is buffered and waiting on the stream. Reads only; sends nothing.
    pub fn discard_pending(&mut self, wait: Duration) {
        self.buffer.clear();
        drain(&mut self.stream, wait);
    }

    fn fail(&mut self, error: CoreError) -> TransportError {
        self.failure = Some(error);
        TransportError::Closed
    }

    #[cfg(test)]
    pub(crate) fn buffered(&self) -> usize {
        self.buffer.len()
    }
}

impl<S: ByteStream> Transport for StreamTransport<S> {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        self.stream.write(frame).map_err(|error| self.fail(error))
    }

    /// Returns one whole frame. Bytes that cannot be a frame, or a partial frame left at
    /// the deadline, are handed on as they are so the frame decoder refuses them; only
    /// silence is a timeout.
    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        let deadline = Instant::now() + self.wait;
        loop {
            match header(&self.buffer) {
                Header::Total(total) if self.buffer.len() >= total => {
                    return Ok(self.buffer.drain(..total).collect());
                }
                Header::Bad => return Ok(std::mem::take(&mut self.buffer)),
                _ => {}
            }
            // A failed read, or a drop (a frame may be partial), fails the exchange.
            let chunk = match read_chunk(&mut self.stream, deadline) {
                Ok(chunk) => chunk,
                Err(error) => {
                    self.buffer.clear();
                    return Err(self.fail(error));
                }
            };
            let Chunk::Bytes(received) = chunk else {
                return if self.buffer.is_empty() {
                    Err(TransportError::Timeout)
                } else {
                    Ok(std::mem::take(&mut self.buffer))
                };
            };
            if let Some(bytes) = received {
                self.buffer.extend_from_slice(&bytes);
            }
        }
    }
}

/// Asks the adapter what it is, then switches it: `ATI` must answer `ELM327`, which is the
/// adapter's own report that it is in ELM327 mode now, and only then is `AT VIF PASSTHRU`
/// written. Nothing is assumed from an earlier session: a port left in another mode, or one that
/// is not an ELM327, is refused here with `ATI` the only byte sent. The `ATI` goes through the
/// ELM327 link's own identity check, so its answer is judged by the same rule as every other
/// ELM327 request.
///
/// This sends bytes to the adapter: `ATI`, then `AT VIF PASSTHRU`, which changes the adapter's
/// mode. After `Ok` the stream carries J2534 frames, not ELM327 text.
pub fn identify_and_switch<S: ByteStream>(stream: &mut S, wait: Duration) -> Result<(), CoreError> {
    Elm327Link::new(&mut *stream)
        .with_reply_wait(wait)
        .verify_identity()?;
    enter_passthrough(stream, wait)
}
