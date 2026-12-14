// SPDX-License-Identifier: GPL-3.0-only
//! Passive capture of the adapter's console into a debug log, shared by the CLI, the desktop
//! GUI and Android.
//!
//! The OpenDIAG adapter has two USB serial ports. The first carries the protocol; the second is
//! the firmware's console, where its own log lines come out (`opendiag-firmware`
//! `main/usb_cdc.c`). Reading it shows what the adapter itself did, which the protocol port
//! never says. This module holds everything a frontend would otherwise repeat: cutting the
//! bytes into lines, dropping the colour escapes ESP-IDF puts on log lines, stamping each line,
//! the file's name, its header and its summary.
//!
//! **Only the trace switches are written.** The console shell can change the adapter (modes,
//! pin drivers), so a debug log cannot send arbitrary text. [`ConsoleSource::send_switch`]
//! takes a [`TraceSwitch`], and a switch is one of four fixed lines that only copy traffic to
//! the console. Nothing else reaches the console from this crate.
//!
//! Platform-free (AD-1): no serial, USB or UniFFI code here. A frontend opens the console
//! port, adapts it to [`ConsoleSource`] and calls [`run_console_capture`] on its own thread.

use std::time::{Duration, SystemTime};

use opencardev_core::CoreError;
use opencardev_elm327::ByteStream;

use crate::config::Evidence;
use crate::format::utc_text;

/// How long one read of the console waits. A quiet console is the normal case, so this is
/// also how often the capture asks whether to keep going.
pub const READ_WAIT: Duration = Duration::from_millis(200);

/// The longest line kept whole. A console that never sends a newline would otherwise grow the
/// buffer without bound; past this the line is cut and the rest starts a new line.
pub const MAX_LINE_BYTES: usize = 4096;

/// The adapter's console. A frontend adapts its serial port to this. The only write it offers
/// takes a [`TraceSwitch`], so no other command can be sent.
pub trait ConsoleSource: Send {
    /// Waits up to `wait` for received bytes. `None` means nothing arrived. An error means the
    /// port is gone (cable pulled, adapter reset), which ends the capture.
    fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, CoreError>;

    /// How many received bytes were dropped since the last call, then resets the count.
    fn take_dropped_bytes(&mut self) -> u32;

    /// Sends one trace switch and its line end.
    fn send_switch(&mut self, switch: TraceSwitch) -> Result<(), CoreError>;
}

/// The only lines the debug log sends to the console: the firmware's trace switches. Typed, so no
/// other command can be built. A trace only copies traffic to the console; neither switch changes
/// the bus, the pins or the mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceSwitch {
    Elm327On,
    Elm327Off,
    J2534On,
    J2534Off,
}

impl TraceSwitch {
    /// The line the firmware's shell reads, without its line end.
    pub fn text(self) -> &'static str {
        match self {
            Self::Elm327On => "trace elm327 on",
            Self::Elm327Off => "trace elm327 off",
            Self::J2534On => "trace j2534 on",
            Self::J2534Off => "trace j2534 off",
        }
    }

    /// The bytes sent: the text and the CR LF the shell reads as the end of a line.
    pub fn bytes(self) -> Vec<u8> {
        format!("{}\r\n", self.text()).into_bytes()
    }
}

/// Switched on when a log starts.
pub const TRACE_ON: [TraceSwitch; 2] = [TraceSwitch::Elm327On, TraceSwitch::J2534On];

/// Switched off when a log stops on its own account (the switch went off), not when the port is
/// lost.
pub const TRACE_OFF: [TraceSwitch; 2] = [TraceSwitch::Elm327Off, TraceSwitch::J2534Off];

/// Whether `bytes` is exactly one trace switch as it is sent. A frontend's console write passes
/// through this check; any other bytes are refused.
pub fn is_trace_switch(bytes: &[u8]) -> bool {
    TRACE_ON
        .iter()
        .chain(TRACE_OFF.iter())
        .any(|switch| switch.bytes() == bytes)
}

/// `debug-YYYYMMDD-HHMMSS.log`, beside the `monitor-*.log` files, for a stamp from
/// [`console_stamp`]. One name rule for every frontend.
pub fn console_log_name(stamp: &str) -> String {
    format!("debug-{stamp}.log")
}

/// `YYYYMMDD-HHMMSS` in UTC, the stamp in a debug log's file name.
pub fn console_stamp(time: SystemTime) -> String {
    // `utc_text` is `2026-12-06T12:34:56Z`; the stamp is the same digits without the marks.
    let text = utc_text(time);
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    format!("{}-{}", &digits[..8], &digits[8..])
}

/// A console source made from any byte stream. Reads pass through; the only write is a
/// [`TraceSwitch`], so a desktop serial port becomes a [`ConsoleSource`] that cannot send any
/// other command.
pub struct ConsoleStream<S>(pub S);

impl<S: ByteStream> ConsoleSource for ConsoleStream<S> {
    fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        self.0.read(wait)
    }

    fn take_dropped_bytes(&mut self) -> u32 {
        self.0.take_dropped_bytes()
    }

    fn send_switch(&mut self, switch: TraceSwitch) -> Result<(), CoreError> {
        self.0.write(&switch.bytes())
    }
}

/// Why a capture ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleEnd {
    /// The frontend asked it to stop (the switch went off).
    Stopped,
    /// A read failed: the console port is gone.
    PortLost,
}

/// What a capture saw, for the closing line and the frontend's display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleSummary {
    /// Lines written to the log.
    pub lines: u64,
    /// Bytes received from the console.
    pub bytes: u64,
    /// Bytes the source reported dropped.
    pub dropped: u64,
    pub end: ConsoleEnd,
}

/// The line that closes a capture, in the log and on screen.
pub fn describe_console_summary(summary: &ConsoleSummary) -> String {
    let end = match summary.end {
        ConsoleEnd::Stopped => "stopped by the user",
        ConsoleEnd::PortLost => "the console port was lost",
    };
    format!(
        "{} lines, {} bytes received, {} bytes dropped; {end}.",
        summary.lines, summary.bytes, summary.dropped
    )
}

/// What the switch does, in one sentence every frontend shows beside it.
pub const CONSOLE_NOTICE: &str = "Records the adapter's own log lines, from its console (the second USB serial port), to a \
file. It also turns the adapter's ELM327 and J2534 traces on while it records, and off when it \
stops. Nothing else is sent to the console.";

/// The line shown when a debug log has started. `port` says where the console is: a port name
/// (`COM6`) on a PC, the USB interface on Android, which has no port name.
pub fn describe_console_started(path: &str, port: &str) -> String {
    format!(
        "Debug log recording to {path} from the adapter's console ({port}). It turns the traces \
on and off; nothing else is sent to the console."
    )
}

/// What the log header says about the capture.
#[derive(Debug, Clone, Copy)]
pub struct ConsoleLogHeader<'a> {
    /// The program's version (`opencardev_core::VERSION`).
    pub program: &'a str,
    /// What the frontend opened, for example `COM6 (OpenDIAG console)`.
    pub adapter: &'a str,
    pub evidence: Evidence,
    /// When the capture started, from the host's clock.
    pub started: SystemTime,
}

/// The `#` lines at the top of a debug log.
pub fn console_log_header(header: &ConsoleLogHeader<'_>) -> Vec<String> {
    vec![
        "# OpenCarDev-Diag adapter console log".to_owned(),
        format!("# program: opencardev {}", header.program),
        format!("# adapter: {}", header.adapter),
        "# source: the adapter's console port; only the trace switches were sent to it".to_owned(),
        format!("# evidence: {}", header.evidence.label()),
        format!("# started: {}", utc_text(header.started)),
        "# times: seconds since the capture started, from the host's clock".to_owned(),
    ]
}

/// One log line: the seconds since the capture started, then the adapter's text.
pub fn console_log_line(elapsed: Duration, text: &str) -> String {
    format!("({:.6}) {text}", elapsed.as_secs_f64())
}

/// The line written when the console port was lost and a later capture continues the same
/// file (one file runs from the switch going on to it going off).
pub fn console_resumed_line(elapsed: Duration) -> String {
    format!(
        "# the console port was reopened at {:.6} s; output in between was not captured",
        elapsed.as_secs_f64()
    )
}

/// Removes ANSI escape sequences (ESP-IDF colours log lines with `ESC [ 0;32 m` and friends)
/// and control characters other than tab. What is left is the text the adapter meant.
pub fn clean_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI: ESC [ parameters, then one final byte 0x40 to 0x7E. Any other escape is
            // dropped with the one character after it.
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&next) {
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else if c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// Cuts a byte stream into lines across chunk boundaries. A half line waits for its newline;
/// [`LineSplitter::finish`] hands back what is left at the end.
#[derive(Debug, Default)]
pub struct LineSplitter {
    pending: Vec<u8>,
}

impl LineSplitter {
    /// Adds received bytes and returns the lines they complete, cleaned and without empty
    /// ones. A `\r\n` or a lone `\n` ends a line. A line longer than [`MAX_LINE_BYTES`] is cut.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                self.take_line(&mut lines);
            } else {
                self.pending.push(byte);
                if self.pending.len() >= MAX_LINE_BYTES {
                    self.take_line(&mut lines);
                }
            }
        }
        lines
    }

    /// The text still waiting for a newline, as a last line, if there is any.
    pub fn finish(&mut self) -> Option<String> {
        let mut lines = Vec::new();
        self.take_line(&mut lines);
        lines.pop()
    }

    fn take_line(&mut self, lines: &mut Vec<String>) {
        let raw = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        let cleaned = clean_line(raw.trim_end_matches('\r'));
        if !cleaned.trim().is_empty() {
            lines.push(cleaned);
        }
    }
}

/// How a capture starts.
#[derive(Debug, Clone, Copy)]
pub enum ConsoleStart<'a> {
    /// A new file: the header goes first.
    Fresh(&'a ConsoleLogHeader<'a>),
    /// The same file after the console port was lost and reopened: a note goes first, and the
    /// times keep counting from the original start.
    Resumed,
}

/// Sends each switch and logs it. A switch that cannot be sent is logged and the capture goes on:
/// the log still records what the console says.
fn switch_traces<S: ConsoleSource>(
    source: &mut S,
    switches: &[TraceSwitch],
    log: &mut dyn FnMut(&str),
) {
    for &switch in switches {
        match source.send_switch(switch) {
            Ok(()) => log(&format!("# sent: {}", switch.text())),
            Err(error) => log(&format!("# could not send {}: {error:?}", switch.text())),
        }
    }
}

/// Reads the console and writes the debug log until `keep_going` says stop or the port is
/// lost. The header (or the resume note) goes first and the summary last, both through `log`.
/// The traces are switched on after the header and off when the log is stopped (not when the
/// port is lost, since there is no console to send to).
///
/// - `elapsed` gives the time since the capture first started; a resumed capture passes the
///   original clock, so one file has one time base.
/// - `keep_going` is asked after every read, including those that returned nothing.
/// - Only trace switches are sent. A failed read ends the capture without failing anything else.
pub fn run_console_capture<S: ConsoleSource>(
    source: &mut S,
    start: ConsoleStart<'_>,
    elapsed: &mut dyn FnMut() -> Duration,
    log: &mut dyn FnMut(&str),
    keep_going: &mut dyn FnMut() -> bool,
) -> ConsoleSummary {
    match start {
        ConsoleStart::Fresh(header) => {
            for line in console_log_header(header) {
                log(&line);
            }
        }
        ConsoleStart::Resumed => log(&console_resumed_line(elapsed())),
    }
    switch_traces(source, &TRACE_ON, log);
    let mut splitter = LineSplitter::default();
    let mut summary = ConsoleSummary {
        lines: 0,
        bytes: 0,
        dropped: 0,
        end: ConsoleEnd::Stopped,
    };
    loop {
        match source.read(READ_WAIT) {
            Ok(Some(bytes)) => {
                summary.bytes += bytes.len() as u64;
                let at = elapsed();
                for text in splitter.push(&bytes) {
                    log(&console_log_line(at, &text));
                    summary.lines += 1;
                }
            }
            Ok(None) => {}
            Err(_) => {
                summary.end = ConsoleEnd::PortLost;
                break;
            }
        }
        let dropped = source.take_dropped_bytes();
        if dropped > 0 {
            summary.dropped += u64::from(dropped);
            log(&format!("# {dropped} bytes were dropped here"));
        }
        if !keep_going() {
            break;
        }
    }
    if let Some(text) = splitter.finish() {
        log(&console_log_line(elapsed(), &text));
        summary.lines += 1;
    }
    if summary.end == ConsoleEnd::Stopped {
        switch_traces(source, &TRACE_OFF, log);
    }
    log(&format!(
        "# summary: {}",
        describe_console_summary(&summary)
    ));
    summary
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::UNIX_EPOCH;

    use opencardev_core::TransportReason;

    use super::*;

    /// A console that replays scripted reads, then reports quiet.
    struct Scripted {
        reads: VecDeque<Result<Option<Vec<u8>>, CoreError>>,
        dropped: VecDeque<u32>,
        /// Every switch the capture sent, in order.
        switches: Vec<TraceSwitch>,
        /// Whether a switch fails to send.
        refuse: bool,
    }

    impl Scripted {
        fn new(reads: Vec<Result<Option<Vec<u8>>, CoreError>>) -> Self {
            Self {
                reads: reads.into(),
                dropped: VecDeque::new(),
                switches: Vec::new(),
                refuse: false,
            }
        }
    }

    impl ConsoleSource for Scripted {
        fn read(&mut self, _wait: Duration) -> Result<Option<Vec<u8>>, CoreError> {
            self.reads.pop_front().unwrap_or(Ok(None))
        }

        fn take_dropped_bytes(&mut self) -> u32 {
            self.dropped.pop_front().unwrap_or(0)
        }

        fn send_switch(&mut self, switch: TraceSwitch) -> Result<(), CoreError> {
            if self.refuse {
                return Err(CoreError::Transport {
                    reason: TransportReason::Disconnected,
                });
            }
            self.switches.push(switch);
            Ok(())
        }
    }

    fn bytes(text: &str) -> Result<Option<Vec<u8>>, CoreError> {
        Ok(Some(text.as_bytes().to_vec()))
    }

    fn header() -> ConsoleLogHeader<'static> {
        ConsoleLogHeader {
            program: "0.1.7",
            adapter: "COM6 (OpenDIAG console)",
            evidence: Evidence::Bench,
            started: UNIX_EPOCH + Duration::from_secs(1_796_000_000),
        }
    }

    /// Runs a capture that stops after `reads` reads, with a fixed clock, and returns the log.
    fn run(source: &mut Scripted, reads: usize) -> (Vec<String>, ConsoleSummary) {
        let header = header();
        let mut log = Vec::new();
        let mut asked = 0;
        let summary = run_console_capture(
            source,
            ConsoleStart::Fresh(&header),
            &mut || Duration::from_millis(1500),
            &mut |line| log.push(line.to_owned()),
            &mut || {
                asked += 1;
                asked < reads
            },
        );
        (log, summary)
    }

    /// SIMULATED. The started line reads the same whether the console is a port name or, on
    /// Android, the USB interface: it names the console once, in brackets.
    #[test]
    fn the_started_line_names_the_console_once() {
        assert_eq!(
            describe_console_started("debug-1.log", "COM6"),
            "Debug log recording to debug-1.log from the adapter's console (COM6). It turns the traces on and off; nothing else is sent to the console."
        );
        assert!(
            describe_console_started("d.log", "USB interface 2")
                .contains("from the adapter's console (USB interface 2).")
        );
    }

    /// SIMULATED. ESP-IDF colour escapes are removed and the text is kept.
    #[test]
    fn colour_escapes_are_removed_from_a_log_line() {
        assert_eq!(
            clean_line("\u{1b}[0;32mI (1234) elm327: Set Header to 0x000007E0\u{1b}[0m"),
            "I (1234) elm327: Set Header to 0x000007E0"
        );
        assert_eq!(clean_line("a\u{7}b\u{0}c\td"), "abc\td");
        assert_eq!(clean_line("x\u{1b}Zy"), "xy");
    }

    /// SIMULATED. Lines are cut across chunk boundaries, a CR LF ends one, and empty lines
    /// are dropped.
    #[test]
    fn lines_are_cut_across_chunks() {
        let mut splitter = LineSplitter::default();
        assert!(splitter.push(b"I (1) a: one").is_empty());
        assert_eq!(
            splitter.push(b"\r\n\r\nI (2) a: two\nI (3)"),
            ["I (1) a: one", "I (2) a: two"]
        );
        assert_eq!(splitter.push(b" a: three\n"), ["I (3) a: three"]);
        assert_eq!(splitter.finish(), None);
    }

    /// SIMULATED. What is left without a newline at the end comes back as a last line.
    #[test]
    fn a_half_line_at_the_end_is_returned_by_finish() {
        let mut splitter = LineSplitter::default();
        assert!(splitter.push(b"no newline yet").is_empty());
        assert_eq!(splitter.finish().as_deref(), Some("no newline yet"));
        assert_eq!(splitter.finish(), None);
    }

    /// SIMULATED. A line that never ends is cut, so the buffer cannot grow without bound.
    #[test]
    fn a_line_with_no_newline_is_cut_at_the_limit() {
        let mut splitter = LineSplitter::default();
        let lines = splitter.push(&vec![b'x'; MAX_LINE_BYTES * 2 + 10]);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| l.len() == MAX_LINE_BYTES));
        assert_eq!(splitter.finish().map(|l| l.len()), Some(10));
    }

    /// SIMULATED. Bytes that are not UTF-8 are kept as replacement characters, not an error.
    #[test]
    fn bytes_that_are_not_utf8_do_not_fail_the_capture() {
        let mut splitter = LineSplitter::default();
        let lines = splitter.push(&[b'o', b'k', 0xFF, b'\n']);
        assert_eq!(lines, ["ok\u{FFFD}"]);
    }

    /// SIMULATED. The header comes first, each line carries the time, and the summary comes last.
    #[test]
    fn a_capture_writes_the_header_the_timed_lines_and_the_summary() {
        let mut source = Scripted::new(vec![
            bytes("I (10) elm327: Set Header to 0x7E0\r\n"),
            Ok(None),
            bytes("I (20) elm327: CAN receive identifier 0x7E8\r\n"),
        ]);

        let (log, summary) = run(&mut source, 4);

        assert_eq!(log[0], "# OpenCarDev-Diag adapter console log");
        assert_eq!(log[1], "# program: opencardev 0.1.7");
        assert_eq!(log[2], "# adapter: COM6 (OpenDIAG console)");
        assert!(log[3].contains("only the trace switches were sent to it"));
        assert_eq!(log[4], "# evidence: bench");
        assert!(log[5].starts_with("# started: 2026-"), "{}", log[5]);
        assert_eq!(log[7], "# sent: trace elm327 on");
        assert_eq!(log[8], "# sent: trace j2534 on");
        assert_eq!(log[9], "(1.500000) I (10) elm327: Set Header to 0x7E0");
        assert_eq!(
            log[10],
            "(1.500000) I (20) elm327: CAN receive identifier 0x7E8"
        );
        assert_eq!(log[11], "# sent: trace elm327 off");
        assert_eq!(log[12], "# sent: trace j2534 off");
        assert_eq!(
            log.last().unwrap(),
            "# summary: 2 lines, 81 bytes received, 0 bytes dropped; stopped by the user."
        );
        assert_eq!(
            summary,
            ConsoleSummary {
                lines: 2,
                bytes: 81,
                dropped: 0,
                end: ConsoleEnd::Stopped
            }
        );
    }

    /// SIMULATED. A lost port ends the capture with its own summary, and a half line is kept.
    #[test]
    fn a_lost_port_ends_the_capture_and_keeps_what_was_read() {
        let mut source = Scripted::new(vec![
            bytes("I (1) a: kept\nI (2) a: half"),
            Err(CoreError::Transport {
                reason: TransportReason::Disconnected,
            }),
        ]);

        let (log, summary) = run(&mut source, 99);

        assert_eq!(summary.end, ConsoleEnd::PortLost);
        assert_eq!(summary.lines, 2);
        assert!(log.iter().any(|l| l.ends_with("I (2) a: half")), "{log:?}");
        assert!(
            log.last().unwrap().ends_with("the console port was lost."),
            "{log:?}"
        );
    }

    /// SIMULATED. Dropped bytes are counted and noted where they happened.
    #[test]
    fn dropped_bytes_are_noted_in_the_log() {
        let mut source = Scripted::new(vec![bytes("I (1) a: x\n")]);
        source.dropped.push_back(17);

        let (log, summary) = run(&mut source, 2);

        assert_eq!(summary.dropped, 17);
        assert!(
            log.iter().any(|l| l == "# 17 bytes were dropped here"),
            "{log:?}"
        );
    }

    /// SIMULATED. A resumed capture writes a note and no second header, and keeps one time base.
    #[test]
    fn a_resumed_capture_writes_a_note_and_no_header() {
        let mut source = Scripted::new(vec![bytes("I (1) a: back\n")]);
        let mut log = Vec::new();
        let mut asked = 0;
        run_console_capture(
            &mut source,
            ConsoleStart::Resumed,
            &mut || Duration::from_secs(12),
            &mut |line| log.push(line.to_owned()),
            &mut || {
                asked += 1;
                asked < 2
            },
        );
        assert_eq!(
            log[0],
            "# the console port was reopened at 12.000000 s; output in between was not captured"
        );
        assert!(!log.iter().any(|l| l.starts_with("# OpenCarDev-Diag")));
        assert_eq!(log[1], "# sent: trace elm327 on");
        assert_eq!(log[2], "# sent: trace j2534 on");
        assert_eq!(log[3], "(12.000000) I (1) a: back");
    }

    /// SIMULATED. The file name has one rule for every frontend.
    #[test]
    fn the_file_is_named_beside_the_monitor_logs() {
        assert_eq!(
            console_log_name("20261208-204934"),
            "debug-20261208-204934.log"
        );
        let time = UNIX_EPOCH + Duration::from_secs(1_796_000_000);
        assert_eq!(console_stamp(time), "20261130-005320");
    }

    /// A byte stream that records what is written to it and replays reads.
    struct Recording {
        reads: VecDeque<Option<Vec<u8>>>,
        written: Vec<Vec<u8>>,
    }

    impl ByteStream for Recording {
        fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
            self.written.push(bytes.to_vec());
            Ok(())
        }

        fn read(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
            Ok(self.reads.pop_front().flatten())
        }

        fn take_dropped_bytes(&mut self) -> u32 {
            0
        }
    }

    /// SIMULATED. A byte stream used as a console writes only the trace switches: on at the start,
    /// off when the log stops, each with its line end and nothing else.
    #[test]
    fn a_stream_used_as_a_console_writes_only_the_trace_switches() {
        let mut source = ConsoleStream(Recording {
            reads: VecDeque::from([Some(b"I (1) a: x\n".to_vec())]),
            written: Vec::new(),
        });
        let header = header();
        let mut log = Vec::new();
        let mut asked = 0;
        let summary = run_console_capture(
            &mut source,
            ConsoleStart::Fresh(&header),
            &mut || Duration::ZERO,
            &mut |line| log.push(line.to_owned()),
            &mut || {
                asked += 1;
                asked < 3
            },
        );
        assert_eq!(summary.lines, 1);
        assert_eq!(
            source.0.written,
            [
                b"trace elm327 on\r\n".to_vec(),
                b"trace j2534 on\r\n".to_vec(),
                b"trace elm327 off\r\n".to_vec(),
                b"trace j2534 off\r\n".to_vec(),
            ]
        );
    }

    /// SIMULATED. The switches are sent after the header and logged; a log that the port loss
    /// ends sends no off switches, since there is no console to send them to.
    #[test]
    fn the_switches_are_logged_on_start_and_off_on_a_stop_only() {
        let mut source = Scripted::new(vec![]);
        let (log, _) = run(&mut source, 1);
        let on: Vec<&String> = log
            .iter()
            .filter(|l| l.starts_with("# sent: trace"))
            .collect();
        assert_eq!(
            on,
            [
                "# sent: trace elm327 on",
                "# sent: trace j2534 on",
                "# sent: trace elm327 off",
                "# sent: trace j2534 off"
            ]
        );
        assert_eq!(
            source.switches,
            [
                TraceSwitch::Elm327On,
                TraceSwitch::J2534On,
                TraceSwitch::Elm327Off,
                TraceSwitch::J2534Off
            ]
        );

        let mut lost = Scripted::new(vec![Err(CoreError::Transport {
            reason: TransportReason::Disconnected,
        })]);
        let (log, summary) = run(&mut lost, 5);
        assert_eq!(summary.end, ConsoleEnd::PortLost);
        assert_eq!(lost.switches, [TraceSwitch::Elm327On, TraceSwitch::J2534On]);
        assert!(!log.iter().any(|l| l.contains("trace elm327 off")));
    }

    /// SIMULATED. A switch that cannot be sent is logged, and the capture still records the console.
    #[test]
    fn a_refused_switch_is_logged_and_the_capture_goes_on() {
        let mut source = Scripted::new(vec![bytes("I (1) a: still here\n")]);
        source.refuse = true;
        let (log, summary) = run(&mut source, 2);
        assert!(
            log.iter()
                .any(|l| l.starts_with("# could not send trace elm327 on: "))
        );
        assert_eq!(summary.lines, 1);
        assert!(source.switches.is_empty());
    }

    /// SIMULATED. Only the four trace switch lines, with their line end, are accepted by the check
    /// every console write passes through.
    #[test]
    fn only_the_trace_switch_lines_are_allowed_through() {
        for switch in TRACE_ON.iter().chain(TRACE_OFF.iter()) {
            assert!(is_trace_switch(&switch.bytes()));
        }
        assert!(!is_trace_switch(b"trace elm327 on"));
        assert!(!is_trace_switch(b"trace elm327 on\n"));
        assert!(!is_trace_switch(b"trace elm327 on\r\n\r\n"));
        assert!(!is_trace_switch(b"trace elm327 on \r\n"));
        assert!(!is_trace_switch(b"version\r\n"));
        assert!(!is_trace_switch(b"ctrl reset\r\n"));
        assert!(!is_trace_switch(b""));
    }
}
