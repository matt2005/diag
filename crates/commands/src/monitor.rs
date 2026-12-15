// SPDX-License-Identifier: GPL-3.0-only
//! The monitor command, shared by the CLI and the desktop GUI: the plan, the confirmation, the
//! log file and the capture over an ELM327 byte stream. The session, the checks and every word
//! of the output are in `opencardev-monitor`; this module only joins them to a file and to
//! the frontend's output.

use std::cell::RefCell;
use std::fs::OpenOptions;
use std::io::{self, LineWriter, Write};

use opencardev_dbc::Database;
use opencardev_elm327::ByteStream;
pub use opencardev_monitor::Timing;
use opencardev_monitor::{Capture, CaptureCallbacks, Decoder, Summary, run_capture};
use opencardev_present::Message;

use crate::confirm::{Confirm, authorize_lines};
use crate::error::Failure;
use crate::request::MonitorArgs;

/// The plan as printed before the adapter is switched, one entry per line.
pub fn plan_lines(adapter: &str, args: &MonitorArgs) -> Vec<String> {
    let log = args.out.as_deref().map(|path| (path, args.format));
    opencardev_monitor::plan_lines(adapter, &args.config, log)
}

/// Creates the log file. An existing file is never overwritten: a capture can be the only
/// record of a bench session.
fn create_log(path: &str) -> Result<LineWriter<std::fs::File>, Failure> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map(LineWriter::new)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Failure::Operation(format!(
                    "the log file {path} already exists; choose another name (an existing log is never overwritten)"
                ))
            } else {
                Failure::Operation(format!("cannot create the log file {path}: {error}"))
            }
        })
}

/// Prints the plan, asks (or, with `--yes`, only prints), then runs the capture. A decline
/// returns before the adapter is touched: nothing is switched, opened or written.
pub fn monitor<S: ByteStream>(
    stream: S,
    adapter: &str,
    args: &MonitorArgs,
    timing: &Timing,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<Summary, Failure> {
    // Read the DBC file before the plan is shown, so a file that cannot be read is reported
    // before anyone is asked to confirm the capture.
    let database = load_database(args)?;
    if !authorize_lines(&plan_lines(adapter, args), args.yes, confirm, out)? {
        return Err(Failure::Declined);
    }
    run_on_stream_with_database(
        stream,
        adapter,
        args,
        database.as_ref(),
        timing,
        out,
        &mut || true,
    )
}

/// Reads the DBC file named by `--dbc`, if any. A file that cannot be read, or that the reader
/// refuses, is a failure that names the file and, for a refused line, its number.
fn load_database(args: &MonitorArgs) -> Result<Option<Database>, Failure> {
    let Some(path) = args.dbc.as_deref() else {
        return Ok(None);
    };
    let locale = crate::locale::output_locale();
    let text = std::fs::read_to_string(path).map_err(|error| {
        let detail = error.to_string();
        Failure::Operation(
            Message::DbcFileError {
                path,
                detail: &detail,
            }
            .render(locale),
        )
    })?;
    opencardev_dbc::parse(path, &text)
        .map(Some)
        .map_err(|error| Failure::Operation(error.message(path).render(locale)))
}

/// Runs the capture over `stream`. Each frame goes to `screen` as it arrives and to the log
/// file when `args.out` names one. A failed write to either ends the capture and is the
/// failure, so a log is never silently short. `keep_going` is asked after every frame and every
/// quiet read; `false` stops the capture and still closes the adapter's channel.
pub fn run_on_stream<S: ByteStream>(
    stream: S,
    adapter: &str,
    args: &MonitorArgs,
    timing: &Timing,
    screen: &mut dyn Write,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<Summary, Failure> {
    let database = load_database(args)?;
    run_on_stream_with_database(
        stream,
        adapter,
        args,
        database.as_ref(),
        timing,
        screen,
        keep_going,
    )
}

/// The same capture as [`run_on_stream`], with the database already read. The window reads the DBC
/// text it was given and passes the parsed database here, so no file is read at run time.
pub fn run_on_stream_with_database<S: ByteStream>(
    stream: S,
    adapter: &str,
    args: &MonitorArgs,
    database: Option<&Database>,
    timing: &Timing,
    screen: &mut dyn Write,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<Summary, Failure> {
    let mut file = args.out.as_deref().map(create_log).transpose()?;
    let decoder = database.map(|database| Decoder {
        database,
        locale: crate::locale::output_locale(),
    });
    let capture = Capture {
        program: opencardev_core::VERSION,
        adapter,
        config: args.config,
        evidence: args.evidence,
        format: args.format,
        decoder,
    };
    let failure: RefCell<Option<String>> = RefCell::new(None);
    let note = |what: &str, error: io::Error| {
        failure
            .borrow_mut()
            .get_or_insert(format!("{what}: {error}"));
    };
    let mut on_screen = |line: &str| {
        if failure.borrow().is_none()
            && let Err(error) = writeln!(screen, "{line}")
        {
            note("cannot write output", error);
        }
    };
    let mut on_log = |line: &str| {
        if failure.borrow().is_none()
            && let Some(file) = file.as_mut()
            && let Err(error) = writeln!(file, "{line}")
        {
            note("cannot write the log", error);
        }
    };
    let mut go = || failure.borrow().is_none() && keep_going();
    let mut count = |_| {};
    let summary = run_capture(
        stream,
        &capture,
        timing,
        CaptureCallbacks {
            screen: &mut on_screen,
            log: &mut on_log,
            keep_going: &mut go,
            frames: &mut count,
        },
    );
    if let Some(text) = failure.into_inner() {
        return Err(Failure::Operation(text));
    }
    Ok(summary?)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use opencardev_monitor::testing::{
        CAPABILITIES, CAPS_WIRE_5, CLOSE, Device, DeviceStream, READ_200, Reply, Step, closing,
        frame_reply, ok, opened_for_capture, rpc, switch,
    };
    use opencardev_monitor::{Evidence, LogFormat, MonitorConfig};

    use super::*;
    use crate::request::Elm327Args;

    fn timing() -> Timing {
        Timing {
            switch_wait: Duration::from_millis(100),
            reply_wait: Duration::from_millis(100),
            read_margin: Duration::from_millis(100),
        }
    }

    fn args(out: Option<String>, yes: bool) -> MonitorArgs {
        MonitorArgs {
            port: Elm327Args { port: None },
            config: MonitorConfig::new(500_000, 10, 2).unwrap(),
            evidence: Evidence::Bench,
            format: LogFormat::Candump,
            out,
            dbc: None,
            yes,
        }
    }

    fn two_frames() -> Vec<Step> {
        let mut script = opened_for_capture();
        for (timestamp, id) in [(1000, 0x7E8), (3000, 0x7E0)] {
            script.push(Step::Rpc(
                5,
                READ_200.to_vec(),
                Reply::Payload(frame_reply(0, timestamp, id, &[0x41])),
            ));
        }
        script.extend(closing());
        script
    }

    struct Answer(bool, u32);

    impl Confirm for Answer {
        fn confirm(&mut self) -> bool {
            self.1 += 1;
            self.0
        }
    }

    fn temp_path(name: &str) -> String {
        let path =
            std::env::temp_dir().join(format!("opencardev-monitor-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path.to_string_lossy().into_owned()
    }

    /// SIMULATED. The plan is printed, the question is asked, and the frames and the summary
    /// reach the screen.
    #[test]
    fn a_confirmed_capture_prints_the_plan_then_the_frames() {
        let device = Device::new(two_frames(), 16);
        let mut answer = Answer(true, 0);
        let mut out = Vec::new();
        let summary = monitor(
            DeviceStream(device),
            "COM5 (ELM327 v1.5)",
            &args(None, false),
            &timing(),
            &mut answer,
            &mut out,
        )
        .expect("capture");
        assert_eq!(summary.frames, 2);
        assert_eq!(answer.1, 1);
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("Device: COM5 (ELM327 v1.5)\n"), "{text}");
        assert!(text.contains("Log:    not saved"), "{text}");
        assert!(text.contains("  0.000000  7E8       [1]  41\n"), "{text}");
        assert!(text.contains("  0.002000  7E0       [1]  41\n"), "{text}");
        assert!(text.contains("2 frames over 0.002000 s"), "{text}");
    }

    /// SIMULATED. Declining leaves the adapter untouched: not one byte is written to it.
    #[test]
    fn a_declined_capture_writes_nothing_to_the_adapter() {
        let device = Device::new(two_frames(), 16);
        let mut answer = Answer(false, 0);
        let mut out = Vec::new();
        let result = monitor(
            DeviceStream(device.clone()),
            "COM5",
            &args(None, false),
            &timing(),
            &mut answer,
            &mut out,
        );
        assert_eq!(result, Err(Failure::Declined));
        assert!(device.events().is_empty());
    }

    /// SIMULATED. `--yes` skips the question and nothing else.
    #[test]
    fn yes_skips_the_question_but_the_plan_and_the_notice_are_still_printed() {
        let device = Device::new(two_frames(), 16);
        let mut answer = Answer(false, 0);
        let mut out = Vec::new();
        monitor(
            DeviceStream(device),
            "COM5",
            &args(None, true),
            &timing(),
            &mut answer,
            &mut out,
        )
        .expect("capture");
        assert_eq!(answer.1, 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("--yes given: not asking for confirmation."));
        assert!(text.contains("Bench only"));
    }

    /// SIMULATED. The log has the header, every frame and the summary, and an existing file is
    /// never overwritten.
    #[test]
    fn the_log_is_written_and_an_existing_file_is_kept() {
        let path = temp_path("capture.log");
        let device = Device::new(two_frames(), 16);
        let mut out = Vec::new();
        run_on_stream(
            DeviceStream(device),
            "COM5",
            &args(Some(path.clone()), true),
            &timing(),
            &mut out,
            &mut || true,
        )
        .expect("capture");
        let log = std::fs::read_to_string(&path).unwrap();
        assert!(
            log.starts_with("# OpenCarDev-Diag CAN monitor log\n"),
            "{log}"
        );
        assert!(log.contains("# evidence: bench\n"));
        assert!(log.contains("(0.000000) can0 7E8#41\n"));
        assert!(log.contains("(0.002000) can0 7E0#41\n"));
        assert!(log.contains("# summary: 2 frames"));

        let again = Device::new(two_frames(), 16);
        let result = run_on_stream(
            DeviceStream(again.clone()),
            "COM5",
            &args(Some(path.clone()), true),
            &timing(),
            &mut Vec::new(),
            &mut || true,
        );
        let Err(Failure::Operation(text)) = result else {
            panic!("{result:?}");
        };
        assert!(text.contains("already exists"), "{text}");
        // Refused before the adapter was touched, and the first log is intact.
        assert!(again.events().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), log);
        let _ = std::fs::remove_file(&path);
    }

    /// SIMULATED. A log that cannot be created stops the command before the adapter is touched.
    #[test]
    fn an_uncreatable_log_stops_before_the_adapter_is_touched() {
        let device = Device::new(two_frames(), 16);
        let missing = std::env::temp_dir()
            .join("opencardev-no-such-dir")
            .join("x.log");
        let result = run_on_stream(
            DeviceStream(device.clone()),
            "COM5",
            &args(Some(missing.to_string_lossy().into_owned()), true),
            &timing(),
            &mut Vec::new(),
            &mut || true,
        );
        let Err(Failure::Operation(text)) = result else {
            panic!("{result:?}");
        };
        assert!(text.starts_with("cannot create the log file"), "{text}");
        assert!(device.events().is_empty());
    }

    /// SIMULATED. A screen that cannot be written ends the capture with that failure, and the
    /// adapter's channel is still closed.
    #[test]
    fn a_failed_screen_write_ends_the_capture_and_closes_the_channel() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("closed"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        // The first frame fails the screen, so the capture stops after one read.
        let mut script = opened_for_capture();
        script.push(Step::Rpc(
            5,
            READ_200.to_vec(),
            Reply::Payload(frame_reply(0, 1000, 0x7E8, &[0x41])),
        ));
        script.extend(closing());
        let device = Device::new(script, 16);
        let result = run_on_stream(
            DeviceStream(device.clone()),
            "COM5",
            &args(None, true),
            &timing(),
            &mut Broken,
            &mut || true,
        );
        assert_eq!(
            result,
            Err(Failure::Operation("cannot write output: closed".to_owned()))
        );
        assert!(device.events().contains(&rpc(2, &CLOSE)));
    }

    /// SIMULATED. A firmware at another wire revision is refused with the shared wording and
    /// the log says so.
    #[test]
    fn another_wire_revision_is_refused_and_logged() {
        let path = temp_path("refused.log");
        let device = Device::new(vec![switch(), ok(0, &CAPABILITIES, &CAPS_WIRE_5)], 8);
        let result = run_on_stream(
            DeviceStream(device),
            "COM5",
            &args(Some(path.clone()), true),
            &timing(),
            &mut Vec::new(),
            &mut || true,
        );
        let Err(Failure::Operation(text)) = result else {
            panic!("{result:?}");
        };
        assert!(
            text.starts_with("not supported: monitoring needs"),
            "{text}"
        );
        let log = std::fs::read_to_string(&path).unwrap();
        assert!(
            log.contains("# capture failed: failure.unsupported capability="),
            "{log}"
        );
        let _ = std::fs::remove_file(&path);
    }

    fn args_with_dbc(out: Option<String>, dbc: Option<String>) -> MonitorArgs {
        MonitorArgs {
            port: Elm327Args { port: None },
            config: MonitorConfig::new(500_000, 10, 2).unwrap(),
            evidence: Evidence::Bench,
            format: LogFormat::Candump,
            out,
            dbc,
            yes: true,
        }
    }

    /// SIMULATED. `--dbc` decodes the frames on the screen. The log keeps the frames only, and
    /// records the file by id, so it still reads as a frame list in any tool.
    #[test]
    fn a_dbc_file_decodes_the_screen_and_the_log_keeps_the_frames() {
        let dbc = temp_path("ecu.dbc");
        std::fs::write(
            &dbc,
            "BO_ 2024 ECU: 8 ECM
 SG_ Code : 0|8@1+ (1,0) [0|255] \"\" ECM
",
        )
        .unwrap();
        let log = temp_path("decoded.log");
        let device = Device::new(two_frames(), 16);
        let mut answer = Answer(true, 0);
        let mut out = Vec::new();
        monitor(
            DeviceStream(device),
            "COM5",
            &args_with_dbc(Some(log.clone()), Some(dbc.clone())),
            &timing(),
            &mut answer,
            &mut out,
        )
        .expect("capture");
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains(&format!("ECU.Code = 65, from {dbc}")),
            "{text}"
        );
        let saved = std::fs::read_to_string(&log).unwrap();
        assert!(
            saved.contains(&format!("# dbc.skipped source={dbc:?} count=0")),
            "{saved}"
        );
        assert!(!saved.contains(&format!(", from {dbc}")), "{saved}");
        assert_eq!(
            saved.lines().filter(|line| line.starts_with('(')).count(),
            2
        );
        let _ = std::fs::remove_file(&dbc);
        let _ = std::fs::remove_file(&log);
    }

    /// SIMULATED. A DBC file that cannot be read stops the capture before the plan is shown and
    /// before anyone is asked to confirm it, and the adapter is not touched.
    #[test]
    fn a_missing_dbc_file_stops_before_the_plan_is_shown() {
        let device = Device::new(two_frames(), 16);
        let mut answer = Answer(true, 0);
        let mut out = Vec::new();
        let result = monitor(
            DeviceStream(device.clone()),
            "COM5",
            &args_with_dbc(None, Some(temp_path("missing.dbc"))),
            &timing(),
            &mut answer,
            &mut out,
        );
        let Err(Failure::Operation(text)) = result else {
            panic!("{result:?}");
        };
        assert!(text.starts_with("cannot read the DBC file"), "{text}");
        assert_eq!(answer.1, 0);
        assert!(out.is_empty());
        assert!(device.events().is_empty());
    }
}
