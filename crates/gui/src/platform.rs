// SPDX-License-Identifier: GPL-3.0-only
use std::cmp::Reverse;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use opencardev_commands::adapters::{self, Adapter, Elm327Port, PortRole, RegistryView};
use opencardev_commands::request::{
    BusArgs, DriverArgs, Elm327Args, MonitorArgs, ReadDidArgs, ScanArgs, Target,
};
use opencardev_commands::{
    DebugLog, Failure, elm327_read_did, monitor, open_elm327, open_elm327_stream,
    open_elm327_stream_named, open_transport, open_transport_identified, ops,
};
use opencardev_core::CanIdWidth;
use opencardev_present::{
    EcuIdPair, describe_current_data_read, describe_dtc_read, describe_find_ecus,
    describe_read_did, describe_terminal_send, did_result_lines, did_title, dtc_result_title,
    plan_lines,
};
use opencardev_services::exchange::Timing;
use opencardev_services::obd::DtcList;
use serde::Serialize;

use crate::backend::TransportSpec;

/// One adapter the user can pick. Choosing it fills the form with `transport`; the webview
/// copies it and decides nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdapterOption {
    /// The line the choice is shown as, worded here.
    pub label: String,
    /// Whether this program can use it. An unusable choice is listed so the user sees why, and
    /// is not selectable.
    pub usable: bool,
    pub transport: TransportSpec,
}

/// The adapters found, as the text the CLI prints and as choices, usable ones first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Listing {
    pub lines: Vec<String>,
    pub options: Vec<AdapterOption>,
}

fn bits(view: RegistryView) -> &'static str {
    match view {
        RegistryView::Bits32 => "32-bit",
        RegistryView::Bits64 => "64-bit",
    }
}

/// A registered J2534 device as a choice. A driver in the other bitness, or with no library path,
/// is listed with the reason and is not usable.
fn j2534_option(adapter: &Adapter, own: RegistryView) -> AdapterOption {
    let name = adapter.name.as_deref().unwrap_or(&adapter.key);
    let version = adapter.version;
    let (label, usable) = if adapter.view != own {
        (
            format!(
                "{name} (J2534 {version}, {}; this {} app cannot load it)",
                bits(adapter.view),
                bits(own)
            ),
            false,
        )
    } else if version != adapters::API_VERSION {
        // The identity gate refuses any other API text, so the choice would only end in a refusal.
        (
            format!(
                "{name} (J2534 {version}, {}; OpenCarDev-Diag needs J2534 API {})",
                bits(adapter.view),
                adapters::API_VERSION
            ),
            false,
        )
    } else if adapter.function_library.is_none() {
        (
            format!("{name} (J2534 {version}; no driver path is registered)"),
            false,
        )
    } else {
        (
            format!("{name} (J2534 {version}, {})", bits(adapter.view)),
            true,
        )
    };
    AdapterOption {
        label,
        usable,
        transport: TransportSpec::J2534 {
            driver: adapter.function_library.clone().unwrap_or_default(),
            // The device name PassThruOpen is given is the registered `Name` (the OpenDIAG driver
            // accepts `J2534-1:` plus the name in its settings, "OpenDIAG"), not the registry
            // subkey, which reads "OpenDIAG - OpenDIAG". The subkey is the fallback.
            device: adapter.name.clone().unwrap_or_else(|| adapter.key.clone()),
        },
    }
}

/// An OpenDIAG serial port as a choice. Only the protocol port (USB interface 0) is usable.
fn elm327_option(port: &Elm327Port) -> AdapterOption {
    let (role, usable) = match port.role() {
        PortRole::Protocol => ("protocol port", true),
        PortRole::NotProtocol => ("not the protocol port", false),
        PortRole::Unknown => ("role unknown", true),
    };
    AdapterOption {
        label: format!("{} ({role})", port.name),
        usable,
        transport: TransportSpec::Elm327 {
            port: Some(port.name.clone()),
        },
    }
}

/// Newest J2534 version first among the usable choices, then the unusable ones.
fn j2534_options(found: &[Adapter], own: RegistryView) -> Vec<AdapterOption> {
    let mut keyed: Vec<_> = found
        .iter()
        .map(|adapter| (j2534_option(adapter, own), adapter.version))
        .collect();
    keyed.sort_by_key(|(option, version)| (!option.usable, Reverse(*version)));
    keyed.into_iter().map(|(option, _)| option).collect()
}

fn elm327_options(ports: &[Elm327Port]) -> Vec<AdapterOption> {
    let mut options: Vec<_> = ports.iter().map(elm327_option).collect();
    options.sort_by_key(|option| !option.usable);
    options
}

/// The adapter a DID read goes through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterChoice {
    J2534(DriverArgs),
    Elm327(Elm327Args),
}

/// A DID read as the backend holds it between its plan and its run: the adapter, the ECU and the
/// DID, all already validated. The webview never supplies this at run time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRequest {
    pub adapter: AdapterChoice,
    pub request_id: u32,
    pub response_id: u32,
    pub did: u16,
}

/// One operation the user can confirm, as the backend holds it between its plan and its run: the
/// adapter and everything the operation sends, already validated. The webview never supplies this
/// at run time, only the plan id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    ReadDid(ReadRequest),
    /// One DTC list from every ECU, over ELM327.
    ReadDtcs {
        port: Elm327Args,
        list: DtcList,
    },
    /// The current data (mode 01) the scan decodes, from every ECU, over ELM327.
    ReadCurrentData {
        port: Elm327Args,
    },
    /// TesterPresent to each `(request, response)` pair, over ELM327.
    FindEcus {
        port: Elm327Args,
        candidates: Vec<(u32, u32)>,
    },
    /// TesterPresent to each target, over J2534.
    Scan {
        driver: DriverArgs,
        targets: Vec<Target>,
    },
    /// One command that passed the read-only allow-list, as confirmed (normalised), over ELM327.
    Terminal {
        port: Elm327Args,
        command: String,
    },
    /// A listen-only CAN capture over ELM327, as confirmed. The GUI plan is the confirmation, so
    /// `yes` is set and the capture itself never asks.
    Monitor(MonitorArgs),
}

impl Request {
    /// The heading of this operation's result.
    pub fn title(&self) -> String {
        match self {
            Self::ReadDid(request) => did_title(request.did, request.request_id),
            Self::ReadDtcs { list, .. } => dtc_result_title(*list),
            Self::ReadCurrentData { .. } => "Current data".to_owned(),
            Self::FindEcus { .. } => "Find ECUs".to_owned(),
            Self::Scan { .. } => "Scan".to_owned(),
            Self::Terminal { command, .. } => format!("Terminal: {command}"),
            Self::Monitor(_) => "CAN monitor".to_owned(),
        }
    }
}

/// The raw CAN bus a J2534 DID read runs on: 11-bit IDs at 500 kbit/s, as the Android app does.
const BUS: BusArgs = BusArgs {
    id_width: CanIdWidth::Bits11,
    bitrate_bps: 500_000,
};

fn scan_args(driver: &DriverArgs, targets: &[Target]) -> ScanArgs {
    ScanArgs {
        driver: driver.clone(),
        bus: BUS,
        targets: targets.to_vec(),
        yes: false,
    }
}

fn j2534_args(driver: &DriverArgs, request: &ReadRequest) -> ReadDidArgs {
    ReadDidArgs {
        driver: driver.clone(),
        bus: BUS,
        target: Target {
            request_id: request.request_id,
            response_id: request.response_id,
        },
        did: request.did,
        yes: false,
    }
}

/// Asks the operation that is running to end early. Only a capture honours it (it stops at its
/// next frame or quiet read and still closes the adapter's channel); every other operation is a
/// short request and runs to its end. The backend clears it before each run.
#[derive(Debug, Clone, Default)]
pub struct StopFlag(Arc<AtomicBool>);

impl StopFlag {
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub(crate) fn set(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub(crate) fn clear(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// What the backend needs from the machine: opening a driver or a serial port and running the
/// shared command on it. Each method returns the finished result lines, worded by the shared
/// crates. The real implementation loads drivers and opens ports; the tests script it.
///
/// Every method runs inside the worker thread and builds and drops its transport there.
pub trait Platform: Send + Sync + 'static {
    /// The registered J2534 devices, or why the platform cannot list them.
    fn list_j2534(&self) -> Result<Listing, Failure>;
    /// The OpenDIAG serial ports. Opens nothing.
    fn list_elm327(&self) -> Result<Listing, Failure>;
    /// What the J2534 driver reports about itself, after the identity gate.
    fn j2534_info(&self, driver: &DriverArgs) -> Result<Vec<String>, Failure>;
    /// Pin 16, after the identity gate.
    fn j2534_voltage(&self, driver: &DriverArgs) -> Result<Vec<String>, Failure>;
    /// The adapter's identity lines, shown even when the `ATRV` reply is not a voltage.
    fn elm327_info(&self, port: &Elm327Args) -> Result<Vec<String>, Failure>;
    /// The adapter's identity lines and its `ATRV` reply as a voltage.
    fn elm327_voltage(&self, port: &Elm327Args) -> Result<Vec<String>, Failure>;
    /// What `request` would send, as plan lines. Over J2534 this opens the driver, runs the
    /// identity gate and the capability checks, then closes it again (nothing is connected or
    /// sent). Over ELM327 it is the confirmation text and touches no adapter.
    fn plan(&self, request: &Request) -> Result<Vec<String>, Failure>;
    /// Runs `request` and returns its result lines. Opens the adapter again and repeats every
    /// check, so a plan made earlier never runs on an adapter that has changed.
    fn run(&self, request: &Request, stop: &StopFlag) -> Result<Vec<String>, Failure>;
    /// Starts recording the adapter's console to a new file in `folder`, from `port` or the one
    /// console port the platform lists. Read-only: the console is only read, so this is not a
    /// request that needs a plan or a confirmation, and it runs beside any other operation.
    fn debug_log_start(
        &self,
        _folder: &str,
        _port: Option<&str>,
        _evidence: &str,
    ) -> Result<Box<dyn DebugLogRun>, Failure> {
        Err(Failure::Unsupported(
            "the debug log is not available on this platform".to_owned(),
        ))
    }
}

/// A debug log in progress, as the backend holds it between the switch going on and off.
pub trait DebugLogRun: Send {
    /// The lines shown when it started.
    fn started_lines(&self) -> Vec<String>;
    /// Stops it and returns the lines shown when it ended. A failed write to the file is the
    /// failure, so a log is never silently short.
    fn stop(self: Box<Self>) -> Result<Vec<String>, Failure>;
}

/// The output of a shared command, which writes lines to a sink, as separate lines.
pub(crate) fn lines_of(output: Vec<u8>) -> Vec<String> {
    String::from_utf8_lossy(&output)
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Runs `command` against a buffer and returns what it wrote.
fn captured<T>(
    command: impl FnOnce(&mut dyn std::io::Write) -> Result<T, Failure>,
) -> Result<Vec<String>, Failure> {
    let mut out: Vec<u8> = Vec::new();
    command(&mut out)?;
    Ok(lines_of(out))
}

/// The platform's real drivers and ports.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealPlatform;

impl Platform for RealPlatform {
    /// Reads both registry views. A 32-bit driver cannot be loaded into this 64-bit program, so
    /// the list names the view of each entry and the user can tell which can be used.
    fn list_j2534(&self) -> Result<Listing, Failure> {
        let found = adapters::list_in(adapters::listed_views())?;
        Ok(Listing {
            lines: captured(|out| adapters::render(&found, out))?,
            options: j2534_options(&found, adapters::own_view()),
        })
    }

    fn list_elm327(&self) -> Result<Listing, Failure> {
        let found = adapters::list_elm327()?;
        Ok(Listing {
            lines: captured(|out| adapters::render_elm327(&found, out))?,
            options: elm327_options(&found),
        })
    }

    fn j2534_info(&self, driver: &DriverArgs) -> Result<Vec<String>, Failure> {
        let (_transport, identification) = open_transport_identified(driver)?;
        Ok(ops::j2534_info_lines(&identification))
    }

    fn j2534_voltage(&self, driver: &DriverArgs) -> Result<Vec<String>, Failure> {
        let mut transport = open_transport(driver)?;
        captured(|out| ops::voltage(&mut transport, out))
    }

    fn elm327_info(&self, port: &Elm327Args) -> Result<Vec<String>, Failure> {
        let (mut transport, adapter) = open_elm327(port)?;
        captured(|out| ops::elm327_info(&mut transport, &adapter, out))
    }

    fn elm327_voltage(&self, port: &Elm327Args) -> Result<Vec<String>, Failure> {
        let (mut transport, adapter) = open_elm327(port)?;
        captured(|out| ops::elm327_voltage(&mut transport, &adapter, out))
    }

    fn plan(&self, request: &Request) -> Result<Vec<String>, Failure> {
        match request {
            Request::ReadDid(request) => plan_read_did(request),
            Request::ReadDtcs { list, .. } => Ok(vec![describe_dtc_read(*list)]),
            Request::ReadCurrentData { .. } => Ok(vec![describe_current_data_read()]),
            Request::FindEcus { candidates, .. } => {
                let pairs: Vec<EcuIdPair> = candidates
                    .iter()
                    .map(|&(request_id, response_id)| EcuIdPair {
                        request_id,
                        response_id,
                    })
                    .collect();
                Ok(vec![describe_find_ecus(&pairs)])
            }
            Request::Scan { driver, targets } => {
                let transport = open_transport(driver)?;
                let plan = ops::plan_scan(&transport, &scan_args(driver, targets))?;
                Ok(plan_lines(&plan))
            }
            Request::Terminal { command, .. } => Ok(vec![describe_terminal_send(command)]),
            Request::Monitor(args) => Ok(monitor::plan_lines(
                args.port
                    .port
                    .as_deref()
                    .unwrap_or("the OpenDIAG serial port"),
                args,
            )),
        }
    }

    fn run(&self, request: &Request, stop: &StopFlag) -> Result<Vec<String>, Failure> {
        match request {
            Request::ReadDid(request) => read_did(request).map(|data| did_result_lines(&data)),
            Request::ReadDtcs { port, list } => {
                ops::dtc_lines_on_stream(open_elm327_stream(port)?, *list)
            }
            Request::ReadCurrentData { port } => {
                ops::current_data_lines_on_stream(open_elm327_stream(port)?)
            }
            Request::FindEcus { port, candidates } => {
                ops::find_ecus_lines_on_stream(open_elm327_stream(port)?, candidates)
            }
            Request::Scan { driver, targets } => {
                let transport = open_transport(driver)?;
                let results =
                    ops::execute_scan(transport, &scan_args(driver, targets), Timing::default())?;
                Ok(ops::scan_result_lines(&results))
            }
            Request::Terminal { port, command } => {
                ops::terminal_on_stream(open_elm327_stream(port)?, command)
            }
            Request::Monitor(args) => run_monitor(args, stop),
        }
    }

    fn debug_log_start(
        &self,
        folder: &str,
        port: Option<&str>,
        evidence: &str,
    ) -> Result<Box<dyn DebugLogRun>, Failure> {
        let log = DebugLog::start_form(folder, port, evidence)?;
        Ok(Box::new(RealDebugLog(log)))
    }
}

/// The real debug log: the shared command's capture, held until the switch goes off.
struct RealDebugLog(DebugLog);

impl DebugLogRun for RealDebugLog {
    fn started_lines(&self) -> Vec<String> {
        vec![self.0.started_line()]
    }

    fn stop(self: Box<Self>) -> Result<Vec<String>, Failure> {
        Ok(vec![self.0.stop()?.describe()])
    }
}

/// A confirmed capture: the port is opened and identified as for every ELM327 operation, the
/// capture runs through the shared command, and its screen lines are the result. The log file,
/// when one is named, is written by the shared command too.
fn run_monitor(args: &MonitorArgs, stop: &StopFlag) -> Result<Vec<String>, Failure> {
    let (stream, adapter) = open_elm327_stream_named(&args.port)?;
    let mut out: Vec<u8> = Vec::new();
    monitor::run_on_stream(
        stream,
        &adapter,
        args,
        &monitor::Timing::default(),
        &mut out,
        &mut || !stop.is_set(),
    )?;
    Ok(lines_of(out))
}

/// A DID read's plan: over J2534 the driver is opened for the identity gate and the checks and
/// closed again; over ELM327 it is the confirmation text and no adapter is touched.
fn plan_read_did(request: &ReadRequest) -> Result<Vec<String>, Failure> {
    match &request.adapter {
        AdapterChoice::J2534(driver) => {
            let transport = open_transport(driver)?;
            let plan = ops::plan_read_did(&transport, &j2534_args(driver, request))?;
            Ok(plan_lines(&plan))
        }
        AdapterChoice::Elm327(_) => Ok(vec![describe_read_did(
            request.request_id,
            request.response_id,
            request.did,
        )]),
    }
}

/// Reads the DID and returns the bytes after its echo.
fn read_did(request: &ReadRequest) -> Result<Vec<u8>, Failure> {
    match &request.adapter {
        AdapterChoice::J2534(driver) => {
            let transport = open_transport(driver)?;
            ops::execute_read_did(transport, &j2534_args(driver, request), Timing::default())
        }
        AdapterChoice::Elm327(port) => {
            elm327_read_did(port, request.request_id, request.response_id, request.did)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Planning an ELM327 read is text only: a port that does not exist is never opened, so the
    /// plan succeeds, and nothing is sent to an adapter before the user confirms.
    #[test]
    fn planning_an_elm327_read_opens_no_port() {
        let request = ReadRequest {
            adapter: AdapterChoice::Elm327(Elm327Args {
                port: Some("NO-SUCH-PORT".to_owned()),
            }),
            request_id: 0x7E0,
            response_id: 0x7E8,
            did: 0xF190,
        };

        let lines = RealPlatform.plan(&Request::ReadDid(request)).expect("plan");

        assert_eq!(
            lines,
            [describe_read_did(0x7E0, 0x7E8, 0xF190)],
            "the plan is the shared confirmation text"
        );
    }

    fn adapter(view: RegistryView, version: &'static str, library: Option<&str>) -> Adapter {
        Adapter {
            view,
            version,
            key: "OpenDIAG - OpenDIAG".to_owned(),
            name: Some("OpenDIAG".to_owned()),
            function_library: library.map(str::to_owned),
        }
    }

    /// A 64-bit program lists a 32-bit driver with the reason and does not offer it.
    #[test]
    fn a_driver_of_the_other_bitness_is_listed_but_not_usable() {
        let option = j2534_option(
            &adapter(RegistryView::Bits32, "05.00", Some("C:/a32.dll")),
            RegistryView::Bits64,
        );

        assert!(!option.usable);
        assert_eq!(
            option.label,
            "OpenDIAG (J2534 05.00, 32-bit; this 64-bit app cannot load it)"
        );
    }

    #[test]
    fn a_driver_without_a_path_is_not_usable_and_a_matching_one_is() {
        let none = j2534_option(
            &adapter(RegistryView::Bits64, "05.00", None),
            RegistryView::Bits64,
        );
        let good = j2534_option(
            &adapter(RegistryView::Bits64, "05.00", Some("C:/a64.dll")),
            RegistryView::Bits64,
        );

        assert!(!none.usable);
        assert_eq!(
            none.label,
            "OpenDIAG (J2534 05.00; no driver path is registered)"
        );
        assert!(good.usable);
        assert_eq!(good.label, "OpenDIAG (J2534 05.00, 64-bit)");
        assert_eq!(
            good.transport,
            TransportSpec::J2534 {
                driver: "C:/a64.dll".to_owned(),
                device: "OpenDIAG".to_owned()
            }
        );
    }

    /// The device name is the registered Name, not the subkey; with no Name the subkey is used.
    #[test]
    fn the_device_name_is_the_registered_name_not_the_subkey() {
        let named = j2534_option(
            &adapter(RegistryView::Bits64, "05.00", Some("C:/a64.dll")),
            RegistryView::Bits64,
        );
        let mut unnamed_adapter = adapter(RegistryView::Bits64, "05.00", Some("C:/a64.dll"));
        unnamed_adapter.name = None;
        let unnamed = j2534_option(&unnamed_adapter, RegistryView::Bits64);

        let device = |option: &AdapterOption| match &option.transport {
            TransportSpec::J2534 { device, .. } => device.clone(),
            TransportSpec::Elm327 { .. } => String::new(),
        };
        assert_eq!(device(&named), "OpenDIAG");
        assert_eq!(device(&unnamed), "OpenDIAG - OpenDIAG");
    }

    /// A 04.04 driver of the right bitness is listed with the OD-5 reason and not offered.
    #[test]
    fn a_04_04_driver_is_listed_but_not_usable() {
        let option = j2534_option(
            &adapter(RegistryView::Bits64, "04.04", Some("C:/b64.dll")),
            RegistryView::Bits64,
        );

        assert!(!option.usable);
        assert_eq!(
            option.label,
            "OpenDIAG (J2534 04.04, 64-bit; OpenCarDev-Diag needs J2534 API 05.00)"
        );
    }

    /// Usable first, then the unusable ones, 05.00 before 04.04 in each, so the first choice is the one to select.
    #[test]
    fn choices_put_the_usable_newest_version_first() {
        let found = [
            adapter(RegistryView::Bits32, "05.00", Some("C:/a32.dll")),
            adapter(RegistryView::Bits64, "04.04", Some("C:/b64.dll")),
            adapter(RegistryView::Bits64, "05.00", Some("C:/a64.dll")),
        ];

        let options = j2534_options(&found, RegistryView::Bits64);

        let drivers: Vec<_> = options
            .iter()
            .map(|option| match &option.transport {
                TransportSpec::J2534 { driver, .. } => driver.as_str(),
                TransportSpec::Elm327 { .. } => "",
            })
            .collect();
        assert_eq!(drivers, ["C:/a64.dll", "C:/a32.dll", "C:/b64.dll"]);
        assert_eq!(
            options
                .iter()
                .map(|option| option.usable)
                .collect::<Vec<_>>(),
            [true, false, false]
        );
    }

    #[test]
    fn only_the_protocol_port_is_offered_first() {
        let ports = [
            Elm327Port {
                name: "COM6".to_owned(),
                interface: Some(2),
            },
            Elm327Port {
                name: "COM5".to_owned(),
                interface: Some(0),
            },
        ];

        let options = elm327_options(&ports);

        assert_eq!(options[0].label, "COM5 (protocol port)");
        assert!(options[0].usable);
        assert_eq!(options[1].label, "COM6 (not the protocol port)");
        assert!(!options[1].usable);
        assert_eq!(
            options[0].transport,
            TransportSpec::Elm327 {
                port: Some("COM5".to_owned())
            }
        );
    }

    #[test]
    fn captured_output_becomes_one_entry_per_line() {
        assert_eq!(lines_of(b"a\nb\r\nc\n".to_vec()), ["a", "b", "c"]);
        assert!(lines_of(Vec::new()).is_empty());
    }

    #[test]
    fn a_failing_command_returns_its_failure_not_partial_lines() {
        let result = captured::<()>(|out| {
            out.write_all(b"half").expect("write");
            Err(Failure::Operation("boom".to_owned()))
        });
        assert_eq!(result, Err(Failure::Operation("boom".to_owned())));
    }
}
