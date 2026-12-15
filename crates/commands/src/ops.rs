// SPDX-License-Identifier: GPL-3.0-only
//! The commands that reach an adapter. Each one takes the transport it is given,
//! so the logic runs against any `Transport` (AD-2). Tests pass a scripted one.
//!
//! Only read services are sent: TesterPresent (0x3E), ReadDataByIdentifier (0x22) and OBD
//! mode 09 PID 02 (the VIN).
//! The ISO-TP link runs on raw CAN frames, because the J2534 profile declares
//! ISO 15765 as adapter-framed (AD-8).
//!
//! The J2534 commands (`voltage`, `scan`, `read-did`) take an `IdentifiedTransport`,
//! built from the identity the driver's version strings earned (`opendiag_fw::open`).
//! The opener admits only an identified driver, so an unidentified one never reaches a
//! connect, a bus, or the pin 16 read (AD-7, D3).

use std::io::Write;

use opencardev_core::{
    Bus, BusKind, CanIdWidth, Capabilities, CoreError, Framing, IsoTpAddressing, Session, Transport,
};
use opencardev_elm327::{Elm327Link, check_standard_ids, check_terminal_command};
use opencardev_link::IsoTpLink;
use opencardev_present::{
    Message, VIN_DID, adapter_bus_line, adapter_info_lines, checked_vin, decoded_pid_numbers,
    describe_did_line, describe_read_vin_j2534, describe_scan_summary, describe_tester_present,
    dtc_reply_lines, ecu_cards, find_ecus_lines, functional_ecu_line,
    functional_vin_lines as present_functional_vin_lines, read_did_action, read_vin_action,
    scan_action, scan_card_lines, terminal_reply_lines, vin_from_obd_reply,
};
use opencardev_services::obd::{self, DtcList, EcuVin, functional_dtc_list, scan_current_data};
use opencardev_services::uds::TesterPresentReply as Reply;
use opencardev_services::{exchange::Timing, uds};
use opencardev_transports::elm327::{
    AdapterInfo, ByteStream, Elm327Transport, parse_battery_volts,
};
use opencardev_transports::j2534::{Api, J2534Transport};
use opencardev_transports::opendiag_fw::{Identification, IdentityRefusal};
use opencardev_transports::vin_read;

// The gate lives in the transports crate, so a host with no driver (Android) admits a transport
// through the same code. Re-exported here so no caller of this module changes.
pub use opencardev_transports::opendiag_fw::IdentifiedTransport;

use crate::confirm::{Confirm, Plan, authorize, output_failure};
use crate::error::Failure;
use crate::request::{
    BusArgs, DriverArgs, Elm327ReadDidArgs, Elm327ReadVinArgs, ReadDidArgs, ReadVinArgs, ScanArgs,
    Target, VinRead,
};

/// A refused identity is an unsupported-platform failure (exit code 1), worded by the refusal
/// itself so every frontend shows the same text.
impl From<IdentityRefusal> for Failure {
    fn from(refusal: IdentityRefusal) -> Self {
        Self::Unsupported(refusal.to_string())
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

/// The VIN from the data of a reply, or the failure that says the reply is not a VIN, with its
/// bytes (`checked_vin`). The one check every VIN read ends in, so no method can show an
/// unchecked VIN.
fn vin_checked(response_id: u32, data: &[u8]) -> Result<String, Failure> {
    checked_vin(response_id, data, crate::locale::output_locale()).map_err(Failure::Operation)
}

/// Reads the VIN from one ECU over the ELM327 link with ReadDataByIdentifier, DID 0xF190
/// (`read_did_on_stream`, so the ID check and the setup are the DID read's), then checks it.
pub fn read_vin_on_stream<S: ByteStream>(
    stream: S,
    request_id: u32,
    response_id: u32,
) -> Result<String, Failure> {
    let data = read_did_on_stream(stream, request_id, response_id, VIN_DID)?;
    vin_checked(response_id, &data)
}

/// Reads the VIN from one ECU over the ELM327 link with OBD mode 09 PID 02. The IDs are checked
/// before any byte is written (`Elm327Link::read_vin_obd` does not check them), then the adapter
/// is set up as for a DID read. The reply data is the message count, then the VIN: only a count of
/// 1 is read, and anything else is shown as not a VIN.
pub fn read_vin_obd_on_stream<S: ByteStream>(
    stream: S,
    request_id: u32,
    response_id: u32,
) -> Result<String, Failure> {
    check_standard_ids(request_id, response_id)?;
    let mut link = Elm327Link::new(stream);
    link.initialise()?;
    let data = link.read_vin_obd(request_id, response_id)?;
    vin_from_obd_reply(response_id, &data, crate::locale::output_locale())
        .map_err(Failure::Operation)
}

/// Reads the VIN from every ECU that answers over an ELM327 stream: mode 09 PID 02 to 0x7DF. The
/// setup and the `ATI` identity check run first, as for every ELM327 request.
pub fn functional_vin_on_stream<S: ByteStream>(stream: S) -> Result<Vec<EcuVin>, Failure> {
    let mut link = Elm327Link::new(stream);
    link.initialise()?;
    Ok(obd::functional_vin(
        &mut link,
        Timing::default(),
        CanIdWidth::Bits11,
    )?)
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
pub(crate) fn preflight<T: Transport>(transport: &T, bus_args: &BusArgs) -> Result<Bus, Failure> {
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
    plan_read(
        transport,
        &args.driver,
        &args.bus,
        vec![args.target.describe()],
        read_did_action(args.did),
    )
}

/// The plan of a single-ECU or functional read: the pre-flight checks, then the device, the bus,
/// the ECU lines and the action. The one place a J2534 read plan is built.
fn plan_read<T: Transport>(
    transport: &IdentifiedTransport<T>,
    driver: &DriverArgs,
    bus_args: &BusArgs,
    ecus: Vec<String>,
    action: String,
) -> Result<Plan, Failure> {
    preflight(&transport.transport, bus_args)?;
    Ok(Plan {
        device: driver.device.clone(),
        bus: bus_args.describe(),
        ecus,
        action,
    })
}

/// Plans a VIN read over J2534. The plan is only its action: the sentence the Android dialog
/// shows for the same request, which already names the IDs and the bus mode. The functional
/// request goes to the functional ID of the bus's ID width (`obd::functional_addressing`).
/// Connects nothing and sends nothing.
pub fn plan_read_vin<T: Transport>(
    transport: &IdentifiedTransport<T>,
    args: &ReadVinArgs,
    read: VinRead,
) -> Result<Plan, Failure> {
    preflight(&transport.transport, &args.bus)?;
    Ok(Plan {
        device: String::new(),
        bus: String::new(),
        ecus: Vec::new(),
        action: passthru_vin_action(read, args.bus.id_width),
    })
}

/// The ECU lines of a plan: the one ECU, or every ECU that answers the functional ID. The ID is
/// the one `obd::functional_vin` sends for `id_width` (`obd::functional_addressing`).
fn ecu_lines(target: Option<Target>, id_width: CanIdWidth) -> Vec<String> {
    match target {
        Some(target) => vec![target.describe()],
        None => vec![functional_ecu_line(
            obd::functional_addressing(id_width).0,
            crate::locale::output_locale(),
        )],
    }
}

/// The action of a VIN plan over ELM327 (`read_vin_action`).
fn vin_action(read: VinRead) -> String {
    read_vin_action(read.method(), crate::locale::output_locale())
}

/// The action of a VIN plan over J2534: the sentence the Android confirmation shows for the same
/// request (`describe_read_vin_j2534`). The IDs are the ones the read sends: the ECU's, or the
/// functional ID of the bus's ID width (the same one `ecu_lines` names), with no reply ID.
fn passthru_vin_action(read: VinRead, id_width: CanIdWidth) -> String {
    let (request_id, response_id) = match read.target() {
        Some(target) => (target.request_id, target.response_id),
        None => (obd::functional_addressing(id_width).0, 0),
    };
    describe_read_vin_j2534(
        read.method(),
        request_id,
        response_id,
        crate::locale::output_locale(),
    )
}

/// The plan of a read over the ELM327 serial port, for Read DID and Read VIN. The adapter, not
/// this program, finds the bus, so the bus line says that. `target` is the one ECU, or `None`
/// for a functional request (ELM327 stays 11-bit).
pub fn plan_read_elm327(adapter: &str, target: Option<Target>, action: String) -> Plan {
    Plan {
        device: adapter.to_owned(),
        bus: adapter_bus_line(crate::locale::output_locale()),
        ecus: ecu_lines(target, CanIdWidth::Bits11),
        action,
    }
}

/// Opens the session for a command whose plan was confirmed, after the pre-flight checks.
pub(crate) fn open_session<T: Transport>(
    transport: IdentifiedTransport<T>,
    bus_args: &BusArgs,
) -> Result<Session<T>, Failure> {
    let transport = transport.transport;
    let bus = preflight(&transport, bus_args)?;
    Ok(Session::open(transport, bus)?)
}

/// Prints the plan and asks (or, with `--yes`, only prints). A decline returns before the
/// session opens, so it connects nothing and sends nothing.
pub(crate) fn confirm_plan(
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
    with_link(
        transport,
        &args.bus,
        args.target.addressing(args.bus.id_width),
        |link| uds::read_data_by_identifier(link, timing, args.did),
    )
}

/// Opens the session for a confirmed plan, builds the ISO-TP link on it and runs one exchange.
/// The one place a read command gets its link, so each runs the pre-flight checks again.
fn with_link<T: Transport, R>(
    transport: IdentifiedTransport<T>,
    bus_args: &BusArgs,
    addressing: IsoTpAddressing,
    run: impl FnOnce(&mut IsoTpLink<'_, T>) -> Result<R, CoreError>,
) -> Result<R, Failure> {
    let mut session = open_session(transport, bus_args)?;
    let transport = session.transport_mut()?;
    let mut link = IsoTpLink::new(transport, addressing)?;
    Ok(run(&mut link)?)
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
    write_did_line(out, args.did, args.target, &data)?;
    Ok(data)
}

/// The result line of a DID read, for J2534 and ELM327.
fn write_did_line(
    out: &mut dyn Write,
    did: u16,
    target: Target,
    data: &[u8],
) -> Result<(), Failure> {
    writeln!(
        out,
        "{}",
        describe_did_line(did, target.request_id, target.response_id, data)
    )
    .map_err(output_failure)
}

/// Writes one catalogue message as the output locale words it.
fn write_message(out: &mut dyn Write, message: &Message<'_>) -> Result<(), Failure> {
    writeln!(out, "{}", message.render(crate::locale::output_locale())).map_err(output_failure)
}

/// The result line of a VIN read from one ECU (`did` and `obd`). The VIN goes to this line and
/// nowhere else.
fn write_vin_read(out: &mut dyn Write, target: Target, vin: &str) -> Result<(), Failure> {
    write_message(
        out,
        &Message::VinRead {
            request_id: target.request_id,
            response_id: target.response_id,
            vin,
        },
    )
}

/// The result lines of a functional VIN read (`present::functional_vin_lines`).
pub fn functional_vin_lines(results: &[EcuVin]) -> Result<Vec<String>, Failure> {
    Ok(present_functional_vin_lines(
        results,
        crate::locale::output_locale(),
    )?)
}

fn write_lines(out: &mut dyn Write, lines: &[String]) -> Result<(), Failure> {
    for line in lines {
        writeln!(out, "{line}").map_err(output_failure)?;
    }
    Ok(())
}

/// Prints the plan of a VIN read and asks. A decline returns before anything is connected or
/// sent, and hands the transport back on a yes so the caller runs the method it chose.
fn confirm_vin<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ReadVinArgs,
    read: VinRead,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<IdentifiedTransport<T>, Failure> {
    confirm_plan(
        &plan_read_vin(&transport, args, read)?,
        args.yes,
        confirm,
        out,
    )?;
    Ok(transport)
}

/// Reads the VIN from one ECU over J2534 with ReadDataByIdentifier, DID 0xF190, and returns it
/// checked. The caller has confirmed the plan (`plan_read_vin`); this prints nothing and asks
/// nothing. The read is `vin_read::read_vin_did_data`, and `with_link` runs the pre-flight checks
/// again.
pub fn execute_read_vin<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ReadVinArgs,
    target: Target,
    timing: Timing,
) -> Result<String, Failure> {
    let data = with_link(
        transport,
        &args.bus,
        target.addressing(args.bus.id_width),
        |link| vin_read::read_vin_did_data(link, timing),
    )?;
    vin_checked(target.response_id, &data)
}

/// Reads the VIN from one ECU over J2534 with OBD mode 09 PID 02 (`vin_read::read_vin_obd`) and
/// returns it. The caller has confirmed the plan (`plan_read_vin`); this prints nothing and asks
/// nothing, and `with_link` runs the pre-flight checks again.
pub fn execute_read_vin_obd<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ReadVinArgs,
    target: Target,
    timing: Timing,
) -> Result<String, Failure> {
    with_link(
        transport,
        &args.bus,
        target.addressing(args.bus.id_width),
        |link| vin_read::read_vin_obd(link, timing),
    )
}

/// Reads the VIN from every ECU that answers over J2534 (`vin_read::read_vin_functional`) and
/// returns the results. The caller has confirmed the plan (`plan_read_vin`); this prints nothing and asks
/// nothing, and `with_link` runs the pre-flight checks again.
pub fn execute_read_vin_functional<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ReadVinArgs,
    timing: Timing,
) -> Result<Vec<EcuVin>, Failure> {
    // The link needs an addressing to be built; a functional request names its own IDs.
    let (request_id, responders) = obd::functional_addressing(args.bus.id_width);
    let addressing = IsoTpAddressing {
        id_width: args.bus.id_width,
        receive_id: responders[0].response_id,
        transmit_id: request_id,
        extended: None,
    };
    with_link(transport, &args.bus, addressing, |link| {
        vin_read::read_vin_functional(link, args.bus.id_width, timing)
    })
}

/// Reads the VIN from one ECU over J2534 with ReadDataByIdentifier, DID 0xF190, and prints one
/// line. The plan, the confirmation and the run are the DID read's (`plan_read_did`,
/// `confirm_plan`, `execute_read_did`), so the gate and the checks are the same. A decline sends
/// nothing, and an unidentified driver was refused when the transport was admitted.
pub fn read_vin<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ReadVinArgs,
    target: Target,
    timing: Timing,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<String, Failure> {
    let transport = confirm_vin(transport, args, VinRead::Did(target), confirm, out)?;
    let vin = execute_read_vin(transport, args, target, timing)?;
    write_vin_read(out, target, &vin)?;
    Ok(vin)
}

/// Reads the VIN from one ECU over J2534 with OBD mode 09 PID 02 (`obd::vin`), and prints one
/// line. The confirmation, the gate and a decline are those of `read_vin`.
pub fn read_vin_obd<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ReadVinArgs,
    target: Target,
    timing: Timing,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<String, Failure> {
    let transport = confirm_vin(transport, args, VinRead::Obd(target), confirm, out)?;
    let vin = execute_read_vin_obd(transport, args, target, timing)?;
    write_vin_read(out, target, &vin)?;
    Ok(vin)
}

/// Reads the VIN from every ECU that answers over J2534: mode 09 PID 02 to the functional ID of
/// the bus's ID width (`obd::functional_vin`), and prints one line per ECU. The confirmation, the gate and a decline
/// are those of `read_vin`.
pub fn read_vin_functional<T: Transport>(
    transport: IdentifiedTransport<T>,
    args: &ReadVinArgs,
    timing: Timing,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<Vec<EcuVin>, Failure> {
    let transport = confirm_vin(transport, args, VinRead::Functional, confirm, out)?;
    let results = execute_read_vin_functional(transport, args, timing)?;
    write_lines(out, &functional_vin_lines(&results)?)?;
    Ok(results)
}

/// Refuses an ID that does not fit in 11 bits (`check_standard_ids`). The ELM327 commands call it
/// before the serial port is opened, so a refused ID writes nothing, not even `ATI`.
pub fn check_elm327_ids(target: Option<Target>) -> Result<(), Failure> {
    if let Some(target) = target {
        check_standard_ids(target.request_id, target.response_id)?;
    }
    Ok(())
}

/// Reads the VIN over the ELM327 serial port by the chosen method: the IDs are checked, the plan
/// is printed and confirmed (`plan_read_elm327`), then the read runs on `stream` and one line (or
/// one per ECU) is printed. A decline sends nothing. `adapter` names the port and the `ATI` answer.
pub fn read_vin_elm327<S: ByteStream>(
    stream: S,
    adapter: &str,
    args: &Elm327ReadVinArgs,
    read: VinRead,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    check_elm327_ids(read.target())?;
    let plan = plan_read_elm327(adapter, read.target(), vin_action(read));
    confirm_plan(&plan, args.yes, confirm, out)?;
    match read {
        VinRead::Did(target) => {
            let vin = read_vin_on_stream(stream, target.request_id, target.response_id)?;
            write_vin_read(out, target, &vin)
        }
        VinRead::Obd(target) => {
            let vin = read_vin_obd_on_stream(stream, target.request_id, target.response_id)?;
            write_vin_read(out, target, &vin)
        }
        VinRead::Functional => {
            let results = functional_vin_on_stream(stream)?;
            write_lines(out, &functional_vin_lines(&results)?)
        }
    }
}

/// Reads one DID over the ELM327 serial port and prints it: the IDs are checked, the plan is
/// printed and confirmed with the one the VIN read uses (`plan_read_elm327`), then
/// `read_did_on_stream` runs. A decline sends nothing.
pub fn read_did_elm327<S: ByteStream>(
    stream: S,
    adapter: &str,
    args: &Elm327ReadDidArgs,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<Vec<u8>, Failure> {
    check_elm327_ids(Some(args.target))?;
    let plan = plan_read_elm327(adapter, Some(args.target), read_did_action(args.did));
    confirm_plan(&plan, args.yes, confirm, out)?;
    let data = read_did_on_stream(
        stream,
        args.target.request_id,
        args.target.response_id,
        args.did,
    )?;
    write_did_line(out, args.did, args.target, &data)?;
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

    use opencardev_present::VinMethod;
    use opencardev_transports::j2534::Version;
    use opencardev_transports::opendiag_fw::{OpenDiagIdentity, Unidentified, require_identified};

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
    /// (`"OpenDIAG host-test; protobuf wire 4; J2534 05.00 subset"`).
    fn identified() -> Identification {
        Identification {
            version: Version {
                firmware: "OpenDIAG host-test; protobuf wire 4; J2534 05.00 subset".to_owned(),
                dll: "OpenDIAG v1.0.5".to_owned(),
                api: "05.00".to_owned(),
            },
            identity: Ok(OpenDiagIdentity {
                firmware: "host-test".to_owned(),
                wire: 4,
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
        let wire_3 = Identification {
            version: Version {
                firmware: "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset".to_owned(),
                dll: "OpenDIAG v1.0.5".to_owned(),
                api: "05.00".to_owned(),
            },
            identity: Err(Unidentified::WireRevision { found: 3 }),
        };
        vec![mock_peer(), third_party, wire_3]
    }

    /// The refusal text names the identity check's own reason.
    fn assert_refused_for(refusal: &(impl Clone + Into<Failure>), identification: &Identification) {
        let failure: Failure = refusal.clone().into();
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
            require_identified(&mock_peer()).map_err(Failure::from),
            Err(Failure::Unsupported(
                "refused: the driver did not identify an OpenDIAG adapter (the firmware \
                 reports no protobuf wire revision). It reported firmware \"OpenDIAG \
                 deterministic test peer\", DLL \"OpenDIAG v1.0.5\", API \"05.00\". Only the \
                 OpenDIAG driver with OpenDIAG firmware at protobuf wire 4 gets the OpenDIAG \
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
                "ATDPN" => opencardev_elm327::ElmProtocol::Iso15765Can11Bit500.to_string(),
                "22F190" | "0902" | "03" | "3E00" | "ATRV" | "0100" => self.ecu_frame.to_owned(),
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
                "Firmware: OpenDIAG host-test; protobuf wire 4; J2534 05.00 subset",
                "API: 05.00",
                "Identity: OpenDIAG firmware host-test at protobuf wire 4",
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

    /// A synthetic VIN. No real vehicle's.
    const VIN: &str = "1HGCM82633A004352";

    /// The lines an adapter prints for a 20-byte message from 0x7E8: a first frame and two
    /// consecutive frames. The message is `62 F1 90` or `49 02 01`, then the 17 VIN characters.
    const DID_VIN_FRAMES: &str =
        "7E8 10 14 62 F1 90 31 48 47\r7E8 21 43 4D 38 32 36 33 33\r7E8 22 41 30 30 34 33 35 32";
    const OBD_VIN_FRAMES: &str =
        "7E8 10 14 49 02 01 31 48 47\r7E8 21 43 4D 38 32 36 33 33\r7E8 22 41 30 30 34 33 35 32";

    fn elm_vin_did() -> (AnsweringElm, Arc<Mutex<Vec<String>>>) {
        elm(DID_VIN_FRAMES)
    }

    fn elm_vin_obd() -> (AnsweringElm, Arc<Mutex<Vec<String>>>) {
        elm(OBD_VIN_FRAMES)
    }

    fn vin_args(yes: bool) -> Elm327ReadVinArgs {
        Elm327ReadVinArgs {
            port: crate::request::Elm327Args { port: None },
            yes,
        }
    }

    /// SIMULATED (a scripted adapter, hand-written replies; no port). The DID read returns the VIN
    /// from the 20-byte reply, and sends 22 F1 90 only.
    #[test]
    fn read_vin_on_stream_returns_the_vin_from_the_did_reply() {
        let (stream, written) = elm_vin_did();

        let vin = read_vin_on_stream(stream, 0x7E0, 0x7E8).expect("read");

        assert_eq!(vin, VIN);
        let written = written.lock().unwrap();
        assert_eq!(written[0], "ATI");
        assert!(written.contains(&"22F190".to_owned()), "{written:?}");
        assert!(!written.contains(&"0902".to_owned()), "{written:?}");
    }

    /// SIMULATED. A reply that is not a VIN is refused with its bytes in hex, never shown as one.
    #[test]
    fn read_vin_on_stream_shows_a_reply_that_is_not_a_vin() {
        let (stream, _) = elm("7E8 06 62 F1 90 41 42 43");

        let failure = read_vin_on_stream(stream, 0x7E0, 0x7E8).expect_err("not a VIN");

        assert_eq!(
            failure,
            Failure::Operation("the reply from ECU 0x7E8 is not a VIN: 41 42 43".to_owned())
        );
    }

    /// SIMULATED. An ID that does not fit in 11 bits is refused before a byte is written, for
    /// the DID method and the mode 09 method alike.
    #[test]
    fn read_vin_on_stream_refuses_a_29_bit_id_before_writing() {
        let (stream, written) = elm_vin_did();
        let failure = read_vin_on_stream(stream, 0x18DA_10F1, 0x7E8).expect_err("refused");
        assert!(matches!(failure, Failure::Operation(_)), "{failure:?}");
        assert!(written.lock().unwrap().is_empty());

        let (stream, written) = elm_vin_obd();
        let failure = read_vin_obd_on_stream(stream, 0x7E0, 0x18DA_F110).expect_err("refused");
        assert!(matches!(failure, Failure::Operation(_)), "{failure:?}");
        assert!(written.lock().unwrap().is_empty());
    }

    /// SIMULATED. A negative response is reported with its code, for both methods.
    #[test]
    fn read_vin_on_stream_reports_a_refusal_with_its_code() {
        let (stream, _) = elm("7E8 03 7F 22 31");
        let failure = read_vin_on_stream(stream, 0x7E0, 0x7E8).expect_err("refused");
        assert!(
            failure
                .to_string()
                .starts_with("ECU refused service 0x22 with response code 0x31"),
            "{failure}"
        );

        let (stream, _) = elm("7E8 03 7F 09 31");
        let failure = read_vin_obd_on_stream(stream, 0x7E0, 0x7E8).expect_err("refused");
        assert!(
            failure.to_string().contains("response code 0x31"),
            "{failure}"
        );
    }

    /// SIMULATED. The mode 09 method addresses the one ECU, sends 09 02 only, and reads the VIN
    /// after the message count.
    #[test]
    fn read_vin_obd_on_stream_returns_the_vin_after_the_count_byte() {
        let (stream, written) = elm_vin_obd();

        let vin = read_vin_obd_on_stream(stream, 0x7E0, 0x7E8).expect("read");

        assert_eq!(vin, VIN);
        let written = written.lock().unwrap();
        assert_eq!(written[0], "ATI");
        assert!(written.contains(&"ATSH7E0".to_owned()), "{written:?}");
        assert!(written.contains(&"0902".to_owned()), "{written:?}");
        assert!(!written.contains(&"22F190".to_owned()), "{written:?}");
    }

    /// SIMULATED. A mode 09 reply whose count is not 1 is shown as not a VIN, with its bytes.
    #[test]
    fn read_vin_obd_on_stream_refuses_a_count_other_than_one() {
        let (stream, _) = elm("7E8 05 49 02 02 41 42");

        let failure = read_vin_obd_on_stream(stream, 0x7E0, 0x7E8).expect_err("count");

        assert_eq!(
            failure,
            Failure::Operation("the reply from ECU 0x7E8 is not a VIN: 02 41 42".to_owned())
        );
    }

    /// SIMULATED. The functional method asks 0x7DF once and returns the VIN from the reply.
    #[test]
    fn functional_vin_on_stream_returns_the_vin_of_each_responder() {
        let (stream, written) = elm_vin_obd();

        let results = functional_vin_on_stream(stream).expect("read");

        assert_eq!(
            results,
            [EcuVin {
                id: 0x7E8,
                vin: Ok(VIN.to_owned())
            }]
        );
        let written = written.lock().unwrap();
        assert_eq!(written[0], "ATI");
        assert_eq!(written.iter().filter(|w| *w == "0902").count(), 1);
        assert!(!written.contains(&"22F190".to_owned()), "{written:?}");
    }

    /// SIMULATED. One line per ECU, and one more when the VINs differ, with every value shown.
    #[test]
    fn functional_vin_lines_show_every_value_and_say_when_they_differ() {
        let other = "1HGCM82633A004353";
        let results = [
            EcuVin {
                id: 0x7E8,
                vin: Ok(VIN.to_owned()),
            },
            EcuVin {
                id: 0x7E9,
                vin: Ok(other.to_owned()),
            },
            EcuVin {
                id: 0x7EA,
                vin: Err(CoreError::Timeout),
            },
        ];

        assert_eq!(
            functional_vin_lines(&results).expect("lines"),
            [
                "ECU 0x7E8: VIN 1HGCM82633A004352",
                "ECU 0x7E9: VIN 1HGCM82633A004353",
                "ECU 0x7EA: timed out waiting for a reply. Next: check the connection, then run Test adapter",
                "2 ECUs returned different VINs; every value is shown, none is chosen",
            ]
        );
        // The same VIN twice is two lines and no difference line.
        let same = [results[0].clone(), results[0].clone()];
        assert_eq!(functional_vin_lines(&same).expect("lines").len(), 2);
        // Nobody answered: a timeout, not an empty result.
        assert!(functional_vin_lines(&[]).is_err());
    }

    /// SIMULATED. A declined ELM327 VIN read sends nothing, for every method: the plan is
    /// printed and the stream is not written to.
    #[test]
    fn read_vin_elm327_declined_sends_nothing() {
        let target = target(0x7E0, 0x7E8);
        for read in [
            VinRead::Did(target),
            VinRead::Obd(target),
            VinRead::Functional,
        ] {
            let (stream, written) = elm_vin_did();
            let mut answer = Answer::new(false);
            let mut out: Vec<u8> = Vec::new();

            let result = read_vin_elm327(
                stream,
                "COM5 (ELM327 v2.3)",
                &vin_args(false),
                read,
                &mut answer,
                &mut out,
            );

            assert_eq!(result.expect_err("declined"), Failure::Declined);
            assert_eq!(answer.asked, 1);
            assert!(written.lock().unwrap().is_empty(), "{read:?}");
            let text = String::from_utf8(out).expect("utf-8");
            assert!(text.contains("Device: COM5 (ELM327 v2.3)"), "{text}");
            assert!(text.contains("Bus:    found by the adapter"), "{text}");
            // ELM327 keeps its own wording: the plan's whole Action line, pinned.
            let action = match read {
                VinRead::Did(_) => {
                    "send ReadDataByIdentifier (0x22 F190) to this ECU and wait for its reply. \
Read-only."
                }
                VinRead::Obd(_) => {
                    "send OBD mode 09 PID 02 (vehicle information, VIN) to this ECU and wait for \
its reply. Read-only."
                }
                VinRead::Functional => {
                    "send OBD mode 09 PID 02 (vehicle information, VIN) to every ECU and wait for \
each reply. Read-only."
                }
            };
            assert!(text.contains(&format!("Action: {action}\n")), "{text}");
        }
    }

    /// SIMULATED. An ID that does not fit in 11 bits is refused before the plan is printed and
    /// before a byte is written.
    #[test]
    fn read_vin_elm327_refuses_a_29_bit_id_before_the_plan() {
        let (stream, written) = elm_vin_did();
        let mut answer = Answer::new(true);
        let mut out: Vec<u8> = Vec::new();

        let result = read_vin_elm327(
            stream,
            "COM5",
            &vin_args(true),
            VinRead::Did(target(0x18DA_10F1, 0x7E8)),
            &mut answer,
            &mut out,
        );

        assert!(matches!(result, Err(Failure::Operation(_))), "{result:?}");
        assert!(out.is_empty());
        assert!(written.lock().unwrap().is_empty());
        assert_eq!(answer.asked, 0);
    }

    /// SIMULATED. With --yes the plan is printed, the question is skipped, and the one result
    /// line carries the VIN, for the DID method and the mode 09 method.
    #[test]
    fn read_vin_elm327_prints_one_line_with_the_vin() {
        for (stream, read) in [
            (elm_vin_did().0, VinRead::Did(target(0x7E0, 0x7E8))),
            (elm_vin_obd().0, VinRead::Obd(target(0x7E0, 0x7E8))),
        ] {
            let mut answer = Answer::new(false);
            let mut out: Vec<u8> = Vec::new();

            read_vin_elm327(stream, "COM5", &vin_args(true), read, &mut answer, &mut out)
                .expect("read");

            assert_eq!(answer.asked, 0);
            let text = String::from_utf8(out).expect("utf-8");
            assert!(
                text.ends_with("VIN read from ECU 0x7E0 (reply 0x7E8): 1HGCM82633A004352\n"),
                "{text}"
            );
            assert_eq!(text.matches(VIN).count(), 1, "{text}");
        }
    }

    /// SIMULATED. The functional method prints one line per ECU that answered.
    #[test]
    fn read_vin_elm327_functional_prints_a_line_per_ecu() {
        let (stream, _) = elm_vin_obd();
        let mut out: Vec<u8> = Vec::new();

        read_vin_elm327(
            stream,
            "COM5",
            &vin_args(true),
            VinRead::Functional,
            &mut Answer::new(false),
            &mut out,
        )
        .expect("read");

        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.contains("every ECU that answers, request 0x7DF"),
            "{text}"
        );
        assert!(
            text.ends_with("ECU 0x7E8: VIN 1HGCM82633A004352\n"),
            "{text}"
        );
    }

    fn did_args(yes: bool) -> Elm327ReadDidArgs {
        Elm327ReadDidArgs {
            port: crate::request::Elm327Args { port: None },
            target: target(0x7E0, 0x7E8),
            did: 0xF190,
            yes,
        }
    }

    /// SIMULATED. The ELM327 DID read shares the plan with the VIN read, and a decline sends
    /// nothing.
    #[test]
    fn read_did_elm327_declined_sends_nothing() {
        let (stream, written) = elm("7E8 06 62 F1 90 41 42 43");
        let mut out: Vec<u8> = Vec::new();

        let result = read_did_elm327(
            stream,
            "COM5",
            &did_args(false),
            &mut Answer::new(false),
            &mut out,
        );

        assert_eq!(result.expect_err("declined"), Failure::Declined);
        assert!(written.lock().unwrap().is_empty());
        let text = String::from_utf8(out).expect("utf-8");
        assert!(text.contains("ReadDataByIdentifier (0x22 F190)"), "{text}");
        assert!(text.contains("Bus:    found by the adapter"), "{text}");
    }

    /// SIMULATED. A confirmed ELM327 DID read returns the bytes after the echo and prints the
    /// DID line the J2534 read prints.
    #[test]
    fn read_did_elm327_prints_the_did_line() {
        let (stream, _) = elm("7E8 06 62 F1 90 41 42 43");
        let mut out: Vec<u8> = Vec::new();

        let data = read_did_elm327(
            stream,
            "COM5",
            &did_args(true),
            &mut Answer::new(false),
            &mut out,
        )
        .expect("read");

        assert_eq!(data, [0x41, 0x42, 0x43]);
        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.ends_with(&format!(
                "{}\n",
                describe_did_line(0xF190, 0x7E0, 0x7E8, &data)
            )),
            "{text}"
        );
    }

    /// SIMULATED. An ELM327 DID read of a 29-bit ID is refused before the plan and any write.
    #[test]
    fn read_did_elm327_refuses_a_29_bit_id_before_the_plan() {
        let (stream, written) = elm("");
        let mut args = did_args(true);
        args.target = target(0x18DA_10F1, 0x7E8);
        let mut out: Vec<u8> = Vec::new();

        let result = read_did_elm327(stream, "COM5", &args, &mut Answer::new(true), &mut out);

        assert!(matches!(result, Err(Failure::Operation(_))), "{result:?}");
        assert!(out.is_empty());
        assert!(written.lock().unwrap().is_empty());
    }

    fn vin_args_j2534(yes: bool, id_width: CanIdWidth) -> ReadVinArgs {
        ReadVinArgs {
            driver: driver(),
            bus: BusArgs {
                id_width,
                bitrate_bps: 500_000,
            },
            yes,
        }
    }

    /// SIMULATED. A declined J2534 plan connects and sends nothing, for every method, and the
    /// plan's `Action:` line is the whole confirmation sentence (`describe_read_vin_j2534`), so
    /// the Android dialog and this plan show the same text for the same request.
    #[test]
    fn read_vin_declined_sends_nothing() {
        let target = target(0x7E0, 0x7E8);
        let tail = " The adapter returns to ELM327 mode when the USB connection closes.";
        let head = "Action: Read-only. The adapter is switched to J2534 mode and the J2534 driver \
is identified. Then";
        for (read, wanted) in [
            (
                VinRead::Did(target),
                format!(
                    "{head} ReadDataByIdentifier 0x22 F190 (the VIN), a diagnostic read, not a \
write service, is transmitted on the bus to ECU 0x7E0 (reply 0x7E8) and its reply is read.{tail}"
                ),
            ),
            (
                VinRead::Obd(target),
                format!(
                    "{head} OBD mode 09 PID 02 (the VIN), a diagnostic read, not a write service, \
is transmitted on the bus to ECU 0x7E0 (reply 0x7E8) and its reply is read.{tail}"
                ),
            ),
            (
                VinRead::Functional,
                format!(
                    "{head} OBD mode 09 PID 02 (the VIN), a diagnostic read, not a write service, \
is transmitted on the bus to every ECU (request 0x7DF) and the VIN each one answers with is \
shown.{tail}"
                ),
            ),
        ] {
            let log = Rc::new(RefCell::new(Log::default()));
            let args = vin_args_j2534(false, CanIdWidth::Bits11);
            let mut answer = Answer::new(false);
            let mut out: Vec<u8> = Vec::new();
            let transport = admitted(ScriptedBus::new(Rc::clone(&log), Vec::new()));

            let result = match read {
                VinRead::Did(t) => {
                    read_vin(transport, &args, t, FAST, &mut answer, &mut out).map(drop)
                }
                VinRead::Obd(t) => {
                    read_vin_obd(transport, &args, t, FAST, &mut answer, &mut out).map(drop)
                }
                VinRead::Functional => {
                    read_vin_functional(transport, &args, FAST, &mut answer, &mut out).map(drop)
                }
            };

            assert_eq!(result.expect_err("declined"), Failure::Declined, "{read:?}");
            assert_eq!(answer.asked, 1);
            assert!(sent_frames(&log).is_empty(), "{read:?}");
            assert!(log.borrow().connects.is_empty(), "{read:?}");
            let text = String::from_utf8(out).expect("utf-8");
            assert!(text.contains(&wanted), "{text}");
        }
    }

    /// SIMULATED. The J2534 plan's action is the Android dialog's sentence for the same request
    /// (`describe_read_vin_j2534` with the IDs the read sends), for each method on an 11-bit bus.
    /// The CLI and the desktop both print this plan, so they show the Android text too.
    #[test]
    fn a_j2534_vin_plan_is_the_android_dialog_sentence() {
        let log = Rc::new(RefCell::new(Log::default()));
        let transport = admitted(ScriptedBus::new(Rc::clone(&log), Vec::new()));
        let locale = crate::locale::output_locale();
        let target = target(0x7E0, 0x7E8);
        for (read, method, request_id, response_id) in [
            (VinRead::Did(target), VinMethod::Did, 0x7E0, 0x7E8),
            (VinRead::Obd(target), VinMethod::Obd, 0x7E0, 0x7E8),
            (VinRead::Functional, VinMethod::Functional, 0x7DF, 0),
        ] {
            let args = vin_args_j2534(false, CanIdWidth::Bits11);
            let plan = plan_read_vin(&transport, &args, read).expect("plan");

            assert_eq!(
                plan.action,
                describe_read_vin_j2534(method, request_id, response_id, locale),
                "{read:?}"
            );
        }
        assert!(sent_frames(&log).is_empty());
        assert!(log.borrow().connects.is_empty());
    }

    /// SIMULATED. An unidentified driver never reaches a VIN read: it is refused when the
    /// transport is admitted, so no plan is printed and nothing is connected or sent.
    #[test]
    fn read_vin_refuses_an_unidentified_driver_before_the_plan() {
        for identification in unidentified() {
            let log = Rc::new(RefCell::new(Log::default()));
            let transport = ScriptedBus::new(Rc::clone(&log), Vec::new());

            let refused = IdentifiedTransport::admit(transport, &identification);

            assert_refused_for(&refused.err().expect("unidentified"), &identification);
            assert!(log.borrow().connects.is_empty());
            assert!(sent_frames(&log).is_empty());
        }
    }

    /// SIMULATED (a scripted CAN bus; no captured 29-bit reply exists). On a 29-bit bus the
    /// functional method sends 09 02 to 0x18DB33F1 once, prints one line per ECU that answered,
    /// and the plan names 0x18DB33F1.
    #[test]
    fn read_vin_functional_29_bit_sends_one_request_to_18db33f1_and_prints_a_line_per_ecu() {
        let log = Rc::new(RefCell::new(Log::default()));
        let answer = [0x49, 0x02, 0x01, 0x41, 0x42];
        let transport = ScriptedBus::new(
            Rc::clone(&log),
            vec![(0x18DB_33F1, Ecu::new(0x18DA_F110, &answer))],
        );
        let mut out: Vec<u8> = Vec::new();

        let results = read_vin_functional(
            admitted(transport),
            &vin_args_j2534(true, CanIdWidth::Bits29),
            FAST,
            &mut Answer::new(false),
            &mut out,
        )
        .expect("read");

        assert_eq!(results.len(), 1);
        assert!(results[0].vin.is_err());
        let sent = sent_frames(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            &sent[0][..8],
            &[0x18, 0xDB, 0x33, 0xF1, 0x02, 0x09, 0x02, 0x00]
        );
        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.contains("is transmitted on the bus to every ECU (request 0x18DB33F1)"),
            "{text}"
        );
        assert!(text.contains("\nECU 0x18DAF110: "), "{text}");
    }

    /// SIMULATED (a scripted CAN bus). The DID method sends 22 F1 90 to the one ECU, and a reply
    /// that is not a VIN is refused with its bytes. The VIN reply itself is multi-frame, which
    /// this scripted bus does not carry; the VIN check is tested through the ELM327 stream.
    #[test]
    fn read_vin_sends_the_did_request_and_refuses_a_reply_that_is_not_a_vin() {
        let log = Rc::new(RefCell::new(Log::default()));
        let answer = [0x62, 0xF1, 0x90, 0x41, 0x42];
        let transport = ScriptedBus::new(Rc::clone(&log), vec![(0x7E0, Ecu::new(0x7E8, &answer))]);

        let result = read_vin(
            admitted(transport),
            &vin_args_j2534(true, CanIdWidth::Bits11),
            target(0x7E0, 0x7E8),
            FAST,
            &mut Answer::new(false),
            &mut Vec::<u8>::new(),
        );

        assert_eq!(
            result.expect_err("not a VIN"),
            Failure::Operation("the reply from ECU 0x7E8 is not a VIN: 41 42".to_owned())
        );
        let sent = sent_frames(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            &sent[0][..8],
            &[0x00, 0x00, 0x07, 0xE0, 0x03, 0x22, 0xF1, 0x90]
        );
    }

    /// SIMULATED (a scripted CAN bus). The mode 09 method sends 09 02 to the one ECU.
    #[test]
    fn read_vin_obd_sends_mode_09_to_the_one_ecu() {
        let log = Rc::new(RefCell::new(Log::default()));
        let answer = [0x49, 0x02, 0x01, 0x41, 0x42];
        let transport = ScriptedBus::new(Rc::clone(&log), vec![(0x7E0, Ecu::new(0x7E8, &answer))]);

        let result = read_vin_obd(
            admitted(transport),
            &vin_args_j2534(true, CanIdWidth::Bits11),
            target(0x7E0, 0x7E8),
            FAST,
            &mut Answer::new(false),
            &mut Vec::<u8>::new(),
        );

        assert!(matches!(result, Err(Failure::Operation(_))), "{result:?}");
        let sent = sent_frames(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            &sent[0][..8],
            &[0x00, 0x00, 0x07, 0xE0, 0x02, 0x09, 0x02, 0x00]
        );
    }

    /// SIMULATED (a scripted CAN bus). The functional method sends 09 02 to 0x7DF once and prints
    /// one line per ECU that answered, here the line of an ECU whose reply is not a VIN.
    #[test]
    fn read_vin_functional_sends_one_request_to_7df_and_prints_a_line_per_ecu() {
        let log = Rc::new(RefCell::new(Log::default()));
        let answer = [0x49, 0x02, 0x01, 0x41, 0x42];
        let transport = ScriptedBus::new(Rc::clone(&log), vec![(0x7DF, Ecu::new(0x7E8, &answer))]);
        let mut out: Vec<u8> = Vec::new();

        let results = read_vin_functional(
            admitted(transport),
            &vin_args_j2534(true, CanIdWidth::Bits11),
            FAST,
            &mut Answer::new(false),
            &mut out,
        )
        .expect("read");

        assert_eq!(results.len(), 1);
        assert!(results[0].vin.is_err());
        let sent = sent_frames(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            &sent[0][..8],
            &[0x00, 0x00, 0x07, 0xDF, 0x02, 0x09, 0x02, 0x00]
        );
        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.contains("is transmitted on the bus to every ECU (request 0x7DF)"),
            "{text}"
        );
        assert!(text.contains("\nECU 0x7E8: "), "{text}");
    }

    /// SIMULATED. An execute-only VIN read sends nothing when the transport is not identified:
    /// `admit` refuses the unidentified driver, so no execute function gets a transport, and a
    /// transport that no longer declares the bus is refused by the run's own pre-flight check
    /// before it connects, for every method.
    #[test]
    fn execute_read_vin_sends_nothing_when_the_transport_is_not_identified() {
        for identification in unidentified() {
            let log = Rc::new(RefCell::new(Log::default()));
            let transport = ScriptedBus::new(Rc::clone(&log), Vec::new());

            let refused = IdentifiedTransport::admit(transport, &identification);

            assert_refused_for(&refused.err().expect("unidentified"), &identification);
            assert!(log.borrow().connects.is_empty());
            assert!(sent_frames(&log).is_empty());
        }
        let args = vin_args_j2534(false, CanIdWidth::Bits11);
        let ecu = target(0x7E0, 0x7E8);
        for method in 0..3 {
            let log = Rc::new(RefCell::new(Log::default()));
            let mut no_bus = ScriptedBus::new(Rc::clone(&log), Vec::new());
            no_bus.capabilities = Capabilities {
                buses: Vec::new(),
                pin_control: false,
                programming_voltage: false,
            };
            let transport = admitted(no_bus);

            let result = match method {
                0 => execute_read_vin(transport, &args, ecu, FAST).map(drop),
                1 => execute_read_vin_obd(transport, &args, ecu, FAST).map(drop),
                _ => execute_read_vin_functional(transport, &args, FAST).map(drop),
            };

            assert!(matches!(result, Err(Failure::Unsupported(_))), "{result:?}");
            assert!(log.borrow().connects.is_empty(), "method {method}");
            assert!(sent_frames(&log).is_empty(), "method {method}");
        }
    }

    /// SIMULATED (a scripted CAN bus). The execute-only reads connect once, ask nothing, print
    /// nothing and send exactly the request of their method: 22 F1 90 to the one ECU, 09 02 to
    /// the one ECU, and 09 02 to 0x7DF. The scripted bus carries no multi-frame VIN reply, so the
    /// replies are refused as not a VIN; the VIN check itself is tested through the ELM327 stream.
    #[test]
    fn execute_read_vin_sends_exactly_the_request_of_each_method() {
        let args = vin_args_j2534(false, CanIdWidth::Bits11);
        let ecu = target(0x7E0, 0x7E8);
        let did_reply = [0x62, 0xF1, 0x90, 0x41, 0x42];
        let obd_reply = [0x49, 0x02, 0x01, 0x41, 0x42];

        let log = Rc::new(RefCell::new(Log::default()));
        let bus = ScriptedBus::new(Rc::clone(&log), vec![(0x7E0, Ecu::new(0x7E8, &did_reply))]);
        let result = execute_read_vin(admitted(bus), &args, ecu, FAST);
        assert_eq!(
            result.expect_err("not a VIN"),
            Failure::Operation("the reply from ECU 0x7E8 is not a VIN: 41 42".to_owned())
        );
        assert_eq!(log.borrow().connects.len(), 1);
        let sent = sent_frames(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            &sent[0][..8],
            &[0x00, 0x00, 0x07, 0xE0, 0x03, 0x22, 0xF1, 0x90]
        );

        let log = Rc::new(RefCell::new(Log::default()));
        let bus = ScriptedBus::new(Rc::clone(&log), vec![(0x7E0, Ecu::new(0x7E8, &obd_reply))]);
        let result = execute_read_vin_obd(admitted(bus), &args, ecu, FAST);
        assert!(matches!(result, Err(Failure::Operation(_))), "{result:?}");
        assert_eq!(log.borrow().connects.len(), 1);
        let sent = sent_frames(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            &sent[0][..8],
            &[0x00, 0x00, 0x07, 0xE0, 0x02, 0x09, 0x02, 0x00]
        );

        let log = Rc::new(RefCell::new(Log::default()));
        let bus = ScriptedBus::new(Rc::clone(&log), vec![(0x7DF, Ecu::new(0x7E8, &obd_reply))]);
        let results = execute_read_vin_functional(admitted(bus), &args, FAST).expect("read");
        assert_eq!(results.len(), 1);
        assert_eq!(log.borrow().connects.len(), 1);
        let sent = sent_frames(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            &sent[0][..8],
            &[0x00, 0x00, 0x07, 0xDF, 0x02, 0x09, 0x02, 0x00]
        );
    }
}
