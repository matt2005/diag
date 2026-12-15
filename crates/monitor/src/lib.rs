// SPDX-License-Identifier: GPL-3.0-only
//! Passive CAN monitoring and logging, shared by the CLI, the desktop GUI and Android.
//!
//! The adapter is switched to its J2534 binary link and a CAN channel is opened listen-only:
//! it receives frames without acknowledging them, sending error frames or transmitting, and no
//! request is sent to any ECU. This crate holds everything a frontend would otherwise repeat:
//! the wire session over a `ByteStream` ([`session`]), the checks on what the user asked for
//! ([`config`]), how frames, logs and results read ([`format`]), and [`run_capture`], which
//! ties them together. A frontend opens its stream, calls `run_capture` and shows the lines.
//!
//! Platform-free (AD-1): no serial, USB or UniFFI code here. The Android pipe and the desktop
//! serial port both arrive as a `ByteStream`.

pub mod config;
pub mod console;
pub mod decode;
pub mod format;
pub mod session;
mod sink;
mod stream;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use config::{
    BITRATES_BPS, DEFAULT_BITRATE_BPS, DEFAULT_FRAMES, DEFAULT_SECONDS, Evidence, MAX_FRAMES,
    MAX_SECONDS, MonitorConfig,
};
pub use console::{
    CONSOLE_NOTICE, ConsoleEnd, ConsoleLogHeader, ConsoleSource, ConsoleStart, ConsoleStream,
    ConsoleSummary, LineSplitter, TRACE_OFF, TRACE_ON, TraceSwitch, clean_line, console_log_header,
    console_log_line, console_log_name, console_resumed_line, console_stamp,
    describe_console_started, describe_console_summary, is_trace_switch, run_console_capture,
};
pub use decode::{Decoder, decoded_lines};
pub use format::{
    FORM_HINT, LOST_LINE, LOST_NOTICE, LogFormat, LogHeader, LogReadError, MONITOR_NOTICE,
    MonitorFrame, StopReason, Summary, describe_monitor, describe_summary, log_header, log_lines,
    plan_lines, read_log, screen_line, screen_lines, utc_text,
};
pub use session::{
    CONNECT_LISTEN_ONLY, MAX_READ_TIMEOUT_MS, ReadMessage, Sink, Timing, WIRE_REVISION,
    check_read_arguments, monitor, read_messages,
};
pub use sink::{Capture, CaptureCallbacks, LineSink, run_capture};
pub use stream::{StreamTransport, identify_and_switch};

#[cfg(test)]
mod session_tests;
