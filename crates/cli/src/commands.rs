//! The commands that reach an adapter. Each one takes the transport it is given,
//! so the logic runs against any `Transport` (AD-2). Tests pass a scripted one.
//!
//! Only read services are sent: TesterPresent (0x3E) and ReadDataByIdentifier (0x22).
//! The ISO-TP link runs on raw CAN frames, because the J2534 profile declares
//! ISO 15765 as adapter-framed (AD-8).
//!
//! The J2534 commands (`voltage`, `scan`, `read-did`) take the identity the driver's
//! version strings earned (`opendiag_fw::open`) and refuse an unidentified driver
//! before anything else, so it never reaches a connect, a bus, or the pin 16 read
//! (AD-7, D3).

use std::io::Write;

use opencardev_core::{BusKind, CanIdWidth, Capabilities, CoreError, Framing, Session, Transport};
use opencardev_link::IsoTpLink;
use opencardev_services::{exchange::Timing, uds};
use opencardev_transports::elm327::{AdapterInfo, ByteStream, Elm327Transport};
use opencardev_transports::j2534::{Api, J2534Transport};
use opencardev_transports::opendiag_fw::{Identification, PROFILE_WIRE_REVISION};

use crate::args::{ReadDidArgs, ScanArgs, Target};
use crate::confirm::{Confirm, Plan, authorize, output_failure};
use crate::error::Failure;

/// The identity gate for the J2534 commands (D3). An identified OpenDIAG firmware
/// passes. Anything else is refused with the reason the identity check gave, and
/// the version strings as the driver returned them.
///
/// The decision is the identity result itself, not the capability set and not a
/// match on any text: the empty set alone would let `voltage` through, because a
/// pin 16 read needs no declared bus. D3 applies the empty set to `voltage` too.
pub fn require_identified(identification: &Identification) -> Result<(), Failure> {
    let Err(reason) = &identification.identity else {
        return Ok(());
    };
    let version = &identification.version;
    Err(Failure::Unsupported(format!(
        "refused: the driver did not identify an OpenDIAG adapter ({reason}). \
         It reported firmware {:?}, DLL {:?}, API {:?}. Only the OpenDIAG driver with \
         OpenDIAG firmware at protobuf wire {PROFILE_WIRE_REVISION} gets the OpenDIAG \
         profile, so voltage, scan and read-did are refused before any bus connect or pin \
         read.",
        version.firmware, version.dll, version.api
    )))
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
/// Refused for an unidentified driver before the pin is read (D3).
pub fn voltage<V: BatteryVoltage>(
    source: &mut V,
    identification: &Identification,
    out: &mut dyn Write,
) -> Result<u32, Failure> {
    require_identified(identification)?;
    let millivolts = source.read_battery_mv()?;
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

/// Reads the adapter's identity and `ATRV`, and prints the identity lines, the raw
/// reply and its conversion. Sends nothing to an ECU, so it asks nothing. `adapter`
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
    writeln!(out, "Adapter: {adapter}").map_err(output_failure)?;
    writeln!(
        out,
        "AT@1 device description: {}",
        info.device_description.as_deref().unwrap_or("no answer")
    )
    .map_err(output_failure)?;
    writeln!(
        out,
        "ATDP protocol: {}",
        info.protocol.as_deref().unwrap_or("no answer")
    )
    .map_err(output_failure)?;
    writeln!(
        out,
        "ATDPN protocol number: {}",
        info.protocol_number.as_deref().unwrap_or("no answer")
    )
    .map_err(output_failure)?;
    writeln!(out, "ATRV raw reply: {raw:?}").map_err(output_failure)?;
    let Some(volts) = parse_atrv(&raw) else {
        return Err(Failure::Operation(format!(
            "the ATRV reply {raw:?} is not a voltage in volts"
        )));
    };
    writeln!(out, "ATRV converted: {volts} V").map_err(output_failure)?;
    Ok(volts)
}

/// Converts an `ATRV` reply such as `12.6V` to volts. Digits and one decimal point, with
/// an optional trailing `V`; anything else is not converted, so a status line is never
/// read as a number.
fn parse_atrv(raw: &str) -> Option<f64> {
    let text = raw.trim();
    let digits = text
        .strip_suffix('V')
        .or_else(|| text.strip_suffix('v'))
        .unwrap_or(text)
        .trim_end();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    digits.parse::<f64>().ok()
}

/// What one ECU did when it was sent TesterPresent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Positive response to TesterPresent.
    Answered,
    /// The ECU answered with a negative response carrying this code.
    Refused(u8),
    /// A reply arrived but did not match the protocol. The reason is named.
    Malformed(&'static str),
    /// Nothing arrived within P2.
    Silent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanResult {
    pub target: Target,
    pub reply: Reply,
}

impl ScanResult {
    pub fn responded(&self) -> bool {
        matches!(self.reply, Reply::Answered | Reply::Refused(_))
    }
}

/// Sends TesterPresent to each explicit ECU in `args.targets`, in order.
///
/// The confirmation comes before the session opens, so a declined scan connects
/// nothing and sends nothing. A transport failure stops the scan. An unidentified
/// driver is refused first, before the plan is printed (D3).
pub fn scan<T: Transport>(
    transport: T,
    identification: &Identification,
    args: &ScanArgs,
    timing: Timing,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<Vec<ScanResult>, Failure> {
    require_identified(identification)?;
    let bus = args.bus.bus();
    require_raw_frames(transport.capabilities())?;
    transport.capabilities().check(&bus)?;

    let plan = Plan {
        device: args.driver.device.clone(),
        bus: args.bus.describe(),
        ecus: args
            .targets
            .iter()
            .map(|target| target.describe())
            .collect(),
        action: "send TesterPresent (0x3E 0x00) to each ECU and wait for its reply. \
                 No other service is sent."
            .to_owned(),
    };
    if !authorize(&plan, args.yes, confirm, out)? {
        return Err(Failure::Declined);
    }

    let mut session = Session::open(transport, bus)?;
    let mut results = Vec::with_capacity(args.targets.len());
    for &target in &args.targets {
        let reply = tester_present_once(&mut session, args.bus.id_width, target, timing)?;
        results.push(ScanResult { target, reply });
    }

    for result in &results {
        writeln!(out, "{}", render_scan_line(result)).map_err(output_failure)?;
    }
    let answered = results.iter().filter(|result| result.responded()).count();
    writeln!(out, "{answered} of {} ECUs answered.", results.len()).map_err(output_failure)?;
    Ok(results)
}

/// Reads one data identifier from one ECU and prints its bytes. An unidentified
/// driver is refused first, before the plan is printed (D3).
pub fn read_did<T: Transport>(
    transport: T,
    identification: &Identification,
    args: &ReadDidArgs,
    timing: Timing,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<Vec<u8>, Failure> {
    require_identified(identification)?;
    let bus = args.bus.bus();
    require_raw_frames(transport.capabilities())?;
    transport.capabilities().check(&bus)?;

    let plan = Plan {
        device: args.driver.device.clone(),
        bus: args.bus.describe(),
        ecus: vec![args.target.describe()],
        action: format!(
            "send ReadDataByIdentifier (0x22 {:04X}) to this ECU and wait for its reply. \
             Read-only.",
            args.did
        ),
    };
    if !authorize(&plan, args.yes, confirm, out)? {
        return Err(Failure::Declined);
    }

    let mut session = Session::open(transport, bus)?;
    let transport = session.transport_mut()?;
    let mut link = IsoTpLink::new(transport, args.target.addressing(args.bus.id_width))?;
    let data = uds::read_data_by_identifier(&mut link, timing, args.did)?;

    let bytes = data
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    writeln!(
        out,
        "DID {:04X} at {}: {} bytes: {bytes}",
        args.did,
        args.target.describe(),
        data.len()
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
    match uds::tester_present(&mut link, timing) {
        Ok(()) => Ok(Reply::Answered),
        Err(CoreError::NegativeResponse { code, .. }) => Ok(Reply::Refused(code)),
        Err(CoreError::Timeout) => Ok(Reply::Silent),
        Err(CoreError::Protocol { what }) => Ok(Reply::Malformed(what)),
        Err(other) => Err(other.into()),
    }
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

fn render_scan_line(result: &ScanResult) -> String {
    let target = result.target;
    let request = format!("request 0x{:X}", target.request_id);
    match result.reply {
        Reply::Answered => format!("{request}: answered at response 0x{:X}", target.response_id),
        Reply::Refused(code) => format!(
            "{request}: answered at response 0x{:X} with a negative response (code 0x{code:02X})",
            target.response_id
        ),
        Reply::Malformed(what) => format!(
            "{request}: reply on 0x{:X} was malformed ({what})",
            target.response_id
        ),
        Reply::Silent => format!("{request}: no reply"),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::time::Duration;

    use opencardev_core::{
        BitRates, Bus, BusCapability, CanIdWidth, Capabilities, Frame, Framing, Transport,
    };

    use opencardev_transports::j2534::Version;
    use opencardev_transports::opendiag_fw::{OpenDiagIdentity, Unidentified};

    use super::*;
    use crate::args::{BusArgs, DriverArgs};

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

        let results =
            scan(transport, &identified(), &args, FAST, &mut answer, &mut out).expect("scan");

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
            transport,
            &identified(),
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

        let result = scan(transport, &identified(), &args, FAST, &mut answer, &mut out);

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
            transport,
            &identified(),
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
            transport,
            &identified(),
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
            transport,
            &identified(),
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
            transport,
            &identified(),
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
            transport,
            &identified(),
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

        let result = read_did(transport, &identified(), &args, FAST, &mut answer, &mut out);

        assert_eq!(result.expect_err("declined"), Failure::Declined);
        assert!(sent_frames(&log).is_empty());
        assert!(log.borrow().connects.is_empty());
        let text = String::from_utf8(out).expect("utf-8");
        assert!(text.contains("ReadDataByIdentifier (0x22 F190)"), "{text}");
    }

    /// SIMULATED (scripted transport, constructed identity results; no driver). An
    /// unidentified driver is refused before the plan, the question, any connect or
    /// any frame, with or without `--yes`. The scripted bus declares raw CAN at
    /// 500 kbit/s, so the capability check alone would have let the scan through:
    /// the refusal comes from the identity result.
    #[test]
    fn scan_refuses_an_unidentified_driver_before_any_connect() {
        for identification in unidentified() {
            for yes in [false, true] {
                let log = Rc::new(RefCell::new(Log::default()));
                let transport = ScriptedBus::new(Rc::clone(&log), three_ecus());
                let args = scan_args(vec![target(0x7E0, 0x7E8)], yes);
                let mut answer = Answer::new(true);
                let mut out: Vec<u8> = Vec::new();

                let result = scan(
                    transport,
                    &identification,
                    &args,
                    FAST,
                    &mut answer,
                    &mut out,
                );

                assert_refused_for(&result.expect_err("unidentified"), &identification);
                assert_eq!(log.borrow().connects.len(), 0, "no connect");
                assert!(sent_frames(&log).is_empty());
                assert_eq!(answer.asked, 0, "refused before the question");
                assert!(out.is_empty(), "nothing printed: {out:?}");
            }
        }
    }

    /// SIMULATED (scripted transport, constructed identity results; no driver). As for
    /// scan: an unidentified driver is refused before any connect or frame, although
    /// the scripted ECU would answer.
    #[test]
    fn read_did_refuses_an_unidentified_driver_before_any_connect() {
        for identification in unidentified() {
            let log = Rc::new(RefCell::new(Log::default()));
            let answer = [0x62, 0xF1, 0x90, 0x41];
            let transport =
                ScriptedBus::new(Rc::clone(&log), vec![(0x7E0, Ecu::new(0x7E8, &answer))]);
            let args = ReadDidArgs {
                driver: driver(),
                bus: bus(),
                target: target(0x7E0, 0x7E8),
                did: 0xF190,
                yes: true,
            };
            let mut confirm = Answer::new(true);
            let mut out: Vec<u8> = Vec::new();

            let result = read_did(
                transport,
                &identification,
                &args,
                FAST,
                &mut confirm,
                &mut out,
            );

            assert_refused_for(&result.expect_err("unidentified"), &identification);
            assert_eq!(log.borrow().connects.len(), 0, "no connect");
            assert!(sent_frames(&log).is_empty());
            assert_eq!(confirm.asked, 0);
            assert!(out.is_empty(), "nothing printed: {out:?}");
        }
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
                 OpenDIAG driver with OpenDIAG firmware at protobuf wire 3 gets the OpenDIAG \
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
            transport,
            &identified(),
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
            let mut source = CountingVoltage { reads: 0 };
            let mut out: Vec<u8> = Vec::new();

            let failure = voltage(&mut source, &identification, &mut out).expect_err("refused");

            assert_refused_for(&failure, &identification);
            assert_eq!(source.reads, 0, "pin 16 must not be read");
            assert!(out.is_empty());
        }

        let mut source = CountingVoltage { reads: 0 };
        let read = voltage(&mut source, &identified(), &mut Vec::<u8>::new());
        assert_eq!(read, Ok(12_600));
        assert_eq!(source.reads, 1);
    }

    struct FakeVoltage(Result<u32, CoreError>);

    impl BatteryVoltage for FakeVoltage {
        fn read_battery_mv(&mut self) -> Result<u32, CoreError> {
            self.0.clone()
        }
    }

    #[test]
    fn voltage_prints_the_pin_16_reading() {
        let mut source = FakeVoltage(Ok(12_600));
        let mut out: Vec<u8> = Vec::new();

        assert_eq!(voltage(&mut source, &identified(), &mut out), Ok(12_600));
        let text = String::from_utf8(out).expect("utf-8");
        assert_eq!(text, "Battery voltage (pin 16): 12600 mV\n");
    }

    #[test]
    fn voltage_reports_a_transport_failure() {
        let mut source = FakeVoltage(Err(CoreError::Timeout));
        let failure =
            voltage(&mut source, &identified(), &mut Vec::<u8>::new()).expect_err("timeout");
        assert_eq!(
            failure,
            Failure::Operation("timed out waiting for a reply".to_owned())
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
             AT@1 device description: OpenDIAG\n\
             ATDP protocol: AUTO\n\
             ATDPN protocol number: 0\n\
             ATRV raw reply: \"12.6V\"\n\
             ATRV converted: 12.6 V\n"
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
            assert!(text.contains("ATRV raw reply: "), "{text}");
            assert!(!text.contains("converted"), "{text}");
        }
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
        assert_eq!(failure.to_string(), "timed out waiting for a reply");
        assert!(out.is_empty());
    }

    /// SIMULATED. The conversion accepts digits with an optional trailing V and nothing
    /// else.
    #[test]
    fn atrv_conversion_accepts_plain_voltages_only() {
        assert_eq!(parse_atrv("12.6V"), Some(12.6));
        assert_eq!(parse_atrv(" 13.8v "), Some(13.8));
        assert_eq!(parse_atrv("0.3V"), Some(0.3));
        assert_eq!(parse_atrv("12"), Some(12.0));
        for bad in ["", "V", ".V", "-1V", "+1V", "NaN", "12,6V", "12.6 volts"] {
            assert_eq!(parse_atrv(bad), None, "{bad}");
        }
    }
}
