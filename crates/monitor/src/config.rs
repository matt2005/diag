// SPDX-License-Identifier: GPL-3.0-only
//! What a capture is asked to do, and the checks on it. A frontend passes the user's text to
//! [`MonitorConfig::from_text`] and shows the sentence it returns, so the CLI flag, the desktop
//! form and the Android form refuse the same input with the same words.

use opencardev_core::CoreError;
use opencardev_present::Locale;

/// The bit rates the firmware's CAN driver accepts (`can_rate_supported`), in bit/s.
pub const BITRATES_BPS: [u32; 5] = [50_000, 125_000, 250_000, 500_000, 1_000_000];
pub const DEFAULT_BITRATE_BPS: u32 = 500_000;

pub const DEFAULT_SECONDS: u32 = 10;
pub const MAX_SECONDS: u32 = 3_600;
pub const DEFAULT_FRAMES: u32 = 2_000;
pub const MAX_FRAMES: u32 = 100_000;

/// One capture: the bus rate and the two limits. Both limits are always set, so a capture
/// cannot run without end or fill memory; it stops at whichever comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorConfig {
    bitrate_bps: u32,
    seconds: u32,
    max_frames: u32,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            bitrate_bps: DEFAULT_BITRATE_BPS,
            seconds: DEFAULT_SECONDS,
            max_frames: DEFAULT_FRAMES,
        }
    }
}

impl MonitorConfig {
    /// Refuses a rate the adapter does not take and a limit outside its range.
    pub fn new(bitrate_bps: u32, seconds: u32, max_frames: u32) -> Result<Self, CoreError> {
        if !BITRATES_BPS.contains(&bitrate_bps) {
            return Err(CoreError::InvalidArgument {
                what: "the CAN bit rate must be 50000, 125000, 250000, 500000 or 1000000",
            });
        }
        if !(1..=MAX_SECONDS).contains(&seconds) {
            return Err(CoreError::InvalidArgument {
                what: "the monitor time limit must be 1 to 3600 seconds",
            });
        }
        if !(1..=MAX_FRAMES).contains(&max_frames) {
            return Err(CoreError::InvalidArgument {
                what: "the monitor frame limit must be 1 to 100000",
            });
        }
        Ok(Self {
            bitrate_bps,
            seconds,
            max_frames,
        })
    }

    /// Parses the three fields as a user types them. An empty field takes its default, with one
    /// exception: a time limit given with no frame limit is a *timed* capture, so the frame limit
    /// becomes its largest value (`MAX_FRAMES`) and the capture runs for the time asked, not until
    /// the default 2000 frames. The frame limit stays set, so a capture is still bounded. Each
    /// error names the field, as the other forms' errors do.
    pub fn from_text(
        bitrate: &str,
        seconds: &str,
        frames: &str,
        locale: Locale,
    ) -> Result<Self, String> {
        let timed_frames = if seconds.trim().is_empty() {
            DEFAULT_FRAMES
        } else {
            MAX_FRAMES
        };
        let bitrate_bps = parse_field(
            bitrate,
            "bit rate",
            DEFAULT_BITRATE_BPS,
            |rate| BITRATES_BPS.contains(rate),
            "takes 50000, 125000, 250000, 500000 or 1000000",
        )?;
        let seconds = parse_field(
            seconds,
            "time limit",
            DEFAULT_SECONDS,
            |value| (1..=MAX_SECONDS).contains(value),
            &format!("takes whole seconds, 1 to {MAX_SECONDS}"),
        )?;
        let max_frames = parse_field(
            frames,
            "frame limit",
            timed_frames,
            |value| (1..=MAX_FRAMES).contains(value),
            &format!("takes a whole number of frames, 1 to {MAX_FRAMES}"),
        )?;
        Self::new(bitrate_bps, seconds, max_frames)
            .map_err(|error| opencardev_present::describe(&error, locale))
    }

    pub fn bitrate_bps(&self) -> u32 {
        self.bitrate_bps
    }

    pub fn seconds(&self) -> u32 {
        self.seconds
    }

    pub fn max_frames(&self) -> u32 {
        self.max_frames
    }
}

fn parse_field(
    text: &str,
    name: &str,
    default: u32,
    accept: impl Fn(&u32) -> bool,
    rule: &str,
) -> Result<u32, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(default);
    }
    trimmed
        .parse::<u32>()
        .ok()
        .filter(|value| trimmed.bytes().all(|b| b.is_ascii_digit()) && accept(value))
        .ok_or_else(|| format!("{name} {rule}"))
}

/// What the user says the capture is. The monitor never decides this: a listen-only adapter on
/// a bench rig and on a car look the same to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Evidence {
    #[default]
    NotStated,
    Bench,
    Vehicle,
}

impl Evidence {
    /// `bench` or `vehicle`, in any case. Anything else is refused rather than guessed.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" => Ok(Self::NotStated),
            "bench" => Ok(Self::Bench),
            "vehicle" => Ok(Self::Vehicle),
            _ => Err("evidence takes `bench` or `vehicle`".to_owned()),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NotStated => "not stated",
            Self::Bench => "bench",
            Self::Vehicle => "vehicle",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_fields_take_the_defaults() {
        assert_eq!(
            MonitorConfig::from_text("", " ", "", Locale::default()),
            Ok(MonitorConfig::default())
        );
        let config = MonitorConfig::default();
        assert_eq!(
            (config.bitrate_bps(), config.seconds(), config.max_frames()),
            (500_000, 10, 2_000)
        );
    }

    #[test]
    fn a_time_limit_alone_is_a_timed_capture_that_runs_for_that_time() {
        let timed = MonitorConfig::from_text("", "30", "", Locale::default()).unwrap();
        assert_eq!((timed.seconds(), timed.max_frames()), (30, MAX_FRAMES));
        // A frame limit given with it still wins, and neither given is the defaults.
        let both = MonitorConfig::from_text("", "30", "500", Locale::default()).unwrap();
        assert_eq!((both.seconds(), both.max_frames()), (30, 500));
        assert_eq!(
            MonitorConfig::from_text("", "", "", Locale::default()).unwrap(),
            MonitorConfig::default()
        );
        let frames_only = MonitorConfig::from_text("", "", "50", Locale::default()).unwrap();
        assert_eq!((frames_only.seconds(), frames_only.max_frames()), (10, 50));
    }

    #[test]
    fn each_refused_field_is_named() {
        for (bitrate, seconds, frames, name) in [
            ("abc", "", "", "bit rate"),
            ("400000", "", "", "bit rate"),
            ("", "0", "", "time limit"),
            ("", "3601", "", "time limit"),
            ("", "1.5", "", "time limit"),
            ("", "", "0", "frame limit"),
            ("", "", "100001", "frame limit"),
            ("", "", "-1", "frame limit"),
        ] {
            let error =
                MonitorConfig::from_text(bitrate, seconds, frames, Locale::default()).unwrap_err();
            assert!(error.starts_with(name), "{error}");
        }
    }

    #[test]
    fn the_limits_are_inclusive() {
        let config =
            MonitorConfig::from_text("1000000", "3600", "100000", Locale::default()).unwrap();
        assert_eq!(
            (config.bitrate_bps(), config.seconds(), config.max_frames()),
            (1_000_000, 3_600, 100_000)
        );
        assert!(MonitorConfig::from_text("50000", "1", "1", Locale::default()).is_ok());
    }

    #[test]
    fn new_refuses_what_from_text_would() {
        assert!(MonitorConfig::new(500_000, 0, 1).is_err());
        assert!(MonitorConfig::new(500_000, 1, 0).is_err());
        assert!(MonitorConfig::new(123, 1, 1).is_err());
        assert!(MonitorConfig::new(500_000, 1, 1).is_ok());
    }

    #[test]
    fn evidence_is_stated_by_the_user_and_never_guessed() {
        assert_eq!(Evidence::parse(""), Ok(Evidence::NotStated));
        assert_eq!(Evidence::parse(" Bench "), Ok(Evidence::Bench));
        assert_eq!(Evidence::parse("VEHICLE"), Ok(Evidence::Vehicle));
        assert!(Evidence::parse("car").is_err());
        assert_eq!(Evidence::default().label(), "not stated");
    }
}
