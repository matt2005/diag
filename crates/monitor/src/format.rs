// SPDX-License-Identifier: GPL-3.0-only
//! How a captured frame, the log and the summary read. Every frontend shows these strings as
//! they are, so one frame gives one line on the CLI, the desktop window and the phone.

use std::time::{SystemTime, UNIX_EPOCH};

use opencardev_present::hex_bytes;

use crate::config::{Evidence, MonitorConfig};

/// One CAN frame as the adapter reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorFrame {
    /// Microseconds since the first frame of the capture, by the adapter's clock. That clock
    /// is 32 bits and wraps; the capture extends it, so this keeps counting.
    pub elapsed_us: u64,
    pub id: u32,
    /// A 29-bit identifier.
    pub extended: bool,
    pub data: Vec<u8>,
    /// The adapter reported that frames were lost just before this one.
    pub lost_before: bool,
}

/// Why a capture ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    FrameLimit,
    TimeLimit,
    /// The user stopped it.
    Stopped,
}

/// What a finished capture reports about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub frames: u32,
    /// The adapter reported lost frames at least once. A capture with this set is not complete.
    pub lost: bool,
    pub stop: StopReason,
    /// Bus time from the first to the last frame, in microseconds.
    pub span_us: u64,
    /// The receive buffer the adapter granted the channel, in bytes; 0 when it did not say (a
    /// revision 3 firmware).
    pub rx_queue_bytes: u32,
}

/// The two log files a capture can write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// `(12.345678) can0 7E8#410C1AF8`: the can-utils `candump -L` layout.
    Candump,
    /// `time_s,id,extended,length,data`, for a spreadsheet.
    Csv,
}

impl LogFormat {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "candump" => Ok(Self::Candump),
            "csv" => Ok(Self::Csv),
            _ => Err("format takes `candump` or `csv`".to_owned()),
        }
    }

    /// The name the user types for this format.
    pub fn name(self) -> &'static str {
        match self {
            Self::Candump => "candump",
            Self::Csv => "csv",
        }
    }

    /// The file extension for a log in this format.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Candump => "log",
            Self::Csv => "csv",
        }
    }
}

/// The line under the capture form. The same rule is in the CLI's usage text and the window.
pub const FORM_HINT: &str = "Empty fields take their defaults (500000 bit/s, 10 seconds, 2000 frames). Give seconds alone for a timed capture: it listens for that long. Give frames too to stop at the lower of the two.";

/// The marker the screen shows where the adapter says frames were lost.
pub const LOST_LINE: &str = "-- frames were lost here: the adapter's buffer overflowed --";

/// The banner a finished capture shows when frames were lost, so a partial capture is never mistaken for
/// a complete one. The warning sign is part of the text, so the banner does not rely on colour.
pub const LOST_NOTICE: &str =
    "\u{26A0} Frames were lost: the adapter's buffer overflowed, so this capture is not complete.";

/// The same marker in a log, as a comment.
const LOST_COMMENT: &str = "# frames were lost here: the adapter's buffer overflowed";

/// The sentence every confirmation shows before a capture starts.
pub const MONITOR_NOTICE: &str = "Listen-only and read-only: the adapter receives CAN frames without acknowledging them, sending error frames or transmitting, and no request is sent to any ECU. The adapter is switched to J2534 mode and returns to ELM327 mode when the USB connection closes. A capture stops at its time or frame limit, and a busy bus can lose frames (the capture says so). Bench only: do not connect the adapter to a vehicle without written authorization (OD-14).";

fn seconds_text(elapsed_us: u64) -> String {
    format!("{}.{:06}", elapsed_us / 1_000_000, elapsed_us % 1_000_000)
}

fn id_text(frame: &MonitorFrame) -> String {
    if frame.extended {
        format!("{:08X}", frame.id)
    } else {
        format!("{:03X}", frame.id)
    }
}

/// The frame as the screen shows it, for example ` 12.345678  7E8       [4]  41 0C 1A F8`.
pub fn screen_line(frame: &MonitorFrame) -> String {
    format!(
        "{:>10}  {:<8}  [{}]  {}",
        seconds_text(frame.elapsed_us),
        id_text(frame),
        frame.data.len(),
        hex_bytes(&frame.data)
    )
}

/// The screen lines of one frame: the lost-frames marker first when the adapter reported one.
pub fn screen_lines(frame: &MonitorFrame) -> Vec<String> {
    let mut lines = Vec::new();
    if frame.lost_before {
        lines.push(LOST_LINE.to_owned());
    }
    lines.push(screen_line(frame));
    lines
}

/// The log lines of one frame in `format`.
pub fn log_lines(frame: &MonitorFrame, format: LogFormat) -> Vec<String> {
    let mut lines = Vec::new();
    if frame.lost_before {
        lines.push(LOST_COMMENT.to_owned());
    }
    let data: String = frame
        .data
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    lines.push(match format {
        LogFormat::Candump => format!(
            "({}) can0 {}#{}",
            seconds_text(frame.elapsed_us),
            id_text(frame),
            data
        ),
        LogFormat::Csv => format!(
            "{},{},{},{},{}",
            seconds_text(frame.elapsed_us),
            id_text(frame),
            u8::from(frame.extended),
            frame.data.len(),
            data
        ),
    });
    lines
}

/// What the log header says about the capture.
#[derive(Debug, Clone, Copy)]
pub struct LogHeader<'a> {
    /// The program's version (`opencardev_core::VERSION`).
    pub program: &'a str,
    /// What the frontend opened, for example `COM5 (ELM327 v1.5)`.
    pub adapter: &'a str,
    pub config: &'a MonitorConfig,
    pub evidence: Evidence,
    /// When the capture started, from the host's clock.
    pub started: SystemTime,
}

/// The `#` lines at the top of a log, and for a CSV its column row. A tool that does not
/// accept comment lines can drop them with `grep -v '^#'`.
pub fn log_header(header: &LogHeader<'_>, format: LogFormat) -> Vec<String> {
    let mut lines = vec![
        "# OpenCarDev-Diag CAN monitor log".to_owned(),
        format!("# program: opencardev {}", header.program),
        format!("# adapter: {}", header.adapter),
        "# mode: J2534 listen-only; the adapter did not acknowledge or transmit".to_owned(),
        format!(
            "# bus: CAN, 11-bit and 29-bit IDs, {} bit/s",
            header.config.bitrate_bps()
        ),
        format!("# evidence: {}", header.evidence.label()),
        format!(
            "# limits: {} frames or {} seconds",
            header.config.max_frames(),
            header.config.seconds()
        ),
        format!("# started: {}", utc_text(header.started)),
        "# times: seconds since the first frame, from the adapter's clock".to_owned(),
    ];
    if format == LogFormat::Csv {
        lines.push("time_s,id,extended,length,data".to_owned());
    }
    lines
}

/// The line that closes a capture on screen.
pub fn describe_summary(summary: &Summary) -> String {
    let stop = match summary.stop {
        StopReason::FrameLimit => "the frame limit was reached",
        StopReason::TimeLimit => "the time limit was reached",
        StopReason::Stopped => "stopped by the user",
    };
    let mut text = format!(
        "{} frames over {} s of bus time; {stop}.",
        summary.frames,
        seconds_text(summary.span_us)
    );
    if summary.lost {
        text.push_str(
            " Frames were lost: the bus is busier than the adapter link kept up with, so this capture is not complete.",
        );
    }
    if summary.rx_queue_bytes != 0 {
        text.push_str(&format!(
            " The adapter's receive buffer for this capture was {} KiB.",
            summary.rx_queue_bytes / 1024
        ));
    }
    text
}

/// The sentence a confirmation shows for one capture.
pub fn describe_monitor(config: &MonitorConfig) -> String {
    format!(
        "{MONITOR_NOTICE} It listens on CAN at {} bit/s for up to {} frames or {} seconds.",
        config.bitrate_bps(),
        config.max_frames(),
        config.seconds()
    )
}

/// The plan as printed before anything is sent, one entry per line.
pub fn plan_lines(
    device: &str,
    config: &MonitorConfig,
    log: Option<(&str, LogFormat)>,
) -> Vec<String> {
    let log_line = match log {
        Some((path, format)) => format!("Log:    {path} ({})", format.name()),
        None => "Log:    not saved".to_owned(),
    };
    vec![
        format!("Device: {device}"),
        format!(
            "Bus:    CAN, 11-bit and 29-bit IDs, {} bit/s",
            config.bitrate_bps()
        ),
        format!(
            "Action: listen for up to {} frames or {} seconds, without transmitting. No request is sent to any ECU.",
            config.max_frames(),
            config.seconds()
        ),
        log_line,
        MONITOR_NOTICE.to_owned(),
    ]
}

/// `2026-12-06T12:34:56Z`. The date arithmetic is the civil-from-days algorithm, so no date
/// crate is needed for one header line. A time before 1970 prints as the epoch.
pub fn utc_text(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let days = i64::try_from(seconds / 86_400).unwrap_or(0);
    let day_seconds = seconds % 86_400;
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        day_seconds / 3_600,
        day_seconds % 3_600 / 60,
        day_seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn frame(id: u32, extended: bool, data: &[u8], elapsed_us: u64) -> MonitorFrame {
        MonitorFrame {
            elapsed_us,
            id,
            extended,
            data: data.to_vec(),
            lost_before: false,
        }
    }

    #[test]
    fn a_standard_frame_has_its_screen_line() {
        let line = screen_line(&frame(0x7E8, false, &[0x41, 0x0C, 0x1A, 0xF8], 12_345_678));
        assert_eq!(line, " 12.345678  7E8       [4]  41 0C 1A F8");
    }

    #[test]
    fn an_extended_id_prints_eight_digits_and_an_empty_frame_prints_no_data() {
        assert_eq!(
            screen_line(&frame(0x18DB33F1, true, &[], 0)),
            "  0.000000  18DB33F1  [0]  "
        );
        assert_eq!(
            log_lines(&frame(0x18DB33F1, true, &[], 5), LogFormat::Candump),
            ["(0.000005) can0 18DB33F1#"]
        );
    }

    #[test]
    fn the_candump_and_csv_lines() {
        let f = frame(0x7E8, false, &[0x41, 0x0C], 1_000_001);
        assert_eq!(
            log_lines(&f, LogFormat::Candump),
            ["(1.000001) can0 7E8#410C"]
        );
        assert_eq!(log_lines(&f, LogFormat::Csv), ["1.000001,7E8,0,2,410C"]);
        let g = frame(0x1FFFFFFF, true, &[0xFF], 0);
        assert_eq!(log_lines(&g, LogFormat::Csv), ["0.000000,1FFFFFFF,1,1,FF"]);
    }

    #[test]
    fn lost_frames_are_marked_on_screen_and_in_the_log() {
        let mut f = frame(0x100, false, &[1], 0);
        f.lost_before = true;
        assert_eq!(screen_lines(&f)[0], LOST_LINE);
        assert!(LOST_NOTICE.starts_with('\u{26A0}') && LOST_NOTICE.contains("not complete"));
        assert_eq!(screen_lines(&f).len(), 2);
        let log = log_lines(&f, LogFormat::Csv);
        assert!(log[0].starts_with("# frames were lost"));
        assert_eq!(log.len(), 2);
        assert_eq!(screen_lines(&frame(0x100, false, &[1], 0)).len(), 1);
    }

    #[test]
    fn the_header_states_everything_the_user_gave_and_nothing_else() {
        let config = MonitorConfig::new(250_000, 30, 500).unwrap();
        let header = LogHeader {
            program: "0.1.1",
            adapter: "COM5 (ELM327 v1.5)",
            config: &config,
            evidence: Evidence::NotStated,
            started: UNIX_EPOCH + Duration::from_secs(1_709_210_096),
        };
        let lines = log_header(&header, LogFormat::Csv);
        assert!(lines.contains(&"# evidence: not stated".to_owned()));
        assert!(lines.contains(&"# bus: CAN, 11-bit and 29-bit IDs, 250000 bit/s".to_owned()));
        assert!(lines.contains(&"# limits: 500 frames or 30 seconds".to_owned()));
        assert!(lines.contains(&"# adapter: COM5 (ELM327 v1.5)".to_owned()));
        assert!(lines.contains(&"# started: 2024-02-29T12:34:56Z".to_owned()));
        assert_eq!(lines.last().unwrap(), "time_s,id,extended,length,data");
        let candump = log_header(&header, LogFormat::Candump);
        assert_eq!(candump.len(), lines.len() - 1);
        assert!(candump.iter().all(|line| line.starts_with('#')));
    }

    #[test]
    fn the_utc_text_is_right_on_known_dates() {
        let at = |seconds| utc_text(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_709_210_096), "2024-02-29T12:34:56Z");
        assert_eq!(at(4_102_444_799), "2099-12-31T23:59:59Z");
        assert_eq!(
            utc_text(UNIX_EPOCH - Duration::from_secs(1)),
            "1970-01-01T00:00:00Z"
        );
    }

    #[test]
    fn the_summary_says_when_the_capture_is_not_complete() {
        let mut summary = Summary {
            frames: 12,
            lost: false,
            stop: StopReason::TimeLimit,
            span_us: 2_500_000,
            rx_queue_bytes: 0,
        };
        assert_eq!(
            describe_summary(&summary),
            "12 frames over 2.500000 s of bus time; the time limit was reached."
        );
        summary.rx_queue_bytes = 65_536;
        assert!(
            describe_summary(&summary)
                .ends_with(" The adapter's receive buffer for this capture was 64 KiB.")
        );
        summary.rx_queue_bytes = 0;
        summary.lost = true;
        summary.stop = StopReason::Stopped;
        let text = describe_summary(&summary);
        assert!(text.contains("stopped by the user"));
        assert!(text.contains("this capture is not complete"));
    }

    #[test]
    fn the_notice_keeps_the_bench_only_rule() {
        assert!(MONITOR_NOTICE.contains("without acknowledging"));
        assert!(MONITOR_NOTICE.contains("Bench only"));
        assert!(MONITOR_NOTICE.contains("OD-14"));
        let config = MonitorConfig::default();
        let plan = plan_lines("COM5", &config, None);
        assert_eq!(plan[0], "Device: COM5");
        assert!(plan[2].contains("without transmitting"));
        assert_eq!(plan[3], "Log:    not saved");
        assert_eq!(
            plan_lines("COM5", &config, Some(("a.log", LogFormat::Candump)))[3],
            "Log:    a.log (candump)"
        );
        assert!(describe_monitor(&config).contains("500000 bit/s"));
        assert_eq!(LogFormat::parse("CSV"), Ok(LogFormat::Csv));
        assert!(LogFormat::parse("pcap").is_err());
    }
}
