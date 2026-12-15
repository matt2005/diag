// SPDX-License-Identifier: GPL-3.0-only
//! What a command is asked to do: the driver, the bus and the targets. Plain data, parsed by
//! the frontend (the CLI's flags, the GUI's form) and checked here by the commands that use it.

use opencardev_core::{Bus, CanIdWidth, IsoTpAddressing};
use opencardev_present::VinMethod;

/// The serial port for the ELM327 transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elm327Args {
    /// `--port`. `None` means: use the one listed OpenDIAG port on USB interface 0, or
    /// refuse when there is not exactly one.
    pub port: Option<String>,
}

/// The J2534 library and the device name to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverArgs {
    /// Path to the J2534 library (`--driver`).
    pub driver: String,
    /// Device name given to PassThruOpen (`--device`).
    pub device: String,
}

/// The raw CAN bus that the ISO-TP link runs on (AD-8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusArgs {
    pub id_width: CanIdWidth,
    pub bitrate_bps: u32,
}

impl BusArgs {
    pub fn bus(self) -> Bus {
        Bus::RawCan {
            id_width: self.id_width,
            bitrate_bps: self.bitrate_bps,
        }
    }

    pub fn describe(self) -> String {
        let width = match self.id_width {
            CanIdWidth::Bits11 => 11,
            CanIdWidth::Bits29 => 29,
        };
        opencardev_present::describe_bus(width, self.bitrate_bps)
    }
}

/// One ECU: the ID the tester sends to, and the ID the ECU answers on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub request_id: u32,
    pub response_id: u32,
}

impl Target {
    /// The ISO 15765 addressing for this ECU. The receive ID is the response ID.
    pub fn addressing(self, id_width: CanIdWidth) -> IsoTpAddressing {
        IsoTpAddressing {
            id_width,
            receive_id: self.response_id,
            transmit_id: self.request_id,
            extended: None,
        }
    }

    pub fn describe(self) -> String {
        opencardev_present::ecu_pair_line(self.request_id, self.response_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanArgs {
    pub driver: DriverArgs,
    pub bus: BusArgs,
    /// The explicit ECU list from `--ids`, in the order given.
    pub targets: Vec<Target>,
    pub yes: bool,
}

/// One CAN capture over the ELM327 serial port: where to listen, how long, and what to say the
/// capture is. Listen-only by construction (`opencardev-monitor`), so there is no ECU list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorArgs {
    pub port: Elm327Args,
    pub config: opencardev_monitor::MonitorConfig,
    /// What the user says the capture is; written to the log header, never decided here.
    pub evidence: opencardev_monitor::Evidence,
    pub format: opencardev_monitor::LogFormat,
    /// The log file. `None` shows the frames and saves nothing.
    pub out: Option<String>,
    /// A DBC file to decode each frame with, for the screen only. `None` decodes nothing.
    pub dbc: Option<String>,
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadDidArgs {
    pub driver: DriverArgs,
    pub bus: BusArgs,
    pub target: Target,
    pub did: u16,
    pub yes: bool,
}

/// How a VIN is asked for, and of whom. The two physical methods name one ECU; the functional
/// method names none, because it addresses every ECU on 0x7DF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VinRead {
    /// UDS ReadDataByIdentifier, DID 0xF190.
    Did(Target),
    /// OBD mode 09 PID 02 to one ECU.
    Obd(Target),
    /// OBD mode 09 PID 02 to 0x7DF: one VIN per responding ECU.
    Functional,
}

impl VinRead {
    /// The one ECU this read is sent to, or `None` for the functional method.
    pub fn target(self) -> Option<Target> {
        match self {
            Self::Did(target) | Self::Obd(target) => Some(target),
            Self::Functional => None,
        }
    }

    /// The method this read asks for, as the shared wording names it.
    pub fn method(self) -> VinMethod {
        match self {
            Self::Did(_) => VinMethod::Did,
            Self::Obd(_) => VinMethod::Obd,
            Self::Functional => VinMethod::Functional,
        }
    }
}

/// The J2534 part of a VIN read: the driver, the bus and `--yes`. The method and the ECU come
/// beside it (`VinRead`), so a function that needs an ECU is given one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadVinArgs {
    pub driver: DriverArgs,
    pub bus: BusArgs,
    pub yes: bool,
}

/// The ELM327 part of a VIN read: the port and `--yes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elm327ReadVinArgs {
    pub port: Elm327Args,
    pub yes: bool,
}

/// `read-did --transport elm327`: one DID from one ECU over the serial port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elm327ReadDidArgs {
    pub port: Elm327Args,
    pub target: Target,
    pub did: u16,
    pub yes: bool,
}

/// The monitor form as a frontend has it: every field as typed. An empty field takes its default,
/// and the frontend checks none of it.
#[derive(Debug, Clone, Default)]
pub struct MonitorForm<'a> {
    pub port: Option<&'a str>,
    pub bitrate: &'a str,
    pub seconds: &'a str,
    pub frames: &'a str,
    pub evidence: &'a str,
    pub format: &'a str,
    pub out: Option<&'a str>,
    pub dbc: Option<&'a str>,
    pub yes: bool,
}

impl MonitorArgs {
    /// Checks a form with the shared parsers (`opencardev-monitor`). The error is the sentence the
    /// CLI, the desktop form and the Android form all show for the same input.
    pub fn from_form(form: &MonitorForm<'_>) -> Result<Self, String> {
        use opencardev_monitor::{Evidence, LogFormat, MonitorConfig};

        let format = match form.format.trim() {
            "" => LogFormat::Candump,
            text => LogFormat::parse(text)?,
        };
        let text = |value: Option<&str>| {
            value
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Ok(Self {
            port: Elm327Args {
                port: text(form.port),
            },
            config: MonitorConfig::from_text(
                form.bitrate,
                form.seconds,
                form.frames,
                crate::locale::output_locale(),
            )?,
            evidence: Evidence::parse(form.evidence)?,
            format,
            out: text(form.out),
            dbc: text(form.dbc),
            yes: form.yes,
        })
    }
}

#[cfg(test)]
mod tests {
    use opencardev_monitor::{Evidence, LogFormat, MonitorConfig};

    use super::*;

    #[test]
    fn an_empty_form_is_the_defaults() {
        let args = MonitorArgs::from_form(&MonitorForm::default()).unwrap();
        assert_eq!(args.port, Elm327Args { port: None });
        assert_eq!(args.config, MonitorConfig::default());
        assert_eq!(args.evidence, Evidence::NotStated);
        assert_eq!(args.format, LogFormat::Candump);
        assert_eq!((args.out, args.yes), (None, false));
    }

    #[test]
    fn a_filled_form_is_trimmed_and_checked() {
        let args = MonitorArgs::from_form(&MonitorForm {
            port: Some(" COM5 "),
            bitrate: "250000",
            seconds: "30",
            frames: "500",
            evidence: "Bench",
            format: "CSV",
            out: Some(" run.csv "),
            dbc: None,
            yes: true,
        })
        .unwrap();
        assert_eq!(args.port.port.as_deref(), Some("COM5"));
        assert_eq!(args.config, MonitorConfig::new(250_000, 30, 500).unwrap());
        assert_eq!(args.evidence, Evidence::Bench);
        assert_eq!(args.format, LogFormat::Csv);
        assert_eq!(args.out.as_deref(), Some("run.csv"));
        assert!(args.yes);
        // Blank port and file fields mean none, as the other forms treat a blank port.
        let blank = MonitorArgs::from_form(&MonitorForm {
            port: Some("  "),
            out: Some(""),
            ..MonitorForm::default()
        })
        .unwrap();
        assert_eq!((blank.port.port, blank.out), (None, None));
    }

    #[test]
    fn a_refused_field_gives_the_shared_sentence() {
        for (form, wanted) in [
            (
                MonitorForm {
                    bitrate: "1",
                    ..MonitorForm::default()
                },
                "bit rate takes",
            ),
            (
                MonitorForm {
                    evidence: "car",
                    ..MonitorForm::default()
                },
                "evidence takes",
            ),
            (
                MonitorForm {
                    format: "pcap",
                    ..MonitorForm::default()
                },
                "format takes",
            ),
        ] {
            let error = MonitorArgs::from_form(&form).unwrap_err();
            assert!(error.starts_with(wanted), "{error}");
        }
    }
}
