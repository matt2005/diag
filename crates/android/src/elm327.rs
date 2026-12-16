// SPDX-License-Identifier: GPL-3.0-only
//! The Android side of the ELM327 link. The framing, reply parsing and read-only ELM327
//! requests live in the platform-free `opencardev-elm327` crate; this module wraps the
//! Kotlin `BytePipe` as its `ByteStream`. The J2534 mode switch is in `opencardev-monitor`.

use std::sync::Arc;
use std::time::Duration;

use opencardev_core::{CanIdWidth, CoreError};
pub use opencardev_elm327::check_standard_ids;
use opencardev_elm327::{ByteStream, Elm327Link};
use opencardev_ffi::VinMethod;
use opencardev_present::{
    Locale, Message, VIN_DID, checked_vin, functional_vin_lines, vin_from_obd_reply,
};
use opencardev_services::exchange::Timing;
use opencardev_services::obd;

use crate::BytePipe;

/// The one place a `Duration` becomes the pipe's `u32` milliseconds. `as_millis` is a
/// `u128`, so a long timeout saturates instead of wrapping.
pub(crate) fn pipe_millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

/// A `BytePipe` seen as a `ByteStream`.
///
/// The ownership changes here. `BytePipe` is `&self` and `Send + Sync`, held as an
/// `Arc<dyn BytePipe>` that Kotlin also holds, and takes `u32` milliseconds. `ByteStream`
/// is `&mut self` and takes a `Duration`. The link owns this wrapper, so its `&mut self`
/// calls are serialised for that link; Kotlin calls Rust from one worker thread, so no
/// second caller uses the same pipe at the same time. Nothing here enforces that for a
/// caller who clones the `Arc` and calls the pipe directly.
pub struct PipeStream {
    pipe: Arc<dyn BytePipe>,
}

impl PipeStream {
    pub fn new(pipe: Arc<dyn BytePipe>) -> Self {
        Self { pipe }
    }
}

impl ByteStream for PipeStream {
    fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        self.pipe.write(bytes.to_vec()).map_err(CoreError::from)
    }

    fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        self.pipe
            .read(pipe_millis(timeout))
            .map_err(CoreError::from)
    }

    fn take_dropped_bytes(&mut self) -> u32 {
        self.pipe.take_dropped_bytes()
    }
}

/// An ELM327 link over the Kotlin byte pipe.
pub type PipeLink = Elm327Link<PipeStream>;

/// A link over `pipe`, with the default reply wait.
pub fn pipe_link(pipe: Arc<dyn BytePipe>) -> PipeLink {
    Elm327Link::new(PipeStream::new(pipe))
}

/// Reads the VIN over `link` by the chosen method and returns the result lines, worded in
/// `locale`. Read-only: only ReadDataByIdentifier 0xF190 or OBD mode 09 PID 02 is sent, after the
/// same setup and 11-bit ID check as a DID read (`initialise_and_read_did`, `check_standard_ids`).
/// A reply that is not a VIN is a result line, not an error, with its bytes. The VIN is in the
/// lines and nowhere else: no log, no file.
///
/// The checks and the lines are `opencardev-present`'s, the same ones `opencardev-commands` uses
/// for the CLI and the desktop; that crate cannot be depended on here (it opens serial ports).
pub fn read_vin_lines<S: ByteStream>(
    link: &mut Elm327Link<S>,
    method: VinMethod,
    request_id: u32,
    response_id: u32,
    locale: Locale,
) -> Result<Vec<String>, CoreError> {
    let checked = match method {
        VinMethod::Did => {
            let data = link.initialise_and_read_did(request_id, response_id, VIN_DID)?;
            checked_vin(response_id, &data, locale)
        }
        VinMethod::Obd => {
            check_standard_ids(request_id, response_id)?;
            link.initialise()?;
            let data = link.read_vin_obd(request_id, response_id)?;
            vin_from_obd_reply(response_id, &data, locale)
        }
        VinMethod::Functional => {
            link.initialise()?;
            let results = obd::functional_vin(link, Timing::default(), CanIdWidth::Bits11)?;
            return functional_vin_lines(&results, locale);
        }
    };
    Ok(vec![match checked {
        Ok(vin) => Message::VinRead {
            request_id,
            response_id,
            vin: &vin,
        }
        .render(locale),
        Err(line) => line,
    }])
}

// The framing tests moved to `opencardev-elm327`. These are the ones that need UniFFI
// exports, `ScanError`, `FfiError`, the services crate or `PipeError`, and they run the
// link through `PipeStream`, so the wrapper's drop-count and timeout behaviour is covered.
#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;
    use crate::{PipeError, ScanError};
    use opencardev_core::TransportReason;
    use opencardev_ffi::{EcuOutcome, EcuReading, FfiError};
    use opencardev_link::FunctionalMessageLink;
    use opencardev_services::exchange::Timing;
    use opencardev_services::obd::obd_responders;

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
    const ATI: &str = "ATI\rELM327 v2.3\r\r>";
    const SETUP: &str =
        "ATI\rELM327 v2.3\r\r>ATE0\rOK\r\r>ATH1\rOK\r\r>ATS1\rOK\r\r>ATAR\rOK\r\r>ATSH7DF\rOK\r\r>";
    /// What `initialise` writes, in order: the identity check first. No `ATSP` or
    /// `ATTP`: the adapter stays on AUTO.
    const SETUP_WRITES: [&str; 6] = ["ATI\r", "ATE0\r", "ATH1\r", "ATS1\r", "ATAR\r", "ATSH7DF\r"];
    const TWO_ECUS: &str =
        "0100\rSEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r7E9 06 41 00 98 18 00 01 \r\r>";
    /// The protocol check after the first completed bus request: AUTO found CAN 11/500.
    const DPN_A6: &str = "ATDPN\rA6\r\r>";
    /// The mode 01 PID 00 request a physical request starts with on a link that has not
    /// found the bus (`find_protocol`): one ECU answers, then the protocol check.
    const PROBE: &str = "0100\rSEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r\r>ATDPN\rA6\r\r>";
    /// What the probe writes, in order.
    const PROBE_WRITES: [&str; 2] = ["0100\r", "ATDPN\r"];

    /// The functional request ID an ELM327 uses by default (private in the framing crate).
    const FUNCTIONAL_ID: u32 = 0x7DF;
    const ECU: u32 = 0x7E0;
    const ECU_REPLY: u32 = 0x7E8;
    const RESTORE: [&str; 2] = ["ATAR\r", "ATSH7DF\r"];
    const ADDRESSING: &str = "ATSH7E0\rOK\r\r>ATCRA7E8\rOK\r\r>";
    const RESTORED: &str = "ATAR\rOK\r\r>ATSH7DF\rOK\r\r>";

    fn link(pipe: Arc<ScriptedPipe>) -> PipeLink {
        pipe_link(pipe).with_reply_wait(Duration::from_millis(200))
    }

    #[test]
    fn supported_pid_bitmap_from_two_ecus_split_at_odd_boundaries() {
        let pipe = ScriptedPipe::with_chunks(&format!("{SETUP}{TWO_ECUS}{DPN_A6}"), 7);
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
        let mut expected = SETUP_WRITES.to_vec();
        expected.extend(["0100\r", "ATDPN\r"]);
        assert_eq!(*pipe.written.lock().unwrap(), expected);
    }

    #[test]
    fn mode_01_reply_is_returned_as_data_and_a_refusal_stays_per_ecu() {
        let text = format!("{SETUP}010C\r7E8 04 41 0C 1A F8 \r7E9 03 7F 01 12 \r\r>{DPN_A6}");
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
    fn stored_dtcs_decode_per_ecu_and_a_refusal_stays_its_own_entry() {
        // 43 01 01 33 is one code, P0133 (ISO 15765-4 sends a count byte). The second ECU refuses mode 03.
        let text = format!("{SETUP}03\r7E8 04 43 01 01 33 \r7E9 03 7F 03 12 \r\r>{DPN_A6}");
        let pipe = ScriptedPipe::with_chunks(&text, 5);
        let ecus = crate::elm327_read_dtcs(pipe, opencardev_ffi::DtcKind::Stored).expect("dtcs");
        assert_eq!(ecus.len(), 2);
        assert_eq!(
            ecus[0].outcome,
            opencardev_ffi::DtcOutcome::Codes {
                codes: vec!["P0133".to_owned()]
            }
        );
        assert_eq!(
            ecus[1].outcome,
            opencardev_ffi::DtcOutcome::Failed {
                error: FfiError::NegativeResponse {
                    service: 0x03,
                    code: 0x12
                }
            }
        );
    }

    #[test]
    fn no_data_is_a_silent_bus() {
        // AUTO found nothing yet (A0): not a protocol error, the bus is just silent.
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}0100\rSEARCHING...\rNO DATA\r\r>ATDPN\rA0\r\r>"),
            4,
        );
        assert_eq!(crate::elm327_current_data(pipe, 0x00), Ok(vec![]));
    }

    #[test]
    fn a_bus_on_another_protocol_is_refused_through_the_export() {
        // CAN 29/500 replies whose lines still parse (hand-written), so the check, not
        // the parser, is what refuses them.
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{TWO_ECUS}ATDPN\rA7\r\r>ATDP\rAUTO, ISO 15765-4 (CAN 29/500)\r\r>"),
            6,
        );
        assert_eq!(
            crate::elm327_current_data(pipe, 0x00),
            Err(ScanError::Failed {
                error: FfiError::Adapter {
                    code: 0,
                    description: "ELM327 protocol A7 (AUTO, ISO 15765-4 (CAN 29/500)) is not \
                                  ISO 15765-4 CAN 11/500 (6); refused"
                        .to_owned(),
                },
            })
        );
    }

    #[test]
    fn an_adapter_error_reply_is_reported_as_the_adapter_refusing() {
        let pipe = ScriptedPipe::with_chunks(&format!("{SETUP}0100\rSEARCHING...\r?\r\r>"), 4);
        assert_eq!(
            crate::elm327_current_data(pipe, 0x00),
            Err(ScanError::Failed {
                error: FfiError::Adapter {
                    code: 0,
                    description: "? after 0100".to_owned(),
                },
            })
        );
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
    fn only_the_setup_headers_request_and_restore_are_written_in_order() {
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}22F190\r7E8 05 62 F1 90 41 42 \r\r>{RESTORED}"),
            6,
        );
        assert_eq!(
            crate::elm327_read_did(pipe.clone(), ECU, ECU_REPLY, 0xF190),
            Ok(vec![0x41, 0x42])
        );
        // The adapter adds the length byte, so the wire carries 03 22 F1 90. Only
        // services 0x01 (PID 00, to find the bus) and 0x22 are ever sent; ATDPN is a
        // read-only query of the adapter.
        let mut expected = SETUP_WRITES.to_vec();
        expected.extend(PROBE_WRITES);
        expected.extend([
            "ATSH7E0\r",
            "ATCRA7E8\r",
            "22F190\r",
            RESTORE[0],
            RESTORE[1],
        ]);
        assert_eq!(*pipe.written.lock().unwrap(), expected);
    }

    #[test]
    fn a_physical_mode_01_pid_returns_the_data_after_its_echo_and_restores_the_header() {
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}010C\r7E8 04 41 0C 1A F8 \r\r>{RESTORED}"),
            6,
        );
        let mut link = link(pipe.clone());
        assert_eq!(
            link.read_pid(ECU, ECU_REPLY, 0x0C)
                .expect("read")
                .as_slice(),
            [0x1A, 0xF8]
        );
        let mut expected = SETUP_WRITES.to_vec();
        expected.extend(PROBE_WRITES);
        expected.extend(["ATSH7E0\r", "ATCRA7E8\r", "010C\r", RESTORE[0], RESTORE[1]]);
        assert_eq!(*pipe.written.lock().unwrap(), expected);
    }

    /// Queues a reply that never comes, so the command written at that point times out.
    fn push_silence(pipe: &ScriptedPipe) {
        pipe.replies.lock().unwrap().push_back(Vec::new());
    }

    /// Appends scripted replies after the ones already queued.
    fn push_replies(pipe: &ScriptedPipe, text: &str) {
        let more = ScriptedPipe::with_chunks(text, 6);
        let more = std::mem::take(&mut *more.replies.lock().unwrap());
        pipe.replies.lock().unwrap().extend(more);
    }

    #[test]
    fn find_ecus_records_a_timeout_against_its_candidate_and_checks_the_next() {
        // Candidate 1 (7E0/7E8) never answers the TesterPresent request at all, not even
        // NO DATA; candidate 2 (7E1/7E9) answers.
        let pipe = ScriptedPipe::with_chunks(&format!("{SETUP}{PROBE}{ADDRESSING}"), 6);
        push_silence(&pipe);
        push_replies(
            &pipe,
            &format!(
                ">{RESTORED}ATSH7E1\rOK\r\r>ATCRA7E9\rOK\r\r>3E00\r7E9 02 7E 00 \r\r>{RESTORED}"
            ),
        );
        let candidates = vec![
            crate::EcuCandidate {
                request_id: ECU,
                response_id: ECU_REPLY,
            },
            crate::EcuCandidate {
                request_id: 0x7E1,
                response_id: 0x7E9,
            },
        ];
        let answers = crate::find_ecus(link(pipe.clone()), candidates);
        assert_eq!(
            answers,
            Ok(vec![
                crate::EcuAnswer {
                    request_id: ECU,
                    response_id: ECU_REPLY,
                    reply: crate::TesterReply::Silent,
                    failure: Some(FfiError::Timeout),
                },
                crate::EcuAnswer {
                    request_id: 0x7E1,
                    response_id: 0x7E9,
                    reply: crate::TesterReply::Answered,
                    failure: None,
                },
            ])
        );
        // The timeout desynchronised the link, so a bare CR (answered with a prompt) comes
        // before the restore, which still ran; candidate 2 was addressed afresh.
        let mut expected = SETUP_WRITES.to_vec();
        expected.extend(PROBE_WRITES);
        expected.extend([
            "ATSH7E0\r",
            "ATCRA7E8\r",
            "3E00\r",
            "\r",
            RESTORE[0],
            RESTORE[1],
        ]);
        // The probe found and checked the bus, so candidate 2 is not preceded by another
        // protocol check or probe.
        expected.extend(["ATSH7E1\r", "ATCRA7E9\r", "3E00\r", RESTORE[0], RESTORE[1]]);
        assert_eq!(*pipe.written.lock().unwrap(), expected);
    }

    #[test]
    fn find_ecus_records_a_refused_protocol_against_every_candidate_and_writes_no_more() {
        let pipe = ScriptedPipe::with_chunks(
            &format!(
                "{SETUP}0100\rSEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r\r>ATDPN\rA7\r\r>\
                 ATDP\rAUTO, ISO 15765-4 (CAN 29/500)\r\r>"
            ),
            6,
        );
        let candidates = vec![
            crate::EcuCandidate {
                request_id: ECU,
                response_id: ECU_REPLY,
            },
            crate::EcuCandidate {
                request_id: 0x7E1,
                response_id: 0x7E9,
            },
        ];
        let answers = crate::find_ecus(link(pipe.clone()), candidates).expect("answers");
        let refused = Some(FfiError::Adapter {
            code: 0,
            description: "ELM327 protocol A7 (AUTO, ISO 15765-4 (CAN 29/500)) is not \
                          ISO 15765-4 CAN 11/500 (6); refused"
                .to_owned(),
        });
        assert_eq!(answers.len(), 2);
        assert!(
            answers
                .iter()
                .all(|a| a.reply == crate::TesterReply::Silent && a.failure == refused)
        );
        // The bus is found and checked before any ECU is addressed, so a protocol that is
        // refused stops the call before `ATSH` or `ATCRA` is written.
        let mut expected = SETUP_WRITES.to_vec();
        expected.extend(["0100\r", "ATDPN\r", "ATDP\r"]);
        assert_eq!(*pipe.written.lock().unwrap(), expected);
    }

    #[test]
    fn adapter_info_leaves_out_a_refused_description_and_succeeds() {
        let pipe = ScriptedPipe::with_chunks(
            "ATI\rELM327 v1.5\r\r>AT@1\r?\r\r>ATDP\rAUTO\r\r>ATDPN\rA0\r\r>ATRV\r12.6V\r\r>",
            6,
        );
        let info = crate::elm327_adapter_info(pipe).expect("identify");
        assert_eq!(info.device_description, None);
        assert_eq!(info.battery_volts.as_deref(), Some("12.6V"));
    }

    #[test]
    fn find_ecus_still_fails_when_the_setup_fails() {
        // ATI answers first: without it the call would fail on identity, not on setup.
        let pipe = ScriptedPipe::with_chunks(&format!("{ATI}ATE0\r?\r\r>"), 6);
        let candidates = vec![crate::EcuCandidate {
            request_id: ECU,
            response_id: ECU_REPLY,
        }];
        // Was `FfiError::Protocol`: setup goes through `set`, which names the refused
        // command and reports the adapter's `?` as an adapter error.
        assert!(matches!(
            crate::find_ecus(link(pipe), candidates),
            Err(ScanError::Failed {
                error: FfiError::Adapter { .. }
            })
        ));
    }

    #[test]
    fn adapter_info_refuses_a_port_that_is_not_an_elm327() {
        // The OpenDIAG console port, or any other device, answers ATI as something else.
        let pipe = ScriptedPipe::with_chunks("ATI\rSTN1110 v4.0\r\r>", 6);
        assert_eq!(
            crate::elm327_adapter_info(pipe.clone()),
            Err(ScanError::Failed {
                error: FfiError::Protocol {
                    what: opencardev_elm327::NOT_ELM327.to_owned()
                }
            })
        );
        assert_eq!(*pipe.written.lock().unwrap(), ["ATI\r"]);
    }

    #[test]
    fn a_read_did_on_a_non_elm327_port_writes_only_ati() {
        let pipe = ScriptedPipe::with_chunks("ATI\rSTN1110 v4.0\r\r>", 6);
        assert_eq!(
            crate::elm327_read_did(pipe.clone(), ECU, ECU_REPLY, 0xF190),
            Err(ScanError::Failed {
                error: FfiError::Protocol {
                    what: opencardev_elm327::NOT_ELM327.to_owned()
                }
            })
        );
        assert_eq!(*pipe.written.lock().unwrap(), ["ATI\r"]);
    }

    fn candidates() -> Vec<crate::EcuCandidate> {
        vec![
            crate::EcuCandidate {
                request_id: ECU,
                response_id: ECU_REPLY,
            },
            crate::EcuCandidate {
                request_id: 0x7E1,
                response_id: 0x7E9,
            },
        ]
    }

    #[test]
    fn find_ecus_checks_the_next_candidate_after_a_failed_restore() {
        // Candidate 1 answers, then its ATAR is refused; candidate 2 sets its own
        // addressing and is still checked.
        let pipe = ScriptedPipe::with_chunks(
            &format!(
                "{SETUP}{PROBE}{ADDRESSING}3E00\r7E8 02 7E 00 \r\r>ATAR\r?\r\r>\
                 ATSH7E1\rOK\r\r>ATCRA7E9\rOK\r\r>3E00\r7E9 02 7E 00 \r\r>{RESTORED}"
            ),
            6,
        );
        let answers = crate::find_ecus(link(pipe.clone()), candidates()).expect("answers");
        assert_eq!(
            answers,
            vec![
                crate::EcuAnswer {
                    request_id: ECU,
                    response_id: ECU_REPLY,
                    reply: crate::TesterReply::Silent,
                    failure: Some(FfiError::Adapter {
                        code: 0,
                        description: "? after ATAR".to_owned(),
                    }),
                },
                crate::EcuAnswer {
                    request_id: 0x7E1,
                    response_id: 0x7E9,
                    reply: crate::TesterReply::Answered,
                    failure: None,
                },
            ]
        );
        let mut expected = SETUP_WRITES.to_vec();
        expected.extend(PROBE_WRITES);
        expected.extend(["ATSH7E0\r", "ATCRA7E8\r", "3E00\r", "ATAR\r"]);
        expected.extend(["ATSH7E1\r", "ATCRA7E9\r", "3E00\r", RESTORE[0], RESTORE[1]]);
        assert_eq!(*pipe.written.lock().unwrap(), expected);
    }

    #[test]
    fn find_ecus_over_a_pipe_that_fails_every_restore_reports_each_candidate_and_sends_mode_01_only_before_it()
     {
        let pipe = ScriptedPipe::with_chunks(
            &format!(
                "{SETUP}{PROBE}{ADDRESSING}3E00\r7E8 02 7E 00 \r\r>ATAR\r?\r\r>\
                 ATSH7E1\rOK\r\r>ATCRA7E9\rOK\r\r>3E00\r7E9 02 7E 00 \r\r>ATAR\r?\r\r>"
            ),
            6,
        );
        let answers = crate::find_ecus(link(pipe.clone()), candidates()).expect("answers");
        let refused = Some(FfiError::Adapter {
            code: 0,
            description: "? after ATAR".to_owned(),
        });
        assert_eq!(answers.len(), 2);
        assert!(
            answers
                .iter()
                .all(|a| a.reply == crate::TesterReply::Silent && a.failure == refused)
        );
        // The one mode 01 request is the probe, sent while the functional header was
        // confirmed and before any ECU was addressed. Once a restore has failed, no
        // functional request goes out on a header that may still be physical.
        let written = pipe.written.lock().unwrap();
        let probes: Vec<usize> = written
            .iter()
            .enumerate()
            .filter(|(_, w)| *w == "0100\r")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(probes, [SETUP_WRITES.len()]);
    }

    #[test]
    fn a_negative_response_reaches_ffi_as_the_code() {
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}22F190\r7E8 03 7F 22 33 \r\r>{RESTORED}"),
            6,
        );
        assert_eq!(
            crate::elm327_read_did(pipe, ECU, ECU_REPLY, 0xF190),
            Err(ScanError::Failed {
                error: FfiError::NegativeResponse {
                    service: 0x22,
                    code: 0x33
                }
            })
        );
    }

    // Hand-written replies carrying a synthetic VIN (not a real vehicle's), as a multi-frame ISO-TP
    // message: the 20 bytes are the 3-byte echo and the 17 characters.
    const VIN_DID_REPLY: &str = "7E8 10 14 62 F1 90 31 48 47 \r7E8 21 43 4D 38 32 36 33 33 \r\
                                 7E8 22 41 30 30 34 33 35 32 \r";
    const VIN_OBD_REPLY: &str = "7E8 10 14 49 02 01 31 48 47 \r7E8 21 43 4D 38 32 36 33 33 \r\
                                 7E8 22 41 30 30 34 33 35 32 \r";
    const VIN_TEXT: &str = "1HGCM82633A004352";

    fn read_vin(
        pipe: &Arc<ScriptedPipe>,
        method: VinMethod,
        locale: &str,
    ) -> Result<Vec<String>, ScanError> {
        crate::elm327_read_vin(pipe.clone(), method, ECU, ECU_REPLY, locale.to_owned())
    }

    /// SIMULATED. The DID method sends the DID read and words the VIN as the CLI does.
    #[test]
    fn a_vin_read_by_did_is_one_line_with_the_vin() {
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}22F190\r{VIN_DID_REPLY}\r>{RESTORED}"),
            6,
        );
        assert_eq!(
            read_vin(&pipe, VinMethod::Did, "en-US"),
            Ok(vec![format!(
                "VIN read from ECU 0x7E0 (reply 0x7E8): {VIN_TEXT}"
            )])
        );
        assert!(
            pipe.written
                .lock()
                .unwrap()
                .contains(&"22F190\r".to_owned())
        );
    }

    /// SIMULATED. A reply that is not a VIN is a line with its bytes, not a VIN.
    #[test]
    fn a_did_reply_that_is_not_a_vin_is_shown_as_such() {
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}22F190\r7E8 05 62 F1 90 41 42 \r\r>{RESTORED}"),
            6,
        );
        assert_eq!(
            read_vin(&pipe, VinMethod::Did, "en-US"),
            Ok(vec![
                "the reply from ECU 0x7E8 is not a VIN: 41 42".to_owned()
            ])
        );
    }

    /// SIMULATED. The OBD method sends mode 09 PID 02 and no DID request.
    #[test]
    fn a_vin_read_by_obd_sends_mode_09_and_no_did_request() {
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}0902\r{VIN_OBD_REPLY}\r>{RESTORED}"),
            6,
        );
        assert_eq!(
            read_vin(&pipe, VinMethod::Obd, "en-US"),
            Ok(vec![format!(
                "VIN read from ECU 0x7E0 (reply 0x7E8): {VIN_TEXT}"
            )])
        );
        let written = pipe.written.lock().unwrap();
        assert!(written.contains(&"0902\r".to_owned()), "{written:?}");
        assert!(!written.contains(&"22F190\r".to_owned()), "{written:?}");
    }

    /// SIMULATED. Only a message count of 1 is read by the OBD method.
    #[test]
    fn an_obd_reply_with_a_count_above_one_is_not_read_as_a_vin() {
        let reply = VIN_OBD_REPLY.replace("49 02 01", "49 02 02");
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}0902\r{reply}\r>{RESTORED}"),
            6,
        );
        let lines = read_vin(&pipe, VinMethod::Obd, "en-US").expect("a result line");
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with("the reply from ECU 0x7E8 is not a VIN: 02 31 48 47"),
            "{lines:?}"
        );
    }

    /// SIMULATED. The functional method shows each ECU's VIN and says when they differ.
    #[test]
    fn a_functional_read_shows_every_ecu_and_says_when_the_vins_differ() {
        let other = "7E9 10 14 49 02 01 31 48 47 \r7E9 21 43 4D 38 32 36 33 33 \r\
                     7E9 22 41 30 30 34 33 35 33 \r";
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}0902\r{VIN_OBD_REPLY}{other}\r>{DPN_A6}"),
            6,
        );
        let lines = read_vin(&pipe, VinMethod::Functional, "en-US").expect("lines");
        assert_eq!(
            lines[..2],
            [
                format!("ECU 0x7E8: VIN {VIN_TEXT}"),
                "ECU 0x7E9: VIN 1HGCM82633A004353".to_owned()
            ]
        );
        assert!(lines[2].contains("different VINs"), "{lines:?}");
        assert_eq!(lines.len(), 3);
    }

    /// SIMULATED. A bus where no ECU answers is a timeout, not an empty result.
    #[test]
    fn a_functional_read_nobody_answers_is_a_timeout() {
        let pipe =
            ScriptedPipe::with_chunks(&format!("{SETUP}0902\rNO DATA\r\r>ATDPN\rA0\r\r>"), 6);
        assert_eq!(
            read_vin(&pipe, VinMethod::Functional, "en-US"),
            Err(ScanError::Failed {
                error: FfiError::Timeout
            })
        );
    }

    /// SIMULATED. A 29-bit ID is refused before anything is written, whatever the method, as for
    /// a DID read.
    #[test]
    fn a_vin_read_with_a_29_bit_id_writes_nothing() {
        for method in [VinMethod::Did, VinMethod::Obd] {
            let pipe = ScriptedPipe::with_chunks("", 1);
            let result = crate::elm327_read_vin(
                pipe.clone(),
                method,
                0x18DA_10F1,
                ECU_REPLY,
                "en-US".to_owned(),
            );
            assert!(
                matches!(
                    result,
                    Err(ScanError::Failed {
                        error: FfiError::InvalidArgument { .. }
                    })
                ),
                "{method:?}: {result:?}"
            );
            assert!(pipe.written.lock().unwrap().is_empty(), "{method:?}");
        }
    }

    /// SIMULATED. The locale tag is the caller's: the pseudo-locale wraps the line in brackets.
    #[test]
    fn the_result_line_follows_the_locale_tag() {
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}22F190\r{VIN_DID_REPLY}\r>{RESTORED}"),
            6,
        );
        let lines = read_vin(&pipe, VinMethod::Did, "en-XA").expect("lines");
        assert!(
            lines[0].starts_with('[') && lines[0].ends_with(']') && lines[0].contains(VIN_TEXT),
            "{lines:?}"
        );
    }

    /// A console that hands out its text in chunks without being asked, as a console does, and
    /// counts the writes it is given.
    struct ConsoleScript {
        chunks: Mutex<VecDeque<Vec<u8>>>,
        written: Mutex<Vec<Vec<u8>>>,
    }

    impl ConsoleScript {
        fn new(text: &str, size: usize) -> Self {
            Self {
                chunks: Mutex::new(text.as_bytes().chunks(size).map(<[u8]>::to_vec).collect()),
                written: Mutex::new(Vec::new()),
            }
        }
    }

    impl BytePipe for ConsoleScript {
        fn write(&self, bytes: Vec<u8>) -> Result<(), PipeError> {
            self.written.lock().unwrap().push(bytes);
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
            0
        }
    }

    /// Collects a debug log's lines, and stops after a number of polls.
    struct Collect {
        lines: Mutex<Vec<String>>,
        polls: Mutex<u32>,
    }

    impl crate::ConsoleListener for Collect {
        fn log_line(&self, line: String) {
            self.lines.lock().unwrap().push(line);
        }

        fn keep_going(&self) -> bool {
            let mut polls = self.polls.lock().unwrap();
            *polls += 1;
            *polls < 6
        }
    }

    /// SIMULATED. A debug log over the pipe writes only the trace switches, on at the start and off
    /// when it stops. The header, the cleaned and timed console lines and the summary reach the
    /// listener.
    #[test]
    fn a_debug_log_over_a_pipe_writes_only_the_trace_switches() {
        let pipe = Arc::new(ConsoleScript::new(
            "\u{1b}[0;32mI (10) elm327: Set Header to 0x7E0\u{1b}[0m\r\nI (20) elm327: next\r\n",
            9,
        ));
        let listener = Arc::new(Collect {
            lines: Mutex::default(),
            polls: Mutex::default(),
        });

        let outcome = crate::console_capture(
            pipe.clone(),
            "OpenDIAG console over USB".to_owned(),
            opencardev_ffi::MonitorEvidence::Bench,
            listener.clone(),
        );

        assert_eq!(
            *pipe.written.lock().unwrap(),
            [
                b"trace elm327 on\r\n".to_vec(),
                b"trace j2534 on\r\n".to_vec(),
                b"trace elm327 off\r\n".to_vec(),
                b"trace j2534 off\r\n".to_vec(),
            ]
        );
        assert_eq!((outcome.lines, outcome.port_lost), (2, false));
        let lines = listener.lines.lock().unwrap();
        assert_eq!(lines[0], "# OpenCarDev-Diag adapter console log");
        assert!(
            lines
                .iter()
                .any(|l| l.ends_with("I (10) elm327: Set Header to 0x7E0")),
            "{lines:?}"
        );
        assert!(lines.iter().all(|l| !l.contains('\u{1b}')), "{lines:?}");
        assert!(
            lines.last().unwrap().starts_with("# summary: 2 lines"),
            "{lines:?}"
        );
    }

    #[test]
    fn find_ecus_with_nobody_on_the_bus_searches_once_and_addresses_no_ecu() {
        // The mode 01 probe is the search. UNABLE TO CONNECT is the datasheet's word for a
        // search that found nothing (ELM327DSL v2.3 p. 93), and the failure names the probe.
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}0100\rSEARCHING...\rUNABLE TO CONNECT\r\r>"),
            6,
        );
        let answers = crate::find_ecus(link(pipe.clone()), candidates()).expect("answers");
        let unable = Some(FfiError::Adapter {
            code: 0,
            description: "UNABLE TO CONNECT after 0100".to_owned(),
        });
        assert_eq!(answers.len(), 2);
        assert!(
            answers
                .iter()
                .all(|a| a.reply == crate::TesterReply::Silent && a.failure == unable)
        );
        let mut expected = SETUP_WRITES.to_vec();
        expected.push("0100\r");
        assert_eq!(*pipe.written.lock().unwrap(), expected);
    }

    #[test]
    fn an_ecu_that_ignores_tester_present_on_a_found_bus_is_silent_not_a_failed_search() {
        // The reason for the probe: with the bus found, no reply to 3E00 is NO DATA
        // (ELM327DSL v2.3 p. 92), so the ECU is silent and the call did not fail.
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{PROBE}{ADDRESSING}3E00\rNO DATA\r\r>{RESTORED}"),
            6,
        );
        let one = vec![crate::EcuCandidate {
            request_id: ECU,
            response_id: ECU_REPLY,
        }];
        let answers = crate::find_ecus(link(pipe.clone()), one).expect("answers");
        assert_eq!(
            answers,
            vec![crate::EcuAnswer {
                request_id: ECU,
                response_id: ECU_REPLY,
                reply: crate::TesterReply::Silent,
                failure: None,
            }]
        );
    }

    #[test]
    fn a_29_bit_id_is_refused_before_anything_is_written() {
        for (request, response) in [(0x18DA_10F1, 0x7E8), (0x7E0, 0x18DA_F110), (0x800, 0x7E8)] {
            let pipe = ScriptedPipe::with_chunks("", 1);
            assert!(matches!(
                link(pipe.clone()).read_data_by_identifier(request, response, 0xF190),
                Err(CoreError::InvalidArgument { .. })
            ));
            assert!(matches!(
                crate::elm327_read_did(pipe.clone(), request, response, 0xF190),
                Err(ScanError::Failed {
                    error: FfiError::InvalidArgument { .. }
                })
            ));
            assert!(pipe.written.lock().unwrap().is_empty());
        }
    }

    // The terminal export: one shared allow-list, then the shared link.

    #[test]
    fn a_refused_terminal_command_writes_nothing() {
        for command in [
            "04",
            "1001",
            "1003",
            "10 02",
            "1101",
            "2EF19001",
            "3E01",
            "ATZ",
            "ATSH7E0",
            "ATE0",
            "AT PROGV 6 00002EE0",
            "AT VIF PASSTHRU",
            "ATI 1",
            "010",
            "",
            "0100 0100 0100 0100",
        ] {
            let pipe = ScriptedPipe::with_chunks(&format!("{SETUP}{TWO_ECUS}"), 5);
            let result = crate::elm327_terminal_command(pipe.clone(), command.to_owned());
            assert!(
                matches!(
                    result,
                    Err(ScanError::Failed {
                        error: FfiError::InvalidArgument { .. }
                    })
                ),
                "{command:?}"
            );
            assert!(pipe.written.lock().unwrap().is_empty(), "{command:?}");
            assert!(
                crate::elm327_terminal_refusal(command.to_owned()).is_some(),
                "{command:?}"
            );
        }
    }

    #[test]
    fn the_refusal_sentence_is_the_one_the_export_fails_with() {
        let sentence = crate::elm327_terminal_refusal("04".to_owned()).expect("refused");
        let pipe = ScriptedPipe::with_chunks("", 5);
        assert_eq!(
            crate::elm327_terminal_command(pipe, "04".to_owned()),
            Err(ScanError::Failed {
                error: FfiError::InvalidArgument { what: sentence }
            })
        );
        assert_eq!(crate::elm327_terminal_refusal("0100".to_owned()), None);
    }

    #[test]
    fn an_allowed_terminal_request_passes_identity_and_protocol_checks_and_shows_the_reply() {
        let pipe = ScriptedPipe::with_chunks(&format!("{SETUP}{TWO_ECUS}{DPN_A6}"), 7);
        assert_eq!(
            crate::elm327_terminal_command(pipe.clone(), "01 00".to_owned()),
            Ok("7E8 06 41 00 BE 3E A8 13\n7E9 06 41 00 98 18 00 01".to_owned())
        );
        let mut expected = SETUP_WRITES.to_vec();
        expected.extend(["0100\r", "ATDPN\r"]);
        assert_eq!(*pipe.written.lock().unwrap(), expected);
    }

    #[test]
    fn an_allowed_terminal_query_checks_identity_first_and_shows_the_reply() {
        let pipe = ScriptedPipe::with_chunks(&format!("{ATI}ATRV\r12.6V\r\r>"), 6);
        assert_eq!(
            crate::elm327_terminal_command(pipe.clone(), "AT RV".to_owned()),
            Ok("12.6V".to_owned())
        );
        assert_eq!(*pipe.written.lock().unwrap(), ["ATI\r", "ATRV\r"]);
    }

    #[test]
    fn a_terminal_command_on_a_non_elm327_port_writes_only_ati() {
        let pipe = ScriptedPipe::with_chunks("ATI\rSTN1110 v4.0\r\r>", 6);
        assert_eq!(
            crate::elm327_terminal_command(pipe.clone(), "0100".to_owned()),
            Err(ScanError::Failed {
                error: FfiError::Protocol {
                    what: opencardev_elm327::NOT_ELM327.to_owned()
                }
            })
        );
        assert_eq!(*pipe.written.lock().unwrap(), ["ATI\r"]);
    }

    #[test]
    fn a_terminal_request_on_another_protocol_is_refused_through_the_export() {
        let pipe = ScriptedPipe::with_chunks(
            &format!("{SETUP}{TWO_ECUS}ATDPN\rA7\r\r>ATDP\rAUTO, ISO 15765-4 (CAN 29/500)\r\r>"),
            6,
        );
        assert!(matches!(
            crate::elm327_terminal_command(pipe, "0100".to_owned()),
            Err(ScanError::Failed {
                error: FfiError::Adapter { .. }
            })
        ));
    }
}
