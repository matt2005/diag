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
//! Host tests use scripted pipes only. Nothing here has run against an adapter.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use opencardev_core::CoreError;
use opencardev_j2534_wire::operation::status;
use opencardev_monitor::{Capture, CaptureCallbacks, Summary, run_capture};
pub use opencardev_monitor::{MAX_READ_TIMEOUT_MS, Timing};

use crate::elm327::PipeStream;
use crate::{BytePipe, J2534Message};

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
}
