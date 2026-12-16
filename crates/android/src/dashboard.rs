// SPDX-License-Identifier: GPL-3.0-only
//! The dashboard on the phone: check a file, plan a run, and run it until the user stops it. A run
//! goes over the ELM327 text commands or over the adapter's J2534 session, the path the user chose;
//! the file names the one it runs on and the other is refused. The file's rules, the cycle, the tile
//! states and the recording lines are the shared `opencardev-dashboard` crate's, the same ones the
//! desktop window runs. This module adds the phone's two adapter paths: on J2534, one channel per ECU
//! at most [`MAX_CHANNELS`], opened on one physical channel and chosen per request; on ELM327, the
//! adapter is pointed at each ECU in turn. It also adds a snapshot the screen reads while the run goes on.
//!
//! A refusal comes back as a [`ScriptResult`] with `refused` set and nothing is sent. Only a failure
//! of the adapter is an error. Kotlin keeps the run on the scan worker, reads the snapshot and sends
//! Stop from its own worker, and writes each recording file it is handed.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use opencardev_core::{Bus, CanIdWidth, CoreError, IsoTpAddressing, Session, Transport};
use opencardev_dashboard::{
    BIT_RATE_BPS, Board, Dashboard, DashboardView, ElmExchange, Recordings, Requests, SystemPacer,
    Trace, Transport as RunPath, check_ecus, check_transport, parse, plan_lines, plan_lines_for,
    refusal_line, result_lines, run as run_dashboard,
};
use opencardev_present::{Locale, Message};
use opencardev_script::{Addressing, Exchange, file_hash, parse_evidence};

use crate::elm327::pipe_link;
use crate::script::{Channels, ScriptResult};
use crate::{BytePipe, ScanError, j2534};

/// The most ECUs a J2534 dashboard reads at once on the phone, one channel each. The adapter's firmware
/// holds two ISO 15765 channels (`J2534_LOGICAL_MAX` in opendiag-firmware), so two is the most it can
/// run; a lower value refuses more files. Kept as one constant so that a setting can expose it later.
/// An ELM327 run has no channels to limit: it asks for each ECU in turn.
pub const MAX_CHANNELS: usize = 2;

/// The adapter path a run uses, as the screen chooses it. The file must name the same path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DashboardMode {
    Elm327,
    J2534,
}

impl From<DashboardMode> for RunPath {
    fn from(mode: DashboardMode) -> Self {
        match mode {
            DashboardMode::Elm327 => RunPath::Elm327,
            DashboardMode::J2534 => RunPath::J2534,
        }
    }
}

/// One tile as the screen shows it. `state` is the state id that picks its look.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DashboardTile {
    pub name: String,
    pub line: String,
    pub state: String,
    pub evidence: String,
}

/// The run's state at one moment: the counts, the line above the tiles, the tiles in the file's
/// order, and the recording's line while one is open.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DashboardSnapshot {
    pub running: bool,
    pub cycles: u64,
    pub requests: u64,
    pub overruns: u64,
    pub summary: String,
    pub tiles: Vec<DashboardTile>,
    pub recording: Option<String>,
}

impl From<DashboardView> for DashboardSnapshot {
    fn from(view: DashboardView) -> Self {
        Self {
            running: view.running,
            cycles: view.cycles,
            requests: view.requests,
            overruns: view.overruns,
            summary: view.summary,
            tiles: view
                .tiles
                .into_iter()
                .map(|tile| DashboardTile {
                    name: tile.name,
                    line: tile.line,
                    state: tile.state,
                    evidence: tile.evidence,
                })
                .collect(),
            recording: view.recording,
        }
    }
}

/// Parses the file. A file the rules refuse is the refusal line, and nothing is opened or sent.
fn parsed(source: &str, bytes: &[u8], locale: Locale) -> Result<Dashboard, String> {
    let text = String::from_utf8_lossy(bytes);
    parse(&text).map_err(|error| refusal_line(source, &error, locale))
}

/// The ECUs a run of `dashboard` reads, in the order they are first used. The multi-ECU gate is
/// checked first, then, on the J2534 path only, the channel limit. Both refuse before the adapter
/// is touched.
fn ecus(
    dashboard: &Dashboard,
    path: RunPath,
    multi_ecu_gate: bool,
    locale: Locale,
) -> Result<Vec<Addressing>, String> {
    check_ecus(dashboard, multi_ecu_gate, locale)?;
    let addresses = dashboard.addresses();
    if path == RunPath::J2534 && addresses.len() > MAX_CHANNELS {
        return Err(Message::DashboardChannelLimit {
            count: addresses.len(),
            limit: MAX_CHANNELS,
        }
        .render(locale));
    }
    Ok(addresses)
}

/// The bus one ECU's channel runs on: ISO 15765 with 11-bit identifiers at the dashboard bit rate.
fn channel_bus(address: Addressing) -> Bus {
    Bus::IsoTp {
        bitrate_bps: BIT_RATE_BPS,
        addressing: IsoTpAddressing {
            id_width: CanIdWidth::Bits11,
            receive_id: address.reply_id,
            transmit_id: address.request_id,
            extended: None,
        },
    }
}

/// The lines a file's review shows when it is chosen: the cycle plan, or the line that says why the
/// file is refused. Connects to nothing and sends nothing.
#[uniffi::export]
pub fn dashboard_review(source: String, bytes: Vec<u8>, locale: String) -> ScriptResult {
    let locale = Locale::from_tag(&locale);
    match parsed(&source, &bytes, locale) {
        Ok(dashboard) => ScriptResult::accepted(plan_lines(&dashboard, locale)),
        Err(line) => ScriptResult::refusal(line),
    }
}

/// The plan the user confirms before a run: the device, the bus, the ECUs, the evidence and the cycle
/// plan. Connects nothing and sends nothing; the adapter's identity is checked when the run opens its
/// session, before anything is sent.
#[uniffi::export]
pub fn dashboard_plan(
    source: String,
    bytes: Vec<u8>,
    device: String,
    evidence: String,
    mode: DashboardMode,
    multi_ecu_gate: bool,
    locale: String,
) -> ScriptResult {
    let locale = Locale::from_tag(&locale);
    let evidence = match parse_evidence(&evidence, locale) {
        Ok(evidence) => evidence,
        Err(line) => return ScriptResult::refusal(line),
    };
    let dashboard = match parsed(&source, &bytes, locale) {
        Ok(dashboard) => dashboard,
        Err(line) => return ScriptResult::refusal(line),
    };
    let path = RunPath::from(mode);
    if let Err(line) = check_transport(&dashboard, path, locale) {
        return ScriptResult::refusal(line);
    }
    if let Err(line) = ecus(&dashboard, path, multi_ecu_gate, locale) {
        return ScriptResult::refusal(line);
    }
    match plan_lines_for(&dashboard, &device, evidence, path, multi_ecu_gate, locale) {
        Ok(lines) => ScriptResult::accepted(lines),
        Err(line) => ScriptResult::refusal(line),
    }
}

/// The line that says where a recording went, or why it could not be written. Kotlin writes the
/// file and passes the failure, if any; the words are the catalogue's.
#[uniffi::export]
pub fn dashboard_record_line(path: String, failure: Option<String>, locale: String) -> String {
    let locale = Locale::from_tag(&locale);
    match failure {
        None => Message::DashboardRecordSaved { path: &path }.render(locale),
        Some(reason) => Message::DashboardRecordFailed {
            path: &path,
            reason: &reason,
        }
        .render(locale),
    }
}

/// One dashboard run, held by Kotlin for the screen's session. The run itself goes on the scan
/// worker and blocks until it ends; the other methods only read or set state, so the screen calls
/// them while the run goes on.
#[derive(Default, uniffi::Object)]
pub struct DashboardRun {
    board: Mutex<Board>,
    requests: Requests,
    recordings: Mutex<Vec<Vec<String>>>,
}

#[uniffi::export]
impl DashboardRun {
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self::default()
    }

    /// The state the screen shows now.
    pub fn snapshot(&self) -> DashboardSnapshot {
        self.board().view().into()
    }

    /// Asks the run to stop. It stops before its next request, so no request is left half sent.
    pub fn stop(&self) {
        self.requests.request_stop();
    }

    /// Asks for a ten-second recording. Refused, with the catalogue's line, unless a run is going on.
    pub fn record(&self, locale: String) -> Option<String> {
        let locale = Locale::from_tag(&locale);
        if !self.board().view().running {
            return Some(Message::DashboardNotRunning.render(locale));
        }
        self.requests.request_record();
        None
    }

    /// The recordings that ended since the last call, each as the lines of its file. Kotlin writes
    /// each one.
    pub fn take_recordings(&self) -> Vec<Vec<String>> {
        std::mem::take(&mut *self.recordings())
    }

    /// Runs the file over the adapter until it is stopped, and returns the run's result lines. The
    /// caller confirms the plan first. The file must name the path the run uses. On ELM327 the
    /// adapter is identified and each request points it at its ECU. On J2534 it is switched to J2534
    /// and identified before anything is sent; the first ECU's channel is the session's, and each other
    /// ECU gets a channel on the same physical channel. The session closes when the run ends, and the
    /// caller closes the byte pipe, so the link reverts to ELM327.
    // The arguments are the Kotlin call's fields one for one; a record for them would only move them.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        pipe: Arc<dyn BytePipe>,
        source: String,
        bytes: Vec<u8>,
        device: String,
        evidence: String,
        mode: DashboardMode,
        multi_ecu_gate: bool,
        locale: String,
    ) -> Result<ScriptResult, ScanError> {
        let locale = Locale::from_tag(&locale);
        let evidence = match parse_evidence(&evidence, locale) {
            Ok(evidence) => evidence,
            Err(line) => return Ok(ScriptResult::refusal(line)),
        };
        let dashboard = match parsed(&source, &bytes, locale) {
            Ok(dashboard) => dashboard,
            Err(line) => return Ok(ScriptResult::refusal(line)),
        };
        let path = RunPath::from(mode);
        if let Err(line) = check_transport(&dashboard, path, locale) {
            return Ok(ScriptResult::refusal(line));
        }
        let addresses = match ecus(&dashboard, path, multi_ecu_gate, locale) {
            Ok(addresses) => addresses,
            Err(line) => return Ok(ScriptResult::refusal(line)),
        };
        self.requests.reset();
        self.recordings().clear();
        self.board().start(&dashboard, locale);
        let mut recorder =
            Recordings::new(&dashboard, &source, &file_hash(&bytes), &device, evidence);
        let lines = match path {
            RunPath::J2534 => self.run_j2534(pipe, &dashboard, &addresses, &mut recorder, locale),
            RunPath::Elm327 => self.run_elm327(pipe, &dashboard, &mut recorder, locale),
        };
        self.board().finish();
        Ok(ScriptResult::accepted(lines?))
    }
}

impl DashboardRun {
    /// The one loop both adapter paths run: the file's cycles over `exchange`, with each event shown on
    /// the screen and each finished recording kept for Kotlin to write.
    fn drive(
        &self,
        dashboard: &Dashboard,
        exchange: &mut dyn Exchange,
        locale: Locale,
        recorder: &mut Recordings,
    ) -> Trace {
        let mut control = &self.requests;
        run_dashboard(
            dashboard,
            exchange,
            &mut SystemPacer::started(),
            &mut control,
            &mut |event| {
                self.board().apply(event, locale);
                if let Some(lines) = recorder.offer(event) {
                    self.recordings().push(lines);
                }
            },
        )
    }

    /// The J2534 path: one channel per ECU, the first opened with the session and the rest added on
    /// its physical channel.
    fn run_j2534(
        &self,
        pipe: Arc<dyn BytePipe>,
        dashboard: &Dashboard,
        addresses: &[Addressing],
        recorder: &mut Recordings,
        locale: Locale,
    ) -> Result<Vec<String>, ScanError> {
        let channels: Vec<(Addressing, Bus)> = addresses
            .iter()
            .map(|&address| (address, channel_bus(address)))
            .collect();
        let Some(&(_, first_bus)) = channels.first() else {
            return Err(CoreError::InvalidArgument {
                what: "dashboard has no tiles",
            }
            .into());
        };
        j2534::with_admitted(
            pipe,
            &j2534::SESSION_OPEN,
            &j2534::Timing::default(),
            |admitted| {
                let mut session = Session::open(admitted.transport, first_bus)?;
                let transport = session.transport_mut()?;
                for (_, bus) in &channels[1..] {
                    transport.connect_channel(bus)?;
                }
                let mut exchange = Channels::new(transport, channels)?;
                let trace = self.drive(dashboard, &mut exchange, locale, recorder);
                Ok(result_lines(&trace, Vec::new(), locale))
            },
        )
    }

    /// The ELM327 path: the adapter's identity is checked, then each request points it at its ECU.
    fn run_elm327(
        &self,
        pipe: Arc<dyn BytePipe>,
        dashboard: &Dashboard,
        recorder: &mut Recordings,
        locale: Locale,
    ) -> Result<Vec<String>, ScanError> {
        let mut link = pipe_link(pipe);
        link.verify_identity()?;
        let mut exchange = ElmExchange::new(&mut link);
        let trace = self.drive(dashboard, &mut exchange, locale, recorder);
        Ok(result_lines(&trace, Vec::new(), locale))
    }

    fn board(&self) -> std::sync::MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn recordings(&self) -> std::sync::MutexGuard<'_, Vec<Vec<String>>> {
        self.recordings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEMO: &str = include_str!("../../../examples/demo-dashboard.yaml");

    /// The demo file with its coolant tile moved to a second ECU, so the file reads two.
    fn two_ecus() -> String {
        DEMO.replace(
            "source: { pid: 0x05 }",
            "source: { pid: 0x05, ecu: 0x7E1, reply: 0x7E9 }",
        )
    }

    /// The two-ECU file with its speed tile moved to a third ECU.
    fn three_ecus() -> String {
        two_ecus().replace(
            "source: { pid: 0x0D }",
            "source: { pid: 0x0D, ecu: 0x7E2, reply: 0x7EA }",
        )
    }

    /// The demo file on the ELM327 path.
    fn elm(text: &str) -> String {
        text.replace("transport: j2534", "transport: elm327")
    }

    fn plan_on(text: &str, mode: DashboardMode, gate: bool) -> ScriptResult {
        dashboard_plan(
            "dash.yaml".into(),
            text.into(),
            "USB".into(),
            "bench".into(),
            mode,
            gate,
            "en-US".into(),
        )
    }

    fn plan(text: &str, gate: bool) -> ScriptResult {
        plan_on(text, DashboardMode::J2534, gate)
    }

    #[test]
    fn the_demo_file_is_reviewed_and_planned_on_one_ecu() {
        let review = dashboard_review("demo.yaml".into(), DEMO.into(), "en-US".into());
        assert!(!review.refused);
        assert!(!review.lines.is_empty());

        let plan = plan(DEMO, false);
        assert!(!plan.refused);
        assert!(plan.lines.iter().any(|line| line.contains("bench")));
    }

    #[test]
    fn a_file_runs_on_the_path_it_names_and_the_other_path_is_refused() {
        let planned = plan_on(DEMO, DashboardMode::J2534, false);
        assert!(!planned.refused);

        let refused = plan_on(DEMO, DashboardMode::Elm327, false);
        assert!(refused.refused);
        assert_eq!(
            refused.lines,
            vec!["the dashboard runs over j2534, not elm327".to_owned()]
        );

        let on_elm = elm(DEMO);
        assert!(!plan_on(&on_elm, DashboardMode::Elm327, false).refused);
        let refused = plan_on(&on_elm, DashboardMode::J2534, false);
        assert!(refused.refused);
        assert_eq!(
            refused.lines,
            vec!["the dashboard runs over elm327, not j2534".to_owned()]
        );
    }

    #[test]
    fn an_elm_plan_says_the_adapter_finds_the_bus() {
        let planned = plan_on(&elm(DEMO), DashboardMode::Elm327, false);
        assert!(!planned.refused);
        assert!(
            planned
                .lines
                .iter()
                .any(|line| line.contains("ELM327 finds the bus itself"))
        );
    }

    #[test]
    fn a_second_ecu_needs_the_multi_ecu_gate() {
        let refused = plan(&two_ecus(), false);
        assert!(refused.refused);
        assert!(refused.lines[0].contains("multi-ECU gate is off"));

        let planned = plan(&two_ecus(), true);
        assert!(!planned.refused);
    }

    #[test]
    fn more_j2534_ecus_than_the_channel_limit_are_refused_even_with_the_gate_on() {
        assert_eq!(MAX_CHANNELS, 2);
        let refused = plan(&three_ecus(), true);
        assert!(refused.refused);
        assert_eq!(
            refused.lines,
            vec![
                "this dashboard reads 3 ECUs. The phone opens at most 2 channels at once."
                    .to_owned()
            ]
        );
    }

    #[test]
    fn an_elm_run_has_no_channel_limit_so_three_ecus_plan_with_the_gate_on() {
        // ELM327 asks for each ECU in turn, so the channel cap does not apply to it.
        let planned = plan_on(&elm(&three_ecus()), DashboardMode::Elm327, true);
        assert!(!planned.refused);
    }

    #[test]
    fn a_review_shows_the_cycle_even_for_a_file_over_the_channel_limit() {
        // The review is the file's own check. The gate and the channel limit are checked when a
        // run is planned, so a file the phone cannot run still reviews.
        let review = dashboard_review("three.yaml".into(), three_ecus().into(), "en-US".into());
        assert!(!review.refused);
    }

    #[test]
    fn a_plan_needs_an_evidence_label_bench_or_vehicle() {
        let plan = dashboard_plan(
            "demo.yaml".into(),
            DEMO.into(),
            "USB".into(),
            "unknown".into(),
            DashboardMode::J2534,
            false,
            "en-US".into(),
        );
        assert!(plan.refused);
    }

    #[test]
    fn a_recording_line_names_the_file_or_the_reason_it_failed() {
        assert_eq!(
            dashboard_record_line("/a/dash.csv".into(), None, "en-US".into()),
            Message::DashboardRecordSaved {
                path: "/a/dash.csv"
            }
            .render(Locale::EnglishUs)
        );
        assert_eq!(
            dashboard_record_line(
                "/a/dash.csv".into(),
                Some("disk full".into()),
                "en-US".into()
            ),
            Message::DashboardRecordFailed {
                path: "/a/dash.csv",
                reason: "disk full",
            }
            .render(Locale::EnglishUs)
        );
    }

    #[test]
    fn record_is_refused_until_a_run_is_going_on() {
        let run = DashboardRun::new();
        assert_eq!(
            run.record("en-US".into()),
            Some(Message::DashboardNotRunning.render(Locale::EnglishUs))
        );
        assert!(!run.snapshot().running);
        assert!(run.take_recordings().is_empty());
    }
}
