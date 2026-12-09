// SPDX-License-Identifier: GPL-3.0-only
//! The glue every frontend would otherwise write: render each frame as screen lines and log
//! lines, write the log header first and the summary last, and ask the frontend whether to
//! keep going.

use std::time::SystemTime;

use opencardev_core::CoreError;
use opencardev_elm327::ByteStream;

use crate::config::{Evidence, MonitorConfig};
use crate::format::{
    LogFormat, LogHeader, MonitorFrame, Summary, describe_summary, log_header, log_lines,
    screen_lines,
};
use crate::session::{Sink, Timing, monitor};

/// A [`Sink`] that renders each frame and hands the lines to three callbacks, and tells a fourth how many
/// frames it has seen so far. The capture stops when `keep_going` returns `false`, which it is asked
/// after every frame and every read that returned nothing.
pub struct LineSink<'a> {
    format: LogFormat,
    screen: &'a mut dyn FnMut(&str),
    log: &'a mut dyn FnMut(&str),
    keep_going: &'a mut dyn FnMut() -> bool,
    frames: &'a mut dyn FnMut(u32),
    count: u32,
}

impl<'a> LineSink<'a> {
    pub fn new(
        format: LogFormat,
        screen: &'a mut dyn FnMut(&str),
        log: &'a mut dyn FnMut(&str),
        keep_going: &'a mut dyn FnMut() -> bool,
        frames: &'a mut dyn FnMut(u32),
    ) -> Self {
        Self {
            format,
            screen,
            log,
            keep_going,
            frames,
            count: 0,
        }
    }
}

impl Sink for LineSink<'_> {
    fn frame(&mut self, frame: &MonitorFrame) -> bool {
        for line in screen_lines(frame) {
            (self.screen)(&line);
        }
        for line in log_lines(frame, self.format) {
            (self.log)(&line);
        }
        self.count += 1;
        (self.frames)(self.count);
        (self.keep_going)()
    }

    fn idle(&mut self) -> bool {
        (self.keep_going)()
    }
}

/// Where a capture's output goes: the screen, the log, the question "keep going?" and the running
/// frame count. One value, so a frontend names its four callbacks once.
pub struct CaptureCallbacks<'a> {
    pub screen: &'a mut dyn FnMut(&str),
    pub log: &'a mut dyn FnMut(&str),
    pub keep_going: &'a mut dyn FnMut() -> bool,
    pub frames: &'a mut dyn FnMut(u32),
}

/// What a capture is, as a frontend states it.
#[derive(Debug, Clone, Copy)]
pub struct Capture<'a> {
    /// The program's version (`opencardev_core::VERSION`).
    pub program: &'a str,
    /// What the frontend opened, for example `COM5 (ELM327 v1.5)`.
    pub adapter: &'a str,
    pub config: MonitorConfig,
    pub evidence: Evidence,
    pub format: LogFormat,
}

/// Runs one capture over `stream`. The log gets its header first, every frame as it arrives,
/// and the summary last (as a comment); the screen gets every frame and the summary; `frames` hears the running frame count. A
/// failure is written to the log as a comment and returned, so a log is never left looking
/// like a complete empty capture.
pub fn run_capture<S: ByteStream>(
    stream: S,
    capture: &Capture<'_>,
    timing: &Timing,
    callbacks: CaptureCallbacks<'_>,
) -> Result<Summary, CoreError> {
    let CaptureCallbacks {
        screen,
        log,
        keep_going,
        frames,
    } = callbacks;
    let header = LogHeader {
        program: capture.program,
        adapter: capture.adapter,
        config: &capture.config,
        evidence: capture.evidence,
        started: SystemTime::now(),
    };
    for line in log_header(&header, capture.format) {
        log(&line);
    }
    let mut sink = LineSink::new(capture.format, screen, log, keep_going, frames);
    let outcome = monitor(stream, &capture.config, timing, &mut sink);
    match &outcome {
        Ok(summary) => {
            let text = describe_summary(summary);
            screen(&text);
            log(&format!("# summary: {text}"));
        }
        Err(error) => {
            log(&format!(
                "# capture failed: {}",
                opencardev_present::describe_for_log(error)
            ));
        }
    }
    outcome
}
