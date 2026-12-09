// SPDX-License-Identifier: GPL-3.0-only
//! The commands that reach an adapter. Each one takes the transport it is given,
//! so the logic runs against any `Transport` (AD-2). Tests pass a scripted one.
//!
//! Only read services are sent: TesterPresent (0x3E) and ReadDataByIdentifier (0x22).
//! The ISO-TP link runs on raw CAN frames, because the J2534 profile declares
//! ISO 15765 as adapter-framed (AD-8).
//!
//! The J2534 commands (`voltage`, `scan`, `read-did`) take an `IdentifiedTransport`,
//! built from the identity the driver's version strings earned (`opendiag_fw::open`).
//! The opener admits only an identified driver, so an unidentified one never reaches a
//! connect, a bus, or the pin 16 read (AD-7, D3).

use std::io::Write;

use opencardev_core::{
    Bus, BusKind, CanIdWidth, Capabilities, CoreError, Framing, Session, Transport,
};
use opencardev_elm327::{Elm327Link, check_terminal_command};
use opencardev_link::IsoTpLink;
use opencardev_present::{
    adapter_info_lines, decoded_pid_numbers, describe_did_line, describe_scan_summary,
    describe_tester_present, dtc_reply_lines, ecu_cards, find_ecus_lines, read_did_action,
    scan_action, scan_card_lines, terminal_reply_lines,
};
use opencardev_services::obd::{DtcList, functional_dtc_list, scan_current_data};
use opencardev_services::uds::TesterPresentReply as Reply;
use opencardev_services::{exchange::Timing, uds};
use opencardev_transports::elm327::{
    AdapterInfo, ByteStream, Elm327Transport, parse_battery_volts,
};
use opencardev_transports::j2534::{Api, J2534Transport};
use opencardev_transports::opendiag_fw::{Identification, profile_wire_text};

use crate::confirm::{Confirm, Plan, authorize, output_failure};
use crate::error::Failure;
use crate::request::{BusArgs, ReadDidArgs, ScanArgs, Target};

/// The identity gate for the J2534 commands (D3). An identified OpenDIAG firmware
/// passes. Anything else is refused with the reason the identity check gave, and
/// the version strings as the driver returned them.
///
/// The decision is the identity result itself, not the capability set and not a
/// match on any text: the empty set alone would let `voltage` through, because a
/// pin 16 read needs no declared bus. D3 applies the empty set to `voltage` too.
fn require_identified(identification: &Identification) -> Result<(), Failure> {
    let Err(reason) = &identification.identity else {
        return Ok(());
    };
    let version = &identification.version;
    Err(Failure::Unsupported(format!(
        "refused: the driver did not identify an OpenDIAG adapter ({reason}). \
         It reported firmware {:?}, DLL {:?}, API {:?}. Only the OpenDIAG driver with \
         OpenDIAG firmware at protobuf wire {} gets the OpenDIAG \
         profile, so voltage, scan and read-did are refused before any bus connect or pin \
         read.",
        version.firmware,
        version.dll,
        version.api,
        profile_wire_text()
    )))
}

/// A transport whose driver passed the identity gate (D3). The only way to build one is
/// `admit`, which runs `require_identified`, and every J2534 command takes this type, so
/// the gate runs once in the opener (`main::open_transport`) and no command can reach a
/// connect, a bus or the pin 16 read without it.
pub struct IdentifiedTransport<T> {
    transport: T,
}

impl<T> IdentifiedTransport<T> {
    /// Refuses an unidentified driver with the identity check's reason. Nothing has been
    /// sent to the transport yet.
    pub fn admit(transport: T, identification: &Identification) -> Result<Self, Failure> {
        require_identified(identification)?;
        Ok(Self { transport })
    }
}

/// Battery voltage on pin 16. The J2534 transport provides it. Tests use a fake.
pub trait BatteryVoltage {
    fn read_battery_mv(&mut self) -> Result<u32, CoreError>;
}

impl<A: Api> BatteryVoltage for J2534Transport<A> {
    fn read_battery_mv(&mut self) -> Result<u32, CoreError> {
        self.battery_voltage_mv()
    }
}

/// Reads and prints battery voltage. Sends nothing to an ECU, so it asks nothing.
///
/// An unidentified driver never gets here: it is refused when the transport is admitted
/// (D3), before the pin is read.
pub fn voltage<V: BatteryVoltage>(
    source: &mut IdentifiedTransport<V>,
    out: &mut dyn Write,
) -> Result<u32, Failure> {
    let millivolts = source.transport.read_battery_mv()?;
    writeln!(out, "Battery voltage (pin 16): {millivolts} mV").map_err(output_failure)?;
    Ok(millivolts)
}

/// The adapter's identity and its own voltage text. The ELM327 transport provides it.
/// Tests use a fake.
pub trait AdapterVoltage {
    /// The adapter's identity, with `battery_volts` holding the `ATRV` reply as received
    /// (`None` when the adapter gave no answer).
    fn read_identity(&mut self) -> Result<AdapterInfo, CoreError>;
}

impl<S: ByteStream> AdapterVoltage for Elm327Transport<S> {
    /// `identify` is the transport's one public read of `ATRV`. It runs the read-only
    /// queries `ATI`, `AT@1`, `ATDP`, `ATDPN` and `ATRV` and nothing else, and it does
    /// not open a bus connection.
    fn read_identity(&mut self) -> Result<AdapterInfo, CoreError> {
        self.identify()
    }
}

/// Reads the adapter's identity and `ATRV`, and prints the shared adapter-test lines
/// (`present::adapter_info_lines`): the identity, then the raw reply and its conversion. Sends nothing to an ECU, so it asks nothing. `adapter`
/// names the port and the `ATI` answer.
///
/// `ATRV` is what the adapter measures at its own supply pin. A bench read of `0.3V` is
/// not a battery reading, so this prints no verdict (no "OK", no "low"): the raw text
/// comes first, exactly as received, and the number is only that text converted.
pub fn elm327_voltage<V: AdapterVoltage>(
    source: &mut V,
    adapter: &str,
    out: &mut dyn Write,
) -> Result<f64, Failure> {
    let info = source.read_identity()?;
    let Some(raw) = info.battery_volts.clone() else {
        return Err(Failure::Operation(
            "the adapter gave no answer to ATRV".to_owned(),
        ));
    };
    write_adapter(adapter, &info, out)?;
    parse_battery_volts(&raw).ok_or_else(|| {
        Failure::Operation(format!("the ATRV reply {raw:?} is not a voltage in volts"))
    })
}

/// The adapter's heading and the shared adapter-test lines (`present::adapter_info_lines`).
fn write_adapter(adapter: &str, info: &AdapterInfo, out: &mut dyn Write) -> Result<(), Failure> {
    writeln!(out, "Adapter: {adapter}").map_err(output_failure)?;
    for line in adapter_info_lines(info) {
        writeln!(out, "{line}").map_err(output_failure)?;
    }
    Ok(())
}

/// Reads the adapter's identity and prints it with the shared adapter-test lines, without
/// requiring the `ATRV` reply to be a voltage: a reply that is not one is shown as it came.
/// Sends nothing to an ECU, so it asks nothing.
pub fn elm327_info<V: AdapterVoltage>(
    source: &mut V,
    adapter: &str,
    out: &mut dyn Write,
) -> Result<AdapterInfo, Failure> {
    let info = source.read_identity()?;
    write_adapter(adapter, &info, out)?;
    Ok(info)
}

/// Reads one DID through the ELM327 link over `stream`: the IDs are checked first, the adapter
/// is set up, then ReadDataByIdentifier is sent (`Elm327Link::initialise_and_read_did`, the same
/// call the Android app makes). Generic over the byte stream so a test can script the adapter.
pub fn read_did_on_stream<S: ByteStream>(
    stream: S,
    request_id: u32,
    response_id: u32,
    did: u16,
) -> Result<Vec<u8>, Failure> {
    Ok(Elm327Link::new(stream).initialise_and_read_did(request_id, response_id, did)?)
}

/// Reads one DTC list from every ECU that answers, over an ELM327 stream, and returns the result
/// lines. Read-only: modes 03, 07 and 0A only. The setup and the `ATI` identity check run first,
/// as for every ELM327 request.
pub fn dtc_lines_on_stream<S: ByteStream>(
    stream: S,
    list: DtcList,
) -> Result<Vec<String>, Failure> {
    let mut link = Elm327Link::new(stream);
    link.initialise()?;
    let replies = functional_dtc_list(&mut link, Timing::default(), list)?;
    Ok(dtc_reply_lines(&replies, crate::locale::output_locale()))
}

/// Reads the current data (mode 01) from every ECU that answers over an ELM327 stream and returns
/// the result lines: the supported-PID list and the decoded values of each ECU, and what failed.
/// Read-only. The setup and the `ATI` identity check run first.
pub fn current_data_lines_on_stream<S: ByteStream>(stream: S) -> Result<Vec<String>, Failure> {
    let mut link = Elm327Link::new(stream);
    link.initialise()?;
    let scan = scan_current_data(&mut link, Timing::default(), decoded_pid_numbers())?;
    Ok(scan_card_lines(&ecu_cards(
        &scan,
        crate::locale::output_locale(),
    )))
}

/// Checks each `(request, response)` candidate with TesterPresent over an ELM327 stream and
/// returns one line per candidate and the summary (`Elm327Link::find_ecus`). Read-only.
pub fn find_ecus_lines_on_stream<S: ByteStream>(
    stream: S,
    candidates: &[(u32, u32)],
) -> Result<Vec<String>, Failure> {
    let probes = Elm327Link::new(stream).find_ecus(candidates)?;
    Ok(find_ecus_lines(&probes, crate::locale::output_locale()))
}

/// Sends one terminal command over an ELM327 stream and returns the reply lines. The command is
/// checked against the shared read-only allow-list first (a refusal is a usage failure with the
/// list's sentence, before the stream is touched), and the link only takes a command that passed.
pub fn terminal_on_stream<S: ByteStream>(stream: S, command: &str) -> Result<Vec<String>, Failure> {
    let checked = check_terminal_command(command).map_err(Failure::Usage)?;
    let lines = Elm327Link::new(stream).terminal_command(&checked)?;
    Ok(terminal_reply_lines(&lines))
}

/// The result lines of a scan: one per ECU, then the summary. The CLI prints these and so does
/// the desktop GUI.
pub fn scan_result_lines(results: &[ScanResult]) -> Vec<String> {
    let mut lines: Vec<String> = results
        .iter()
        .map(|result| {
            describe_tester_present(
                result.target.request_id,
                result.target.response_id,
                result.reply,
            )
        })
        .collect();
    let answered = results.iter().filter(|result| result.responded()).count();
    lines.push(describe_scan_summary(answered, results.len()));
    lines
}

/// What the J2534 driver reported about itself, one line each: the DLL, the firmware, the API,
/// and the identity result. The same words for every frontend.
pub fn j2534_info_lines(identification: &Identification) -> Vec<String> {
    let version = &identification.version;
    let identity = match &identification.identity {
        Ok(identity) => format!(
            "OpenDIAG firmware {} at protobuf wire {}",
            identity.firmware, identity.wire
        ),
        Err(reason) => format!("not identified as OpenDIAG firmware ({reason})"),
    };
    vec![
        format!("Driver DLL: {}", version.dll),
        format!("Firmware: {}", version.firmware),
        format!("API: {}", version.api),
        format!("Identity: {identity}"),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanResult {
    pub target: Target,
    pub reply: Reply,
}

impl ScanResult {
    pub fn responded(&self) -> bool {
        self.reply.responded()
    }
}

/// The checks every bus command makes before it plans or connects: the raw-frame and
/// capability checks. They run in `plan_*` (so a refused bus is refused before the question)
/// and again in `execute_*` (so a plan made earlier is never run on a transport that has
/// since changed). The identity gate has already run: an `IdentifiedTransport` exists only
/// after it.
fn preflight<T: Transport>(transport: &T, bus_args: &BusArgs) -> Result<Bus, Failure> {
    let bus = bus_args.bus();
    require_raw_frames(transport.capabilities())?;
    transport.capabilities().check(&bus)?;
    Ok(bus)
}

/// Runs the pre-flight checks and describes what a scan would send. Connects nothing and
/// sends nothing, so a caller may show the plan and drop the transport.
pub fn plan_scan<T: Transport>(
    transport: &IdentifiedTransport<T>,
    args: &ScanArgs,
) -> Result<Plan, Failure> {
    preflight(&transport.transport, &args.bus)?;
    Ok(Plan {
        device: args.driver.device.clone(),
        bus: args.bus.describe(),
        ecus: args
            .targets
            .iter()
            .map(|target| target.describe())
            .collect(),
        action: scan_action(),
    })
}

/// Runs the pre-flight checks and describes what a DID read would send. Connects nothing
/// and sends nothing.
pub fn plan_read_did<T: Transport>(
    transport: &IdentifiedTransport<T>,
    args: &ReadDidArgs,
) -> Result<Plan, Failure> {
    preflight(&transport.transport, &args.bus)?;
    Ok(Plan {
        device: args.driver.device.clone(),
        bus: args.bus.describe(),
        ecus: vec![args.target.describe()],
        action: read_did_action(args.did),
    })
}

/// Opens the session for a command whose plan was confirmed, after the pre-flight checks.
fn open_session<T: Transport>(
    transport: IdentifiedTransport<T>,
    bus_args: &BusArgs,
) -> Result<Session<T>, Failure> {
    let transport = transport.transport;
    let bus = preflight(&transport, bus_args)?;
    Ok(Session::open(transport, bus)?)
}

/// Prints the plan and asks (or, with `--yes`, only prints). A decline returns before the
/// session opens, so it connects nothing and sends nothing.
fn confirm_plan(
    plan: &Plan,
    yes: bool,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    if authorize(plan, yes, confirm, out)? {
        Ok(())
    } else {
        Err(Failure::Declined)
    }
}

/// Sends TesterPresent to each explicit ECU in `args.targets`, in order, and returns what
/// each did. The caller has confirmed the plan (`plan_scan`). A transport failure stops the
/// scan; an ECU that does not answer is a result.
pub fn execute_scan<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ScanArgs,
    timing: Timing,
) -> Result<Vec<ScanResult>, Failure> {
    let mut session = open_session(transport, &args.bus)?;
    let mut results = Vec::with_capacity(args.targets.len());
    for &target in &args.targets {
        let reply = tester_present_once(&mut session, args.bus.id_width, target, timing)?;
        results.push(ScanResult { target, reply });
    }
    Ok(results)
}

/// Reads one data identifier from one ECU and returns the bytes after the DID echo. The
/// caller has confirmed the plan (`plan_read_did`).
pub fn execute_read_did<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ReadDidArgs,
    timing: Timing,
) -> Result<Vec<u8>, Failure> {
    let mut session = open_session(transport, &args.bus)?;
    let transport = session.transport_mut()?;
    let mut link = IsoTpLink::new(transport, args.target.addressing(args.bus.id_width))?;
    Ok(uds::read_data_by_identifier(&mut link, timing, args.did)?)
}

/// Sends TesterPresent to each explicit ECU in `args.targets`, in order, and prints the
/// result: the plan and the confirmation (`plan_scan`, `confirm_plan`), then `execute_scan`.
///
/// The confirmation comes before the session opens, so a declined scan connects
/// nothing and sends nothing. A transport failure stops the scan. An unidentified
/// driver was refused when the transport was admitted, before the plan is printed (D3).
pub fn scan<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ScanArgs,
    timing: Timing,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<Vec<ScanResult>, Failure> {
    confirm_plan(&plan_scan(&transport, args)?, args.yes, confirm, out)?;
    let results = execute_scan(transport, args, timing)?;

    for line in scan_result_lines(&results) {
        writeln!(out, "{line}").map_err(output_failure)?;
    }
    Ok(results)
}

/// Reads one data identifier from one ECU and prints its bytes: the plan and the
/// confirmation (`plan_read_did`, `confirm_plan`), then `execute_read_did`. An unidentified
/// driver was refused when the transport was admitted, before the plan is printed (D3).
pub fn read_did<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ReadDidArgs,
    timing: Timing,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<Vec<u8>, Failure> {
    confirm_plan(&plan_read_did(&transport, args)?, args.yes, confirm, out)?;
    let data = execute_read_did(transport, args, timing)?;

    writeln!(
        out,
        "{}",
        describe_did_line(
            args.did,
            args.target.request_id,
            args.target.response_id,
            &data
        )
    )
    .map_err(output_failure)?;
    Ok(data)
}

/// One TesterPresent exchange with one ECU. Only transport-level failures leave
/// this function as errors. An ECU that does not answer is a result, not an error.
fn tester_present_once<T: Transport>(
    session: &mut Session<T>,
    id_width: CanIdWidth,
    target: Target,
    timing: Timing,
) -> Result<Reply, Failure> {
    let transport = session.transport_mut()?;
    let mut link = IsoTpLink::new(transport, target.addressing(id_width))?;
    Ok(uds::tester_present_reply(&mut link, timing)?)
}

/// The ISO-TP link needs a transport that leaves ISO-TP framing to the core.
fn require_raw_frames(capabilities: &Capabilities) -> Result<(), Failure> {
    let raw = capabilities
        .buses
        .iter()
        .find(|bus| bus.kind == BusKind::RawCan);
    match raw {
        Some(bus) if bus.framing == Framing::RawFrames => Ok(()),
        _ => Err(Failure::Unsupported(
            "the driver does not declare raw CAN frames, so the ISO-TP link cannot run on it"
                .to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use opencardev_core::{
        BitRates, Bus, BusCapability, CanIdWidth, Capabilities, Frame, Framing, Transport,
    };

    use opencardev_transports::j2534::Version;
    use opencardev_transports::opendiag_fw::{OpenDiagIdentity, Unidentified};

    use super::*;
    use crate::request::{BusArgs, DriverArgs};

    /// Short waits, so a silent ECU costs milliseconds and not a second.
    const FAST: Timing = Timing {
        p2: Duration::from_millis(5),
        p2_star: Duration::from_millis(5),
        max_pending: 0,
    };

    /// Answers the Confirm question from a fixed value and counts the questions.
    struct Answer {
        yes: bool,
        asked: u32,
    }

    impl Answer {
        fn new(yes: bool) -> Self {
            Self { yes, asked: 0 }
        }
    }

    impl Confirm for Answer {
        fn confirm(&mut self) -> bool {
            self.asked += 1;
            self.yes
        }
    }

    #[derive(Default)]
    struct Log {
        connects: Vec<Bus>,
        disconnects: u32,
        /// Every frame the transport was asked to send, with its 4-byte CAN ID.
        sent: Vec<Vec<u8>>,
    }

    /// One ECU on the scripted bus. It answers requests sent to its request ID
    /// with `answer` (a complete message) on `reply_id`.
    struct Ecu {
        reply_id: u32,
        answer: Vec<u8>,
    }

    /// A raw CAN transport with scripted ECUs. Requests with no ECU are not answered.
    struct ScriptedBus {
        log: Rc<RefCell<Log>>,
        capabilities: Capabilities,
        ecus: HashMap<u32, Ecu>,
        inbox: VecDeque<Frame>,
    }

    impl ScriptedBus {
        fn new(log: Rc<RefCell<Log>>, ecus: Vec<(u32, Ecu)>) -> Self {
            Self {
                log,
                capabilities: raw_can_profile(),
                ecus: ecus.into_iter().collect(),
                inbox: VecDeque::new(),
            }
        }
    }

    impl Ecu {
        fn new(reply_id: u32, answer: &[u8]) -> Self {
            Self {
                reply_id,
                answer: answer.to_vec(),
            }
        }
    }

    fn raw_can_profile() -> Capabilities {
        Capabilities {
            buses: vec![BusCapability {
                kind: BusKind::RawCan,
                framing: Framing::RawFrames,
                bitrates: BitRates::Fixed(&[500_000]),
            }],
            pin_control: false,
            programming_voltage: false,
        }
    }

    /// Wraps one message in a single ISO-TP frame behind its 4-byte CAN ID.
    fn single_frame(can_id: u32, message: &[u8]) -> Vec<u8> {
        let mut bytes = can_id.to_be_bytes().to_vec();
        bytes.push(message.len() as u8);
        bytes.extend_from_slice(message);
        bytes.resize(4 + 8, 0);
        bytes
    }

    impl Transport for ScriptedBus {
        fn capabilities(&self) -> &Capabilities {
            &self.capabilities
        }

        fn connect(&mut self, bus: &Bus) -> Result<(), CoreError> {
            self.log.borrow_mut().connects.push(*bus);
            Ok(())
        }

        fn disconnect(&mut self) {
            self.log.borrow_mut().disconnects += 1;
        }

        fn send(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
            self.log.borrow_mut().sent.push(bytes.to_vec());
            let request_id = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if let Some(ecu) = self.ecus.get(&request_id) {
                let frame = single_frame(ecu.reply_id, &ecu.answer);
                self.inbox.push_back(Frame {
                    timestamp_ms: 0,
                    bytes: frame,
                    echo: false,
                    error_indication: false,
                    buffer_overflow: false,
                    padding_error: false,
                });
            }
            Ok(())
        }

        fn receive(&mut self, _timeout: Duration) -> Result<Option<Frame>, CoreError> {
            Ok(self.inbox.pop_front())
        }
    }

    /// The identity `opendiag_fw::open` returns for the driver's firmware peer text
    /// (`"OpenDIAG host-test; protobuf wire 3; J2534 05.00 subset"`).
    fn identified() -> Identification {
        Identification {
            version: Version {
                firmware: "OpenDIAG host-test; protobuf wire 3; J2534 05.00 subset".to_owned(),
                dll: "OpenDIAG v1.0.5".to_owned(),
                api: "05.00".to_owned(),
            },
            identity: Ok(OpenDiagIdentity {
                firmware: "host-test".to_owned(),
                wire: 3,
                dll: "v1.0.5".to_owned(),
            }),
        }
    }

    /// The identity `opendiag_fw::open` returns for the driver's mock peer text,
    /// which names OpenDIAG but carries no wire revision.
    fn mock_peer() -> Identification {
        Identification {
            version: Version {
                firmware: "OpenDIAG deterministic test peer".to_owned(),
                dll: "OpenDIAG v1.0.5".to_owned(),
                api: "05.00".to_owned(),
            },
            identity: Err(Unidentified::NoWireRevision),
        }
    }

    /// Unidentified results for several reasons, each with the strings that give it.
    fn unidentified() -> Vec<Identification> {
        let third_party = Identification {
            version: Version {
                firmware: "OBDLink MX+ 5.6.19".to_owned(),
                dll: "Tactrix OpenPort 2.0".to_owned(),
                api: "05.00".to_owned(),
            },
            identity: Err(Unidentified::DriverNotOpenDiag),
        };
        let wire_4 = Identification {
            version: Version {
                firmware: "OpenDIAG v1.1.0; protobuf wire 4; J2534 05.00 subset".to_owned(),
                dll: "OpenDIAG v1.1.0".to_owned(),
                api: "05.00".to_owned(),
            },
            identity: Err(Unidentified::WireRevision { found: 4 }),
        };
        vec![mock_peer(), third_party, wire_4]
    }

    /// The refusal text names the identity check's own reason.
    fn assert_refused_for(failure: &Failure, identification: &Identification) {
        let Err(reason) = &identification.identity else {
            panic!("the case must be unidentified");
        };
        assert!(matches!(failure, Failure::Unsupported(_)), "{failure:?}");
        assert_eq!(failure.exit_code(), 1);
        let text = failure.to_string();
        assert!(text.contains(&reason.to_string()), "{text}");
        assert!(text.contains(&identification.version.firmware), "{text}");
    }

    /// Passes the identity gate the way `open_transport` does for an identified driver.
    fn admitted<T>(transport: T) -> IdentifiedTransport<T> {
        IdentifiedTransport::admit(transport, &identified()).expect("identified")
    }

    fn driver() -> DriverArgs {
        DriverArgs {
            driver: "C:/drivers/opendiag32.dll".to_owned(),
            device: "OpenDIAG".to_owned(),
        }
    }

    fn bus() -> BusArgs {
        BusArgs {
            id_width: CanIdWidth::Bits11,
            bitrate_bps: 500_000,
        }
    }

    fn target(request_id: u32, response_id: u32) -> Target {
        Target {
            request_id,
            response_id,
        }
    }

    fn scan_args(targets: Vec<Target>, yes: bool) -> ScanArgs {
        ScanArgs {
            driver: driver(),
            bus: bus(),
            targets,
            yes,
        }
    }

    fn sent_frames(log: &Rc<RefCell<Log>>) -> Vec<Vec<u8>> {
        log.borrow().sent.clone()
    }

    /// Three targets: 7E0 answers on 7E8, 7E1 is silent, 7E2 answers on 7EA with a refusal.
    fn three_ecus() -> Vec<(u32, Ecu)> {
        vec![
            (0x7E0, Ecu::new(0x7E8, &[0x7E, 0x00])),
            (0x7E2, Ecu::new(0x7EA, &[0x7F, 0x3E, 0x12])),
        ]
    }

    #[test]
    fn scan_reports_only_the_ids_that_answered_and_their_response_ids() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());
        let args = scan_args(
            vec![
                target(0x7E0, 0x7E8),
                target(0x7E1, 0x7E9),
                target(0x7E2, 0x7EA),
            ],
            true,
        );
        let mut answer = Answer::new(false);
        let mut out: Vec<u8> = Vec::new();

        let results = scan(admitted(transport), &args, FAST, &mut answer, &mut out).expect("scan");

        let answered: Vec<(u32, u32)> = results
            .iter()
            .filter(|result| result.responded())
            .map(|result| (result.target.request_id, result.target.response_id))
            .collect();
        assert_eq!(answered, vec![(0x7E0, 0x7E8), (0x7E2, 0x7EA)]);
        assert_eq!(results[1].reply, Reply::Silent);
        assert_eq!(results[2].reply, Reply::Refused(0x12));

        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.contains("request 0x7E0: answered at response 0x7E8"),
            "{text}"
        );
        assert!(text.contains("request 0x7E1: no reply"), "{text}");
        assert!(text.contains("2 of 3 ECUs answered."), "{text}");
    }

    #[test]
    fn scan_sends_tester_present_to_each_listed_id_in_order_and_nothing_else() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());
        let args = scan_args(vec![target(0x7E2, 0x7EA), target(0x7E0, 0x7E8)], true);
        let mut answer = Answer::new(false);

        scan(
            admitted(transport),
            &args,
            FAST,
            &mut answer,
            &mut Vec::<u8>::new(),
        )
        .expect("scan");

        let sent = sent_frames(&log);
        assert_eq!(sent.len(), 2);
        assert_eq!(&sent[0][..8], &[0, 0, 0x07, 0xE2, 0x02, 0x3E, 0x00, 0x00]);
        assert_eq!(&sent[1][..8], &[0, 0, 0x07, 0xE0, 0x02, 0x3E, 0x00, 0x00]);
    }

    #[test]
    fn scan_refuses_when_the_user_declines_and_sends_nothing() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());
        let args = scan_args(vec![target(0x7E0, 0x7E8)], false);
        let mut answer = Answer::new(false);
        let mut out: Vec<u8> = Vec::new();

        let result = scan(admitted(transport), &args, FAST, &mut answer, &mut out);

        assert_eq!(result.expect_err("declined"), Failure::Declined);
        assert_eq!(answer.asked, 1);
        assert!(sent_frames(&log).is_empty());
        assert!(
            log.borrow().connects.is_empty(),
            "a declined scan must not connect"
        );
        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.contains("request 0x7E0, reply 0x7E8"),
            "plan not printed: {text}"
        );
    }

    #[test]
    fn scan_with_yes_does_not_ask_and_runs_against_the_same_targets() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());
        let args = scan_args(vec![target(0x7E0, 0x7E8)], true);
        let mut answer = Answer::new(false);

        let results = scan(
            admitted(transport),
            &args,
            FAST,
            &mut answer,
            &mut Vec::<u8>::new(),
        )
        .expect("scan");

        assert_eq!(answer.asked, 0);
        assert_eq!(results.len(), 1);
        assert_eq!(sent_frames(&log).len(), 1);
    }

    #[test]
    fn scan_opens_one_session_and_releases_it_once() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());
        let args = scan_args(vec![target(0x7E0, 0x7E8), target(0x7E1, 0x7E9)], true);

        scan(
            admitted(transport),
            &args,
            FAST,
            &mut Answer::new(false),
            &mut Vec::<u8>::new(),
        )
        .expect("scan");

        assert_eq!(log.borrow().connects.len(), 1);
        assert_eq!(log.borrow().disconnects, 1);
    }

    #[test]
    fn scan_refuses_a_bus_the_driver_does_not_declare_before_asking() {
        let log = Rc::new(RefCell::new(Log::default()));
        let mut transport = ScriptedBus::new(Rc::clone(&log), three_ecus());
        transport.capabilities = Capabilities::most_restrictive();
        let args = scan_args(vec![target(0x7E0, 0x7E8)], false);
        let mut answer = Answer::new(true);

        let result = scan(
            admitted(transport),
            &args,
            FAST,
            &mut answer,
            &mut Vec::<u8>::new(),
        );

        let failure = result.expect_err("unsupported");
        assert!(matches!(failure, Failure::Unsupported(_)), "{failure:?}");
        assert_eq!(answer.asked, 0, "refused before the question");
        assert!(log.borrow().connects.is_empty());
    }

    #[test]
    fn scan_refuses_a_bit_rate_the_driver_does_not_declare_before_asking() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());
        let mut args = scan_args(vec![target(0x7E0, 0x7E8)], false);
        args.bus.bitrate_bps = 250_000;
        let mut answer = Answer::new(true);

        let result = scan(
            admitted(transport),
            &args,
            FAST,
            &mut answer,
            &mut Vec::<u8>::new(),
        );

        assert_eq!(
            result.expect_err("bit rate"),
            Failure::Operation("not supported: bit rate".to_owned())
        );
        assert_eq!(answer.asked, 0);
        assert!(log.borrow().connects.is_empty());
    }

    #[test]
    fn read_did_sends_the_expected_request_bytes() {
        let log = Rc::new(RefCell::new(Log::default()));
        let answer = [0x62, 0xF1, 0x90, 0x41, 0x42, 0x43, 0x44];
        let transport = ScriptedBus::new(Rc::clone(&log), vec![(0x7E0, Ecu::new(0x7E8, &answer))]);
        let args = ReadDidArgs {
            driver: driver(),
            bus: bus(),
            target: target(0x7E0, 0x7E8),
            did: 0xF190,
            yes: true,
        };

        let data = read_did(
            admitted(transport),
            &args,
            FAST,
            &mut Answer::new(false),
            &mut Vec::<u8>::new(),
        )
        .expect("read-did");

        assert_eq!(data, vec![0x41, 0x42, 0x43, 0x44]);
        let sent = sent_frames(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            &sent[0][..12],
            &[
                0x00, 0x00, 0x07, 0xE0, 0x03, 0x22, 0xF1, 0x90, 0x00, 0x00, 0x00, 0x00
            ]
        );
    }

    #[test]
    fn read_did_declined_sends_nothing() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = ScriptedBus::new(Rc::clone(&log), Vec::new());
        let args = ReadDidArgs {
            driver: driver(),
            bus: bus(),
            target: target(0x7E0, 0x7E8),
            did: 0xF190,
            yes: false,
        };
        let mut answer = Answer::new(false);
        let mut out: Vec<u8> = Vec::new();

        let result = read_did(admitted(transport), &args, FAST, &mut answer, &mut out);

        assert_eq!(result.expect_err("declined"), Failure::Declined);
        assert!(sent_frames(&log).is_empty());
        assert!(log.borrow().connects.is_empty());
        let text = String::from_utf8(out).expect("utf-8");
        assert!(text.contains("ReadDataByIdentifier (0x22 F190)"), "{text}");
    }

    /// SIMULATED. A plan is made from the transport's declared capabilities alone: nothing is
    /// connected and nothing is sent, so the transport can be dropped between the plan and
    /// the run. The plan text is the one the CLI prints.
    #[test]
    fn a_plan_connects_and_sends_nothing() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = admitted(ScriptedBus::new(Rc::clone(&log), Vec::new()));
        let args = ReadDidArgs {
            driver: driver(),
            bus: bus(),
            target: target(0x7E0, 0x7E8),
            did: 0xF190,
            yes: false,
        };

        let plan = plan_read_did(&transport, &args).expect("plan");

        assert_eq!(plan.device, "OpenDIAG");
        assert_eq!(plan.ecus, ["request 0x7E0, reply 0x7E8"]);
        assert_eq!(plan.action, read_did_action(0xF190));
        assert!(log.borrow().connects.is_empty());
        assert!(sent_frames(&log).is_empty());

        let scan_plan = plan_scan(&transport, &scan_args(vec![target(0x7E0, 0x7E8)], false))
            .expect("scan plan");
        assert_eq!(scan_plan.action, scan_action());
        assert!(log.borrow().connects.is_empty());
    }

    /// SIMULATED. A plan for a bus the driver does not declare is refused at plan time, so the
    /// user is never asked to confirm something that cannot run.
    #[test]
    fn a_plan_for_an_undeclared_bus_is_refused() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = admitted(ScriptedBus::new(Rc::clone(&log), Vec::new()));
        let mut args = scan_args(vec![target(0x7E0, 0x7E8)], false);
        args.bus.bitrate_bps = 250_000;

        assert!(matches!(
            plan_scan(&transport, &args),
            Err(Failure::Operation(_))
        ));
        assert!(log.borrow().connects.is_empty());
    }

    /// SIMULATED. The run re-checks what the plan checked, on whatever transport it is given:
    /// a transport that no longer declares the bus is refused before it connects or sends.
    #[test]
    fn a_run_checks_the_transport_again_before_it_connects() {
        let log = Rc::new(RefCell::new(Log::default()));
        let mut bus_changed = ScriptedBus::new(Rc::clone(&log), Vec::new());
        bus_changed.capabilities = Capabilities {
            buses: Vec::new(),
            pin_control: false,
            programming_voltage: false,
        };
        let args = ReadDidArgs {
            driver: driver(),
            bus: bus(),
            target: target(0x7E0, 0x7E8),
            did: 0xF190,
            yes: true,
        };

        let result = execute_read_did(admitted(bus_changed), &args, FAST);

        assert!(matches!(result, Err(Failure::Unsupported(_))), "{result:?}");
        assert!(log.borrow().connects.is_empty());
        assert!(sent_frames(&log).is_empty());
    }

    /// SIMULATED. The run alone, with no prompt and no output, is what the GUI calls after its
    /// own confirmation: it connects once, sends the DID request and returns the bytes.
    #[test]
    fn execute_read_did_returns_the_bytes_without_printing_or_asking() {
        let log = Rc::new(RefCell::new(Log::default()));
        let answer = [0x62, 0xF1, 0x90, 0x41];
        let transport = ScriptedBus::new(Rc::clone(&log), vec![(0x7E0, Ecu::new(0x7E8, &answer))]);
        let args = ReadDidArgs {
            driver: driver(),
            bus: bus(),
            target: target(0x7E0, 0x7E8),
            did: 0xF190,
            yes: false,
        };

        let data = execute_read_did(admitted(transport), &args, FAST).expect("run");

        assert_eq!(data, vec![0x41]);
        assert_eq!(log.borrow().connects.len(), 1);
        assert_eq!(sent_frames(&log).len(), 1);
    }

    /// SIMULATED (scripted transport, constructed identity results; no driver). The
    /// opener's gate: an unidentified driver is refused by `admit`, before any command
    /// code exists to run, so no plan is printed, no question asked, nothing connected
    /// and no frame sent. The scripted bus declares raw CAN at 500 kbit/s, so the
    /// capability check alone would have let it through: the refusal comes from the
    /// identity result. The refused transport is dropped, never handed to a command.
    #[test]
    fn the_opener_refuses_an_unidentified_driver_before_any_command_runs() {
        for identification in unidentified() {
            let log = Rc::new(RefCell::new(Log::default()));
            let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());

            let refused = IdentifiedTransport::admit(transport, &identification);

            assert_refused_for(&refused.err().expect("unidentified"), &identification);
            assert_eq!(log.borrow().connects.len(), 0, "no connect");
            assert!(sent_frames(&log).is_empty());
        }
    }

    /// SIMULATED. An identified driver is admitted, and admitting connects nothing.
    #[test]
    fn admit_passes_an_identified_driver() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());

        assert!(IdentifiedTransport::admit(transport, &identified()).is_ok());
        assert!(log.borrow().connects.is_empty(), "admit connects nothing");
    }

    /// SIMULATED (constructed identity results). The full refusal text for the
    /// driver's mock peer: the identity check's reason and the strings as read.
    #[test]
    fn the_refusal_names_the_reason_and_the_version_strings() {
        assert_eq!(
            require_identified(&mock_peer()),
            Err(Failure::Unsupported(
                "refused: the driver did not identify an OpenDIAG adapter (the firmware \
                 reports no protobuf wire revision). It reported firmware \"OpenDIAG \
                 deterministic test peer\", DLL \"OpenDIAG v1.0.5\", API \"05.00\". Only the \
                 OpenDIAG driver with OpenDIAG firmware at protobuf wire 3 or 4 gets the OpenDIAG \
                 profile, so voltage, scan and read-did are refused before any bus connect \
                 or pin read."
                    .to_owned()
            ))
        );
        assert_eq!(require_identified(&identified()), Ok(()));
    }

    /// SIMULATED (scripted transport). An identified driver keeps today's behaviour:
    /// the scan connects once, sends TesterPresent and reports the answer.
    #[test]
    fn scan_runs_as_before_for_an_identified_driver() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());
        let args = scan_args(vec![target(0x7E0, 0x7E8)], true);
        let mut out: Vec<u8> = Vec::new();

        let results = scan(
            admitted(transport),
            &args,
            FAST,
            &mut Answer::new(false),
            &mut out,
        )
        .expect("scan");

        assert_eq!(results[0].reply, Reply::Answered);
        assert_eq!(log.borrow().connects.len(), 1);
        assert_eq!(sent_frames(&log).len(), 1);
    }

    /// Counts pin 16 reads, so a refusal can be shown to come before the read.
    struct CountingVoltage {
        reads: u32,
    }

    impl BatteryVoltage for CountingVoltage {
        fn read_battery_mv(&mut self) -> Result<u32, CoreError> {
            self.reads += 1;
            Ok(12_600)
        }
    }

    /// SIMULATED (fake pin read, constructed identity results). D3: the empty set
    /// applies to voltage too, so an unidentified driver is refused and the pin is
    /// never read. An identified one reads it once.
    #[test]
    fn voltage_refuses_an_unidentified_driver_before_the_pin_read() {
        for identification in unidentified() {
            let failure = IdentifiedTransport::admit(CountingVoltage { reads: 0 }, &identification)
                .err()
                .expect("refused");

            assert_refused_for(&failure, &identification);
        }

        let mut source = admitted(CountingVoltage { reads: 0 });
        let read = voltage(&mut source, &mut Vec::<u8>::new());
        assert_eq!(read, Ok(12_600));
        assert_eq!(source.transport.reads, 1);
    }

    struct FakeVoltage(Result<u32, CoreError>);

    impl BatteryVoltage for FakeVoltage {
        fn read_battery_mv(&mut self) -> Result<u32, CoreError> {
            self.0.clone()
        }
    }

    #[test]
    fn voltage_prints_the_pin_16_reading() {
        let mut source = admitted(FakeVoltage(Ok(12_600)));
        let mut out: Vec<u8> = Vec::new();

        assert_eq!(voltage(&mut source, &mut out), Ok(12_600));
        let text = String::from_utf8(out).expect("utf-8");
        assert_eq!(text, "Battery voltage (pin 16): 12600 mV\n");
    }

    #[test]
    fn voltage_reports_a_transport_failure() {
        let mut source = admitted(FakeVoltage(Err(CoreError::Timeout)));
        let failure = voltage(&mut source, &mut Vec::<u8>::new()).expect_err("timeout");
        assert_eq!(
            failure,
            Failure::Operation(
                "timed out waiting for a reply. Next: check the connection, then run Test adapter"
                    .to_owned()
            )
        );
    }

    struct FakeAtrv(Result<Option<String>, CoreError>);

    impl AdapterVoltage for FakeAtrv {
        fn read_identity(&mut self) -> Result<AdapterInfo, CoreError> {
            Ok(AdapterInfo {
                version: "ELM327 v2.3".to_owned(),
                device_description: Some("OpenDIAG".to_owned()),
                protocol: Some("AUTO".to_owned()),
                protocol_number: Some("0".to_owned()),
                battery_volts: self.0.clone()?,
            })
        }
    }

    fn atrv(reply: &str) -> FakeAtrv {
        FakeAtrv(Ok(Some(reply.to_owned())))
    }

    /// SIMULATED (a fake reply; no adapter). The raw reply is printed as received and
    /// then converted, and the output carries no judgement about the battery.
    #[test]
    fn elm327_voltage_prints_the_raw_reply_and_the_conversion() {
        let mut out: Vec<u8> = Vec::new();

        let volts = elm327_voltage(&mut atrv("12.6V"), "COM5 (ELM327 v2.3)", &mut out);

        assert_eq!(volts, Ok(12.6));
        let text = String::from_utf8(out).expect("utf-8");
        assert_eq!(
            text,
            "Adapter: COM5 (ELM327 v2.3)\n\
             Version: ELM327 v2.3\n\
             Device: OpenDIAG\n\
             Protocol (mode): AUTO\n\
             Protocol number: 0\n\
             Adapter voltage (ATRV): \"12.6V\", read as 12.6 V\n"
        );
    }

    /// SIMULATED. The plan's 0.3 V bench value is printed as read, with no verdict word.
    #[test]
    fn elm327_voltage_makes_no_battery_judgement() {
        let mut out: Vec<u8> = Vec::new();

        assert_eq!(elm327_voltage(&mut atrv("0.3V"), "COM5", &mut out), Ok(0.3));

        let text = String::from_utf8(out).expect("utf-8").to_lowercase();
        assert!(text.contains("\"0.3v\""), "{text}");
        for verdict in ["battery", "ok", "good", "low", "fine", "healthy"] {
            assert!(!text.contains(verdict), "{verdict} in {text}");
        }
    }

    /// SIMULATED. A reply that is not a voltage is shown raw and then refused, never
    /// converted to a number.
    #[test]
    fn elm327_voltage_refuses_a_reply_that_is_not_a_voltage() {
        for reply in ["?", "NO DATA", "STOPPED", "", "inf", "1e3V", "12.6.1V"] {
            let mut out: Vec<u8> = Vec::new();

            let failure = elm327_voltage(&mut atrv(reply), "COM5", &mut out).expect_err(reply);

            assert!(matches!(failure, Failure::Operation(_)), "{reply}");
            assert_eq!(failure.exit_code(), 1);
            let text = String::from_utf8(out).expect("utf-8");
            assert!(text.contains("Adapter voltage (ATRV): "), "{text}");
            assert!(!text.contains("read as"), "{text}");
        }
    }

    /// An ELM327 that answers by command, for a DID read: `OK` to settings, its identity to
    /// `ATI`, protocol 6 to `ATDPN`, and one ECU frame to the request. Records what was written.
    struct AnsweringElm {
        written: Arc<Mutex<Vec<String>>>,
        pending: VecDeque<u8>,
        ecu_frame: &'static str,
    }

    impl ByteStream for AnsweringElm {
        fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
            let command = String::from_utf8_lossy(bytes).trim().to_owned();
            self.written.lock().unwrap().push(command.clone());
            let reply = match command.as_str() {
                "ATI" => "ELM327 v2.3".to_owned(),
                "ATDPN" => "6".to_owned(),
                "22F190" | "03" | "3E00" | "ATRV" | "0100" => self.ecu_frame.to_owned(),
                "0105" => "7E8 03 41 05 5A AA AA AA".to_owned(),
                "010C" => "7E8 04 41 0C 1A F8 AA AA".to_owned(),
                "010D" => "7E8 03 41 0D 3C AA AA AA".to_owned(),
                "" => String::new(),
                _ => "OK".to_owned(),
            };
            self.pending
                .extend(format!("{command}\r{reply}\r\r>").into_bytes());
            Ok(())
        }

        fn read(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
            if self.pending.is_empty() {
                return Ok(None);
            }
            Ok(Some(self.pending.drain(..).collect()))
        }

        fn take_dropped_bytes(&mut self) -> u32 {
            0
        }
    }

    fn elm(ecu_frame: &'static str) -> (AnsweringElm, Arc<Mutex<Vec<String>>>) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let stream = AnsweringElm {
            written: Arc::clone(&written),
            pending: VecDeque::new(),
            ecu_frame,
        };
        (stream, written)
    }

    /// SIMULATED (a scripted adapter, hand-written replies; no port). The shared DID read sets
    /// the adapter up, addresses the ECU, sends 22 F1 90 and returns the bytes after the echo.
    #[test]
    fn read_did_on_stream_returns_the_data_after_the_did_echo() {
        let (stream, written) = elm("7E8 06 62 F1 90 41 42 43");

        let data = read_did_on_stream(stream, 0x7E0, 0x7E8, 0xF190).expect("read");

        assert_eq!(data, [0x41, 0x42, 0x43]);
        let written = written.lock().unwrap();
        assert_eq!(written[0], "ATI");
        assert!(written.contains(&"ATSH7E0".to_owned()), "{written:?}");
        assert!(written.contains(&"ATCRA7E8".to_owned()), "{written:?}");
        assert!(written.contains(&"22F190".to_owned()), "{written:?}");
        // Nothing but the identity check, adapter settings and the one read request goes out.
        assert!(
            !written
                .iter()
                .any(|w| w.starts_with("04") || w.starts_with("2E")),
            "{written:?}"
        );
    }

    /// SIMULATED. The DTC read sets the adapter up, sends mode 03 only and words the result with
    /// the shared lines.
    #[test]
    fn dtc_lines_on_stream_reads_mode_03_and_words_the_result() {
        let (stream, written) = elm("7E8 04 43 01 01 33 AA AA AA");

        let lines = dtc_lines_on_stream(stream, DtcList::Stored).expect("read");

        assert_eq!(lines, ["0x7E8: P0133"]);
        let written = written.lock().unwrap();
        assert_eq!(written[0], "ATI");
        assert!(written.contains(&"03".to_owned()), "{written:?}");
        assert!(
            !written.iter().any(|w| w == "04" || w.starts_with("2E")),
            "{written:?}"
        );
    }

    /// SIMULATED. A current-data scan reads the bitmap, then the listed PIDs, and words one card.
    #[test]
    fn current_data_lines_on_stream_reads_the_listed_pids_and_decodes_them() {
        let (stream, written) = elm("7E8 06 41 00 BE 3E A8 13");

        let lines = current_data_lines_on_stream(stream).expect("scan");

        assert_eq!(lines[0], "ECU 0x7E8");
        assert!(
            lines[1].starts_with("  Supported PIDs: 01 03 04 05"),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"  PID 05 Coolant temperature: 50 °C".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"  PID 0C Engine speed: 1726 rpm".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"  PID 0D Vehicle speed: 60 km/h".to_owned()),
            "{lines:?}"
        );
        let written = written.lock().unwrap();
        assert!(
            written
                .iter()
                .all(|w| w.starts_with("AT") || w.starts_with("01")),
            "{written:?}"
        );
    }

    /// SIMULATED. A refused terminal command is a usage failure before a byte is written.
    #[test]
    fn terminal_on_stream_refuses_a_command_off_the_list_before_writing() {
        let (stream, written) = elm("");

        let failure = terminal_on_stream(stream, "04").expect_err("refused");

        assert!(matches!(failure, Failure::Usage(_)), "{failure:?}");
        assert!(written.lock().unwrap().is_empty());
    }

    /// SIMULATED. An allowed AT query goes through the link and its reply comes back as lines.
    #[test]
    fn terminal_on_stream_sends_an_allowed_query() {
        let (stream, written) = elm("12.4V");

        let lines = terminal_on_stream(stream, "atrv").expect("reply");

        assert_eq!(lines, ["12.4V"]);
        assert_eq!(
            written.lock().unwrap().first().map(String::as_str),
            Some("ATI")
        );
    }

    /// SIMULATED. Scan results are one line each and a summary, as the CLI prints them.
    #[test]
    fn scan_result_lines_end_with_the_summary() {
        let results = [
            ScanResult {
                target: Target {
                    request_id: 0x7E0,
                    response_id: 0x7E8,
                },
                reply: Reply::Answered,
            },
            ScanResult {
                target: Target {
                    request_id: 0x7E1,
                    response_id: 0x7E9,
                },
                reply: Reply::Silent,
            },
        ];

        assert_eq!(
            scan_result_lines(&results),
            [
                "request 0x7E0: answered at response 0x7E8",
                "request 0x7E1: no reply",
                "1 of 2 ECUs answered."
            ]
        );
    }

    /// SIMULATED. An ID that does not fit in 11 bits is refused before a byte is written.
    #[test]
    fn read_did_on_stream_refuses_a_29_bit_id_before_writing() {
        let (stream, written) = elm("");

        let failure = read_did_on_stream(stream, 0x18DA_10F1, 0x7E8, 0xF190).expect_err("refused");

        assert!(matches!(failure, Failure::Operation(_)), "{failure:?}");
        assert!(written.lock().unwrap().is_empty());
    }

    /// SIMULATED. A negative response is reported with its code, as for the CLI.
    #[test]
    fn read_did_on_stream_reports_a_refusal_with_its_code() {
        let (stream, _) = elm("7E8 03 7F 22 31");

        let failure = read_did_on_stream(stream, 0x7E0, 0x7E8, 0xF190).expect_err("refused");

        assert_eq!(
            failure,
            Failure::Operation("ECU refused service 0x22 with response code 0x31 (request out of range). Next: this ECU answered, so the connection works; it did not accept that request".to_owned())
        );
    }

    /// SIMULATED. The adapter-info command shows the shared lines even when the ATRV reply
    /// is not a voltage, which `elm327_voltage` would refuse.
    #[test]
    fn elm327_info_shows_what_the_adapter_said_without_judging_the_voltage() {
        let mut out: Vec<u8> = Vec::new();

        let info = elm327_info(&mut atrv("NO DATA"), "COM5", &mut out).expect("info");

        assert_eq!(info.battery_volts.as_deref(), Some("NO DATA"));
        let text = String::from_utf8(out).expect("utf-8");
        assert!(text.starts_with("Adapter: COM5\nVersion: "), "{text}");
        assert!(
            text.contains("Adapter voltage (ATRV): \"NO DATA\", not a voltage in volts"),
            "{text}"
        );
    }

    /// SIMULATED. The J2534 info lines carry the three version strings and the identity.
    #[test]
    fn j2534_info_names_the_driver_the_firmware_and_the_identity() {
        let lines = j2534_info_lines(&identified());
        assert_eq!(
            lines,
            [
                "Driver DLL: OpenDIAG v1.0.5",
                "Firmware: OpenDIAG host-test; protobuf wire 3; J2534 05.00 subset",
                "API: 05.00",
                "Identity: OpenDIAG firmware host-test at protobuf wire 3",
            ]
        );
        let refused = j2534_info_lines(&mock_peer());
        assert!(
            refused[3].starts_with("Identity: not identified as OpenDIAG firmware ("),
            "{refused:?}"
        );
    }

    /// SIMULATED. No answer and a transport failure both end in an operational failure.
    #[test]
    fn elm327_voltage_reports_no_answer_and_transport_failures() {
        let mut out: Vec<u8> = Vec::new();
        let mut none = FakeAtrv(Ok(None));
        let failure = elm327_voltage(&mut none, "COM5", &mut out).expect_err("no answer");
        assert!(matches!(failure, Failure::Operation(_)));
        assert_eq!(failure.to_string(), "the adapter gave no answer to ATRV");
        assert!(out.is_empty());

        let mut timeout = FakeAtrv(Err(CoreError::Timeout));
        let failure = elm327_voltage(&mut timeout, "COM5", &mut out).expect_err("timeout");
        assert!(matches!(failure, Failure::Operation(_)));
        assert_eq!(
            failure.to_string(),
            "timed out waiting for a reply. Next: check the connection, then run Test adapter"
        );
        assert!(out.is_empty());
    }
}
