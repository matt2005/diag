//! Minimal ELM327 text handling over a `BytePipe`: reply framing at the `>` prompt,
//! echo and `SEARCHING...` removal, and a functional mode 01 request. Only what a
//! read-only PID scan needs; this is not the AT command set.

use std::sync::Arc;
use std::time::{Duration, Instant};

use opencardev_core::{CoreError, TransportReason};
use opencardev_link::{FunctionalMessageLink, FunctionalReply, FunctionalResponder};

use crate::{AdapterInfo, BytePipe};

/// The 11-bit functional request ID an ELM327 uses by default.
const FUNCTIONAL_ID: u32 = 0x7DF;

/// How long one command may take. The first OBD request makes the ELM327 search for
/// the protocol, which takes seconds, so the service's P2 is not enough.
const DEFAULT_REPLY_WAIT: Duration = Duration::from_secs(8);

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

/// An ELM327 adapter behind a Kotlin byte pipe.
pub struct Elm327Link {
    pipe: Arc<dyn BytePipe>,
    framer: ReplyFramer,
    reply_wait: Duration,
}

impl Elm327Link {
    pub fn new(pipe: Arc<dyn BytePipe>) -> Self {
        Self {
            pipe,
            framer: ReplyFramer::default(),
            reply_wait: DEFAULT_REPLY_WAIT,
        }
    }

    /// Overrides how long one command may take.
    pub fn with_reply_wait(mut self, wait: Duration) -> Self {
        self.reply_wait = wait;
        self
    }

    /// Echo off, headers on (to learn which ECU answered), spaces on. Each must
    /// answer `OK`.
    pub fn initialise(&mut self) -> Result<(), CoreError> {
        for command in ["ATE0", "ATH1", "ATS1"] {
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
    pub fn identify(&mut self) -> Result<AdapterInfo, CoreError> {
        let version = self.query("ATI")?.ok_or(CoreError::Protocol {
            what: "ELM327 did not identify itself",
        })?;
        Ok(AdapterInfo {
            version,
            device_description: self.query("AT@1")?,
            protocol: self.query("ATDP")?,
            protocol_number: self.query("ATDPN")?,
            battery_volts: self.query("ATRV")?,
        })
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
        let _ = self.pipe.take_dropped_bytes();
        self.pipe.write(format!("{command}\r").into_bytes())?;
        let deadline = Instant::now() + self.reply_wait;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(CoreError::Timeout);
            }
            let wait = u32::try_from((deadline - now).as_millis()).unwrap_or(u32::MAX);
            let received = self.pipe.read(wait)?;
            // A drop means a reply may be partial, so it is an error even if a
            // complete-looking reply follows.
            if self.pipe.take_dropped_bytes() > 0 {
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
}

/// The adapter's own error text, such as `?` or `BUS INIT: ...ERROR` or `UNABLE TO CONNECT`.
/// The ELM327 has no numeric status, so `code` is 0 and the text is the description.
fn adapter_error(line: &str) -> Option<CoreError> {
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

/// One ECU's line with headers and spaces on: `7E8 06 41 00 BE 3E A8 13`. The byte
/// after the ID is the ISO-TP PCI byte; only single frames are handled.
fn parse_ecu_line(line: &str) -> Result<(u32, Result<Vec<u8>, CoreError>), CoreError> {
    let bad = || CoreError::Protocol {
        what: "ELM327 reply is not a header line",
    };
    let mut tokens = line.split_whitespace();
    let id = tokens.next().filter(|t| t.len() == 3).ok_or_else(bad)?;
    let id = u32::from_str_radix(id, 16).map_err(|_| bad())?;
    let bytes = tokens
        .map(|t| u8::from_str_radix(t, 16).map_err(|_| bad()))
        .collect::<Result<Vec<u8>, _>>()?;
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

impl FunctionalMessageLink for Elm327Link {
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
            if line == "NO DATA" {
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

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use opencardev_ffi::{EcuOutcome, EcuReading, FfiError};
    use opencardev_services::exchange::Timing;
    use opencardev_services::obd::obd_responders;

    use super::*;
    use crate::{PipeError, ScanError};

    /// A scripted pipe. Each write releases the next scripted reply (the text up to
    /// its `>`), cut into `size`-byte chunks handed out one per read, as an adapter
    /// answers only after a command. `written` records what Rust sent. With no reply
    /// left the pipe is silent.
    #[derive(Default)]
    struct ScriptedPipe {
        replies: Mutex<VecDeque<Vec<Vec<u8>>>>,
        chunks: Mutex<VecDeque<Vec<u8>>>,
        written: Mutex<Vec<String>>,
        dropped: Mutex<VecDeque<u32>>,
    }

    impl ScriptedPipe {
        fn with_chunks(text: &str, size: usize) -> Arc<Self> {
            let pipe = Self::default();
            let mut rest = text;
            while let Some(end) = rest.find('>') {
                let (reply, tail) = rest.split_at(end + 1);
                pipe.replies
                    .lock()
                    .unwrap()
                    .push_back(reply.as_bytes().chunks(size).map(<[u8]>::to_vec).collect());
                rest = tail;
            }
            Arc::new(pipe)
        }
    }

    impl BytePipe for ScriptedPipe {
        fn write(&self, bytes: Vec<u8>) -> Result<(), PipeError> {
            if let Some(reply) = self.replies.lock().unwrap().pop_front() {
                self.chunks.lock().unwrap().extend(reply);
            }
            self.written
                .lock()
                .unwrap()
                .push(String::from_utf8(bytes).unwrap());
            Ok(())
        }
        fn read(&self, _timeout_ms: u32) -> Result<Option<Vec<u8>>, PipeError> {
            let next = self.chunks.lock().unwrap().pop_front();
            if next.is_none() {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(next)
        }
        fn take_dropped_bytes(&self) -> u32 {
            self.dropped.lock().unwrap().pop_front().unwrap_or(0)
        }
    }

    // Hand-written ELM327 text in the shape the adapter sends; not captured from a
    // device.
    const SETUP: &str = "ATE0\rOK\r\r>ATH1\rOK\r\r>ATS1\rOK\r\r>";
    const TWO_ECUS: &str =
        "0100\rSEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r7E9 06 41 00 98 18 00 01 \r\r>";

    fn link(pipe: Arc<ScriptedPipe>) -> Elm327Link {
        Elm327Link::new(pipe).with_reply_wait(Duration::from_millis(200))
    }

    #[test]
    fn framer_yields_the_same_replies_at_every_split_point() {
        let text = format!("{SETUP}{TWO_ECUS}");
        let whole = {
            let mut framer = ReplyFramer::default();
            framer.push(text.as_bytes());
            std::iter::from_fn(|| framer.next_reply()).collect::<Vec<_>>()
        };
        assert_eq!(whole.len(), 4);
        assert_eq!(whole[0], vec!["ATE0", "OK"]);
        assert_eq!(
            whole[3],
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
    fn supported_pid_bitmap_from_two_ecus_split_at_odd_boundaries() {
        let pipe = ScriptedPipe::with_chunks(&format!("{SETUP}{TWO_ECUS}"), 7);
        let readings = crate::elm327_current_data(pipe.clone(), 0x00).expect("scan");
        assert_eq!(
            readings,
            vec![
                EcuReading {
                    id: 0x7E8,
                    outcome: EcuOutcome::Data {
                        bytes: vec![0xBE, 0x3E, 0xA8, 0x13]
                    },
                },
                EcuReading {
                    id: 0x7E9,
                    outcome: EcuOutcome::Data {
                        bytes: vec![0x98, 0x18, 0x00, 0x01]
                    },
                },
            ]
        );
        assert_eq!(
            *pipe.written.lock().unwrap(),
            vec!["ATE0\r", "ATH1\r", "ATS1\r", "0100\r"]
        );
    }

    #[test]
    fn mode_01_reply_is_returned_as_data_and_a_refusal_stays_per_ecu() {
        let text = format!("{SETUP}010C\r7E8 04 41 0C 1A F8 \r7E9 03 7F 01 12 \r\r>");
        let pipe = ScriptedPipe::with_chunks(&text, 5);
        let readings = crate::elm327_current_data(pipe, 0x0C).expect("scan");
        assert_eq!(readings.len(), 2);
        assert_eq!(
            readings[0].outcome,
            EcuOutcome::Data {
                bytes: vec![0x1A, 0xF8]
            }
        );
        assert_eq!(
            readings[1].outcome,
            EcuOutcome::Failed {
                error: FfiError::NegativeResponse {
                    service: 0x01,
                    code: 0x12
                }
            }
        );
    }

    #[test]
    fn no_data_is_a_silent_bus() {
        let pipe =
            ScriptedPipe::with_chunks(&format!("{SETUP}0100\rSEARCHING...\rNO DATA\r\r>"), 4);
        assert_eq!(crate::elm327_current_data(pipe, 0x00), Ok(vec![]));
    }

    #[test]
    fn an_adapter_error_reply_is_reported_as_the_adapter_refusing() {
        let pipe = ScriptedPipe::with_chunks(&format!("{SETUP}0100\rSEARCHING...\r?\r\r>"), 4);
        assert_eq!(
            crate::elm327_current_data(pipe, 0x00),
            Err(ScanError::Failed {
                error: FfiError::Adapter {
                    code: 0,
                    description: "?".to_owned(),
                },
            })
        );
    }

    #[test]
    fn identify_reads_the_queries_and_leaves_out_the_ones_that_failed() {
        let pipe = ScriptedPipe::with_chunks(
            "ATI\rELM327 v1.5\r\r>AT@1\r?\r\r>ATDP\rISO 15765-4 (CAN 11/500)\r\r>ATDPN\rA6\r\r>ATRV\rNO DATA\r\r>",
            4,
        );
        assert_eq!(
            link(pipe).identify(),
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
        let pipe = ScriptedPipe::with_chunks("ATI\r?\r\r>", 4);
        assert_eq!(
            link(pipe).identify(),
            Err(CoreError::Protocol {
                what: "ELM327 did not identify itself",
            })
        );
    }

    #[test]
    fn a_silent_adapter_times_out() {
        let mut link = link(ScriptedPipe::with_chunks("", 1));
        assert_eq!(link.initialise(), Err(CoreError::Timeout));
    }

    #[test]
    fn dropped_bytes_surface_as_a_transport_error() {
        let pipe = ScriptedPipe::with_chunks(&format!("{SETUP}{TWO_ECUS}"), 1000);
        let mut link = link(pipe.clone());
        link.initialise().expect("setup");
        // The first read of the request reports a drop.
        pipe.dropped.lock().unwrap().extend([0, 3]);
        let result = link.request_functional(
            FUNCTIONAL_ID,
            &[0x01, 0x00],
            &obd_responders(),
            Timing::default().p2,
        );
        assert_eq!(
            result,
            Err(CoreError::Transport {
                reason: TransportReason::Other
            })
        );
    }

    #[test]
    fn dropped_bytes_through_the_export_are_an_ffi_transport_error() {
        let pipe = ScriptedPipe::with_chunks(SETUP, 1000);
        // The drop count is polled before and after each read; the second read of
        // the first command reports it.
        pipe.dropped.lock().unwrap().extend([0, 2]);
        let error = crate::elm327_current_data(pipe, 0x00).unwrap_err();
        assert_eq!(
            error,
            ScanError::Failed {
                error: FfiError::Transport {
                    reason: opencardev_ffi::TransportReason::Other
                }
            }
        );
    }

    #[test]
    fn a_functional_id_other_than_7df_is_unsupported() {
        let mut link = link(ScriptedPipe::with_chunks("", 1));
        assert!(matches!(
            link.request_functional(0x7E0, &[1, 0], &obd_responders(), Duration::ZERO),
            Err(CoreError::Unsupported { .. })
        ));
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
}
