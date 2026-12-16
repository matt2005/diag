// SPDX-License-Identifier: GPL-3.0-only
use std::sync::{Arc, Mutex, PoisonError};

use opencardev_commands::request::{
    DriverArgs, Elm327Args, MonitorArgs, MonitorForm, Target, VinRead,
};
use opencardev_commands::script::{load_bytes, parse_evidence, review_lines};
use opencardev_commands::{Failure, dbc, output_locale};
use opencardev_core::CanIdWidth;
use opencardev_dashboard::Transport;
use opencardev_present::{
    Message, TERMINAL_NOTICE, VinMethod, normalise_terminal_command, parse_ecu_pairs, parse_id,
    parse_read_did_fields, terminal_refusal,
};
use opencardev_services::obd::DtcList;
use serde::{Deserialize, Serialize};

use crate::dashboard::{
    DashboardHub, DashboardInput, DashboardRequest, DashboardView, path_of, run_session,
};
use crate::error::{ErrorKind, GuiError};
use crate::plans::{Clock, PLAN_LIFETIME, PlanId, PlanStore, SystemClock};
use crate::platform::{
    AdapterChoice, DebugLogRun, Listing, LoadedDbc, MonitorRequest, Platform, ReadRequest,
    ReadVinRequest, RealPlatform, Request, ScriptRequest, StopFlag,
};
use crate::worker::Worker;

/// Which adapter path a call uses, as the webview sends it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "transport", rename_all = "snake_case")]
pub enum TransportSpec {
    /// The OpenDIAG J2534 driver: the library path and the device name given to `PassThruOpen`.
    J2534 { driver: String, device: String },
    /// The OpenDIAG serial port. No port means the one OpenDIAG port on USB interface 0.
    Elm327 { port: Option<String> },
}

/// The form of a DID read, as the webview sends it: the adapter and three hex fields as typed.
/// The backend parses them with the shared parsers; the webview checks nothing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReadDidInput {
    pub transport: TransportSpec,
    pub request_id: String,
    pub response_id: String,
    pub did: String,
}

/// How a VIN is asked for, as the webview names it. The tags are the ones `VinMethod::parse`
/// takes; a tag outside them does not deserialize, so nothing is guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VinMethodChoice {
    Did,
    Obd,
    Functional,
}

impl From<VinMethodChoice> for VinMethod {
    fn from(choice: VinMethodChoice) -> Self {
        match choice {
            VinMethodChoice::Did => Self::Did,
            VinMethodChoice::Obd => Self::Obd,
            VinMethodChoice::Functional => Self::Functional,
        }
    }
}

/// The form of a VIN read, as the webview sends it: the adapter, the method and the two ID fields
/// as typed. The IDs are read only for the methods that name an ECU; the functional method sends
/// to every ECU and ignores them. The backend parses them with the shared parsers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReadVinInput {
    pub transport: TransportSpec,
    pub method: VinMethodChoice,
    pub request_id: String,
    pub response_id: String,
}

/// Which trouble code list to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DtcChoice {
    Stored,
    Pending,
    Permanent,
}

impl From<DtcChoice> for DtcList {
    fn from(choice: DtcChoice) -> Self {
        match choice {
            DtcChoice::Stored => Self::Stored,
            DtcChoice::Pending => Self::Pending,
            DtcChoice::Permanent => Self::Permanent,
        }
    }
}

/// A trouble code read over the ELM327 serial port (no port means the OpenDIAG port).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReadDtcsInput {
    pub port: Option<String>,
    pub list: DtcChoice,
}

/// A current-data scan over the ELM327 serial port.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReadCurrentDataInput {
    pub port: Option<String>,
}

/// A find-ECUs probe over ELM327: the pairs as typed (`7E0:7E8, 7E1:7E9`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FindEcusInput {
    pub port: Option<String>,
    pub pairs: String,
}

/// A TesterPresent scan over J2534: the driver, the device and the pairs as typed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ScanInput {
    pub driver: String,
    pub device: String,
    pub pairs: String,
}

/// A script or DBC file the reader refuses is bad input, so it is a usage error, not an adapter
/// failure. The text is the reader's own words, with the file name and the line.
fn refused(failure: Failure) -> GuiError {
    GuiError::new(ErrorKind::Usage, failure.to_string())
}

/// A file's name and its text as the window read it. Checking a script or summarising a DBC file
/// uses only this: nothing is sent and no adapter is opened.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileTextInput {
    pub source: String,
    pub text: String,
}

/// A diagnostic script run over J2534, as typed: the driver and device, the evidence, the script as
/// read, and the folder for the run record. An empty folder means no record is written.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ScriptInput {
    pub driver: String,
    pub device: String,
    pub evidence: String,
    pub source: String,
    pub text: String,
    pub record_folder: Option<String>,
}

/// A listen-only CAN capture over the ELM327 serial port, every field as typed. An empty field takes
/// its default; the backend checks them with the shared parsers and the webview checks nothing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MonitorInput {
    pub port: Option<String>,
    pub bitrate: String,
    pub seconds: String,
    pub frames: String,
    pub evidence: String,
    pub format: String,
    /// The log file to create. Empty means the frames are shown and nothing is saved.
    pub out: Option<String>,
}

/// One terminal command over ELM327, as typed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TerminalInput {
    pub port: Option<String>,
    pub command: String,
}

/// What the terminal's input needs to show: why the allow-list refuses the typed command (`None`
/// when it is allowed) and the standing notice under the terminal. Both are Rust text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TerminalCheck {
    pub refusal: Option<String>,
    pub notice: String,
}

/// Result lines, already worded in Rust. The frontend shows them in order and parses none of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lines {
    pub lines: Vec<String>,
}

/// What a read would send, held by the backend until the user confirms. The webview shows
/// `lines` in a dialog and, on confirmation, sends back only `plan_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanView {
    pub plan_id: PlanId,
    pub lines: Vec<String>,
    /// How long the plan can wait for its confirmation.
    pub expires_in_secs: u64,
    /// The same, worded for the dialog.
    pub expires_line: String,
}

/// A finished operation: a heading and the lines under it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunResult {
    pub title: String,
    pub lines: Vec<String>,
}

/// The debug log's form, as the webview sends it: the folder, the optional console port and the
/// evidence as typed. The shared command checks them; the webview checks nothing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DebugLogInput {
    pub folder: String,
    pub port: Option<String>,
    pub evidence: String,
}

/// The GUI backend: every call the webview can make, one adapter operation at a time.
pub struct Backend<P: Platform = RealPlatform, C: Clock = SystemClock> {
    worker: Worker,
    platform: Arc<P>,
    plans: PlanStore<Request, C>,
    stop: StopFlag,
    /// The debug log in progress, if the switch is on. Held here and not on the worker: it
    /// reads the console beside whatever operation owns the adapter.
    debug_log: Mutex<Option<Box<dyn DebugLogRun>>>,
    /// The DBC file Monitor decodes with, for this session only. Nothing is kept after the window
    /// closes; a plan made while it is set carries its own copy of the text.
    loaded_dbc: Mutex<Option<LoadedDbc>>,
    /// The state of the dashboard run in progress, which the screen polls.
    dashboard: Arc<DashboardHub>,
}

impl Backend<RealPlatform, SystemClock> {
    pub fn new() -> Self {
        Self::with_platform(RealPlatform)
    }
}

impl Default for Backend<RealPlatform, SystemClock> {
    fn default() -> Self {
        Self::new()
    }
}

/// The text of a refused empty field, worded here because only the GUI has such a field.
fn required(value: &str, what: &str) -> Result<String, GuiError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(GuiError::new(
            ErrorKind::Usage,
            format!("{what} is empty; enter it"),
        ));
    }
    Ok(value.to_owned())
}

fn driver_args(driver: &str, device: &str) -> Result<DriverArgs, GuiError> {
    Ok(DriverArgs {
        driver: required(driver, "the driver path")?,
        device: required(device, "the device name")?,
    })
}

fn elm327_args(port: &Option<String>) -> Elm327Args {
    Elm327Args {
        port: port
            .as_deref()
            .map(str::trim)
            .filter(|port| !port.is_empty())
            .map(str::to_owned),
    }
}

/// The ECU pairs of a form, 11-bit, with the shared parser's text for a bad entry.
fn ecu_pairs(text: &str) -> Result<Vec<Target>, GuiError> {
    parse_ecu_pairs(text, "ECU pairs", CanIdWidth::Bits11)
        .map(|pairs| {
            pairs
                .into_iter()
                .map(|pair| Target {
                    request_id: pair.request_id,
                    response_id: pair.response_id,
                })
                .collect()
        })
        .map_err(|text| GuiError::new(ErrorKind::Usage, text))
}

fn adapter_choice(transport: &TransportSpec) -> Result<AdapterChoice, GuiError> {
    Ok(match transport {
        TransportSpec::J2534 { driver, device } => {
            AdapterChoice::J2534(driver_args(driver, device)?)
        }
        TransportSpec::Elm327 { port } => AdapterChoice::Elm327(elm327_args(port)),
    })
}

/// A refusal at run time of something the plan already passed means the adapter is not what it
/// was when the plan was made. Say so, so the user makes a new plan; other failures stay as they
/// are.
fn stale_if_refused(failure: Failure) -> GuiError {
    match failure {
        Failure::Unsupported(reason) => GuiError::plan_stale(&reason),
        other => GuiError::from(other),
    }
}

impl<P: Platform> Backend<P, SystemClock> {
    pub fn with_platform(platform: P) -> Self {
        Self::with_platform_and_clock(platform, SystemClock)
    }
}

impl<P: Platform, C: Clock> Backend<P, C> {
    pub fn with_platform_and_clock(platform: P, clock: C) -> Self {
        Self {
            worker: Worker::start(),
            platform: Arc::new(platform),
            plans: PlanStore::with_clock(clock),
            stop: StopFlag::default(),
            debug_log: Mutex::new(None),
            loaded_dbc: Mutex::new(None),
            dashboard: Arc::new(DashboardHub::default()),
        }
    }

    /// Switches the debug log on: records the adapter's console to a new file. Read-only, so it
    /// needs no plan and does not wait for the adapter's current operation. A second start while
    /// one is running is refused, so one switch has one file.
    pub fn debug_log_start(&self, input: &DebugLogInput) -> Result<Lines, GuiError> {
        let mut held = self.debug_log.lock().expect("debug log state");
        if held.is_some() {
            return Err(GuiError::new(
                ErrorKind::Usage,
                "the debug log is already recording; switch it off first".to_owned(),
            ));
        }
        let run = self
            .platform
            .debug_log_start(&input.folder, input.port.as_deref(), &input.evidence)
            .map_err(GuiError::from)?;
        let lines = run.started_lines();
        *held = Some(run);
        Ok(Lines { lines })
    }

    /// Switches the debug log off and reports what it recorded.
    pub fn debug_log_stop(&self) -> Result<Lines, GuiError> {
        let run = self
            .debug_log
            .lock()
            .expect("debug log state")
            .take()
            .ok_or_else(|| {
                GuiError::new(
                    ErrorKind::Usage,
                    "the debug log is not recording".to_owned(),
                )
            })?;
        run.stop()
            .map(|lines| Lines { lines })
            .map_err(GuiError::from)
    }

    /// Runs one platform call on the worker and wraps its lines.
    fn lines<F>(&self, call: F) -> Result<Lines, GuiError>
    where
        F: FnOnce(&P) -> Result<Vec<String>, Failure> + Send + 'static,
    {
        let platform = Arc::clone(&self.platform);
        self.worker
            .run(move || call(platform.as_ref()).map_err(GuiError::from))
            .map(|lines| Lines { lines })
    }

    /// Runs one listing on the worker.
    fn listing<F>(&self, call: F) -> Result<Listing, GuiError>
    where
        F: FnOnce(&P) -> Result<Listing, Failure> + Send + 'static,
    {
        let platform = Arc::clone(&self.platform);
        self.worker
            .run(move || call(platform.as_ref()).map_err(GuiError::from))
    }

    /// The registered J2534 devices (both registry views) or why they cannot be listed, as text
    /// and as choices the form can fill itself from. Loads no driver. `Elm327` lists the OpenDIAG
    /// serial ports instead.
    pub fn list_adapters(&self, transport: &TransportSpec) -> Result<Listing, GuiError> {
        match transport {
            TransportSpec::J2534 { .. } => {
                self.listing(|platform| platform.list_j2534())
                    .map_err(|mut error| {
                        if error.kind == ErrorKind::Unsupported {
                            // The way round for this frontend: the driver path is a form field.
                            error.text.push_str("; enter the driver path yourself");
                        }
                        error
                    })
            }
            TransportSpec::Elm327 { .. } => self.listing(|platform| platform.list_elm327()),
        }
    }

    /// What the adapter says about itself, read-only. Over J2534 this loads the driver and runs
    /// the identity gate; over ELM327 it runs `ATI`, `AT@1`, `ATDP`, `ATDPN` and `ATRV`.
    pub fn adapter_info(&self, transport: &TransportSpec) -> Result<Lines, GuiError> {
        match transport {
            TransportSpec::J2534 { driver, device } => {
                let driver = driver_args(driver, device)?;
                self.lines(move |platform| platform.j2534_info(&driver))
            }
            TransportSpec::Elm327 { port } => {
                let port = elm327_args(port);
                self.lines(move |platform| platform.elm327_info(&port))
            }
        }
    }

    /// The adapter's voltage reading. Over J2534 it is pin 16, after the identity gate. Over
    /// ELM327 it is `ATRV`, the adapter's own supply reading, shown with no verdict. Sends
    /// nothing to an ECU.
    pub fn read_voltage(&self, transport: &TransportSpec) -> Result<Lines, GuiError> {
        match transport {
            TransportSpec::J2534 { driver, device } => {
                let driver = driver_args(driver, device)?;
                self.lines(move |platform| platform.j2534_voltage(&driver))
            }
            TransportSpec::Elm327 { port } => {
                let port = elm327_args(port);
                self.lines(move |platform| platform.elm327_voltage(&port))
            }
        }
    }

    /// Holds `request` and describes what it would send, on the worker. Nothing is sent: over
    /// J2534 the driver is opened for the identity gate and the checks and closed again. The
    /// returned `plan_id` is the only thing `run_plan` accepts.
    fn plan(&self, request: Request) -> Result<PlanView, GuiError> {
        let planned = request.clone();
        let platform = Arc::clone(&self.platform);
        let lines = self
            .worker
            .run(move || platform.plan(&planned).map_err(GuiError::from))?;
        let plan_id = self.plans.insert(request);
        Ok(PlanView {
            plan_id,
            lines,
            expires_in_secs: PLAN_LIFETIME.as_secs(),
            expires_line: format!(
                "This confirmation expires in {} seconds.",
                PLAN_LIFETIME.as_secs()
            ),
        })
    }

    /// Validates a DID read and describes what it would send.
    pub fn plan_read_did(&self, input: &ReadDidInput) -> Result<PlanView, GuiError> {
        let fields = parse_read_did_fields(&input.request_id, &input.response_id, &input.did)
            .map_err(|text| GuiError::new(ErrorKind::Usage, text))?;
        self.plan(Request::ReadDid(ReadRequest {
            adapter: adapter_choice(&input.transport)?,
            request_id: fields.request_id,
            response_id: fields.response_id,
            did: fields.did,
        }))
    }

    /// Validates a VIN read and describes what it would send. Nothing is sent and no VIN is read:
    /// the read runs only through `run_plan`, after the user confirms this plan.
    pub fn plan_read_vin(&self, input: &ReadVinInput) -> Result<PlanView, GuiError> {
        let ecu = || -> Result<Target, GuiError> {
            let id = |text, name| {
                parse_id(text, name, CanIdWidth::Bits11)
                    .map_err(|text| GuiError::new(ErrorKind::Usage, text))
            };
            Ok(Target {
                request_id: id(&input.request_id, "request ID")?,
                response_id: id(&input.response_id, "reply ID")?,
            })
        };
        let read = match VinMethod::from(input.method) {
            VinMethod::Did => VinRead::Did(ecu()?),
            VinMethod::Obd => VinRead::Obd(ecu()?),
            // Names no ECU, so whatever is in the ID fields is not read.
            VinMethod::Functional => VinRead::Functional,
        };
        self.plan(Request::ReadVin(ReadVinRequest {
            adapter: adapter_choice(&input.transport)?,
            read,
        }))
    }

    /// Plans one DTC list read (modes 03, 07 or 0A) over ELM327. The confirmation names the mode
    /// and says nothing is cleared.
    pub fn plan_read_dtcs(&self, input: &ReadDtcsInput) -> Result<PlanView, GuiError> {
        self.plan(Request::ReadDtcs {
            port: elm327_args(&input.port),
            list: input.list.into(),
        })
    }

    /// Plans a current-data scan (mode 01) over ELM327.
    pub fn plan_current_data(&self, input: &ReadCurrentDataInput) -> Result<PlanView, GuiError> {
        self.plan(Request::ReadCurrentData {
            port: elm327_args(&input.port),
        })
    }

    /// Plans a find-ECUs probe (TesterPresent only) over ELM327.
    pub fn plan_find_ecus(&self, input: &FindEcusInput) -> Result<PlanView, GuiError> {
        let pairs = ecu_pairs(&input.pairs)?;
        self.plan(Request::FindEcus {
            port: elm327_args(&input.port),
            candidates: pairs
                .iter()
                .map(|target| (target.request_id, target.response_id))
                .collect(),
        })
    }

    /// Plans a TesterPresent scan over J2534.
    pub fn plan_scan(&self, input: &ScanInput) -> Result<PlanView, GuiError> {
        let driver = driver_args(&input.driver, &input.device)?;
        self.plan(Request::Scan {
            driver,
            targets: ecu_pairs(&input.pairs)?,
        })
    }

    /// Checks a script's text against the format's rules and returns its review. Sends nothing and
    /// opens no adapter.
    pub fn review_script(&self, input: &FileTextInput) -> Result<Lines, GuiError> {
        review_lines(&input.source, input.text.as_bytes())
            .map(|lines| Lines { lines })
            .map_err(refused)
    }

    /// Summarises a DBC file's text: its message and signal counts and what the reader did not
    /// read. Opens no adapter.
    pub fn dbc_summary(&self, input: &FileTextInput) -> Result<Lines, GuiError> {
        dbc::summary_lines(&input.source, &input.text)
            .map(|lines| Lines { lines })
            .map_err(refused)
    }

    /// Checks a script run and describes it. The evidence is required and the script must pass its
    /// rules before any adapter is opened. The run goes only through `run_plan`, with the text the
    /// user was shown.
    pub fn plan_script(&self, input: &ScriptInput) -> Result<PlanView, GuiError> {
        let driver = driver_args(&input.driver, &input.device)?;
        let evidence = parse_evidence(&input.evidence, output_locale())
            .map_err(|text| GuiError::new(ErrorKind::Usage, format!("evidence {text}")))?;
        let bytes = input.text.clone().into_bytes();
        load_bytes(&input.source, &bytes).map_err(refused)?;
        self.plan(Request::Script(ScriptRequest {
            driver,
            evidence,
            source: input.source.clone(),
            bytes,
            record_folder: input
                .record_folder
                .clone()
                .filter(|folder| !folder.trim().is_empty()),
        }))
    }

    /// Checks a dashboard file and describes its run. The file's rules, the evidence and the
    /// multi-ECU gate are checked before any adapter is opened, and the run goes only through
    /// `run_plan`, with the file the user was shown.
    pub fn plan_dashboard(&self, input: &DashboardInput) -> Result<PlanView, GuiError> {
        let path = path_of(&input.source, &input.transport)?;
        // The ELM327 path has no J2534 library; its device is the port the adapter is on.
        let driver = match path {
            Transport::J2534 => driver_args(&input.driver, &input.device)?,
            Transport::Elm327 => DriverArgs {
                driver: String::new(),
                device: input.port.clone(),
            },
        };
        let evidence = parse_evidence(&input.evidence, output_locale())
            .map_err(|text| GuiError::new(ErrorKind::Usage, format!("evidence {text}")))?;
        self.plan(Request::Dashboard(DashboardRequest {
            driver,
            path,
            evidence,
            source: input.source.clone(),
            bytes: input.text.clone().into_bytes(),
            record_folder: input
                .record_folder
                .clone()
                .filter(|folder| !folder.trim().is_empty()),
            multi_ecu_gate: input.multi_ecu_gate,
        }))
    }

    /// The state of the dashboard run, for the screen to poll. Opens nothing.
    pub fn dashboard_status(&self) -> DashboardView {
        self.dashboard.snapshot()
    }

    /// Asks the running dashboard to record the next 10 seconds. Refused when no run is going on
    /// or when the run has no record folder.
    pub fn dashboard_record(&self) -> Result<(), GuiError> {
        self.dashboard.ask_record(output_locale())
    }

    /// Validates a capture and describes it. The plan says the adapter will only listen, names the
    /// limits and the log file, and carries the bench-only notice. Opens no adapter.
    pub fn plan_monitor(&self, input: &MonitorInput) -> Result<PlanView, GuiError> {
        let args = MonitorArgs::from_form(&MonitorForm {
            port: input.port.as_deref(),
            bitrate: &input.bitrate,
            seconds: &input.seconds,
            frames: &input.frames,
            evidence: &input.evidence,
            format: &input.format,
            out: input.out.as_deref(),
            // The desktop window does not offer a DBC file yet.
            dbc: None,
            // The plan the user confirms in the window is the confirmation.
            yes: true,
        })
        .map_err(|text| GuiError::new(ErrorKind::Usage, text))?;
        let dbc = self
            .loaded_dbc
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        self.plan(Request::Monitor(MonitorRequest { args, dbc }))
    }

    /// Loads a DBC file for Monitor, for this session. The file is parsed first, so a file the reader
    /// refuses is a usage error and the one loaded before is kept. Returns the file's summary and the
    /// line that says Monitor decodes with it. Opens no adapter.
    pub fn use_dbc(&self, input: &FileTextInput) -> Result<Lines, GuiError> {
        dbc::parse_text(&input.source, &input.text).map_err(refused)?;
        let mut lines = dbc::summary_lines(&input.source, &input.text).map_err(refused)?;
        lines.push(
            Message::DbcInUse {
                source: &input.source,
            }
            .render(output_locale()),
        );
        *self
            .loaded_dbc
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(LoadedDbc {
            source: input.source.clone(),
            text: input.text.clone(),
        });
        Ok(Lines { lines })
    }

    /// Stops Monitor decoding with the loaded DBC file. Returns the line that says none is loaded.
    pub fn stop_dbc(&self) -> Result<Lines, GuiError> {
        *self
            .loaded_dbc
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        Ok(self.dbc_status())
    }

    /// The line that says which DBC file Monitor decodes with, or that none is loaded.
    pub fn dbc_status(&self) -> Lines {
        let loaded = self
            .loaded_dbc
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let lines = match loaded {
            Some(loaded) => vec![
                Message::DbcInUse {
                    source: &loaded.source,
                }
                .render(output_locale()),
            ],
            None => vec![Message::DbcNotLoaded.render(output_locale())],
        };
        Lines { lines }
    }

    /// Why the read-only allow-list refuses a terminal command, or `None` when it lets it
    /// through, with the terminal's notice. Pure: nothing is sent, so the page can show it
    /// while the user types.
    pub fn terminal_refusal(&self, command: &str) -> TerminalCheck {
        TerminalCheck {
            refusal: terminal_refusal(command),
            notice: TERMINAL_NOTICE.to_owned(),
        }
    }

    /// Plans one terminal command. A command off the allow-list is refused here, as a usage
    /// error with the list's sentence, and no plan is made.
    pub fn plan_terminal(&self, input: &TerminalInput) -> Result<PlanView, GuiError> {
        if let Some(text) = terminal_refusal(&input.command) {
            return Err(GuiError::new(ErrorKind::Usage, text));
        }
        self.plan(Request::Terminal {
            port: elm327_args(&input.port),
            command: normalise_terminal_command(&input.command),
        })
    }

    /// Runs a confirmed plan, once. The id is all the webview supplies: the request comes from
    /// the backend's own store, so it cannot be changed after the user saw it. An unknown,
    /// used, discarded or expired id is refused. The adapter is opened again and re-checked; a
    /// refusal there is `PlanStale`. If another operation holds the adapter the plan is kept and
    /// the call is `Busy`.
    pub fn run_plan(&self, plan_id: &str) -> Result<RunResult, GuiError> {
        if self.worker.is_busy() {
            return Err(GuiError::busy());
        }
        let request = self.plans.take(&PlanId::from_text(plan_id))?;
        let title = request.title();
        let platform = Arc::clone(&self.platform);
        let stop = self.stop.clone();
        // A stop asked for before this run started belongs to an earlier one.
        stop.clear();
        if let Request::Dashboard(dashboard) = request {
            let hub = Arc::clone(&self.dashboard);
            let lines = self.worker.run(move || {
                run_session(platform.as_ref(), &dashboard, &stop, &hub).map_err(stale_if_refused)
            })?;
            return Ok(RunResult { title, lines });
        }
        let lines = self
            .worker
            .run(move || platform.run(&request, &stop).map_err(stale_if_refused))?;
        Ok(RunResult { title, lines })
    }

    /// Asks the running capture to end at its next frame or quiet read. It never waits for the
    /// run: the run's own call returns when the capture has closed the adapter's channel, with
    /// the frames it had. Nothing running, or an operation that is not a capture, means nothing
    /// happens. Never refused as busy, because it is how a busy adapter is released.
    pub fn stop_run(&self) {
        if self.worker.is_busy() {
            self.stop.set();
        }
    }

    /// Drops a plan the user cancelled. Nothing was sent for it, and nothing is left behind.
    pub fn discard_plan(&self, plan_id: &str) {
        self.plans.discard(&PlanId::from_text(plan_id));
    }

    #[cfg(test)]
    fn pending_plans(&self) -> usize {
        self.plans.len()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::plans::ManualClock;

    const SCRIPT_TEXT: &str = "schema: opendiag-script/1
name: t
licence: GPL-3.0-only
source: unit test
bus: can-500000
flow:
  - step: s
    request_id: 0x7E0
    reply_id: 0x7E8
    request: [0x22, 0x32, 0x75]
    evidence: community list
";

    const BMS_DBC: &str = "VERSION \"\"

BO_ 1024 BMS_STATUS: 8 BMS
 SG_ Voltage : 0|16@1+ (0.01,0) [0|655] \"V\" Gateway
";

    fn dbc_file(source: &str, text: &str) -> FileTextInput {
        FileTextInput {
            source: source.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn a_loaded_dbc_is_kept_for_the_session_until_it_is_cleared() {
        let backend = Backend::new();
        assert_eq!(
            backend.dbc_status().lines,
            ["No DBC file is loaded for Monitor."]
        );
        let loaded = backend
            .use_dbc(&dbc_file("bms.dbc", BMS_DBC))
            .expect("loaded");
        assert_eq!(
            loaded.lines.last().expect("a line"),
            "Monitor decodes frames with bms.dbc"
        );
        assert_eq!(
            backend.dbc_status().lines,
            ["Monitor decodes frames with bms.dbc"]
        );
        assert_eq!(
            backend.stop_dbc().expect("cleared").lines,
            ["No DBC file is loaded for Monitor."]
        );
    }

    #[test]
    fn a_refused_dbc_keeps_the_one_loaded_before() {
        let backend = Backend::new();
        backend
            .use_dbc(&dbc_file("bms.dbc", BMS_DBC))
            .expect("loaded");
        let error = backend
            .use_dbc(&dbc_file("bad.dbc", "BO_ x"))
            .expect_err("refused");
        assert_eq!(error.kind, ErrorKind::Usage, "{error:?}");
        assert_eq!(
            backend.dbc_status().lines,
            ["Monitor decodes frames with bms.dbc"]
        );
    }

    fn script_input(text: &str, evidence: &str) -> ScriptInput {
        ScriptInput {
            driver: "C:/drv/opendiag.dll".to_owned(),
            device: "OpenDIAG".to_owned(),
            evidence: evidence.to_owned(),
            source: "t.yaml".to_owned(),
            text: text.to_owned(),
            record_folder: None,
        }
    }

    #[test]
    fn a_script_with_a_write_class_service_is_refused_before_any_adapter_is_opened() {
        let backend = Backend::new();
        let text = SCRIPT_TEXT.replace("0x22, 0x32", "0x2E, 0x32");
        let error = backend
            .plan_script(&script_input(&text, "bench"))
            .expect_err("refused");
        assert_eq!(error.kind, ErrorKind::Usage, "{error:?}");
        assert!(error.text.contains("t.yaml"), "{error:?}");
    }

    #[test]
    fn a_script_run_needs_its_evidence_before_any_adapter_is_opened() {
        let backend = Backend::new();
        let error = backend
            .plan_script(&script_input(SCRIPT_TEXT, "car"))
            .expect_err("refused");
        assert_eq!(error.kind, ErrorKind::Usage, "{error:?}");
        assert!(error.text.contains("bench or vehicle"), "{error:?}");
    }

    #[test]
    fn the_review_of_a_script_sends_nothing_and_lists_its_requests() {
        let backend = Backend::new();
        let review = backend
            .review_script(&FileTextInput {
                source: "t.yaml".to_owned(),
                text: SCRIPT_TEXT.to_owned(),
            })
            .expect("reviewed");
        assert!(
            review.lines[1].starts_with("s: request 22 32 75"),
            "{review:?}"
        );
    }
    use crate::platform::AdapterOption;
    use opencardev_present::did_result_lines;

    /// A synthetic VIN. Tests and docs never use a real one.
    const SYNTHETIC_VIN: &str = "1HGCM82633A004352";

    /// A platform that records its calls and answers from a script. No driver, no port.
    #[derive(Default)]
    pub struct Scripted {
        pub calls: Mutex<Vec<String>>,
        pub fail_with: Mutex<Option<Failure>>,
        /// Fails only the DID read, after its plan succeeded.
        pub fail_read_with: Mutex<Option<Failure>>,
    }

    impl Scripted {
        fn answer(&self, call: &str, lines: &[&str]) -> Result<Vec<String>, Failure> {
            self.calls.lock().unwrap().push(call.to_owned());
            if let Some(failure) = self.fail_with.lock().unwrap().clone() {
                return Err(failure);
            }
            Ok(lines.iter().map(|line| (*line).to_owned()).collect())
        }

        fn names(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Platform for Arc<Scripted> {
        fn list_j2534(&self) -> Result<Listing, Failure> {
            let lines = self.answer(
                "list_j2534",
                &["PassThruSupport.05.00  OpenDIAG - OpenDIAG"],
            )?;
            Ok(Listing {
                lines,
                options: vec![AdapterOption {
                    label: "OpenDIAG (J2534 05.00, 64-bit)".to_owned(),
                    usable: true,
                    transport: TransportSpec::J2534 {
                        driver: "C:/od.dll".to_owned(),
                        device: "OpenDIAG".to_owned(),
                    },
                }],
            })
        }
        fn list_elm327(&self) -> Result<Listing, Failure> {
            let lines = self.answer("list_elm327", &["OpenDIAG  COM5  USB 1209:D1A6"])?;
            Ok(Listing {
                lines,
                options: Vec::new(),
            })
        }
        fn j2534_info(&self, driver: &DriverArgs) -> Result<Vec<String>, Failure> {
            self.answer(
                &format!("j2534_info {} {}", driver.driver, driver.device),
                &["Driver DLL: x"],
            )
        }
        fn j2534_voltage(&self, driver: &DriverArgs) -> Result<Vec<String>, Failure> {
            self.answer(
                &format!("j2534_voltage {} {}", driver.driver, driver.device),
                &["Battery voltage (pin 16): 12600 mV"],
            )
        }
        fn elm327_info(&self, port: &Elm327Args) -> Result<Vec<String>, Failure> {
            self.answer(
                &format!("elm327_info {:?}", port.port),
                &["Version: ELM327 v2.3"],
            )
        }
        fn elm327_voltage(&self, port: &Elm327Args) -> Result<Vec<String>, Failure> {
            self.answer(
                &format!("elm327_voltage {:?}", port.port),
                &["Adapter: COM5"],
            )
        }
        fn plan(&self, request: &Request) -> Result<Vec<String>, Failure> {
            match request {
                Request::ReadDid(request) => self.answer(
                    &format!(
                        "plan_read_did {:#X} {:#X} {:#06X}",
                        request.request_id, request.response_id, request.did
                    ),
                    &["Action: read"],
                ),
                Request::ReadVin(request) => self.answer(
                    &format!("plan_read_vin {:?} {:?}", request.adapter, request.read),
                    &["Action: read the VIN"],
                ),
                Request::Dashboard(request) => crate::dashboard::plan_lines(request),
                other => self.answer(&format!("plan {other:?}"), &["Action: planned"]),
            }
        }

        fn run_dashboard(
            &self,
            _request: &DashboardRequest,
            control: &mut dyn opencardev_dashboard::Control,
            on_event: &mut dyn FnMut(&opencardev_dashboard::Event),
        ) -> Result<opencardev_dashboard::Trace, Failure> {
            use opencardev_dashboard::{Event, Sample, Trace};
            // One recording of one tile, then the run ends on its own, as a stop would end it.
            on_event(&Event::RecordStarted);
            on_event(&Event::Sample(Sample {
                cycle: 0,
                index: 0,
                elapsed_ms: 100,
                name: "engine-speed".to_owned(),
                label: "Engine speed".to_owned(),
                unit: "rpm".to_owned(),
                value: Some(1726.0),
                state: opencardev_present::TileState::Value,
            }));
            on_event(&Event::RecordEnded { values: 1 });
            let _ = control.stop_requested();
            self.calls.lock().unwrap().push("run_dashboard".to_owned());
            Ok(Trace {
                cycles: 1,
                requests: 1,
                overruns: 0,
                end: opencardev_present::DashboardStop::User,
                link_error: None,
                recordings: Vec::new(),
            })
        }

        fn run(&self, request: &Request, _stop: &StopFlag) -> Result<Vec<String>, Failure> {
            let (call, lines) = match request {
                Request::ReadDid(request) => (
                    format!(
                        "read_did {:#X} {:#X} {:#06X}",
                        request.request_id, request.response_id, request.did
                    ),
                    did_result_lines(b"AB"),
                ),
                Request::ReadVin(request) => (
                    format!("read_vin {:?} {:?}", request.adapter, request.read),
                    vec![format!("VIN: {SYNTHETIC_VIN}")],
                ),
                other => (format!("run {other:?}"), vec!["ran".to_owned()]),
            };
            self.calls.lock().unwrap().push(call);
            if let Some(failure) = self.fail_read_with.lock().unwrap().clone() {
                return Err(failure);
            }
            Ok(lines)
        }
        fn debug_log_start(
            &self,
            folder: &str,
            port: Option<&str>,
            evidence: &str,
        ) -> Result<Box<dyn DebugLogRun>, Failure> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("debug_log_start {folder} {port:?} {evidence}"));
            if let Some(failure) = self.fail_with.lock().unwrap().clone() {
                return Err(failure);
            }
            Ok(Box::new(FakeDebugLog))
        }
    }

    /// A debug log that records nothing, for the switch's state.
    struct FakeDebugLog;

    impl DebugLogRun for FakeDebugLog {
        fn started_lines(&self) -> Vec<String> {
            vec!["recording".to_owned()]
        }
        fn stop(self: Box<Self>) -> Result<Vec<String>, Failure> {
            Ok(vec!["stopped".to_owned()])
        }
    }

    fn debug_form() -> DebugLogInput {
        DebugLogInput {
            folder: "logs".to_owned(),
            port: Some("COM6".to_owned()),
            evidence: "bench".to_owned(),
        }
    }

    /// SIMULATED. The switch starts and stops a debug log without a plan or the worker, and the
    /// form reaches the platform as typed.
    #[test]
    fn the_debug_log_starts_and_stops_without_a_plan() {
        let (backend, script) = backend();

        let started = backend.debug_log_start(&debug_form()).expect("start");
        assert_eq!(started.lines, ["recording"]);
        let stopped = backend.debug_log_stop().expect("stop");
        assert_eq!(stopped.lines, ["stopped"]);

        assert_eq!(
            *script.calls.lock().unwrap(),
            ["debug_log_start logs Some(\"COM6\") bench"]
        );
        assert_eq!(backend.pending_plans(), 0);
    }

    /// SIMULATED. One switch has one file: a second start is refused, and stopping a log that is
    /// not recording is refused.
    #[test]
    fn the_debug_log_cannot_start_twice_or_stop_when_off() {
        let (backend, _) = backend();
        assert_eq!(backend.debug_log_stop().unwrap_err().kind, ErrorKind::Usage);

        backend.debug_log_start(&debug_form()).expect("start");
        let second = backend.debug_log_start(&debug_form()).unwrap_err();
        assert_eq!(second.kind, ErrorKind::Usage);
        backend.debug_log_stop().expect("stop");
        backend.debug_log_start(&debug_form()).expect("start again");
    }

    /// SIMULATED. A failed start keeps its shared text and leaves the switch off.
    #[test]
    fn a_failed_debug_log_start_leaves_the_switch_off() {
        let (backend, script) = backend();
        *script.fail_with.lock().unwrap() = Some(Failure::Operation("cannot open COM6".to_owned()));

        let error = backend.debug_log_start(&debug_form()).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Operation);
        assert!(backend.debug_log_stop().is_err());
    }

    fn backend() -> (Backend<Arc<Scripted>>, Arc<Scripted>) {
        let script = Arc::new(Scripted::default());
        (Backend::with_platform(Arc::clone(&script)), script)
    }

    fn j2534() -> TransportSpec {
        TransportSpec::J2534 {
            driver: " C:/OpenDIAG/opendiag64.dll ".to_owned(),
            device: "OpenDIAG".to_owned(),
        }
    }

    fn form(transport: TransportSpec) -> ReadDidInput {
        ReadDidInput {
            transport,
            request_id: "7E0".to_owned(),
            response_id: "0x7E8".to_owned(),
            did: "F190".to_owned(),
        }
    }

    #[test]
    fn the_webview_names_a_transport_with_a_tag() {
        let spec: TransportSpec = serde_json::from_str(
            r#"{"transport":"j2534","driver":"C:/x.dll","device":"OpenDIAG"}"#,
        )
        .expect("j2534");
        assert_eq!(
            spec,
            TransportSpec::J2534 {
                driver: "C:/x.dll".to_owned(),
                device: "OpenDIAG".to_owned()
            }
        );
        let spec: TransportSpec =
            serde_json::from_str(r#"{"transport":"elm327","port":null}"#).expect("elm327");
        assert_eq!(spec, TransportSpec::Elm327 { port: None });
        assert!(serde_json::from_str::<TransportSpec>(r#"{"transport":"raw"}"#).is_err());
    }

    #[test]
    fn calls_reach_the_platform_with_trimmed_input_and_return_its_lines() {
        let (backend, script) = backend();

        let info = backend.adapter_info(&j2534()).expect("info");
        let volts = backend.read_voltage(&j2534()).expect("voltage");
        let ports = backend
            .adapter_info(&TransportSpec::Elm327 {
                port: Some("  COM5 ".to_owned()),
            })
            .expect("elm327 info");

        assert_eq!(info.lines, ["Driver DLL: x"]);
        assert_eq!(volts.lines, ["Battery voltage (pin 16): 12600 mV"]);
        assert_eq!(ports.lines, ["Version: ELM327 v2.3"]);
        assert_eq!(
            script.names(),
            [
                "j2534_info C:/OpenDIAG/opendiag64.dll OpenDIAG",
                "j2534_voltage C:/OpenDIAG/opendiag64.dll OpenDIAG",
                "elm327_info Some(\"COM5\")",
            ]
        );
    }

    #[test]
    fn an_empty_form_field_is_refused_before_anything_is_opened() {
        let (backend, script) = backend();
        let empty_path = TransportSpec::J2534 {
            driver: "  ".to_owned(),
            device: "OpenDIAG".to_owned(),
        };

        let error = backend.read_voltage(&empty_path).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Usage);
        assert_eq!(error.text, "the driver path is empty; enter it");
        let error = backend
            .adapter_info(&TransportSpec::J2534 {
                driver: "x.dll".to_owned(),
                device: String::new(),
            })
            .unwrap_err();
        assert_eq!(error.text, "the device name is empty; enter it");
        assert!(script.names().is_empty());
    }

    #[test]
    fn a_blank_elm327_port_means_the_automatic_choice() {
        let (backend, script) = backend();

        backend
            .read_voltage(&TransportSpec::Elm327 {
                port: Some("   ".to_owned()),
            })
            .expect("voltage");

        assert_eq!(script.names(), ["elm327_voltage None"]);
    }

    #[test]
    fn a_failure_keeps_its_kind_and_the_shared_text() {
        let (backend, script) = backend();
        *script.fail_with.lock().unwrap() = Some(Failure::Unsupported(
            "refused: the driver did not identify an OpenDIAG adapter".to_owned(),
        ));

        let error = backend.read_voltage(&j2534()).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert!(
            error
                .text
                .starts_with("refused: the driver did not identify")
        );
    }

    #[test]
    fn listing_off_windows_says_so_and_names_this_frontends_way_round() {
        let (backend, script) = backend();
        *script.fail_with.lock().unwrap() = Some(Failure::Unsupported(
            opencardev_commands::adapters::UNSUPPORTED_REASON.to_owned(),
        ));

        let error = backend.list_adapters(&j2534()).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert!(
            error.text.ends_with("; enter the driver path yourself"),
            "{}",
            error.text
        );
        assert!(!error.text.contains("--driver"), "{}", error.text);
        let ports = backend.list_adapters(&TransportSpec::Elm327 { port: None });
        assert!(ports.is_err());
    }

    #[test]
    fn listings_return_the_platform_lines_without_a_transport_input() {
        let (backend, _script) = backend();

        let devices = backend.list_adapters(&j2534()).expect("list");
        let ports = backend
            .list_adapters(&TransportSpec::Elm327 { port: None })
            .expect("ports");

        assert_eq!(
            devices.lines,
            ["PassThruSupport.05.00  OpenDIAG - OpenDIAG"]
        );
        assert_eq!(ports.lines, ["OpenDIAG  COM5  USB 1209:D1A6"]);
        // The choices the form fills itself from travel with the lines, tagged like a request.
        assert_eq!(
            serde_json::to_value(&devices.options).unwrap(),
            serde_json::json!([{
                "label": "OpenDIAG (J2534 05.00, 64-bit)",
                "usable": true,
                "transport": {"transport": "j2534", "driver": "C:/od.dll", "device": "OpenDIAG"}
            }])
        );
    }

    /// SIMULATED. A plan reaches the platform with the parsed IDs, sends nothing, and returns an
    /// id; running that id alone reads the DID and returns the shared card text.
    #[test]
    fn a_plan_then_a_run_reads_the_did_and_shows_the_shared_card() {
        let (backend, script) = backend();

        let plan = backend.plan_read_did(&form(j2534())).expect("plan");

        assert_eq!(plan.lines, ["Action: read"]);
        assert_eq!(plan.expires_in_secs, 120);
        assert_eq!(
            plan.expires_line,
            "This confirmation expires in 120 seconds."
        );
        assert_eq!(script.names(), ["plan_read_did 0x7E0 0x7E8 0xF190"]);
        assert_eq!(backend.pending_plans(), 1);

        let result = backend.run_plan(plan.plan_id.as_str()).expect("run");

        assert_eq!(result.title, "DID F190 from ECU 0x7E0");
        assert_eq!(result.lines, ["2 bytes", "Hex: 41 42", "ASCII: AB"]);
        assert_eq!(
            script.names(),
            [
                "plan_read_did 0x7E0 0x7E8 0xF190",
                "read_did 0x7E0 0x7E8 0xF190"
            ]
        );
        assert_eq!(backend.pending_plans(), 0);
    }

    #[test]
    fn a_plan_runs_once_a_replay_is_refused_and_nothing_is_read_twice() {
        let (backend, script) = backend();
        let plan = backend.plan_read_did(&form(j2534())).expect("plan");
        backend.run_plan(plan.plan_id.as_str()).expect("run");

        let error = backend.run_plan(plan.plan_id.as_str()).unwrap_err();

        assert_eq!(error.kind, ErrorKind::PlanUnknown);
        let reads = script
            .names()
            .iter()
            .filter(|c| c.starts_with("read_did"))
            .count();
        assert_eq!(reads, 1);
    }

    #[test]
    fn a_discarded_or_made_up_plan_id_reads_nothing() {
        let (backend, script) = backend();
        let plan = backend.plan_read_did(&form(j2534())).expect("plan");

        backend.discard_plan(plan.plan_id.as_str());

        assert_eq!(
            backend.run_plan(plan.plan_id.as_str()).unwrap_err().kind,
            ErrorKind::PlanUnknown
        );
        assert_eq!(
            backend.run_plan("not-a-plan").unwrap_err().kind,
            ErrorKind::PlanUnknown
        );
        assert!(
            script
                .names()
                .iter()
                .all(|call| !call.starts_with("read_did"))
        );
        assert_eq!(backend.pending_plans(), 0);
    }

    #[test]
    fn a_plan_that_waits_too_long_expires_and_reads_nothing() {
        let clock = ManualClock::new();
        let script = Arc::new(Scripted::default());
        let backend = Backend::with_platform_and_clock(Arc::clone(&script), clock.clone());
        let plan = backend.plan_read_did(&form(j2534())).expect("plan");

        clock.advance(PLAN_LIFETIME + Duration::from_secs(1));
        let error = backend.run_plan(plan.plan_id.as_str()).unwrap_err();

        assert_eq!(error.kind, ErrorKind::PlanExpired);
        assert!(
            script
                .names()
                .iter()
                .all(|call| !call.starts_with("read_did"))
        );
    }

    #[test]
    fn bad_fields_are_refused_with_the_shared_text_and_nothing_is_opened_or_stored() {
        let (backend, script) = backend();
        let mut input = form(j2534());
        input.request_id = "800".to_owned();

        let error = backend.plan_read_did(&input).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Usage);
        assert_eq!(
            error.text,
            "request ID 0x800 does not fit in 11 bits (largest 0x7FF)"
        );
        input.request_id = "7E0".to_owned();
        input.did = "12345".to_owned();
        assert_eq!(
            backend.plan_read_did(&input).unwrap_err().text,
            "DID takes one 16-bit identifier, such as F190"
        );
        let mut empty = form(TransportSpec::J2534 {
            driver: String::new(),
            device: "OpenDIAG".to_owned(),
        });
        empty.did = "F190".to_owned();
        assert_eq!(
            backend.plan_read_did(&empty).unwrap_err().kind,
            ErrorKind::Usage
        );
        assert!(script.names().is_empty());
        assert_eq!(backend.pending_plans(), 0);
    }

    #[test]
    fn a_plan_the_platform_refuses_is_not_stored() {
        let (backend, script) = backend();
        *script.fail_with.lock().unwrap() = Some(Failure::Unsupported(
            "refused: the driver did not identify an OpenDIAG adapter".to_owned(),
        ));

        let error = backend.plan_read_did(&form(j2534())).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert_eq!(backend.pending_plans(), 0);
    }

    #[test]
    fn a_refusal_at_run_time_means_the_plan_is_stale() {
        let (backend, script) = backend();
        let plan = backend.plan_read_did(&form(j2534())).expect("plan");
        *script.fail_read_with.lock().unwrap() = Some(Failure::Unsupported(
            "refused: the driver did not identify an OpenDIAG adapter".to_owned(),
        ));

        let error = backend.run_plan(plan.plan_id.as_str()).unwrap_err();

        assert_eq!(error.kind, ErrorKind::PlanStale);
        assert!(
            error
                .text
                .starts_with("the plan no longer applies (refused: the driver")
        );
        // A plan is used up even when it fails: asking again is a new plan.
        assert_eq!(backend.pending_plans(), 0);
    }

    #[test]
    fn an_ecu_refusal_stays_an_operation_failure_with_the_shared_text() {
        let (backend, script) = backend();
        let plan = backend
            .plan_read_did(&form(TransportSpec::Elm327 { port: None }))
            .expect("plan");
        *script.fail_read_with.lock().unwrap() = Some(Failure::Operation(
            "ECU refused service 0x22 with response code 0x31".to_owned(),
        ));

        let error = backend.run_plan(plan.plan_id.as_str()).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Operation);
        assert_eq!(
            error.text,
            "ECU refused service 0x22 with response code 0x31"
        );
    }

    /// SIMULATED. A current-data scan is planned, then run once by id, with its own heading.
    #[test]
    fn a_current_data_scan_is_planned_then_run_by_id() {
        let (backend, script) = backend();

        let plan = backend
            .plan_current_data(&ReadCurrentDataInput { port: None })
            .expect("plan");
        let result = backend.run_plan(plan.plan_id.as_str()).expect("run");

        assert_eq!(result.title, "Current data");
        assert!(
            script
                .names()
                .iter()
                .any(|call| call.contains("ReadCurrentData"))
        );
        assert_eq!(
            backend.run_plan(plan.plan_id.as_str()).unwrap_err().kind,
            ErrorKind::PlanUnknown
        );
    }

    fn elm() -> TransportSpec {
        TransportSpec::Elm327 { port: None }
    }

    /// SIMULATED. A DTC read is planned, then run by id alone, once; the heading names the list.
    #[test]
    fn a_dtc_read_is_planned_then_run_once_and_its_heading_names_the_list() {
        let input: ReadDtcsInput =
            serde_json::from_str(r#"{"port":null,"list":"stored"}"#).expect("input");
        let (backend, script) = backend();

        let plan = backend.plan_read_dtcs(&input).expect("plan");
        assert_eq!(script.names().len(), 1);
        let result = backend.run_plan(plan.plan_id.as_str()).expect("run");

        assert_eq!(result.title, "Trouble codes: stored (mode 03)");
        assert_eq!(result.lines, ["ran"]);
        assert_eq!(
            backend.run_plan(plan.plan_id.as_str()).unwrap_err().kind,
            ErrorKind::PlanUnknown
        );
        assert_eq!(
            script
                .names()
                .iter()
                .filter(|call| call.starts_with("run "))
                .count(),
            1
        );
    }

    /// SIMULATED. A bad pair list is refused with the shared parser's text before anything is
    /// planned or opened; a good one is planned as 11-bit candidates and run through the plan.
    #[test]
    fn find_ecus_validates_the_pairs_then_plans_and_runs() {
        let (backend, script) = backend();
        let bad = FindEcusInput {
            port: None,
            pairs: "7E0-7E8".to_owned(),
        };

        let error = backend.plan_find_ecus(&bad).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Usage);
        assert_eq!(error.text, "ECU pairs entry `7E0-7E8` is not REQUEST:REPLY");
        assert!(script.names().is_empty());
        assert_eq!(backend.pending_plans(), 0);

        let good = FindEcusInput {
            port: Some(" COM5 ".to_owned()),
            pairs: "7E0:7E8, 7E1:7E9".to_owned(),
        };
        let plan = backend.plan_find_ecus(&good).expect("plan");
        let result = backend.run_plan(plan.plan_id.as_str()).expect("run");

        assert_eq!(result.title, "Find ECUs");
        assert!(
            script.names().iter().any(|call| call.contains("FindEcus")
                && call.contains("COM5")
                && call.contains("(2016, 2024), (2017, 2025)")),
            "{:?}",
            script.names()
        );
    }

    /// SIMULATED. A scan needs a driver path and a device, as a DID read over J2534 does, and
    /// its pairs are parsed with the shared parser.
    #[test]
    fn a_scan_needs_the_driver_and_valid_pairs() {
        let (backend, script) = backend();
        let mut input = ScanInput {
            driver: " ".to_owned(),
            device: "OpenDIAG".to_owned(),
            pairs: "7E0:7E8".to_owned(),
        };
        assert_eq!(
            backend.plan_scan(&input).unwrap_err().text,
            "the driver path is empty; enter it"
        );
        input.driver = "C:/od.dll".to_owned();
        input.pairs = "7E0:99999".to_owned();
        assert_eq!(
            backend.plan_scan(&input).unwrap_err().kind,
            ErrorKind::Usage
        );
        assert!(script.names().is_empty());

        input.pairs = "7E0:7E8".to_owned();
        let plan = backend.plan_scan(&input).expect("plan");
        let result = backend.run_plan(plan.plan_id.as_str()).expect("run");

        assert_eq!(result.title, "Scan");
    }

    /// SIMULATED. The terminal shows the allow-list's sentence while typing; a command off the
    /// list makes no plan and opens nothing; an allowed one is confirmed as normalised text.
    #[test]
    fn a_terminal_command_is_checked_before_it_is_planned() {
        let (backend, script) = backend();
        assert_eq!(backend.terminal_refusal("ATRV").refusal, None);
        assert!(backend.terminal_refusal("04").refusal.is_some());
        assert!(
            backend
                .terminal_refusal("")
                .notice
                .starts_with("Sends read-only requests only")
        );

        let refused = backend
            .plan_terminal(&TerminalInput {
                port: None,
                command: "04".to_owned(),
            })
            .unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Usage);
        assert_eq!(Some(refused.text), backend.terminal_refusal("04").refusal);
        assert!(script.names().is_empty());
        assert_eq!(backend.pending_plans(), 0);

        let plan = backend
            .plan_terminal(&TerminalInput {
                port: None,
                command: "  at   rv ".to_owned(),
            })
            .expect("plan");
        let result = backend.run_plan(plan.plan_id.as_str()).expect("run");

        assert_eq!(result.title, "Terminal: AT RV");
    }

    /// SIMULATED. A request of one kind never runs as another: the plan holds the whole request.
    #[test]
    fn a_plan_holds_its_own_request_whatever_the_webview_sends_later() {
        let (backend, script) = backend();
        let dtc = backend
            .plan_read_dtcs(&ReadDtcsInput {
                port: None,
                list: DtcChoice::Permanent,
            })
            .expect("dtc plan");
        let did = backend.plan_read_did(&form(elm())).expect("did plan");

        let did_result = backend.run_plan(did.plan_id.as_str()).expect("did run");
        let dtc_result = backend.run_plan(dtc.plan_id.as_str()).expect("dtc run");

        assert_eq!(did_result.title, "DID F190 from ECU 0x7E0");
        assert_eq!(dtc_result.title, "Trouble codes: permanent (mode 0A)");
        assert!(script.names().iter().any(|call| call.contains("ReadDtcs")));
    }

    #[test]
    fn a_second_call_while_the_adapter_is_in_use_is_busy() {
        struct Blocking {
            started: Mutex<Option<mpsc::Sender<()>>>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        impl Platform for Blocking {
            fn run_dashboard(
                &self,
                _request: &DashboardRequest,
                _control: &mut dyn opencardev_dashboard::Control,
                _on_event: &mut dyn FnMut(&opencardev_dashboard::Event),
            ) -> Result<opencardev_dashboard::Trace, Failure> {
                unreachable!("this test platform runs no dashboard")
            }

            fn list_j2534(&self) -> Result<Listing, Failure> {
                Ok(Listing::default())
            }
            fn list_elm327(&self) -> Result<Listing, Failure> {
                Ok(Listing::default())
            }
            fn j2534_info(&self, _: &DriverArgs) -> Result<Vec<String>, Failure> {
                Ok(Vec::new())
            }
            fn j2534_voltage(&self, _: &DriverArgs) -> Result<Vec<String>, Failure> {
                if let Some(started) = self.started.lock().unwrap().take() {
                    started.send(()).unwrap();
                }
                self.release.lock().unwrap().recv().unwrap();
                Ok(vec!["done".to_owned()])
            }
            fn elm327_info(&self, _: &Elm327Args) -> Result<Vec<String>, Failure> {
                Ok(Vec::new())
            }
            fn elm327_voltage(&self, _: &Elm327Args) -> Result<Vec<String>, Failure> {
                Ok(Vec::new())
            }
            fn plan(&self, _: &Request) -> Result<Vec<String>, Failure> {
                Ok(vec!["plan".to_owned()])
            }
            fn run(&self, _: &Request, _: &StopFlag) -> Result<Vec<String>, Failure> {
                Ok(did_result_lines(&[0x41]))
            }
        }
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let backend = Arc::new(Backend::with_platform(Blocking {
            started: Mutex::new(Some(started_tx)),
            release: Mutex::new(release_rx),
        }));
        // A plan made while the adapter is free.
        let plan = backend.plan_read_did(&form(j2534())).expect("plan");
        let first = {
            let backend = Arc::clone(&backend);
            std::thread::spawn(move || backend.read_voltage(&j2534()))
        };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first call started");

        let second = backend.adapter_info(&j2534());
        let run = backend.run_plan(plan.plan_id.as_str());

        assert_eq!(second.unwrap_err().kind, ErrorKind::Busy);
        // Running a plan while another operation holds the adapter keeps the plan.
        assert_eq!(run.unwrap_err().kind, ErrorKind::Busy);
        release_tx.send(()).unwrap();
        assert_eq!(first.join().unwrap().unwrap().lines, ["done"]);
        assert_eq!(
            backend.run_plan(plan.plan_id.as_str()).expect("run").lines[1],
            "Hex: 41"
        );
    }

    fn vin_form(transport: TransportSpec, method: VinMethodChoice) -> ReadVinInput {
        ReadVinInput {
            transport,
            method,
            request_id: "7E0".to_owned(),
            response_id: "0x7E8".to_owned(),
        }
    }

    const METHODS: [VinMethodChoice; 3] = [
        VinMethodChoice::Did,
        VinMethodChoice::Obd,
        VinMethodChoice::Functional,
    ];

    /// SIMULATED. Each method on each transport is planned with the parsed IDs (none for the
    /// functional method), the plan is held, and nothing is read until a run.
    #[test]
    fn every_vin_method_on_every_transport_is_planned_and_nothing_is_read() {
        let ecu = "Target { request_id: 2016, response_id: 2024 }";
        let adapters = [
            (
                j2534(),
                "J2534(DriverArgs { driver: \"C:/OpenDIAG/opendiag64.dll\", device: \"OpenDIAG\" })",
            ),
            (elm(), "Elm327(Elm327Args { port: None })"),
        ];
        for (transport, adapter) in adapters {
            for (method, read) in METHODS.into_iter().zip([
                format!("Did({ecu})"),
                format!("Obd({ecu})"),
                "Functional".to_owned(),
            ]) {
                let (backend, script) = backend();

                let plan = backend
                    .plan_read_vin(&vin_form(transport.clone(), method))
                    .expect("plan");

                assert_eq!(plan.lines, ["Action: read the VIN"]);
                assert_eq!(plan.expires_in_secs, 120);
                assert_eq!(script.names(), [format!("plan_read_vin {adapter} {read}")]);
                assert_eq!(backend.pending_plans(), 1);
            }
        }
    }

    /// SIMULATED. A VIN read runs only by the id of a plan, once; the result is headed without the
    /// VIN, and the VIN is in the result lines and nowhere else the backend can show or record.
    #[test]
    fn a_vin_plan_then_a_run_reads_once_and_the_vin_is_only_in_the_result() {
        let (backend, script) = backend();
        let plan = backend
            .plan_read_vin(&vin_form(elm(), VinMethodChoice::Did))
            .expect("plan");
        // Planned, not read: the platform has seen the plan and nothing else.
        assert!(
            script
                .names()
                .iter()
                .all(|call| !call.starts_with("read_vin"))
        );

        let result = backend.run_plan(plan.plan_id.as_str()).expect("run");

        assert_eq!(result.title, "Read VIN");
        assert_eq!(result.lines, [format!("VIN: {SYNTHETIC_VIN}")]);
        assert_eq!(script.names().len(), 2);
        assert!(script.names()[1].starts_with("read_vin "));
        // Nowhere else: not the plan, not its dialog fields, not the heading, not the call log.
        for shown in [
            format!("{plan:?}"),
            result.title.clone(),
            format!("{:?}", script.names()),
        ] {
            assert!(!shown.contains(SYNTHETIC_VIN), "{shown}");
        }
        // A used plan cannot read again.
        assert_eq!(
            backend.run_plan(plan.plan_id.as_str()).unwrap_err().kind,
            ErrorKind::PlanUnknown
        );
        let reads = script
            .names()
            .iter()
            .filter(|call| call.starts_with("read_vin"))
            .count();
        assert_eq!(reads, 1);
    }

    /// SIMULATED. A plan the user cancels, or one that expires, reads nothing, for each method.
    #[test]
    fn a_vin_plan_that_is_not_confirmed_reads_nothing() {
        for method in METHODS {
            let clock = ManualClock::new();
            let script = Arc::new(Scripted::default());
            let backend = Backend::with_platform_and_clock(Arc::clone(&script), clock.clone());
            let cancelled = backend
                .plan_read_vin(&vin_form(j2534(), method))
                .expect("plan");
            let expired = backend
                .plan_read_vin(&vin_form(elm(), method))
                .expect("plan");

            backend.discard_plan(cancelled.plan_id.as_str());
            clock.advance(PLAN_LIFETIME + Duration::from_secs(1));

            assert_eq!(
                backend
                    .run_plan(cancelled.plan_id.as_str())
                    .unwrap_err()
                    .kind,
                ErrorKind::PlanUnknown
            );
            assert_eq!(
                backend.run_plan(expired.plan_id.as_str()).unwrap_err().kind,
                ErrorKind::PlanExpired
            );
            assert!(
                script
                    .names()
                    .iter()
                    .all(|call| call.starts_with("plan_read_vin")),
                "{:?}",
                script.names()
            );
        }
    }

    /// SIMULATED. The ID fields are checked with the shared parsers and the Read DID field names for
    /// the methods that name an ECU; the functional method names none and does not read them.
    #[test]
    fn the_vin_ids_are_checked_only_for_the_methods_that_name_an_ecu() {
        let (backend, script) = backend();
        let mut input = vin_form(elm(), VinMethodChoice::Obd);
        input.request_id = "800".to_owned();
        for method in [VinMethodChoice::Did, VinMethodChoice::Obd] {
            input.method = method;
            let error = backend.plan_read_vin(&input).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Usage);
            assert_eq!(
                error.text,
                "request ID 0x800 does not fit in 11 bits (largest 0x7FF)"
            );
        }
        input.request_id = "7E0".to_owned();
        input.response_id = "zz".to_owned();
        assert_eq!(
            backend.plan_read_vin(&input).unwrap_err().text,
            "reply ID takes hex, not `zz`"
        );
        assert!(script.names().is_empty());
        assert_eq!(backend.pending_plans(), 0);

        // Functional: the fields are ignored, even when they are not IDs.
        input.method = VinMethodChoice::Functional;
        input.request_id = String::new();
        backend.plan_read_vin(&input).expect("functional plan");
        assert_eq!(
            script.names(),
            ["plan_read_vin Elm327(Elm327Args { port: None }) Functional"]
        );
    }

    /// SIMULATED. An empty driver path is refused as for Read DID, before anything is opened.
    #[test]
    fn a_vin_read_over_j2534_needs_a_driver_path_and_a_device() {
        let (backend, script) = backend();
        let input = vin_form(
            TransportSpec::J2534 {
                driver: " ".to_owned(),
                device: "OpenDIAG".to_owned(),
            },
            VinMethodChoice::Functional,
        );

        let error = backend.plan_read_vin(&input).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Usage);
        assert_eq!(error.text, "the driver path is empty; enter it");
        assert!(script.names().is_empty());
    }

    /// The webview names a method with the tag the CLI and the shared parser use, and nothing else
    /// is accepted.
    #[test]
    fn the_webview_names_a_vin_method_with_the_shared_tag() {
        for tag in ["did", "obd", "functional"] {
            let choice: VinMethodChoice =
                serde_json::from_str(&format!("\"{tag}\"")).expect("method");
            assert_eq!(
                Some(VinMethod::from(choice)),
                VinMethod::parse(tag),
                "{tag}"
            );
        }
        for tag in ["DID", "vin", "", "physical"] {
            assert!(serde_json::from_str::<VinMethodChoice>(&format!("\"{tag}\"")).is_err());
        }
        let input: ReadVinInput = serde_json::from_str(
            r#"{"transport":{"transport":"elm327","port":null},"method":"obd","request_id":"7E0","response_id":"7E8"}"#,
        )
        .expect("input");
        assert_eq!(input.method, VinMethodChoice::Obd);
        assert_eq!(input.transport, elm());
    }

    /// SIMULATED. A failed read keeps its kind and its shared text, the plan is used up, and no VIN
    /// is in the error.
    #[test]
    fn a_failed_vin_read_is_the_shared_failure_and_uses_the_plan_up() {
        let (backend, script) = backend();
        let plan = backend
            .plan_read_vin(&vin_form(j2534(), VinMethodChoice::Did))
            .expect("plan");
        *script.fail_read_with.lock().unwrap() = Some(Failure::Operation(
            "the reply from ECU 0x7E8 is not a VIN: 41 42".to_owned(),
        ));

        let error = backend.run_plan(plan.plan_id.as_str()).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Operation);
        assert_eq!(error.text, "the reply from ECU 0x7E8 is not a VIN: 41 42");
        assert_eq!(backend.pending_plans(), 0);
    }

    fn monitor_form() -> MonitorInput {
        MonitorInput {
            port: Some(" COM5 ".to_owned()),
            bitrate: String::new(),
            seconds: "5".to_owned(),
            frames: String::new(),
            evidence: "bench".to_owned(),
            format: "csv".to_owned(),
            out: Some(String::new()),
        }
    }

    /// A capture is planned and confirmed like every other operation: the plan is made from the
    /// checked form, and `run_plan` runs what the backend holds, with the port trimmed and an
    /// empty log field meaning no log.
    #[test]
    fn a_capture_is_planned_then_run_from_the_backends_own_copy() {
        let (backend, script) = backend();

        let plan = backend.plan_monitor(&monitor_form()).expect("plan");
        let result = backend.run_plan(plan.plan_id.as_str()).expect("run");

        assert_eq!(result.title, "CAN monitor");
        let calls = script.names();
        assert!(
            calls[0].starts_with("plan Monitor(MonitorRequest { args: MonitorArgs"),
            "{calls:?}"
        );
        assert!(calls[0].contains("port: Some(\"COM5\")"), "{calls:?}");
        assert!(calls[0].contains("out: None"), "{calls:?}");
        assert!(calls[0].contains("yes: true"), "{calls:?}");
        assert!(calls[1].starts_with("run Monitor("), "{calls:?}");
        // The same plan cannot be run twice.
        assert_eq!(
            backend.run_plan(plan.plan_id.as_str()).unwrap_err().kind,
            ErrorKind::PlanUnknown
        );
    }

    /// A refused field is a usage error with the shared sentence, and nothing is planned or run.
    #[test]
    fn a_capture_form_that_the_shared_parsers_refuse_makes_no_plan() {
        let (backend, script) = backend();
        let mut input = monitor_form();
        input.seconds = "3601".to_owned();

        let error = backend.plan_monitor(&input).unwrap_err();

        assert_eq!(error.kind, ErrorKind::Usage);
        assert_eq!(error.text, "time limit takes whole seconds, 1 to 3600");
        assert_eq!(backend.pending_plans(), 0);
        assert!(script.names().is_empty());
    }

    /// The real platform plans a capture without touching an adapter: the plan says the adapter
    /// only listens, names the limits and the log, and carries the bench-only notice.
    #[test]
    fn the_real_platform_words_the_capture_plan_without_opening_a_port() {
        let backend = Backend::new();

        let plan = backend.plan_monitor(&monitor_form()).expect("plan");

        assert_eq!(plan.lines[0], "Device: COM5");
        assert_eq!(
            plan.lines[1],
            "Bus:    CAN, 11-bit and 29-bit IDs, 500000 bit/s"
        );
        assert!(plan.lines[2].contains("5 seconds, without transmitting"));
        assert_eq!(plan.lines[3], "Log:    not saved");
        assert!(plan.lines[4].contains("Bench only"));
        let unnamed = backend
            .plan_monitor(&MonitorInput {
                port: None,
                ..monitor_form()
            })
            .expect("plan");
        assert_eq!(unnamed.lines[0], "Device: the OpenDIAG serial port");
    }

    /// A capture that is waiting for a stop: it runs until the flag is set, as a real one runs
    /// until its limits or a stop.
    struct Waiting {
        started: Mutex<Option<mpsc::Sender<()>>>,
        frames_seen: Mutex<Vec<bool>>,
    }

    impl Platform for Waiting {
        fn run_dashboard(
            &self,
            _request: &DashboardRequest,
            _control: &mut dyn opencardev_dashboard::Control,
            _on_event: &mut dyn FnMut(&opencardev_dashboard::Event),
        ) -> Result<opencardev_dashboard::Trace, Failure> {
            unreachable!("this test platform runs no dashboard")
        }

        fn list_j2534(&self) -> Result<Listing, Failure> {
            unreachable!()
        }
        fn list_elm327(&self) -> Result<Listing, Failure> {
            unreachable!()
        }
        fn j2534_info(&self, _: &DriverArgs) -> Result<Vec<String>, Failure> {
            unreachable!()
        }
        fn j2534_voltage(&self, _: &DriverArgs) -> Result<Vec<String>, Failure> {
            unreachable!()
        }
        fn elm327_info(&self, _: &Elm327Args) -> Result<Vec<String>, Failure> {
            unreachable!()
        }
        fn elm327_voltage(&self, _: &Elm327Args) -> Result<Vec<String>, Failure> {
            unreachable!()
        }
        fn plan(&self, _: &Request) -> Result<Vec<String>, Failure> {
            Ok(vec!["Action: listen".to_owned()])
        }
        fn run(&self, _: &Request, stop: &StopFlag) -> Result<Vec<String>, Failure> {
            // Read the flag before saying "started": the test stops the run as soon as it hears
            // that, so reading it afterwards could see its own stop and fail at random.
            self.frames_seen.lock().unwrap().push(stop.is_set());
            if let Some(started) = self.started.lock().unwrap().take() {
                started.send(()).unwrap();
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !stop.is_set() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            Ok(vec!["stopped".to_owned()])
        }
    }

    /// Stop ends a running capture early, is never refused as busy, and a stop that arrives when
    /// nothing runs is forgotten, so it cannot end the next capture before it starts.
    #[test]
    fn stop_ends_the_running_capture_and_is_forgotten_afterwards() {
        let (started_tx, started_rx) = mpsc::channel();
        let backend = Arc::new(Backend::with_platform(Waiting {
            started: Mutex::new(Some(started_tx)),
            frames_seen: Mutex::default(),
        }));
        // Nothing is running: this stop is dropped.
        backend.stop_run();
        let plan = backend.plan_monitor(&monitor_form()).expect("plan");
        let run = {
            let backend = Arc::clone(&backend);
            let id = plan.plan_id.as_str().to_owned();
            std::thread::spawn(move || backend.run_plan(&id))
        };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("capture started");

        backend.stop_run();

        let result = run.join().unwrap().expect("run");
        assert_eq!(result.lines, ["stopped"]);
        // The early stop did not carry into the run, and the flag is quiet again for the next.
        assert_eq!(*backend.platform.frames_seen.lock().unwrap(), [false]);
    }
}
