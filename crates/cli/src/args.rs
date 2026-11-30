//! Command-line parsing. Std only: the grammar is a fixed set of flags.
//!
//! Targets are explicit. Nothing here adds an ECU to a list the user gave, and
//! `--yes` is a switch that is parsed separately from the target lists.

use std::collections::BTreeMap;

use opencardev_core::{Bus, CanIdWidth, CoreError, IsoTpAddressing};

use crate::error::Failure;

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

scan sends TesterPresent (0x3E 0x00) to each --ids ECU. read-did sends ReadDataByIdentifier
(0x22) to the one --ecu. Both print the bus, the ECU IDs and the action, then ask for
confirmation. --yes skips the question only. It never changes the target list.
--rx-offset is added to each request ID to give that ECU's response ID.
voltage reads battery voltage on pin 16 and sends nothing to an ECU.
--driver is the J2534 library to load (the i686 DLL on Windows, libopendiag.so on Linux).
--device is the device name passed to PassThruOpen. IDs are hex, with or without 0x.
With --driver, voltage, scan and read-did first read the driver's version strings. Only the
OpenDIAG driver reporting OpenDIAG firmware at protobuf wire 3 and J2534 API 05.00 is
identified. Any other driver is refused, with the reason and the strings it reported, before
any bus connect or pin 16 read. This includes voltage.
The OpenDIAG driver finds its adapter (the COM port, or the device path on Linux) in its own
opendiag.ini. To use another file, set OPENDIAG_DRIVER_CONFIG to its full path before running
opencardev. opencardev neither reads nor sets OPENDIAG_DRIVER_CONFIG.
adapters lists J2534 devices from the Windows registry and loads no driver.
--transport picks the adapter path: j2534 (the default) or elm327. scan and read-did take
j2534 only.
With --transport elm327, adapters lists the serial ports with USB ID 1209:D1A6 (OpenDIAG)
and their USB interface number, and opens no port. Interface 0 is the protocol port. Other
interfaces are not the protocol port, and the firmware console is one of them.
With --transport elm327, voltage opens --port (or the one OpenDIAG port on interface 0 when
--port is left out), requires ATI to answer ELM327, then runs the read-only queries ATI, AT@1,
ATDP, ATDPN and ATRV. It prints the raw ATRV reply and its conversion. ATRV is the adapter's
own reading, not a verdict on the vehicle battery. It writes nothing else.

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
}

/// Which adapter path a command takes (`--transport`). J2534 is the default, so a
/// command line written before the flag existed means what it always meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    J2534,
    Elm327,
}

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
        format!("raw CAN, {width}-bit IDs, {} bit/s", self.bitrate_bps)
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
        format!(
            "request 0x{:X}, reply 0x{:X}",
            self.request_id, self.response_id
        )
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadDidArgs {
    pub driver: DriverArgs,
    pub bus: BusArgs,
    pub target: Target,
    pub did: u16,
    pub yes: bool,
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
                ],
                &["--yes"],
            )?;
            let bus = bus_args(&options)?;
            let request = hex(options.required("--ecu")?, "--ecu")?;
            let mut targets = targets(&options, &[request], bus.id_width)?;
            let target = targets.remove(0);
            let did = hex(options.required("--did")?, "--did")?;
            let did = u16::try_from(did)
                .map_err(|_| usage("--did takes one 16-bit identifier, such as F190"))?;
            Ok(Command::ReadDid(ReadDidArgs {
                driver: driver_args(&options)?,
                bus,
                target,
                did,
                yes: options.has("--yes"),
            }))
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

/// Parses one hex number, with an optional `0x` prefix.
fn hex(text: &str, name: &str) -> Result<u32, Failure> {
    let trimmed = text.trim();
    let digits = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if digits.is_empty() {
        return Err(usage(format!("{name} needs a hex value")));
    }
    u32::from_str_radix(digits, 16).map_err(|_| usage(format!("{name} takes hex, not `{trimmed}`")))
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

    /// SIMULATED (parsing only). `scan` and `read-did` stay on J2534 in this slice (D5):
    /// `--transport` and `--port` are unknown options for them.
    #[test]
    fn scan_and_read_did_do_not_take_a_transport() {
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
        // The revision in the text is the one the identity check pins (D4).
        let wire = opencardev_transports::opendiag_fw::PROFILE_WIRE_REVISION;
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
}
