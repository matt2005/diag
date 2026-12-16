// SPDX-License-Identifier: GPL-3.0-only
//! Live dashboards in the window: the file's check and plan, the state of a run that the screen
//! polls while it goes on, and the recording files. The adapter work is the platform's; the plan,
//! the state and the result lines are the shared dashboard crate's. This module keeps the window's
//! state, writes the recording files, and forwards events.

use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};

use opencardev_commands::dashboard::write_record;
use opencardev_commands::request::DriverArgs;
use opencardev_commands::{Failure, output_locale};
use opencardev_dashboard::{
    Board, Control, Dashboard, DashboardError, Event, Recordings, Trace, Transport,
};
pub use opencardev_dashboard::{DashboardView, TileView};
use opencardev_dashboard::{
    check_ecus, check_transport, parse, plan_lines_for, refusal_line, result_lines,
};
use opencardev_present::{DashboardProblem, Locale, Message};
use opencardev_script::file_hash;
use serde::Deserialize;

use crate::error::{ErrorKind, GuiError};
use crate::platform::{Platform, StopFlag};

/// A dashboard file, its run and its record folder, as the webview sends them. The backend checks
/// every field; the webview checks nothing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DashboardInput {
    pub driver: String,
    pub device: String,
    /// The serial port of the ELM327 path. Empty lets the open find the adapter.
    pub port: String,
    /// The adapter path the run uses: `elm327` or `j2534`. The file must name the same one.
    pub transport: String,
    pub evidence: String,
    pub source: String,
    pub text: String,
    /// The folder a recording is written to. Empty means recording is not offered.
    pub record_folder: Option<String>,
    /// The multi-ECU gate, off unless the screen turns it on. A file that addresses more than one
    /// ECU is refused while it is off.
    #[serde(default)]
    pub multi_ecu_gate: bool,
}

/// A dashboard run as the backend holds it between its plan and its run. The bytes are the plan's
/// bytes, so the run reads exactly the file the user was shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardRequest {
    /// The J2534 library and device. On the ELM327 path only `device` is used: it is the port.
    pub driver: DriverArgs,
    pub path: Transport,
    pub evidence: &'static str,
    pub source: String,
    pub bytes: Vec<u8>,
    pub record_folder: Option<String>,
    pub multi_ecu_gate: bool,
}

/// The run's state, shared between the worker that runs it and the screen that polls it.
#[derive(Debug, Default)]
pub struct DashboardHub {
    inner: Mutex<HubState>,
    /// Set by Record; the run takes it at its next sample.
    record: AtomicBool,
}

#[derive(Debug, Default)]
struct HubState {
    board: Board,
    running: bool,
    folder: Option<String>,
}

impl DashboardHub {
    fn state(&self) -> std::sync::MutexGuard<'_, HubState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The state the screen shows now.
    pub fn snapshot(&self) -> DashboardView {
        let state = self.state();
        let mut view = state.board.view();
        view.running = state.running;
        view
    }

    /// Resets the state for a run of `dashboard`: every tile waits for its first reply.
    fn start(&self, dashboard: &Dashboard, folder: Option<String>, locale: Locale) {
        let mut state = self.state();
        state.board.start(dashboard, locale);
        state.running = true;
        state.folder = folder;
        self.record.store(false, Ordering::SeqCst);
    }

    fn finish(&self) {
        let mut state = self.state();
        state.board.finish();
        state.running = false;
    }

    fn apply(&self, event: &Event, locale: Locale) {
        self.state().board.apply(event, locale);
    }

    /// Asks for a recording. A run must be going on, and it must have a record folder.
    pub fn ask_record(&self, locale: Locale) -> Result<(), GuiError> {
        let state = self.state();
        if !state.running {
            return Err(GuiError::new(
                ErrorKind::Usage,
                Message::DashboardNotRunning.render(locale),
            ));
        }
        if state.folder.is_none() {
            return Err(GuiError::new(
                ErrorKind::Usage,
                Message::DashboardRecordNeedsFolder.render(locale),
            ));
        }
        drop(state);
        self.record.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// The run's control: a stop is the shared stop flag, and a Record press is taken from the hub.
pub struct HubControl<'a> {
    stop: &'a StopFlag,
    hub: &'a DashboardHub,
}

impl Control for HubControl<'_> {
    fn stop_requested(&mut self) -> bool {
        self.stop.is_set()
    }

    fn record_requested(&mut self) -> bool {
        self.hub.record.swap(false, Ordering::SeqCst)
    }
}

/// Writes each recording the shared crate finishes to the record folder. A file that cannot be
/// written is reported on its own line; the run goes on.
struct Recorder {
    folder: Option<String>,
    recordings: Recordings,
    locale: Locale,
    saved: Vec<String>,
}

impl Recorder {
    fn offer(&mut self, event: &Event) {
        let Some(lines) = self.recordings.offer(event) else {
            return;
        };
        let Some(folder) = self.folder.as_deref() else {
            return;
        };
        let line = match write_record(folder, &lines) {
            Ok(path) => Message::DashboardRecordSaved { path: &path }.render(self.locale),
            Err(failure) => failure.to_string(),
        };
        self.saved.push(line);
    }
}

/// Parses the file the request holds. A file the rules refuse is the refusal line, and nothing is
/// opened or sent.
pub fn dashboard_of(request: &DashboardRequest) -> Result<Dashboard, Failure> {
    let text = String::from_utf8_lossy(&request.bytes);
    parse(&text)
        .map_err(|error| Failure::Operation(refusal_line(&request.source, &error, output_locale())))
}

/// The adapter path a request names. A name this version does not run is refused with the file
/// refusal wording, so the window shows the same line as for a file that names it.
pub fn path_of(source: &str, text: &str) -> Result<Transport, Failure> {
    Transport::from_id(text).ok_or_else(|| {
        let error = DashboardError {
            line: 0,
            problem: DashboardProblem::BadTransport {
                text: text.to_owned(),
            },
        };
        Failure::Operation(refusal_line(source, &error, output_locale()))
    })
}

/// The confirmation the user reads before a run. Opens no adapter and sends nothing.
pub fn plan_lines(request: &DashboardRequest) -> Result<Vec<String>, Failure> {
    let dashboard = dashboard_of(request)?;
    plan_lines_for(
        &dashboard,
        &request.driver.device,
        request.evidence,
        request.path,
        request.multi_ecu_gate,
        output_locale(),
    )
    .map_err(Failure::Operation)
}

/// Runs a confirmed dashboard on `platform` and returns the result lines. The hub holds the state
/// the screen polls while the run goes on.
pub fn run_session<P: Platform + ?Sized>(
    platform: &P,
    request: &DashboardRequest,
    stop: &StopFlag,
    hub: &DashboardHub,
) -> Result<Vec<String>, Failure> {
    let locale = output_locale();
    let dashboard = dashboard_of(request)?;
    // The path and the gate are checked here too, so a run never starts on a file the plan would refuse.
    check_transport(&dashboard, request.path, locale).map_err(Failure::Operation)?;
    check_ecus(&dashboard, request.multi_ecu_gate, locale).map_err(Failure::Operation)?;
    hub.start(&dashboard, request.record_folder.clone(), locale);
    let mut recorder = Recorder {
        folder: request.record_folder.clone(),
        recordings: Recordings::new(
            &dashboard,
            &request.source,
            &file_hash(&request.bytes),
            &request.driver.device,
            request.evidence,
        ),
        locale,
        saved: Vec::new(),
    };
    let mut control = HubControl { stop, hub };
    let result = platform.run_dashboard(request, &mut control, &mut |event| {
        hub.apply(event, locale);
        recorder.offer(event);
    });
    hub.finish();
    let trace: Trace = result?;
    Ok(result_lines(&trace, recorder.saved, locale))
}

#[cfg(test)]
mod tests;
