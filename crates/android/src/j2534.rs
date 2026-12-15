// SPDX-License-Identifier: GPL-3.0-only
//! The Android side of the listen-only J2534 session: the one-session-at-a-time flag, and the
//! `BytePipe` seen as the `ByteStream` the shared session runs over. The session itself, its
//! read-only allow-list, the listen-only bit and the wire-revision check live in the
//! platform-free `opencardev-monitor` crate, which the CLI and the desktop GUI use too; nothing
//! of it is kept here.
//!
//! Leaving J2534 mode is not done here: the firmware reverts the link to ELM327 when the client
//! disconnects (`opendiag-firmware/docs/manual.md`, "Switching modes"), so the caller closes the
//! byte pipe after the call. No command is sent for it.
//!
//! The VIN read over J2534 ([`read_vin_lines`]) is the one path here that transmits: a diagnostic
//! read request (service 0x22 or OBD mode 09) on the bus, through the adapter's ISO 15765 logical
//! channel. It runs the same switch and the same identity gate as the other J2534 paths
//! (`opencardev_monitor::identify_and_switch`, `opencardev_transports::opendiag_fw`), then the
//! shared VIN read over the adapter-framed link (`opencardev_transports::vin_read`).
//!
//! Host tests use scripted pipes only. Nothing here has run against an adapter.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use opencardev_core::{Bus, CanIdWidth, CoreError, IsoTpAddressing, Session};
use opencardev_elm327::ByteStream;
use opencardev_ffi::{FfiError, VinMethod};
use opencardev_j2534_wire::frame::Frame;
use opencardev_j2534_wire::operation::status;
use opencardev_j2534_wire::protobuf::Request;
use opencardev_j2534_wire::session::{Transport as WireTransport, TransportError};
use opencardev_monitor::{
    Capture, CaptureCallbacks, DEFAULT_BITRATE_BPS, StreamTransport, Summary, check_read_arguments,
    identify_and_switch, run_capture,
};
pub use opencardev_monitor::{MAX_READ_TIMEOUT_MS, Timing};
use opencardev_present::{Locale, Message, checked_vin, functional_vin_lines};
use opencardev_services::exchange::Timing as ExchangeTiming;
use opencardev_transports::j2534::{J2534Transport, WireApi};
use opencardev_transports::opendiag_fw::{self, IdentifiedTransport};
use opencardev_transports::vin_read;

use crate::elm327::PipeStream;
use crate::{BytePipe, J2534Message, ScanError};

/// Set while a J2534 session is open. The adapter has one link, so a second call must not
/// start another.
pub static SESSION_OPEN: AtomicBool = AtomicBool::new(false);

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

/// Reads one message from the CAN bus on the OBD connector, listen-only. At most one session
/// runs at a time: `busy` is the flag.
pub fn read_messages(
    pipe: Arc<dyn BytePipe>,
    busy: &AtomicBool,
    request_id: u32,
    response_id: u32,
    timeout_ms: u32,
    timing: &Timing,
) -> Result<Vec<J2534Message>, CoreError> {
    // Refused before the flag is taken and before a byte is written.
    opencardev_monitor::check_read_arguments(request_id, response_id, timeout_ms)?;
    let _guard = SessionGuard::acquire(busy)?;
    let messages = opencardev_monitor::read_messages(
        PipeStream::new(pipe),
        request_id,
        response_id,
        timeout_ms,
        timing,
    )?;
    Ok(messages
        .into_iter()
        .map(|message| J2534Message {
            id: message.id,
            timestamp_us: message.timestamp_us,
            data: message.data,
        })
        .collect())
}

/// Runs one capture over the pipe, with the same one-session rule. The three callbacks get the
/// screen lines, the log lines and the question whether to go on (`run_capture`).
pub fn capture(
    pipe: Arc<dyn BytePipe>,
    busy: &AtomicBool,
    capture: &Capture<'_>,
    timing: &Timing,
    callbacks: CaptureCallbacks<'_>,
) -> Result<Summary, CoreError> {
    let _guard = SessionGuard::acquire(busy)?;
    run_capture(PipeStream::new(pipe), capture, timing, callbacks)
}

/// What one VIN read over J2534 asks for. For the functional method the IDs are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VinRequest {
    pub method: VinMethod,
    pub request_id: u32,
    pub response_id: u32,
    pub id_width: CanIdWidth,
}

/// The wire transport over the byte stream, with the wait each request needs. A `Read` is held by
/// the adapter for its `timeout_ms`, so the stream waits that long plus a margin for its answer
/// (`opencardev_j2534_wire::session`); every other request is answered at once. The fragment and
/// wake frames of a request already sent keep the wait of that request. It also keeps the pipe's
/// own failure, which the wire status of a closed link cannot carry (`StreamTransport::take_failure`).
pub(crate) struct WaitingTransport<S> {
    inner: StreamTransport<S>,
    timing: Timing,
    failure: Rc<RefCell<Option<CoreError>>>,
}

impl<S: ByteStream> WaitingTransport<S> {
    /// The wait the request in `frame` needs, or `None` for a frame that belongs to a request
    /// already sent.
    fn wait_for(&self, frame: &[u8]) -> Option<Duration> {
        let frame = Frame::decode(frame).ok().filter(|frame| frame.flags == 0)?;
        Some(match Request::decode(frame.operation, &frame.payload) {
            Ok(Request::Read(read)) => {
                self.timing.read_margin + Duration::from_millis(u64::from(read.timeout_ms))
            }
            _ => self.timing.reply_wait,
        })
    }

    fn note(&mut self, error: TransportError) -> TransportError {
        if error == TransportError::Closed
            && let Some(failure) = self.inner.take_failure()
        {
            *self.failure.borrow_mut() = Some(failure);
        }
        error
    }
}

impl<S: ByteStream> WireTransport for WaitingTransport<S> {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        if let Some(wait) = self.wait_for(frame) {
            self.inner.set_wait(wait);
        }
        self.inner.send(frame).map_err(|error| self.note(error))
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        self.inner.receive().map_err(|error| self.note(error))
    }
}

/// Reads the VIN over the adapter's J2534 mode and returns the result lines, worded in `locale`.
/// One session at a time (`busy`). Unlike the listen-only read this one transmits: service 0x22
/// DID 0xF190 or OBD mode 09 PID 02 goes to the ECU on `request_id`, and its reply is read on
/// `response_id`; nothing else is sent to the bus. The caller has confirmed the plan.
///
/// The functional method is refused before anything is sent (`Unsupported`): one logical channel
/// carries one reply ID, so it cannot collect the replies of every ECU. An 11-bit ID check comes
/// next, then the session flag. The sequence on the adapter is fixed:
///
/// 1. `ATI` must answer `ELM327`, then `AT VIF PASSTHRU` (`identify_and_switch`);
/// 2. `Open` and `Version` (`opendiag_fw::open`);
/// 3. the identity gate (`IdentifiedTransport::admit`). An adapter that is not OpenDIAG firmware
///    at the pinned wire revision is refused here, and only `Close` follows. No `Connect`,
///    `LogicalConnect` or `Queue` has been sent;
/// 4. `Connect` (CAN) and `LogicalConnect` (ISO 15765), through `Session::open`;
/// 5. `Queue` of the request, `Read` for the reply;
/// 6. `LogicalDisconnect`, `Disconnect` and `Close`, on success and on error.
///
/// A DID reply that is not a VIN is a result line with its bytes, as over ELM327. An OBD reply that
/// is not a VIN is a `Protocol` failure, because the shared read (`vin_read::read_vin_obd`) checks
/// it. The adapter stays in J2534 mode: the caller closes the byte pipe, and the link then reverts to
/// ELM327 (see the module documentation).
pub fn read_vin_lines(
    pipe: Arc<dyn BytePipe>,
    busy: &AtomicBool,
    request: &VinRequest,
    locale: Locale,
    timing: &Timing,
) -> Result<Vec<String>, ScanError> {
    if request.method == VinMethod::Functional {
        return functional_lines(locale);
    }
    // Refused before the flag is taken and before a byte is written.
    if request.id_width == CanIdWidth::Bits11 {
        check_read_arguments(request.request_id, request.response_id, 0)?;
    }
    with_admitted(pipe, busy, timing, |admitted| {
        read_vin_on_admitted(admitted, request, locale)
    })
}

/// The adapter's J2534 transport after its identity gate: the only transport a caller of
/// [`with_admitted`] ever gets.
pub(crate) type Admitted = IdentifiedTransport<J2534Transport<PipeApi>>;

/// The wire API over the pipe: the waiting transport that `WaitingTransport` provides.
pub(crate) type PipeApi = WireApi<WaitingTransport<PipeStream>>;

/// Runs `work` on the admitted transport of one J2534 session. The session flag is held for the
/// whole call. The adapter is switched to J2534 and identified, and the identity gate runs before
/// `work` is called, so `work` only ever gets an adapter that passed it. A pipe that failed is the
/// cause of whatever the wire reported after it, so that cause is returned in place of the wire's
/// status. The session closes when `work` returns, on success and on error.
pub(crate) fn with_admitted<R>(
    pipe: Arc<dyn BytePipe>,
    busy: &AtomicBool,
    timing: &Timing,
    work: impl FnOnce(Admitted) -> Result<R, ScanError>,
) -> Result<R, ScanError> {
    let _guard = SessionGuard::acquire(busy)?;

    let mut stream = PipeStream::new(pipe);
    identify_and_switch(&mut stream, timing.switch_wait)?;
    let failure = Rc::new(RefCell::new(None));
    let api = WireApi::new(WaitingTransport {
        inner: StreamTransport::new(stream),
        timing: *timing,
        failure: Rc::clone(&failure),
    });
    let result = open_admitted(api).and_then(work);
    match failure.take() {
        Some(cause) if result.is_err() => Err(cause.into()),
        _ => result,
    }
}

/// Opens the adapter's J2534 session and runs the identity gate. A refused adapter is dropped
/// before anything connects, which closes the device.
fn open_admitted(api: PipeApi) -> Result<Admitted, ScanError> {
    let (transport, identification) = opendiag_fw::open(api, "")?;
    IdentifiedTransport::admit(transport, &identification).map_err(|refusal| {
        FfiError::Unsupported {
            capability: refusal.to_string(),
        }
        .into()
    })
}

/// The functional VIN read over an adapter-framed channel, which is `Unsupported`: nothing is sent.
fn functional_lines(locale: Locale) -> Result<Vec<String>, ScanError> {
    let results = vin_read::read_vin_functional_adapter_framed()?;
    Ok(functional_vin_lines(&results, locale)?)
}

/// Steps 4 to 6 of [`read_vin_lines`], over the admitted transport.
fn read_vin_on_admitted(
    admitted: Admitted,
    request: &VinRequest,
    locale: Locale,
) -> Result<Vec<String>, ScanError> {
    let bus = Bus::IsoTp {
        bitrate_bps: DEFAULT_BITRATE_BPS,
        addressing: IsoTpAddressing {
            id_width: request.id_width,
            receive_id: request.response_id,
            transmit_id: request.request_id,
            extended: None,
        },
    };
    let mut session = Session::open(admitted.transport, bus)?;
    let transport = session.transport_mut()?;
    let timing = ExchangeTiming::default();
    let checked = match request.method {
        VinMethod::Did => {
            let data = vin_read::read_vin_did_data_adapter_framed(transport, &bus, timing)?;
            checked_vin(request.response_id, &data, locale)
        }
        VinMethod::Obd => Ok(vin_read::read_vin_obd_adapter_framed(
            transport, &bus, timing,
        )?),
        // Refused in `read_vin_lines` before the switch; the same answer if it ever got here.
        VinMethod::Functional => return functional_lines(locale),
    };
    Ok(vec![match checked {
        Ok(vin) => Message::VinRead {
            request_id: request.request_id,
            response_id: request.response_id,
            vin: &vin,
        }
        .render(locale),
        Err(line) => line,
    }])
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use opencardev_core::TransportReason;
    use opencardev_ffi::FfiError;
    use opencardev_monitor::testing::{
        CAPABILITIES, CAPS_WIRE_4_SINGLE, Device, ENTER, Event, IDENTIFY, MESSAGE, READ_500, Reply,
        Step, full, ok, rpc, switch,
    };
    use opencardev_monitor::{Evidence, LogFormat, MonitorConfig};

    use super::*;
    use crate::{PipeError, ScanError};

    /// The scripted device as a `BytePipe`, the way Kotlin's queue is seen from Rust.
    struct DevicePipe(Arc<Device>);

    impl BytePipe for DevicePipe {
        fn write(&self, bytes: Vec<u8>) -> Result<(), PipeError> {
            self.0.write_bytes(bytes);
            Ok(())
        }

        fn read(&self, timeout_ms: u32) -> Result<Option<Vec<u8>>, PipeError> {
            Ok(self
                .0
                .read_bytes(Duration::from_millis(u64::from(timeout_ms))))
        }

        fn take_dropped_bytes(&self) -> u32 {
            self.0.take_dropped()
        }
    }

    /// The exports share the global session flag, so the tests that run one take turns.
    static EXPORTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn one_export_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        EXPORTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn pipe(device: &Arc<Device>) -> Arc<dyn BytePipe> {
        Arc::new(DevicePipe(device.clone()))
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
        read_messages(pipe(device), busy, ids.0, ids.1, timeout_ms, &timing())
    }

    fn message_reply() -> Step {
        Step::Rpc(5, READ_500.to_vec(), Reply::Payload(MESSAGE.to_vec()))
    }

    #[test]
    fn a_refused_argument_writes_nothing_and_takes_no_session() {
        for (ids, timeout_ms) in [((0x800, 0x7E8), 500), ((0x7E0, 0x7E8), 30_001)] {
            let device = Device::new(Vec::new(), 8);
            let busy = AtomicBool::new(false);
            assert!(matches!(
                run_with(&device, &busy, ids, timeout_ms),
                Err(CoreError::InvalidArgument { .. })
            ));
            assert!(device.events().is_empty(), "{ids:x?} {timeout_ms}");
            assert!(!busy.load(Ordering::SeqCst));
        }
    }

    #[test]
    fn the_export_refuses_a_refused_id_before_writing() {
        let device = Device::new(Vec::new(), 8);
        for (request, response, timeout_ms) in [(0x800, 0x7E8, 100), (0x7E0, 0x7E8, 30_001)] {
            assert!(matches!(
                crate::j2534_read_messages(pipe(&device), request, response, timeout_ms),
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
    fn a_capture_takes_the_same_session_flag() {
        let busy = AtomicBool::new(true);
        let device = Device::new(Vec::new(), 8);
        let settings = Capture {
            program: "test",
            adapter: "test",
            config: MonitorConfig::default(),
            evidence: Evidence::NotStated,
            format: LogFormat::Candump,
            decoder: None,
        };
        let result = capture(
            pipe(&device),
            &busy,
            &settings,
            &timing(),
            CaptureCallbacks {
                screen: &mut |_| {},
                log: &mut |_| {},
                keep_going: &mut || true,
                frames: &mut |_| {},
            },
        );
        assert!(matches!(result, Err(CoreError::Adapter { code: 14, .. })));
        assert!(device.events().is_empty());
        // The flag belongs to whoever took it; a refused call does not release it.
        assert!(busy.load(Ordering::SeqCst));
    }

    #[test]
    fn the_session_flag_is_released_after_an_error() {
        let busy = AtomicBool::new(false);
        let device = Device::new(Vec::new(), 8);
        assert!(run_with(&device, &busy, (0x7E0, 0x7E8), 500).is_err());
        assert!(!busy.load(Ordering::SeqCst));
    }

    #[test]
    fn the_export_returns_the_messages_after_disconnect_and_close() {
        let _turn = one_export_at_a_time();
        let device = Device::new(full(message_reply()), 8);
        let result = crate::j2534_read_messages(pipe(&device), 0x7E0, 0x7E8, 500);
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
        assert_eq!(events.len(), 10);
        assert_eq!(events[0], Event::Text(IDENTIFY.to_owned()));
        assert_eq!(events[1], Event::Text(ENTER.to_owned()));
        assert_eq!(events[2], rpc(0, &CAPABILITIES));
        assert_eq!(events[9], rpc(2, &opencardev_monitor::testing::CLOSE));
    }

    #[test]
    fn bytes_the_pipe_dropped_fail_the_exchange() {
        let device = Device::new(
            vec![
                switch(),
                Step::Rpc(
                    0,
                    CAPABILITIES.to_vec(),
                    Reply::Dropped(CAPS_WIRE_4_SINGLE.to_vec()),
                ),
            ],
            8,
        );
        assert_eq!(
            run_with(&device, &AtomicBool::new(false), (0x7E0, 0x7E8), 500),
            Err(CoreError::Transport {
                reason: TransportReason::Other
            })
        );
    }

    #[test]
    fn a_wire_revision_other_than_the_pinned_one_is_refused_through_the_export() {
        let _turn = one_export_at_a_time();
        let device = Device::new(
            vec![
                switch(),
                ok(0, &CAPABILITIES, &opencardev_monitor::testing::CAPS_WIRE_5),
            ],
            8,
        );
        assert!(matches!(
            crate::j2534_read_messages(pipe(&device), 0x7E0, 0x7E8, 500),
            Err(ScanError::Failed {
                error: FfiError::Unsupported { .. }
            })
        ));
        assert_eq!(device.events().len(), 3);
    }

    /// Collects what a capture hands to Kotlin, and stops it after `stop_after` screen lines.
    struct Listener {
        screen: std::sync::Mutex<Vec<String>>,
        log: std::sync::Mutex<Vec<String>>,
        progress: std::sync::Mutex<Vec<u32>>,
    }

    impl crate::MonitorListener for Listener {
        fn screen_line(&self, line: String) {
            self.screen.lock().unwrap().push(line);
        }

        fn log_line(&self, line: String) {
            self.log.lock().unwrap().push(line);
        }

        fn progress(&self, frames: u32) {
            self.progress.lock().unwrap().push(frames);
        }

        fn keep_going(&self) -> bool {
            true
        }
    }

    #[test]
    fn the_monitor_export_hands_rust_worded_lines_to_the_listener() {
        use opencardev_ffi::{MonitorEvidence, MonitorLogFormat, MonitorSettings};
        use opencardev_monitor::testing::{READ_200, closing, frame_reply, opened_for_capture};

        let _turn = one_export_at_a_time();
        let mut script = opened_for_capture();
        script.push(Step::Rpc(
            5,
            READ_200.to_vec(),
            Reply::Payload(frame_reply(0, 1000, 0x7E8, &[0x41, 0x0C])),
        ));
        script.extend(closing());
        let device = Device::new(script, 8);
        let listener = Arc::new(Listener {
            screen: Default::default(),
            log: Default::default(),
            progress: Default::default(),
        });
        let outcome = crate::can_monitor(
            pipe(&device),
            MonitorSettings {
                bitrate_bps: 500_000,
                seconds: 10,
                max_frames: 1,
            },
            MonitorEvidence::Bench,
            MonitorLogFormat::Candump,
            "USB adapter".to_owned(),
            None,
            listener.clone(),
        )
        .expect("capture");

        assert_eq!(outcome.frames, 1);
        assert!(!outcome.lost);
        assert!(outcome.summary.starts_with("1 frames over"));
        let screen = listener.screen.lock().unwrap().clone();
        assert_eq!(screen[0], "  0.000000  7E8       [2]  41 0C");
        // One frame shown, so one progress report of 1.
        assert_eq!(*listener.progress.lock().unwrap(), vec![1]);
        let log = listener.log.lock().unwrap().clone();
        assert!(log.contains(&"# adapter: USB adapter".to_owned()));
        assert!(log.contains(&"# evidence: bench".to_owned()));
        assert!(log.contains(&"(0.000000) can0 7E8#410C".to_owned()));
        // The adapter was only ever asked read-only things, and was closed.
        assert!(
            device
                .events()
                .contains(&rpc(2, &opencardev_monitor::testing::CLOSE))
        );
    }

    #[test]
    fn the_monitor_export_refuses_settings_the_core_refuses_before_writing() {
        use opencardev_ffi::{MonitorEvidence, MonitorLogFormat, MonitorSettings};

        let device = Device::new(Vec::new(), 8);
        let listener = Arc::new(Listener {
            screen: Default::default(),
            log: Default::default(),
            progress: Default::default(),
        });
        let result = crate::can_monitor(
            pipe(&device),
            MonitorSettings {
                bitrate_bps: 123,
                seconds: 10,
                max_frames: 1,
            },
            MonitorEvidence::NotStated,
            MonitorLogFormat::Csv,
            String::new(),
            None,
            listener,
        );
        assert!(matches!(
            result,
            Err(ScanError::Failed {
                error: FfiError::InvalidArgument { .. }
            })
        ));
        assert!(device.events().is_empty());
    }

    /// The VIN read over J2534, against an adapter that is scripted by what each request is, not
    /// by its bytes: the waits inside a request shrink with the clock, so exact bytes would flake.
    /// SIMULATED: nothing here is an adapter.
    mod vin {
        use std::collections::VecDeque;
        use std::sync::Mutex;

        use opencardev_core::CanIdWidth;
        use opencardev_j2534_wire::frame::{FLAG_FETCH, FLAG_WAKE};
        use opencardev_j2534_wire::protobuf::{LogicalConnect, Queue};
        use opencardev_monitor::testing::{
            ENTER, ID_1, ID_2, ID_3, IDENTIFY, STATUS_EMPTY, frame_reply, response_frame,
        };

        use super::*;

        /// A synthetic VIN. Tests never use a real one.
        const VIN: &str = "1HGCM82633A004352";
        const OPENDIAG: &str = "OpenDIAG v1.0.5; protobuf wire 4; J2534 05.00 subset";
        const OTHER_WIRE: &str = "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset";

        #[derive(Debug, Clone, PartialEq)]
        enum Seen {
            Text(String),
            Request(Request),
        }

        #[derive(Default)]
        struct State {
            chunks: VecDeque<Vec<u8>>,
            seen: Vec<Seen>,
            writes: usize,
            /// A `Queue` has been sent and its reply not yet read.
            queued: bool,
        }

        struct Adapter {
            firmware: &'static str,
            /// The ID and data of the one message a `Read` returns after a `Queue`.
            reply: (u32, Vec<u8>),
            /// Every write from this one on fails with `Disconnected`.
            fail_from_write: Option<usize>,
            state: Mutex<State>,
        }

        impl Adapter {
            fn new(firmware: &'static str, reply_id: u32, reply: &[u8]) -> Arc<Self> {
                Arc::new(Self {
                    firmware,
                    reply: (reply_id, reply.to_vec()),
                    fail_from_write: None,
                    state: Mutex::default(),
                })
            }

            fn did(data: &[u8]) -> Arc<Self> {
                let mut reply = vec![0x62, 0xF1, 0x90];
                reply.extend_from_slice(data);
                Self::new(OPENDIAG, 0x7E8, &reply)
            }

            fn obd(vin: &[u8]) -> Arc<Self> {
                let mut reply = vec![0x49, 0x02, 0x01];
                reply.extend_from_slice(vin);
                Self::new(OPENDIAG, 0x7E8, &reply)
            }

            fn seen(&self) -> Vec<Seen> {
                self.state.lock().unwrap().seen.clone()
            }

            /// The text commands and the wire requests, by name, in the order they were sent.
            fn names(&self) -> Vec<String> {
                self.seen()
                    .into_iter()
                    .map(|seen| match seen {
                        Seen::Text(text) => text,
                        Seen::Request(request) => request.rpc().entry().name.to_owned(),
                    })
                    .collect()
            }

            fn respond(&self, state: &mut State, request: &Request) -> Vec<u8> {
                match request {
                    Request::Open => ID_1.to_vec(),
                    Request::Version { .. } => {
                        let mut text = vec![0x42, u8::try_from(self.firmware.len()).unwrap()];
                        text.extend_from_slice(self.firmware.as_bytes());
                        text
                    }
                    Request::Connect(_) => ID_2.to_vec(),
                    Request::LogicalConnect(_) => ID_3.to_vec(),
                    Request::Queue(_) => {
                        state.queued = true;
                        Vec::new()
                    }
                    Request::Read(_) if state.queued => {
                        state.queued = false;
                        frame_reply(0, 1000, self.reply.0, &self.reply.1)
                    }
                    Request::Read(_) => STATUS_EMPTY.to_vec(),
                    Request::Disconnect { .. }
                    | Request::LogicalDisconnect { .. }
                    | Request::Close { .. } => Vec::new(),
                    other => panic!("a request this read never sends: {other:?}"),
                }
            }
        }

        impl BytePipe for Adapter {
            fn write(&self, bytes: Vec<u8>) -> Result<(), PipeError> {
                let mut state = self.state.lock().unwrap();
                state.writes += 1;
                if self
                    .fail_from_write
                    .is_some_and(|from| state.writes >= from)
                {
                    return Err(PipeError::Disconnected);
                }
                if !bytes.starts_with(b"J253") {
                    let text = String::from_utf8(bytes).unwrap();
                    state.seen.push(Seen::Text(text.clone()));
                    let reply: &[u8] = match text.as_str() {
                        IDENTIFY => b"ELM327 v1.5\r\r>",
                        ENTER => b"OK\r",
                        other => panic!("text {other:?} where none is expected"),
                    };
                    state.chunks.push_back(reply.to_vec());
                    return Ok(());
                }
                let frame = Frame::decode(&bytes).expect("host frames are well formed");
                if frame.flags == FLAG_WAKE || frame.flags == FLAG_FETCH {
                    return Ok(());
                }
                let request = Request::decode(frame.operation, &frame.payload)
                    .expect("the adapter accepts what the host sends");
                let payload = self.respond(&mut state, &request);
                state.seen.push(Seen::Request(request));
                state
                    .chunks
                    .push_back(response_frame(frame.operation, frame.sequence, &payload));
                Ok(())
            }

            fn read(&self, timeout_ms: u32) -> Result<Option<Vec<u8>>, PipeError> {
                let next = self.state.lock().unwrap().chunks.pop_front();
                if next.is_none() {
                    std::thread::sleep(Duration::from_millis(u64::from(timeout_ms.min(2))));
                }
                Ok(next)
            }

            fn take_dropped_bytes(&self) -> u32 {
                0
            }
        }

        fn fast() -> Timing {
            Timing {
                switch_wait: Duration::from_millis(100),
                reply_wait: Duration::from_millis(100),
                read_margin: Duration::from_millis(100),
            }
        }

        fn ecu(method: VinMethod) -> VinRequest {
            VinRequest {
                method,
                request_id: 0x7E0,
                response_id: 0x7E8,
                id_width: CanIdWidth::Bits11,
            }
        }

        fn run(adapter: &Arc<Adapter>, request: &VinRequest) -> Result<Vec<String>, ScanError> {
            read_vin_lines(
                adapter.clone(),
                &AtomicBool::new(false),
                request,
                Locale::EnglishUs,
                &fast(),
            )
        }

        const FULL_SEQUENCE: [&str; 11] = [
            "ATI\r",
            "AT VIF PASSTHRU\r",
            "open",
            "version",
            "connect",
            "logical_connect",
            "queue",
            "read",
            "logical_disconnect",
            "disconnect",
            "close",
        ];

        fn queued(adapter: &Adapter) -> Vec<Vec<u8>> {
            adapter
                .seen()
                .into_iter()
                .filter_map(|seen| match seen {
                    Seen::Request(Request::Queue(Queue { message, .. })) => Some(message.data),
                    _ => None,
                })
                .collect()
        }

        /// The `LogicalConnect` the read sent: the ISO 15765 channel and its two addresses.
        fn logical_connect(adapter: &Adapter) -> Option<LogicalConnect> {
            adapter.seen().into_iter().find_map(|seen| match seen {
                Seen::Request(Request::LogicalConnect(connect)) => Some(connect),
                _ => None,
            })
        }

        #[test]
        fn a_did_read_transmits_the_request_through_the_export_and_words_the_vin() {
            let _turn = one_export_at_a_time();
            let adapter = Adapter::did(VIN.as_bytes());
            let lines = crate::j2534_read_vin(
                adapter.clone(),
                VinMethod::Did,
                0x7E0,
                0x7E8,
                "en-US".to_owned(),
            )
            .expect("a VIN");
            assert_eq!(
                lines,
                vec![format!("VIN read from ECU 0x7E0 (reply 0x7E8): {VIN}")]
            );
            assert_eq!(adapter.names(), FULL_SEQUENCE);
            // The request carries its CAN ID in front, and is the DID read only.
            assert_eq!(
                queued(&adapter),
                vec![vec![0, 0, 0x07, 0xE0, 0x22, 0xF1, 0x90]]
            );
            let connect = logical_connect(&adapter).expect("a logical channel");
            assert_eq!(connect.local_address, vec![0, 0, 0x07, 0xE8]);
            assert_eq!(connect.remote_address, vec![0, 0, 0x07, 0xE0]);
            // The switch left the flag free for the next call.
            assert!(!SESSION_OPEN.load(Ordering::SeqCst));
        }

        #[test]
        fn an_obd_read_transmits_mode_09_pid_02_and_words_the_vin() {
            let adapter = Adapter::obd(VIN.as_bytes());
            assert_eq!(
                run(&adapter, &ecu(VinMethod::Obd)),
                Ok(vec![format!(
                    "VIN read from ECU 0x7E0 (reply 0x7E8): {VIN}"
                )])
            );
            assert_eq!(adapter.names(), FULL_SEQUENCE);
            assert_eq!(queued(&adapter), vec![vec![0, 0, 0x07, 0xE0, 0x09, 0x02]]);
        }

        #[test]
        fn a_29_bit_read_names_the_ids_in_front_and_sets_the_width() {
            let adapter = {
                let mut reply = vec![0x62, 0xF1, 0x90];
                reply.extend_from_slice(VIN.as_bytes());
                Adapter::new(OPENDIAG, 0x18DA_F110, &reply)
            };
            let request = VinRequest {
                method: VinMethod::Did,
                request_id: 0x18DA_10F1,
                response_id: 0x18DA_F110,
                id_width: CanIdWidth::Bits29,
            };
            assert_eq!(
                run(&adapter, &request),
                Ok(vec![format!(
                    "VIN read from ECU 0x18DA10F1 (reply 0x18DAF110): {VIN}"
                )])
            );
            assert_eq!(
                queued(&adapter),
                vec![vec![0x18, 0xDA, 0x10, 0xF1, 0x22, 0xF1, 0x90]]
            );
        }

        #[test]
        fn the_functional_read_is_unsupported_and_sends_nothing() {
            let adapter = Adapter::obd(VIN.as_bytes());
            let busy = AtomicBool::new(false);
            let result = read_vin_lines(
                adapter.clone(),
                &busy,
                &ecu(VinMethod::Functional),
                Locale::EnglishUs,
                &fast(),
            );
            let Err(ScanError::Failed {
                error: FfiError::Unsupported { capability },
            }) = result
            else {
                panic!("expected Unsupported, got {result:?}");
            };
            assert!(capability.contains("one logical channel carries one reply ID"));
            // Not even the identity query: the adapter is left in the mode it was in.
            assert!(adapter.names().is_empty());
            assert!(!busy.load(Ordering::SeqCst));
        }

        #[test]
        fn a_did_reply_that_is_not_a_vin_is_a_line_with_its_bytes() {
            let adapter = Adapter::did(&[0x41, 0x42]);
            assert_eq!(
                run(&adapter, &ecu(VinMethod::Did)),
                Ok(vec![
                    "the reply from ECU 0x7E8 is not a VIN: 41 42".to_owned()
                ])
            );
            // The read still ended with the channel released.
            assert_eq!(adapter.names(), FULL_SEQUENCE);
        }

        #[test]
        fn an_obd_reply_that_is_not_a_vin_is_a_protocol_failure() {
            let adapter = Adapter::obd(b"1HGCM82633A00435!");
            assert!(matches!(
                run(&adapter, &ecu(VinMethod::Obd)),
                Err(ScanError::Failed {
                    error: FfiError::Protocol { .. }
                })
            ));
            assert_eq!(adapter.names(), FULL_SEQUENCE);
        }

        #[test]
        fn an_unidentified_device_is_refused_with_only_open_version_and_close_sent() {
            let adapter = Adapter::new(OTHER_WIRE, 0x7E8, &[0x62, 0xF1, 0x90]);
            let result = run(&adapter, &ecu(VinMethod::Did));
            let Err(ScanError::Failed {
                error: FfiError::Unsupported { capability },
            }) = result
            else {
                panic!("expected a refusal, got {result:?}");
            };
            assert!(
                capability.starts_with("refused: the driver did not identify an OpenDIAG adapter"),
                "{capability}"
            );
            // The switch had to happen to ask the adapter what it is. Then no channel, no
            // filter, no request: the gate comes before all of them.
            assert_eq!(
                adapter.names(),
                ["ATI\r", "AT VIF PASSTHRU\r", "open", "version", "close"]
            );
        }

        #[test]
        fn refused_ids_send_nothing_and_take_no_session() {
            for (request, response) in [(0x800, 0x7E8), (0x7E0, 0x800)] {
                let adapter = Adapter::did(VIN.as_bytes());
                let busy = AtomicBool::new(false);
                let result = read_vin_lines(
                    adapter.clone(),
                    &busy,
                    &VinRequest {
                        request_id: request,
                        response_id: response,
                        ..ecu(VinMethod::Did)
                    },
                    Locale::EnglishUs,
                    &fast(),
                );
                assert!(
                    matches!(
                        result,
                        Err(ScanError::Failed {
                            error: FfiError::InvalidArgument { .. }
                        })
                    ),
                    "{result:?}"
                );
                assert!(adapter.names().is_empty());
                assert!(!busy.load(Ordering::SeqCst));
            }
        }

        /// The confirmation is Kotlin's (`ConfirmSend`): a declined one never calls the read. What
        /// Rust owes is that wording the dialog touches no adapter.
        #[test]
        fn wording_the_dialog_sends_nothing() {
            let adapter = Adapter::did(VIN.as_bytes());
            let text = opencardev_ffi::describe_read_vin_j2534(
                VinMethod::Did,
                0x7E0,
                0x7E8,
                "en-US".to_owned(),
            );
            assert!(text.contains("is transmitted on the bus"), "{text}");
            assert!(adapter.seen().is_empty());
        }

        #[test]
        fn a_second_read_while_one_is_open_is_refused_before_anything_is_written() {
            let adapter = Adapter::did(VIN.as_bytes());
            let busy = AtomicBool::new(true);
            let result = read_vin_lines(
                adapter.clone(),
                &busy,
                &ecu(VinMethod::Did),
                Locale::EnglishUs,
                &fast(),
            );
            assert!(matches!(
                result,
                Err(ScanError::Failed {
                    error: FfiError::Adapter { code: 14, .. }
                })
            ));
            assert!(adapter.names().is_empty());
            assert!(
                busy.load(Ordering::SeqCst),
                "the flag belongs to its holder"
            );
        }

        #[test]
        fn a_pipe_that_fails_is_the_failure_not_the_wire_status() {
            let mut adapter = Adapter::did(VIN.as_bytes());
            // ATI, the switch, then `Open` is the third write.
            Arc::get_mut(&mut adapter).unwrap().fail_from_write = Some(3);
            let busy = AtomicBool::new(false);
            let result = read_vin_lines(
                adapter.clone(),
                &busy,
                &ecu(VinMethod::Did),
                Locale::EnglishUs,
                &fast(),
            );
            assert_eq!(
                result,
                Err(ScanError::from(CoreError::Transport {
                    reason: opencardev_core::TransportReason::Disconnected
                }))
            );
            assert!(
                !busy.load(Ordering::SeqCst),
                "the flag is released after an error"
            );
        }

        #[test]
        fn the_wait_follows_the_read_timeout_and_other_requests_wait_for_a_reply() {
            let transport = WaitingTransport {
                inner: StreamTransport::new(PipeStream::new(Adapter::did(&[]))),
                timing: fast(),
                failure: Rc::default(),
            };
            let frame = |request: &Request| {
                opencardev_j2534_wire::session::request_frames(1, request).unwrap()[0].clone()
            };
            let read = Request::Read(opencardev_j2534_wire::protobuf::Read {
                id: 3,
                timeout_ms: 1000,
                max_messages: 0,
            });
            assert_eq!(
                transport.wait_for(&frame(&read)),
                Some(Duration::from_millis(1100))
            );
            assert_eq!(
                transport.wait_for(&frame(&Request::Open)),
                Some(Duration::from_millis(100))
            );
            // Not a frame: the previous wait stays.
            assert_eq!(transport.wait_for(&[1, 2, 3]), None);
        }
    }
}
