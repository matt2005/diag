// SPDX-License-Identifier: GPL-3.0-only
//! Command-line parsing. Std only: the grammar is a fixed set of flags.
//!
//! Targets are explicit. Nothing here adds an ECU to a list the user gave, and
//! `--yes` is a switch that is parsed separately from the target lists.

use std::collections::BTreeMap;

use opencardev_commands::request::{Elm327ReadDidArgs, Elm327ReadVinArgs, ReadVinArgs, VinRead};
use opencardev_commands::script::ScriptRunArgs;
use opencardev_commands::{
    BusArgs, DriverArgs, Elm327Args, Failure, MonitorArgs, MonitorForm, ReadDidArgs, ScanArgs,
    Target, output_locale,
};
use opencardev_core::{CanIdWidth, CoreError};
use opencardev_present::{VinMethod, functional_vin_flag_line, unknown_vin_method_line};

pub const USAGE: &str = "\
opencardev: vehicle diagnostics

Usage:
  opencardev --version
  opencardev --help
  opencardev adapters [--transport <j2534|elm327>]
  opencardev voltage  --driver <path> --device <name>
  opencardev voltage  --transport elm327 [--port <name>]
  opencardev scan    --driver <path> --device <name> --bus <can11|can29> --bitrate <bps>
                      --ids <hex,...> (--rx-offset <hex> | --rx-ids <hex,...>) [--yes]
  opencardev read-did --driver <path> --device <name> --bus <can11|can29> --bitrate <bps>
                      --ecu <hex> (--rx-offset <hex> | --rx-ids <hex>) --did <hex> [--yes]
  opencardev read-did --transport elm327 [--port <name>] --ecu <hex> --rx-ids <hex> --did <hex>
                      [--yes]
  opencardev read-vin --driver <path> --device <name> --bus <can11|can29> --bitrate <bps>
                      [--method <did|obd>] --ecu <hex> (--rx-offset <hex> | --rx-ids <hex>) [--yes]
  opencardev read-vin --driver <path> --device <name> --bus <can11|can29> --bitrate <bps>
                      --method functional [--yes]
  opencardev read-vin --transport elm327 [--port <name>] [--method <did|obd>] --ecu <hex>
                      --rx-ids <hex> [--yes]
  opencardev read-vin --transport elm327 [--port <name>] --method functional [--yes]
  opencardev monitor --transport elm327 [--port <name>] [--bitrate <bps>] [--seconds <n>]
                      [--frames <n>] [--out <file>] [--format <candump|csv>]
                      [--evidence <bench|vehicle>] [--dbc <file>] [--yes]
  opencardev script check <file>
  opencardev script run <file> --driver <path> --device <name> --bus <can11> --bitrate <bps>
                      --evidence <bench|vehicle> [--yes]
  any command that opens an adapter also takes [--debug-log <dir> [--debug-port <name>]]

scan sends TesterPresent (0x3E 0x00) to each --ids ECU. read-did sends ReadDataByIdentifier
(0x22) to the one --ecu. Both print the bus, the ECU IDs and the action, then ask for
confirmation. --yes skips the question only. It never changes the target list.
--rx-offset is added to each request ID to give that ECU's response ID.
voltage reads battery voltage on pin 16 and sends nothing to an ECU.
script check reads a diagnostic script (opendiag-script/1), checks it against the format's rules,
and prints its review: every request it can send, the condition that selects each one, the worst
case and the cap. It connects to nothing. script run prints the same review and the plan, then asks
as the other reads do. The script names its own ECU identifiers, so there is no --ecu. Its bus must
match --bus and --bitrate: 11-bit identifiers at the script's bit rate. --evidence is required and
is written into the run's record, as bench or vehicle. Scripts run over J2534 only.
read-vin reads the vehicle identification number and sends nothing else. --method did (the
default) sends ReadDataByIdentifier 0x22 F190 to the one --ecu. --method obd sends OBD mode 09
PID 02 to the one --ecu. --method functional sends mode 09 PID 02 to 0x7DF and prints one line per
ECU that answers, and a line saying so when the VINs differ, with every value shown; it takes no
--ecu or reply ID, and with --driver on a 29-bit bus it sends to 0x18DB33F1 instead (ISO 15765-4;
the 29-bit replies are not yet checked against a capture). It prints the plan and asks first, as
read-did does. With --transport elm327 the reply ID is --rx-ids (there is no --rx-offset) and both
IDs must fit in 11 bits. The VIN is printed once, as the result, and this program writes it
nowhere else. A reply that is not a VIN is shown as its bytes in hex.
--driver is the J2534 library to load: on Windows a DLL of this program's own bitness (the 32-bit
build loads 32-bit drivers, the 64-bit build 64-bit ones), libopendiag.so on Linux.
--device is the device name passed to PassThruOpen: the Name value that `adapters` lists, not
the registry key. IDs are hex, with or without 0x.
With --driver, voltage, scan, read-did and read-vin first read the driver's version strings. Only the
OpenDIAG driver reporting OpenDIAG firmware at protobuf wire 4 and J2534 API 05.00 is
identified. Any other driver is refused, with the reason and the strings it reported, before
any bus connect or pin 16 read. This includes voltage.
The OpenDIAG driver finds its adapter (the COM port, or the device path on Linux) in its own
opendiag.ini. To use another file, set OPENDIAG_DRIVER_CONFIG to its full path before running
opencardev. opencardev neither reads nor sets OPENDIAG_DRIVER_CONFIG.
adapters lists J2534 devices from the Windows registry and loads no driver.
--transport picks the adapter path: j2534 (the default) or elm327. scan takes j2534
only.
With --transport elm327, adapters lists the serial ports with USB ID 1209:D1A6 (OpenDIAG)
and their USB interface number, and opens no port. Interface 0 is the protocol port. Other
interfaces are not the protocol port, and the firmware console is one of them.
With --transport elm327, voltage opens --port (or the one OpenDIAG port on interface 0 when
--port is left out), requires ATI to answer ELM327, then runs the read-only queries ATI, AT@1,
ATDP, ATDPN and ATRV. It prints the raw ATRV reply and its conversion. ATRV is the adapter's
own reading, not a verdict on the vehicle battery. It writes nothing else.
monitor listens to the CAN bus without ever driving it: it opens the serial port as above,
switches the adapter to J2534 mode, requires firmware at protobuf wire 4, and opens a
listen-only channel for 11-bit and 29-bit IDs. The adapter does not acknowledge frames, send
error frames or transmit, and no request is sent to any ECU. It prints each frame as it
arrives and, with --out, writes the same frames to a new file (an existing file is never
overwritten) in the candump layout (can-utils) or as CSV, behind '#' header lines. The
capture ends at --seconds (default 10, at most 3600) or --frames (default 2000, at most
100000), whichever comes first. --seconds alone is a timed capture: it runs for that many
seconds (the frame limit becomes 100000). A busy bus can lose frames; the capture says so. --evidence
writes what you say the capture is into the log header; without it the header says `not
stated`. The adapter returns to ELM327 mode when the port closes. Bench only: do not connect
the adapter to a vehicle without written authorization (OD-14).

--debug-log <dir> (on any command that opens an adapter) also records the adapter's own log
lines, from its console, to a new file debug-<date>-<time>.log in <dir> while the command runs.
The console is the adapter's second USB serial port: it is found as the one OpenDIAG port on USB
interface 2, or named with --debug-port <name> (required with two adapters, or where the
interface number is not reported). The only things it writes to the console are the trace switches
(`trace elm327` and `trace j2534`, on at the start and off at the end), and an existing file is never
overwritten. `adapters --transport elm327` lists the ports.

Exit codes: 0 success, 1 operational failure or not confirmed, 2 usage error.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Version,
    Help,
    /// `adapters` over J2534: the registry listing.
    Adapters,
    /// `adapters --transport elm327`: the OpenDIAG serial port listing. Opens nothing.
    Elm327Adapters,
    Voltage(DriverArgs),
    /// `voltage --transport elm327`.
    Elm327Voltage(Elm327Args),
    Scan(ScanArgs),
    ReadDid(ReadDidArgs),
    /// `read-did --transport elm327`.
    Elm327ReadDid(Elm327ReadDidArgs),
    /// `read-vin` over J2534: the driver and bus, and which method asks which ECU.
    ReadVin {
        args: ReadVinArgs,
        read: VinRead,
    },
    /// `read-vin --transport elm327`.
    Elm327ReadVin {
        args: Elm327ReadVinArgs,
        read: VinRead,
    },
    /// `monitor`: a listen-only CAN capture over the ELM327 serial port.
    Monitor(MonitorArgs),
    /// `script check <file>`: reads and reviews a diagnostic script. Sends nothing.
    ScriptCheck(String),
    /// `script run <file>`: the review, the plan and the question, then the flow over J2534.
    ScriptRun {
        path: String,
        args: ScriptRunArgs,
    },
}

/// Which adapter path a command takes (`--transport`). J2534 is the default, so a
/// command line written before the flag existed means what it always meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    J2534,
    Elm327,
}

/// The debug-log options, which any command takes: record the adapter's console to a file
/// beside the command's work. They are taken out of the arguments before the command's own
/// parse, so no command has to list them and none can ignore them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugOptions {
    /// `--debug-log <dir>`: the directory the new `debug-*.log` goes in. `None` is off.
    pub dir: Option<String>,
    /// `--debug-port <name>`: the console port, when it cannot be found by its interface.
    pub port: Option<String>,
}

/// Splits `--debug-log <dir>` and `--debug-port <name>` out of the arguments. A flag with no
/// value, a repeated flag, and `--debug-port` without `--debug-log` are usage errors.
pub fn split_debug_options(args: &[String]) -> Result<(DebugOptions, Vec<String>), Failure> {
    let mut options = DebugOptions::default();
    let mut rest = Vec::with_capacity(args.len());
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let slot = match word.as_str() {
            "--debug-log" => &mut options.dir,
            "--debug-port" => &mut options.port,
            _ => {
                rest.push(word.clone());
                continue;
            }
        };
        let value = words
            .next()
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| usage(format!("{word} needs a value")))?;
        if slot.replace(value.clone()).is_some() {
            return Err(usage(format!("{word} was given twice")));
        }
    }
    if options.port.is_some() && options.dir.is_none() {
        return Err(usage("--debug-port needs --debug-log <dir>"));
    }
    Ok((options, rest))
}

/// Parses the arguments after the program name.
pub fn parse(args: &[String]) -> Result<Command, Failure> {
    let Some((command, rest)) = args.split_first() else {
        return Ok(Command::Help);
    };
    match command.as_str() {
        "--version" => no_options(rest).map(|()| Command::Version),
        "--help" | "-h" | "help" => no_options(rest).map(|()| Command::Help),
        "adapters" => {
            let options = Options::parse(rest, &["--transport"], &[])?;
            match transport_kind(&options)? {
                TransportKind::J2534 => Ok(Command::Adapters),
                TransportKind::Elm327 => Ok(Command::Elm327Adapters),
            }
        }
        "voltage" => {
            let options = Options::parse(
                rest,
                &["--driver", "--device", "--transport", "--port"],
                &[],
            )?;
            match transport_kind(&options)? {
                TransportKind::J2534 => {
                    refuse_flag(&options, "--port", "elm327")?;
                    Ok(Command::Voltage(driver_args(&options)?))
                }
                TransportKind::Elm327 => {
                    refuse_flag(&options, "--driver", "j2534")?;
                    refuse_flag(&options, "--device", "j2534")?;
                    Ok(Command::Elm327Voltage(elm327_args(&options)))
                }
            }
        }
        "scan" => {
            let options = Options::parse(
                rest,
                &[
                    "--driver",
                    "--device",
                    "--bus",
                    "--bitrate",
                    "--ids",
                    "--rx-offset",
                    "--rx-ids",
                ],
                &["--yes"],
            )?;
            let bus = bus_args(&options)?;
            let requests = id_list(options.required("--ids")?, "--ids")?;
            let targets = targets(&options, &requests, bus.id_width)?;
            Ok(Command::Scan(ScanArgs {
                driver: driver_args(&options)?,
                bus,
                targets,
                yes: options.has("--yes"),
            }))
        }
        "read-did" => {
            let options = Options::parse(
                rest,
                &[
                    "--driver",
                    "--device",
                    "--bus",
                    "--bitrate",
                    "--ecu",
                    "--rx-offset",
                    "--rx-ids",
                    "--did",
                    "--transport",
                    "--port",
                ],
                &["--yes"],
            )?;
            let did = |options: &Options| {
                opencardev_present::parse_did(options.required("--did")?, "--did").map_err(usage)
            };
            match transport_kind(&options)? {
                TransportKind::J2534 => {
                    refuse_flag(&options, "--port", "elm327")?;
                    let bus = bus_args(&options)?;
                    let target = ecu_target(&options, bus.id_width)?;
                    let did = did(&options)?;
                    Ok(Command::ReadDid(ReadDidArgs {
                        driver: driver_args(&options)?,
                        bus,
                        target,
                        did,
                        yes: options.has("--yes"),
                    }))
                }
                TransportKind::Elm327 => {
                    refuse_j2534_flags(&options)?;
                    let target = elm327_target(&options)?;
                    Ok(Command::Elm327ReadDid(Elm327ReadDidArgs {
                        port: elm327_args(&options),
                        target,
                        did: did(&options)?,
                        yes: options.has("--yes"),
                    }))
                }
            }
        }
        "read-vin" => {
            let options = Options::parse(
                rest,
                &[
                    "--driver",
                    "--device",
                    "--bus",
                    "--bitrate",
                    "--transport",
                    "--port",
                    "--method",
                    "--ecu",
                    "--rx-offset",
                    "--rx-ids",
                ],
                &["--yes"],
            )?;
            let method = vin_method(&options)?;
            let yes = options.has("--yes");
            match transport_kind(&options)? {
                TransportKind::J2534 => {
                    refuse_flag(&options, "--port", "elm327")?;
                    let bus = bus_args(&options)?;
                    let read = vin_read(&options, method, |options| {
                        ecu_target(options, bus.id_width)
                    })?;
                    Ok(Command::ReadVin {
                        args: ReadVinArgs {
                            driver: driver_args(&options)?,
                            bus,
                            yes,
                        },
                        read,
                    })
                }
                TransportKind::Elm327 => {
                    refuse_j2534_flags(&options)?;
                    let read = vin_read(&options, method, elm327_target)?;
                    Ok(Command::Elm327ReadVin {
                        args: Elm327ReadVinArgs {
                            port: elm327_args(&options),
                            yes,
                        },
                        read,
                    })
                }
            }
        }
        "monitor" => {
            let options = Options::parse(
                rest,
                &[
                    "--transport",
                    "--port",
                    "--bitrate",
                    "--seconds",
                    "--frames",
                    "--out",
                    "--format",
                    "--evidence",
                    "--dbc",
                ],
                &["--yes"],
            )?;
            // The capture runs over the serial port, the one path the CLI, the desktop window
            // and the phone share. A J2534 driver is not accepted, and no flag is ignored.
            if options.value("--transport") == Some("j2534") {
                return Err(usage("monitor takes --transport elm327 only"));
            }
            transport_kind(&options)?;
            let text = |flag| options.value(flag).unwrap_or("");
            let form = MonitorForm {
                port: options.value("--port"),
                bitrate: text("--bitrate"),
                seconds: text("--seconds"),
                frames: text("--frames"),
                evidence: text("--evidence"),
                format: text("--format"),
                out: options.value("--out"),
                dbc: options.value("--dbc"),
                yes: options.has("--yes"),
            };
            Ok(Command::Monitor(
                MonitorArgs::from_form(&form).map_err(usage)?,
            ))
        }
        "script" => {
            let Some((action, tail)) = rest.split_first() else {
                return Err(usage("script takes check or run"));
            };
            let Some((path, flags)) = tail.split_first() else {
                return Err(usage(format!("script {action} needs a file")));
            };
            match action.as_str() {
                "check" => {
                    Options::parse(flags, &[], &[])?;
                    Ok(Command::ScriptCheck(path.clone()))
                }
                "run" => {
                    let options = Options::parse(
                        flags,
                        &["--driver", "--device", "--bus", "--bitrate", "--evidence"],
                        &["--yes"],
                    )?;
                    Ok(Command::ScriptRun {
                        path: path.clone(),
                        args: ScriptRunArgs {
                            driver: driver_args(&options)?,
                            bus: bus_args(&options)?,
                            evidence: script_evidence(&options)?,
                            yes: options.has("--yes"),
                        },
                    })
                }
                other => Err(usage(format!("script takes check or run, not `{other}`"))),
            }
        }
        other => Err(usage(format!("unknown command `{other}`"))),
    }
}

fn usage(text: impl Into<String>) -> Failure {
    Failure::Usage(text.into())
}

fn no_options(rest: &[String]) -> Result<(), Failure> {
    match rest.first() {
        None => Ok(()),
        Some(extra) => Err(usage(format!("unexpected argument `{extra}`"))),
    }
}

/// `--evidence` for `script run`: stated on every run, never guessed. Only `bench` or `vehicle`.
fn script_evidence(options: &Options) -> Result<&'static str, Failure> {
    match options.required("--evidence")? {
        "bench" => Ok("bench"),
        "vehicle" => Ok("vehicle"),
        other => Err(usage(format!(
            "--evidence takes bench or vehicle, not `{other}`"
        ))),
    }
}

fn driver_args(options: &Options) -> Result<DriverArgs, Failure> {
    Ok(DriverArgs {
        driver: options.required("--driver")?.to_owned(),
        device: options.required("--device")?.to_owned(),
    })
}

/// `--transport`, defaulting to J2534. An unknown value is refused, never guessed.
fn transport_kind(options: &Options) -> Result<TransportKind, Failure> {
    match options.value("--transport") {
        None | Some("j2534") => Ok(TransportKind::J2534),
        Some("elm327") => Ok(TransportKind::Elm327),
        Some(other) => Err(usage(format!(
            "--transport takes j2534 or elm327, not `{other}`"
        ))),
    }
}

/// Refuses a flag that belongs to the other transport, so a command line never
/// silently ignores part of what the user typed.
fn refuse_flag(options: &Options, flag: &str, belongs_to: &str) -> Result<(), Failure> {
    if options.value(flag).is_some() {
        return Err(usage(format!(
            "{flag} is only for --transport {belongs_to}"
        )));
    }
    Ok(())
}

/// The flags that only the J2534 path has, refused on `--transport elm327`.
fn refuse_j2534_flags(options: &Options) -> Result<(), Failure> {
    for flag in ["--driver", "--device", "--bus", "--bitrate"] {
        refuse_flag(options, flag, "j2534")?;
    }
    Ok(())
}

/// The one ECU of `--ecu` with its reply ID from `--rx-offset` or `--rx-ids`.
fn ecu_target(options: &Options, id_width: CanIdWidth) -> Result<Target, Failure> {
    let request = hex(options.required("--ecu")?, "--ecu")?;
    Ok(targets(options, &[request], id_width)?.remove(0))
}

/// The one ECU over ELM327: the reply ID is `--rx-ids` (no offset), and both IDs are 11-bit.
fn elm327_target(options: &Options) -> Result<Target, Failure> {
    refuse_flag(options, "--rx-offset", "j2534")?;
    options.required("--rx-ids")?;
    ecu_target(options, CanIdWidth::Bits11)
}

/// `--method`, defaulting to `did`. An unknown value is refused, never guessed
/// (`VinMethod::parse`).
fn vin_method(options: &Options) -> Result<VinMethod, Failure> {
    match options.value("--method") {
        None => Ok(VinMethod::Did),
        Some(tag) => VinMethod::parse(tag)
            .ok_or_else(|| usage(unknown_vin_method_line(tag, output_locale()))),
    }
}

/// The read a method asks for. `target` reads the ECU flags of the chosen transport. The
/// functional method asks every ECU, so it refuses the flags that name one rather than ignore them.
fn vin_read(
    options: &Options,
    method: VinMethod,
    target: impl FnOnce(&Options) -> Result<Target, Failure>,
) -> Result<VinRead, Failure> {
    match method {
        VinMethod::Did => Ok(VinRead::Did(target(options)?)),
        VinMethod::Obd => Ok(VinRead::Obd(target(options)?)),
        VinMethod::Functional => {
            for flag in ["--ecu", "--rx-offset", "--rx-ids"] {
                if options.value(flag).is_some() {
                    return Err(usage(functional_vin_flag_line(flag, output_locale())));
                }
            }
            Ok(VinRead::Functional)
        }
    }
}

fn elm327_args(options: &Options) -> Elm327Args {
    Elm327Args {
        port: options.value("--port").map(str::to_owned),
    }
}

fn bus_args(options: &Options) -> Result<BusArgs, Failure> {
    let id_width = match options.required("--bus")? {
        "can11" => CanIdWidth::Bits11,
        "can29" => CanIdWidth::Bits29,
        other => {
            return Err(usage(format!("--bus takes can11 or can29, not `{other}`")));
        }
    };
    let bitrate = options.required("--bitrate")?;
    let bitrate_bps = bitrate
        .parse::<u32>()
        .ok()
        .filter(|rate| *rate > 0)
        .ok_or_else(|| usage(format!("--bitrate takes bit/s in decimal, not `{bitrate}`")))?;
    Ok(BusArgs {
        id_width,
        bitrate_bps,
    })
}

/// Builds one target per request ID. The response IDs come from `--rx-offset`
/// (added to each request ID) or from `--rx-ids` (one per request, in order).
fn targets(
    options: &Options,
    requests: &[u32],
    id_width: CanIdWidth,
) -> Result<Vec<Target>, Failure> {
    let responses: Vec<u32> = match (options.value("--rx-offset"), options.value("--rx-ids")) {
        (Some(_), Some(_)) => {
            return Err(usage("use either --rx-offset or --rx-ids, not both"));
        }
        (None, None) => {
            return Err(usage(
                "give the response IDs with --rx-offset <hex> or --rx-ids <hex,...>",
            ));
        }
        (Some(offset), None) => {
            let offset = hex(offset, "--rx-offset")?;
            requests
                .iter()
                .map(|&request| {
                    request
                        .checked_add(offset)
                        .ok_or_else(|| usage("--rx-offset moves a request ID past 32 bits"))
                })
                .collect::<Result<_, _>>()?
        }
        (None, Some(list)) => {
            let responses = id_list(list, "--rx-ids")?;
            if responses.len() != requests.len() {
                return Err(usage(format!(
                    "--rx-ids has {} IDs but there are {} request IDs; give one reply ID per request",
                    responses.len(),
                    requests.len()
                )));
            }
            responses
        }
    };

    requests
        .iter()
        .zip(responses)
        .map(|(&request_id, response_id)| {
            let target = Target {
                request_id,
                response_id,
            };
            target
                .addressing(id_width)
                .validate()
                .map_err(|error| match error {
                    CoreError::InvalidArgument { what } => usage(format!(
                        "request 0x{request_id:X} with reply 0x{response_id:X}: {what}"
                    )),
                    other => usage(format!("{other:?}")),
                })?;
            Ok(target)
        })
        .collect()
}

/// Parses a comma-separated list of hex IDs. Duplicates and empty entries are refused,
/// so the list means exactly what the user typed.
fn id_list(text: &str, name: &str) -> Result<Vec<u32>, Failure> {
    let mut ids: Vec<u32> = Vec::new();
    for part in text.split(',') {
        let id = hex(part, name)?;
        if ids.contains(&id) {
            return Err(usage(format!("{name} lists 0x{id:X} more than once")));
        }
        ids.push(id);
    }
    Ok(ids)
}

/// Parses one hex number, with an optional `0x` prefix. The wording is shared (`opencardev-present`).
fn hex(text: &str, name: &str) -> Result<u32, Failure> {
    opencardev_present::parse_hex(text, name).map_err(usage)
}

/// The flags of one command. Each flag name is listed once, so duplicates and
/// unknown flags are both refused.
#[derive(Debug, Default)]
struct Options {
    values: BTreeMap<&'static str, String>,
    switches: Vec<&'static str>,
}

impl Options {
    fn parse(
        args: &[String],
        value_flags: &[&'static str],
        switch_flags: &[&'static str],
    ) -> Result<Self, Failure> {
        let mut options = Self::default();
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            if let Some(&switch) = switch_flags.iter().find(|&&flag| flag == arg.as_str()) {
                if options.switches.contains(&switch) {
                    return Err(usage(format!("{switch} is given more than once")));
                }
                options.switches.push(switch);
            } else if let Some(&flag) = value_flags.iter().find(|&&flag| flag == arg.as_str()) {
                let value = rest
                    .next()
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| usage(format!("{flag} needs a value")))?;
                if options.values.insert(flag, value.clone()).is_some() {
                    return Err(usage(format!("{flag} is given more than once")));
                }
            } else {
                return Err(usage(format!("unknown option `{arg}`")));
            }
        }
        Ok(options)
    }

    fn value(&self, flag: &str) -> Option<&str> {
        self.values.get(flag).map(String::as_str)
    }

    fn required(&self, flag: &str) -> Result<&str, Failure> {
        self.value(flag)
            .ok_or_else(|| usage(format!("missing required option {flag}")))
    }

    fn has(&self, switch: &'static str) -> bool {
        self.switches.contains(&switch)
    }
}

#[cfg(test)]
mod tests {
    use opencardev_monitor::{Evidence, LogFormat, MonitorConfig};

    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    const DRIVER: &str = "--driver C:/drv/opendiag32.dll --device OpenDIAG";
    const BUS: &str = "--bus can11 --bitrate 500000";

    fn scan_line(extra: &str) -> Vec<String> {
        words(&format!(
            "scan {DRIVER} {BUS} --ids 7E0,7E1 --rx-offset 8 {extra}"
        ))
    }

    fn scan_args(line: &[String]) -> ScanArgs {
        match parse(line) {
            Ok(Command::Scan(args)) => args,
            other => panic!("expected a scan command, got {other:?}"),
        }
    }

    #[test]
    fn script_check_takes_one_file_and_no_flags() {
        assert_eq!(
            parse(&words("script check routes/zafira.yaml")),
            Ok(Command::ScriptCheck("routes/zafira.yaml".to_owned()))
        );
        assert!(parse(&words("script check routes/zafira.yaml --yes")).is_err());
    }

    #[test]
    fn script_run_takes_the_driver_bus_and_a_stated_evidence_label() {
        let line = words(&format!(
            "script run routes/zafira.yaml {DRIVER} {BUS} --evidence bench --yes"
        ));
        let Ok(Command::ScriptRun { path, args }) = parse(&line) else {
            panic!("expected a script run");
        };
        assert_eq!(path, "routes/zafira.yaml");
        assert_eq!(args.evidence, "bench");
        assert!(args.yes);
        assert_eq!(args.bus.bitrate_bps, 500_000);
        assert_eq!(args.driver.device, "OpenDIAG");
    }

    #[test]
    fn script_run_refuses_a_missing_or_unknown_evidence_label() {
        let missing = words(&format!("script run routes/zafira.yaml {DRIVER} {BUS}"));
        assert!(parse(&missing).expect_err("no evidence").is_usage());
        let guessed = words(&format!(
            "script run routes/zafira.yaml {DRIVER} {BUS} --evidence car"
        ));
        let failure = parse(&guessed).expect_err("unknown label");
        assert!(
            failure.to_string().contains("bench or vehicle"),
            "{failure}"
        );
    }

    #[test]
    fn script_run_takes_no_transport_or_ecu_flags() {
        let line = words(&format!(
            "script run routes/zafira.yaml {DRIVER} {BUS} --evidence bench --ecu 7E0"
        ));
        assert!(parse(&line).expect_err("refused").is_usage());
    }

    #[test]
    fn scan_without_ids_is_refused() {
        let line = words(&format!("scan {DRIVER} {BUS} --rx-offset 8"));
        let failure = parse(&line).expect_err("missing --ids");
        assert!(failure.is_usage());
        assert!(failure.to_string().contains("--ids"), "{failure}");
    }

    #[test]
    fn yes_is_parsed_and_leaves_the_target_list_alone() {
        let without = scan_args(&scan_line(""));
        let with = scan_args(&scan_line("--yes"));
        assert!(!without.yes);
        assert!(with.yes);
        assert_eq!(with.targets, without.targets);
        assert_eq!(
            with.targets,
            vec![
                Target {
                    request_id: 0x7E0,
                    response_id: 0x7E8
                },
                Target {
                    request_id: 0x7E1,
                    response_id: 0x7E9
                },
            ]
        );
    }

    #[test]
    fn yes_may_come_before_the_other_flags() {
        let line = words(&format!(
            "scan --yes {DRIVER} {BUS} --ids 7E0 --rx-offset 8"
        ));
        let args = scan_args(&line);
        assert!(args.yes);
        assert_eq!(
            args.targets,
            vec![Target {
                request_id: 0x7E0,
                response_id: 0x7E8
            }]
        );
    }

    #[test]
    fn unknown_command_is_refused() {
        let failure = parse(&words("flash --driver x")).expect_err("unknown command");
        assert!(failure.is_usage());
        assert!(failure.to_string().contains("flash"), "{failure}");
    }

    #[test]
    fn unknown_option_is_refused() {
        let line = words(&format!(
            "scan {DRIVER} {BUS} --ids 7E0 --rx-offset 8 --all"
        ));
        let failure = parse(&line).expect_err("unknown option");
        assert!(failure.is_usage());
    }

    #[test]
    fn both_response_forms_are_refused() {
        let line = words(&format!(
            "scan {DRIVER} {BUS} --ids 7E0 --rx-offset 8 --rx-ids 7E8"
        ));
        assert!(parse(&line).expect_err("both").is_usage());
    }

    #[test]
    fn missing_response_form_is_refused() {
        let line = words(&format!("scan {DRIVER} {BUS} --ids 7E0"));
        assert!(parse(&line).expect_err("neither").is_usage());
    }

    #[test]
    fn rx_ids_must_match_the_request_count() {
        let line = words(&format!("scan {DRIVER} {BUS} --ids 7E0,7E1 --rx-ids 7E8"));
        let failure = parse(&line).expect_err("count");
        assert!(failure.to_string().contains("--rx-ids"), "{failure}");
    }

    #[test]
    fn explicit_rx_ids_pair_with_requests_in_order() {
        let line = words(&format!(
            "scan {DRIVER} {BUS} --ids 7E0,7E1 --rx-ids 7E8,7EA"
        ));
        let args = scan_args(&line);
        assert_eq!(
            args.targets[1],
            Target {
                request_id: 0x7E1,
                response_id: 0x7EA
            }
        );
    }

    #[test]
    fn duplicate_request_ids_are_refused() {
        let line = words(&format!(
            "scan {DRIVER} {BUS} --ids 7E0,0x7e0 --rx-offset 8"
        ));
        assert!(parse(&line).expect_err("duplicate").is_usage());
    }

    #[test]
    fn empty_entry_in_the_id_list_is_refused() {
        let line = words(&format!("scan {DRIVER} {BUS} --ids 7E0,,7E1 --rx-offset 8"));
        assert!(parse(&line).expect_err("empty").is_usage());
    }

    #[test]
    fn id_wider_than_the_bus_is_refused() {
        let line = words(&format!(
            "scan {DRIVER} --bus can11 --bitrate 500000 --ids 800 --rx-offset 8"
        ));
        assert!(parse(&line).expect_err("width").is_usage());
    }

    #[test]
    fn response_equal_to_request_is_refused() {
        let line = words(&format!("scan {DRIVER} {BUS} --ids 7E0 --rx-offset 0"));
        assert!(parse(&line).expect_err("equal").is_usage());
    }

    #[test]
    fn bus_must_name_a_can_width() {
        let line = words(&format!(
            "scan {DRIVER} --bus k-line --bitrate 500000 --ids 7E0 --rx-offset 8"
        ));
        assert!(parse(&line).expect_err("bus").is_usage());
    }

    #[test]
    fn a_flag_without_its_value_is_refused() {
        let line = words(&format!("scan {DRIVER} {BUS} --ids --rx-offset 8"));
        assert!(parse(&line).expect_err("value").is_usage());
    }

    #[test]
    fn read_did_parses_one_ecu_and_the_did() {
        let line = words(&format!(
            "read-did {DRIVER} {BUS} --ecu 7E0 --rx-offset 8 --did F190 --yes"
        ));
        match parse(&line).expect("read-did") {
            Command::ReadDid(args) => {
                assert_eq!(
                    args.target,
                    Target {
                        request_id: 0x7E0,
                        response_id: 0x7E8
                    }
                );
                assert_eq!(args.did, 0xF190);
                assert!(args.yes);
            }
            other => panic!("expected read-did, got {other:?}"),
        }
    }

    #[test]
    fn read_did_refuses_a_did_wider_than_16_bits() {
        let line = words(&format!(
            "read-did {DRIVER} {BUS} --ecu 7E0 --rx-offset 8 --did 1F190"
        ));
        assert!(parse(&line).expect_err("did").is_usage());
    }

    #[test]
    fn voltage_needs_a_driver_and_device() {
        assert!(
            parse(&words("voltage --driver x.dll"))
                .expect_err("device")
                .is_usage()
        );
        match parse(&words(&format!("voltage {DRIVER}"))).expect("voltage") {
            Command::Voltage(args) => assert_eq!(args.device, "OpenDIAG"),
            other => panic!("expected voltage, got {other:?}"),
        }
    }

    #[test]
    fn version_and_help_take_no_arguments() {
        assert_eq!(parse(&words("--version")), Ok(Command::Version));
        assert_eq!(parse(&words("--help")), Ok(Command::Help));
        assert_eq!(parse(&[]), Ok(Command::Help));
        assert!(
            parse(&words("--version now"))
                .expect_err("extra")
                .is_usage()
        );
    }

    #[test]
    fn usage_names_every_command_and_the_confirmation_rule() {
        for command in [
            "adapters",
            "voltage",
            "scan",
            "read-did",
            "monitor",
            "--yes",
            "Exit codes",
        ] {
            assert!(USAGE.contains(command), "USAGE lacks {command}");
        }
        assert!(USAGE.contains("skips the question only"));
    }

    #[test]
    fn bitrate_must_be_a_positive_decimal() {
        for bitrate in ["0", "-5", "500k", "0x7A120"] {
            let line = words(&format!(
                "scan {DRIVER} --bus can11 --bitrate {bitrate} --ids 7E0 --rx-offset 8"
            ));
            assert!(parse(&line).expect_err(bitrate).is_usage(), "{bitrate}");
        }
    }

    #[test]
    fn rx_offset_past_32_bits_is_refused() {
        let line = words(&format!(
            "scan {DRIVER} {BUS} --ids 7E0 --rx-offset FFFFFFFF"
        ));
        let failure = parse(&line).expect_err("overflow");
        assert!(failure.to_string().contains("32 bits"), "{failure}");
    }

    #[test]
    fn a_repeated_flag_is_refused() {
        let line = words(&format!(
            "scan {DRIVER} {BUS} --ids 7E0 --ids 7E1 --rx-offset 8"
        ));
        let failure = parse(&line).expect_err("repeat");
        assert!(failure.to_string().contains("more than once"), "{failure}");
        let line = words(&format!(
            "scan {DRIVER} {BUS} --ids 7E0 --rx-offset 8 --yes --yes"
        ));
        assert!(parse(&line).expect_err("repeat yes").is_usage());
    }

    #[test]
    fn read_did_requires_ecu_and_did() {
        let no_did = words(&format!("read-did {DRIVER} {BUS} --ecu 7E0 --rx-offset 8"));
        assert!(
            parse(&no_did)
                .expect_err("did")
                .to_string()
                .contains("--did")
        );
        let no_ecu = words(&format!("read-did {DRIVER} {BUS} --rx-offset 8 --did F190"));
        assert!(
            parse(&no_ecu)
                .expect_err("ecu")
                .to_string()
                .contains("--ecu")
        );
    }

    #[test]
    fn read_did_takes_a_single_explicit_reply_id() {
        let line = words(&format!(
            "read-did {DRIVER} {BUS} --ecu 7E0 --rx-ids 7EA --did 0xF190"
        ));
        match parse(&line).expect("read-did") {
            Command::ReadDid(args) => {
                assert_eq!(args.target.response_id, 0x7EA);
                assert!(!args.yes);
            }
            other => panic!("expected read-did, got {other:?}"),
        }
        let two = words(&format!(
            "read-did {DRIVER} {BUS} --ecu 7E0 --rx-ids 7E8,7E9 --did F190"
        ));
        assert!(parse(&two).expect_err("two replies").is_usage());
    }

    #[test]
    fn a_29_bit_bus_accepts_29_bit_ids() {
        let line = words(&format!(
            "scan {DRIVER} --bus can29 --bitrate 500000 --ids 18DA10F1 --rx-ids 18DAF110"
        ));
        let args = scan_args(&line);
        assert_eq!(args.targets[0].request_id, 0x18DA_10F1);
        assert_eq!(args.bus.describe(), "raw CAN, 29-bit IDs, 500000 bit/s");
    }

    #[test]
    fn adapters_takes_no_options() {
        assert_eq!(parse(&words("adapters")), Ok(Command::Adapters));
        assert!(
            parse(&words("adapters --driver x.dll"))
                .expect_err("option")
                .is_usage()
        );
    }

    /// SIMULATED (parsing only). Without `--transport` the J2534 path is taken, so a
    /// command line written before the flag existed parses as it always did.
    #[test]
    fn transport_defaults_to_j2534() {
        assert_eq!(parse(&words("adapters")), Ok(Command::Adapters));
        assert_eq!(
            parse(&words("adapters --transport j2534")),
            Ok(Command::Adapters)
        );
        let plain = parse(&words(&format!("voltage {DRIVER}"))).expect("voltage");
        let named = parse(&words(&format!("voltage {DRIVER} --transport j2534"))).expect("named");
        assert_eq!(plain, named);
        assert!(matches!(plain, Command::Voltage(_)));
    }

    /// SIMULATED (parsing only). `--port` is optional for ELM327: left out, the port is
    /// chosen later, and only when exactly one OpenDIAG protocol port is listed.
    #[test]
    fn elm327_voltage_takes_an_optional_port() {
        assert_eq!(
            parse(&words("voltage --transport elm327")),
            Ok(Command::Elm327Voltage(Elm327Args { port: None }))
        );
        assert_eq!(
            parse(&words("voltage --transport elm327 --port COM5")),
            Ok(Command::Elm327Voltage(Elm327Args {
                port: Some("COM5".to_owned())
            }))
        );
    }

    /// SIMULATED (parsing only). `--port` without the ELM327 transport is refused, not
    /// ignored, so it cannot be mistaken for a J2534 device choice.
    #[test]
    fn port_without_the_elm327_transport_is_refused() {
        let line = words(&format!("voltage {DRIVER} --port COM5"));
        let failure = parse(&line).expect_err("port on j2534");
        assert!(failure.is_usage());
        assert!(failure.to_string().contains("--port"), "{failure}");
        let alone = parse(&words("voltage --port COM5")).expect_err("port alone");
        assert!(alone.is_usage());
    }

    /// SIMULATED (parsing only). The J2534 flags are refused on the ELM327 transport.
    #[test]
    fn elm327_voltage_refuses_the_j2534_flags() {
        for line in [
            "voltage --transport elm327 --driver x.dll",
            "voltage --transport elm327 --device OpenDIAG",
            "voltage --transport elm327 --port COM5 --driver x.dll --device d",
        ] {
            assert!(parse(&words(line)).expect_err(line).is_usage(), "{line}");
        }
    }

    /// SIMULATED (parsing only). An unknown transport is a usage error, never a guess.
    #[test]
    fn an_unknown_transport_is_refused() {
        for line in [
            "voltage --transport serial --port COM5",
            "voltage --transport ELM327 --port COM5",
            "adapters --transport bluetooth",
        ] {
            let failure = parse(&words(line)).expect_err(line);
            assert!(failure.is_usage(), "{line}");
            assert!(failure.to_string().contains("--transport"), "{failure}");
        }
        let missing = parse(&words("voltage --transport")).expect_err("no value");
        assert!(missing.is_usage());
    }

    /// SIMULATED (parsing only). `adapters --transport elm327` lists ports and takes no
    /// port name, because listing opens nothing.
    #[test]
    fn elm327_adapters_takes_no_port() {
        assert_eq!(
            parse(&words("adapters --transport elm327")),
            Ok(Command::Elm327Adapters)
        );
        assert!(
            parse(&words("adapters --transport elm327 --port COM5"))
                .expect_err("port")
                .is_usage()
        );
    }

    /// SIMULATED (parsing only). `scan` stays on J2534 in this slice (D5): `--transport` and
    /// `--port` are unknown options for it. `read-did` takes `--transport`, but `--port` still
    /// belongs to ELM327 only.
    #[test]
    fn scan_does_not_take_a_transport_and_read_did_keeps_port_for_elm327() {
        let scan = scan_line("--transport elm327");
        assert!(parse(&scan).expect_err("scan").is_usage());
        let read_did = words(&format!(
            "read-did {DRIVER} {BUS} --ecu 7E0 --rx-offset 8 --did F190 --port COM5"
        ));
        assert!(parse(&read_did).expect_err("read-did").is_usage());
    }

    /// SIMULATED (text only). The usage names the driver's config variable (D5) and
    /// says that an unidentified driver is refused for every J2534 command, voltage
    /// included (D3).
    #[test]
    fn usage_names_the_driver_config_and_the_identity_gate() {
        for text in [
            "OPENDIAG_DRIVER_CONFIG",
            "neither reads nor sets",
            "Any other driver is refused",
            "This includes voltage.",
        ] {
            assert!(USAGE.contains(text), "USAGE lacks {text}");
        }
        // The revisions in the text are the ones the identity check pins (D4).
        let wire = opencardev_transports::opendiag_fw::profile_wire_text();
        assert!(
            USAGE.contains(&format!("protobuf wire {wire} and")),
            "{USAGE}"
        );
    }

    /// SIMULATED (text only). The usage names the transport flag, the port flag, the
    /// 1209:D1A6 filter and that ATRV is not a battery verdict.
    #[test]
    fn usage_describes_the_elm327_transport() {
        for text in [
            "--transport <j2534|elm327>",
            "--port <name>",
            "1209:D1A6",
            "interface 0",
            "raw ATRV reply",
            "not a verdict",
            "opens no port",
        ] {
            assert!(USAGE.contains(text), "USAGE lacks {text}");
        }
    }

    /// SIMULATED. The debug-log options come out of any command line, wherever they stand, and
    /// the rest is what the command parses.
    #[test]
    fn the_debug_log_options_are_taken_out_before_the_command_parses() {
        let (options, rest) = split_debug_options(&words(
            "monitor --debug-log logs --transport elm327 --debug-port COM6 --seconds 5",
        ))
        .expect("split");
        assert_eq!(
            options,
            DebugOptions {
                dir: Some("logs".to_owned()),
                port: Some("COM6".to_owned()),
            }
        );
        assert_eq!(rest, words("monitor --transport elm327 --seconds 5"));
        assert!(parse(&rest).is_ok());

        let (off, same) = split_debug_options(&words("voltage --transport elm327")).expect("none");
        assert_eq!(off, DebugOptions::default());
        assert_eq!(same, words("voltage --transport elm327"));
    }

    /// SIMULATED. A missing value, a repeat and a port without a log are usage errors.
    #[test]
    fn a_malformed_debug_log_option_is_a_usage_error() {
        for line in [
            "monitor --debug-log",
            "monitor --debug-log --yes",
            "monitor --debug-log a --debug-log b",
            "monitor --debug-port COM6",
        ] {
            let error = split_debug_options(&words(line)).expect_err(line);
            assert!(error.is_usage(), "{line}: {error}");
        }
    }

    #[test]
    fn monitor_defaults_to_the_elm327_port_and_the_default_limits() {
        for line in ["monitor", "monitor --transport elm327"] {
            match parse(&words(line)).expect("monitor") {
                Command::Monitor(args) => {
                    assert_eq!(args.port, Elm327Args { port: None });
                    assert_eq!(args.config, MonitorConfig::default());
                    assert_eq!(args.evidence, Evidence::NotStated);
                    assert_eq!(args.format, LogFormat::Candump);
                    assert_eq!((args.out, args.yes), (None, false));
                }
                other => panic!("expected monitor, got {other:?}"),
            }
        }
    }

    #[test]
    fn monitor_takes_every_option() {
        let line = "monitor --transport elm327 --port COM5 --bitrate 250000 --seconds 30 \
                    --frames 500 --out run.csv --format csv --evidence bench --yes";
        match parse(&words(line)).expect("monitor") {
            Command::Monitor(args) => {
                assert_eq!(args.port.port.as_deref(), Some("COM5"));
                assert_eq!(args.config, MonitorConfig::new(250_000, 30, 500).unwrap());
                assert_eq!(args.evidence, Evidence::Bench);
                assert_eq!(args.format, LogFormat::Csv);
                assert_eq!(args.out.as_deref(), Some("run.csv"));
                assert!(args.yes);
            }
            other => panic!("expected monitor, got {other:?}"),
        }
    }

    #[test]
    fn monitor_refuses_what_it_cannot_do_and_never_ignores_a_flag() {
        for (line, wanted) in [
            ("monitor --transport j2534", "elm327 only"),
            ("monitor --transport usb", "j2534 or elm327"),
            ("monitor --driver x.dll", "unknown"),
            ("monitor --bitrate 400000", "bit rate"),
            ("monitor --seconds 0", "time limit"),
            ("monitor --frames 100001", "frame limit"),
            ("monitor --evidence car", "bench"),
            ("monitor --format pcap", "candump"),
            ("monitor --seconds 5 --seconds 6", "more than once"),
        ] {
            let failure = parse(&words(line)).expect_err(line);
            assert!(failure.is_usage(), "{line}");
            assert!(failure.to_string().contains(wanted), "{line}: {failure}");
        }
    }

    fn target(request_id: u32, response_id: u32) -> Target {
        Target {
            request_id,
            response_id,
        }
    }

    fn read_vin(line: &str) -> (ReadVinArgs, VinRead) {
        match parse(&words(line)) {
            Ok(Command::ReadVin { args, read }) => (args, read),
            other => panic!("expected a J2534 read-vin, got {other:?}"),
        }
    }

    fn elm327_read_vin(line: &str) -> (Elm327ReadVinArgs, VinRead) {
        match parse(&words(line)) {
            Ok(Command::Elm327ReadVin { args, read }) => (args, read),
            other => panic!("expected an ELM327 read-vin, got {other:?}"),
        }
    }

    /// SIMULATED (parsing only). Without `--method` the read is DID 0xF190, and `--yes` is read
    /// on its own, apart from the ECU.
    #[test]
    fn read_vin_defaults_to_the_did_method() {
        let (args, read) = read_vin(&format!("read-vin {DRIVER} {BUS} --ecu 7E0 --rx-offset 8"));
        assert_eq!(read, VinRead::Did(target(0x7E0, 0x7E8)));
        assert!(!args.yes);
        assert_eq!(args.driver.device, "OpenDIAG");
        let (with, read) = read_vin(&format!(
            "read-vin {DRIVER} {BUS} --ecu 7E0 --rx-ids 7E8 --method did --yes"
        ));
        assert_eq!(read, VinRead::Did(target(0x7E0, 0x7E8)));
        assert!(with.yes);
    }

    /// SIMULATED (parsing only). Every method parses on J2534.
    #[test]
    fn read_vin_parses_each_method_on_j2534() {
        let (_, obd) = read_vin(&format!(
            "read-vin {DRIVER} {BUS} --method obd --ecu 7E0 --rx-ids 7EA"
        ));
        assert_eq!(obd, VinRead::Obd(target(0x7E0, 0x7EA)));
        let (args, functional) = read_vin(&format!(
            "read-vin {DRIVER} {BUS} --method functional --yes"
        ));
        assert_eq!(functional, VinRead::Functional);
        assert!(args.yes);
    }

    /// SIMULATED (parsing only). The functional method parses on a 29-bit J2534 bus, and the
    /// usage no longer says it needs an 11-bit bus.
    #[test]
    fn read_vin_functional_parses_on_a_29_bit_bus() {
        let (args, read) = read_vin(&format!(
            "read-vin {DRIVER} --bus can29 --bitrate 500000 --method functional --yes"
        ));
        assert_eq!(read, VinRead::Functional);
        assert_eq!(args.bus.id_width, CanIdWidth::Bits29);
        let usage = USAGE.replace('\n', " ");
        assert!(
            usage.contains("on a 29-bit bus it sends to 0x18DB33F1"),
            "{usage}"
        );
        assert!(!usage.contains("it needs an 11-bit bus"), "{usage}");
    }

    /// SIMULATED (parsing only). Every method parses over ELM327, with an optional port.
    #[test]
    fn read_vin_parses_each_method_on_elm327() {
        let (args, read) = elm327_read_vin("read-vin --transport elm327 --ecu 7E0 --rx-ids 7E8");
        assert_eq!(read, VinRead::Did(target(0x7E0, 0x7E8)));
        assert_eq!(args.port, Elm327Args { port: None });
        let (args, read) = elm327_read_vin(
            "read-vin --transport elm327 --port COM5 --method obd --ecu 7E0 --rx-ids 7E8 --yes",
        );
        assert_eq!(read, VinRead::Obd(target(0x7E0, 0x7E8)));
        assert_eq!(args.port.port.as_deref(), Some("COM5"));
        assert!(args.yes);
        let (_, read) = elm327_read_vin("read-vin --transport elm327 --method functional");
        assert_eq!(read, VinRead::Functional);
    }

    /// SIMULATED (parsing only). A flag that does not fit the transport or the method is refused,
    /// never ignored.
    #[test]
    fn read_vin_refuses_what_does_not_fit() {
        for (line, wanted) in [
            // --ecu, and any reply ID, with the functional method.
            (
                format!("read-vin {DRIVER} {BUS} --method functional --ecu 7E0"),
                "--ecu",
            ),
            (
                format!("read-vin {DRIVER} {BUS} --method functional --rx-offset 8"),
                "--rx-offset",
            ),
            (
                "read-vin --transport elm327 --method functional --ecu 7E0".to_owned(),
                "--ecu",
            ),
            // --rx-offset over ELM327.
            (
                "read-vin --transport elm327 --ecu 7E0 --rx-offset 8".to_owned(),
                "--rx-offset",
            ),
            (
                "read-vin --transport elm327 --ecu 7E0".to_owned(),
                "--rx-ids",
            ),
            // The ECU is required for did and obd.
            (format!("read-vin {DRIVER} {BUS} --rx-offset 8"), "--ecu"),
            (
                format!("read-vin {DRIVER} {BUS} --method obd --rx-offset 8"),
                "--ecu",
            ),
            (
                "read-vin --transport elm327 --rx-ids 7E8".to_owned(),
                "--ecu",
            ),
            // An unknown method, and the flags of the other transport.
            (
                format!("read-vin {DRIVER} {BUS} --method all --ecu 7E0 --rx-offset 8"),
                "--method takes",
            ),
            (
                format!("read-vin {DRIVER} {BUS} --ecu 7E0 --rx-offset 8 --port COM5"),
                "--port",
            ),
            (
                "read-vin --transport elm327 --driver x.dll --ecu 7E0 --rx-ids 7E8".to_owned(),
                "--driver",
            ),
            (
                "read-vin --transport elm327 --bus can11 --ecu 7E0 --rx-ids 7E8".to_owned(),
                "--bus",
            ),
            // A 29-bit ID does not fit the ELM327 path.
            (
                "read-vin --transport elm327 --ecu 18DA10F1 --rx-ids 7E8".to_owned(),
                "wider than its ID width",
            ),
            // The J2534 bus is still required.
            (
                "read-vin --driver x.dll --device d --method functional".to_owned(),
                "--bus",
            ),
            (
                "read-vin --transport elm327 --yes --yes --method functional".to_owned(),
                "more than once",
            ),
        ] {
            let failure = parse(&words(&line)).expect_err(&line);
            assert!(failure.is_usage(), "{line}");
            assert!(failure.to_string().contains(wanted), "{line}: {failure}");
        }
    }

    /// SIMULATED (parsing only). `read-did` over ELM327 takes the port, one ECU with its reply ID
    /// and the DID, and refuses the J2534 flags and `--rx-offset`.
    #[test]
    fn read_did_parses_the_elm327_form() {
        let line =
            "read-did --transport elm327 --port COM5 --ecu 7E0 --rx-ids 7E8 --did F190 --yes";
        match parse(&words(line)).expect("read-did") {
            Command::Elm327ReadDid(args) => {
                assert_eq!(args.port.port.as_deref(), Some("COM5"));
                assert_eq!(args.target, target(0x7E0, 0x7E8));
                assert_eq!(args.did, 0xF190);
                assert!(args.yes);
            }
            other => panic!("expected an ELM327 read-did, got {other:?}"),
        }
        for (line, wanted) in [
            (
                "read-did --transport elm327 --ecu 7E0 --rx-offset 8 --did F190",
                "--rx-offset",
            ),
            (
                "read-did --transport elm327 --driver x.dll --ecu 7E0 --rx-ids 7E8 --did F190",
                "--driver",
            ),
            (
                "read-did --transport elm327 --ecu 7E0 --rx-ids 7E8",
                "--did",
            ),
            (
                "read-did --transport elm327 --rx-ids 7E8 --did F190",
                "--ecu",
            ),
            (
                "read-did --transport elm327 --ecu 7E0 --did F190",
                "--rx-ids",
            ),
        ] {
            let failure = parse(&words(line)).expect_err(line);
            assert!(failure.is_usage(), "{line}");
            assert!(failure.to_string().contains(wanted), "{line}: {failure}");
        }
        // The J2534 form is the one it was.
        assert!(matches!(
            parse(&words(&format!(
                "read-did {DRIVER} {BUS} --ecu 7E0 --rx-offset 8 --did F190"
            ))),
            Ok(Command::ReadDid(_))
        ));
    }

    /// SIMULATED (text only). The usage lists read-vin on both transports with all three
    /// methods, and read-did over ELM327.
    #[test]
    fn usage_documents_read_vin_and_the_elm327_read_did() {
        for text in [
            "opencardev read-did --transport elm327",
            "opencardev read-vin --driver",
            "opencardev read-vin --transport elm327 [--port <name>] [--method <did|obd>]",
            "--method functional",
            "--method did (the default)",
            "--method obd",
            "nowhere else",
        ] {
            assert!(
                USAGE.replace('\n', " ").contains(text),
                "USAGE lacks {text}"
            );
        }
    }

    #[test]
    fn usage_documents_the_monitor_rules() {
        for text in [
            "monitor",
            "never overwritten",
            "does not acknowledge",
            "Bench only",
            "OD-14",
        ] {
            assert!(
                USAGE.replace('\n', " ").contains(text),
                "USAGE lacks {text}"
            );
        }
    }
}
