// SPDX-License-Identifier: GPL-3.0-only
//! The adapter-console debug log for the desktop frontends, shared by the CLI and the GUI
//! backend: choosing the console port, creating the file and running the capture on its own
//! thread from the switch going on to it going off. Everything about the lines themselves
//! (cleaning, stamping, header, summary, the file name) is in `opencardev_monitor::console`;
//! Android has the same switch through UniFFI and the same module.
//!
//! The console port is opened for the trace switches only: on at the start, off when the log
//! stops. Nothing else is written to it, because the console shell can change the adapter.

use std::fs::OpenOptions;
use std::io::{self, LineWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Instant, SystemTime};

use opencardev_monitor::{
    ConsoleLogHeader, ConsoleSource, ConsoleStart, ConsoleStream, ConsoleSummary, Evidence,
    console_log_name, console_stamp, describe_console_started, describe_console_summary,
    run_console_capture,
};
use opencardev_transports::elm327::{
    SerialSettings, SerialStream, list_elm327_ports, select_console_port,
};

use crate::error::Failure;

/// What a finished debug log reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugLogOutcome {
    pub path: PathBuf,
    pub summary: ConsoleSummary,
}

impl DebugLogOutcome {
    /// The line a frontend shows when the log is closed.
    pub fn describe(&self) -> String {
        format!(
            "Debug log {}: {}",
            self.path.display(),
            describe_console_summary(&self.summary)
        )
    }
}

/// A debug log in progress. Dropping it stops the capture.
pub struct DebugLog {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<(ConsoleSummary, Option<String>)>>,
    path: PathBuf,
    port: String,
}

impl DebugLog {
    /// Starts a debug log in `directory`, from the console port `port` or, when none is
    /// named, the one listed console port (`select_console_port`: never a guess). The port is
    /// opened before the file is created, so a failed open leaves no empty file behind.
    pub fn start(
        directory: &Path,
        port: Option<&str>,
        evidence: Evidence,
    ) -> Result<Self, Failure> {
        let listed = list_elm327_ports().map_err(|error| Failure::Operation(error.to_string()))?;
        let name = select_console_port(&listed, port)
            .map_err(|error| Failure::Operation(error.to_string()))?;
        let stream = SerialStream::open(&name, &SerialSettings::default())
            .map_err(|error| Failure::Operation(error.to_string()))?;
        let path = directory.join(console_log_name(&console_stamp(SystemTime::now())));
        Self::run(
            ConsoleStream(stream),
            path,
            format!("{name} (OpenDIAG console)"),
            &name,
            evidence,
        )
    }

    /// `start` for a form: the folder, the optional port and the evidence as the user typed
    /// them. They are checked here, in the shared crate, so every frontend refuses the same
    /// input the same way: a blank folder, and evidence that is not `bench` or `vehicle`.
    pub fn start_form(folder: &str, port: Option<&str>, evidence: &str) -> Result<Self, Failure> {
        let folder = folder.trim();
        if folder.is_empty() {
            return Err(Failure::Usage("the debug log needs a folder".to_owned()));
        }
        let evidence = Evidence::parse(evidence).map_err(Failure::Usage)?;
        let port = port.map(str::trim).filter(|name| !name.is_empty());
        Self::start(Path::new(folder), port, evidence)
    }

    /// The line a frontend shows when the log has started.
    pub fn started_line(&self) -> String {
        describe_console_started(&self.path.display().to_string(), &self.port)
    }

    /// Creates the file and runs the capture over `source` on a new thread. The seam the
    /// tests use; `start` is this with the real serial port.
    pub fn run<S: ConsoleSource + 'static>(
        mut source: S,
        path: PathBuf,
        adapter: String,
        port: &str,
        evidence: Evidence,
    ) -> Result<Self, Failure> {
        let mut file = create_log(&path)?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            let header = ConsoleLogHeader {
                program: opencardev_core::VERSION,
                adapter: &adapter,
                evidence,
                started: SystemTime::now(),
            };
            let started = Instant::now();
            let mut write_error: Option<String> = None;
            let mut log = |line: &str| {
                if write_error.is_none()
                    && let Err(error) = writeln!(file, "{line}")
                {
                    write_error = Some(format!("cannot write the debug log: {error}"));
                }
            };
            let summary = {
                let mut elapsed = || started.elapsed();
                let mut keep_going = || !flag.load(Ordering::Relaxed);
                run_console_capture(
                    &mut source,
                    ConsoleStart::Fresh(&header),
                    &mut elapsed,
                    &mut log,
                    &mut keep_going,
                )
            };
            let _ = file.flush();
            (summary, write_error)
        });
        Ok(Self {
            stop,
            thread: Some(thread),
            path,
            port: port.to_owned(),
        })
    }

    /// The file being written.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The console port being read.
    pub fn port(&self) -> &str {
        &self.port
    }

    /// Stops the capture, waits for it to finish and reports it. A failed write to the file
    /// is the failure, so a log is never silently short.
    pub fn stop(mut self) -> Result<DebugLogOutcome, Failure> {
        self.stop.store(true, Ordering::Relaxed);
        let thread = self.thread.take().expect("a debug log is stopped once");
        let (summary, write_error) = thread
            .join()
            .map_err(|_| Failure::Operation("the debug log thread failed".to_owned()))?;
        if let Some(text) = write_error {
            return Err(Failure::Operation(text));
        }
        Ok(DebugLogOutcome {
            path: self.path.clone(),
            summary,
        })
    }
}

impl Drop for DebugLog {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Creates the log file. An existing file is never overwritten: a log can be the only
/// record of a bench session.
fn create_log(path: &Path) -> Result<LineWriter<std::fs::File>, Failure> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map(LineWriter::new)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Failure::Operation(format!(
                    "the debug log {} already exists; an existing log is never overwritten",
                    path.display()
                ))
            } else {
                Failure::Operation(format!(
                    "cannot create the debug log {}: {error}",
                    path.display()
                ))
            }
        })
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::time::Duration;

    use opencardev_core::CoreError;
    use opencardev_monitor::TraceSwitch;

    use super::*;

    /// A console that replays what it was given, then stays quiet. Switches are accepted.
    struct Scripted(Arc<Mutex<VecDeque<Vec<u8>>>>);

    impl ConsoleSource for Scripted {
        fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, CoreError> {
            let next = self.0.lock().unwrap().pop_front();
            if next.is_none() {
                thread::sleep(wait.min(Duration::from_millis(5)));
            }
            Ok(next)
        }

        fn take_dropped_bytes(&mut self) -> u32 {
            0
        }

        fn send_switch(&mut self, _switch: TraceSwitch) -> Result<(), CoreError> {
            Ok(())
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "opencardev-debug-log-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    /// SIMULATED. A log runs from start to stop: the header, the cleaned lines and the summary
    /// reach the file, and the outcome names the file.
    #[test]
    fn a_debug_log_runs_from_start_to_stop() {
        let queue = Arc::new(Mutex::new(VecDeque::from([
            b"\x1b[0;32mI (10) elm327: Set Header to 0x7E0\x1b[0m\r\n".to_vec(),
        ])));
        let path = temp_path("run.log");
        let log = DebugLog::run(
            Scripted(Arc::clone(&queue)),
            path.clone(),
            "COM6 (OpenDIAG console)".to_owned(),
            "COM6",
            Evidence::Bench,
        )
        .expect("start");
        assert_eq!(log.port(), "COM6");
        // The one scripted chunk is read within a few quiet polls.
        thread::sleep(Duration::from_millis(100));

        let outcome = log.stop().expect("stop");

        assert_eq!(outcome.summary.lines, 1);
        let text = std::fs::read_to_string(&path).expect("file");
        assert!(
            text.starts_with("# OpenCarDev-Diag adapter console log\n"),
            "{text}"
        );
        assert!(text.contains("# evidence: bench\n"), "{text}");
        assert!(
            text.contains("I (10) elm327: Set Header to 0x7E0\n"),
            "{text}"
        );
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(text.trim_end().ends_with("stopped by the user."), "{text}");
        assert!(
            outcome.describe().contains("1 lines"),
            "{}",
            outcome.describe()
        );
        let _ = std::fs::remove_file(&path);
    }

    /// SIMULATED. The form is checked before anything is opened.
    #[test]
    fn a_blank_folder_and_unknown_evidence_are_refused_before_any_port_is_opened() {
        for (folder, evidence) in [("  ", "bench"), ("logs", "car")] {
            let Err(failure) = DebugLog::start_form(folder, None, evidence) else {
                panic!("{folder:?} {evidence:?} was accepted");
            };
            assert!(failure.is_usage(), "{failure}");
        }
    }

    /// SIMULATED. An existing log is never overwritten, and nothing is started.
    #[test]
    fn an_existing_debug_log_is_never_overwritten() {
        let path = temp_path("exists.log");
        std::fs::write(&path, "keep me").expect("seed");

        let result = DebugLog::run(
            Scripted(Arc::default()),
            path.clone(),
            "COM6".to_owned(),
            "COM6",
            Evidence::NotStated,
        );

        let Err(Failure::Operation(text)) = result else {
            panic!("the existing file was accepted");
        };
        assert!(text.contains("never overwritten"), "{text}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");
        let _ = std::fs::remove_file(&path);
    }

    /// SIMULATED. Dropping a debug log stops its thread, so a frontend that forgets to stop it
    /// does not leave a capture running.
    #[test]
    fn dropping_a_debug_log_ends_the_capture() {
        let path = temp_path("drop.log");
        let log = DebugLog::run(
            Scripted(Arc::default()),
            path.clone(),
            "COM6".to_owned(),
            "COM6",
            Evidence::NotStated,
        )
        .expect("start");
        drop(log);
        let text = std::fs::read_to_string(&path).expect("file");
        assert!(text.contains("# summary: 0 lines"), "{text}");
        let _ = std::fs::remove_file(&path);
    }
}
