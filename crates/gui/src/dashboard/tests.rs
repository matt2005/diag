// SPDX-License-Identifier: GPL-3.0-only
//! The window's dashboard: its plan, its refusals, the state a run leaves for the screen, and the
//! recording files. The platform answers from a script, so no adapter is opened.

use std::sync::Arc;

use opencardev_core::CoreError;
use opencardev_dashboard::{Trace, parse};
use opencardev_present::{DashboardStop, Locale, describe};

use super::{DashboardHub, DashboardInput, result_lines};
use crate::backend::Backend;
use crate::backend::tests::Scripted;
use crate::error::ErrorKind;

const DEMO: &str = include_str!("../../../../examples/demo-dashboard.yaml");

fn input(text: &str) -> DashboardInput {
    input_on("j2534", text)
}

fn input_on(transport: &str, text: &str) -> DashboardInput {
    DashboardInput {
        driver: "C:/OpenDIAG/opendiag64.dll".to_owned(),
        device: "OpenDIAG".to_owned(),
        port: "COM6".to_owned(),
        transport: transport.to_owned(),
        evidence: "bench".to_owned(),
        source: "demo-dashboard.yaml".to_owned(),
        text: text.to_owned(),
        record_folder: None,
        multi_ecu_gate: false,
    }
}

fn backend() -> (Backend<Arc<Scripted>>, Arc<Scripted>) {
    let script = Arc::new(Scripted::default());
    (Backend::with_platform(Arc::clone(&script)), script)
}

/// The demo with one more tile that reads a DID on another ECU: two addresses in one file.
fn two_ecus() -> String {
    format!(
        "{DEMO}  - name: dpf-fill\n    source: {{ ecu: 0x7E0, reply: 0x7E8, did: 0x3275 }}\n    equation: \"b[3] * 200 / 255\"\n    unit: \"%\"\n    range: [0, 100]\n    evidence: \"community list\"\n"
    )
}

#[test]
fn the_plan_names_the_device_the_ecu_and_the_cycle_and_opens_nothing() {
    let (backend, script) = backend();
    let plan = backend.plan_dashboard(&input(DEMO)).expect("the plan");
    let text = plan.lines.join("\n");
    assert!(text.contains("Device: OpenDIAG"), "{text}");
    assert!(text.contains("request 0x7DF, reply 0x7E8"), "{text}");
    assert!(text.contains("cycle 500 ms"), "{text}");
    assert!(text.contains("evidence: bench"), "{text}");
    assert!(script.calls.lock().unwrap().is_empty());
}

#[test]
fn a_file_the_rules_refuse_is_refused_before_anything_is_opened() {
    let (backend, script) = backend();
    let error = backend
        .plan_dashboard(&input("schema: wrong\n"))
        .expect_err("refused");
    assert_eq!(error.kind, ErrorKind::Operation);
    assert!(error.text.contains("demo-dashboard.yaml"), "{}", error.text);
    assert!(script.calls.lock().unwrap().is_empty());
}

#[test]
fn a_file_that_addresses_two_ecus_is_refused_while_the_gate_is_off() {
    let (backend, _) = backend();
    let error = backend
        .plan_dashboard(&input(&two_ecus()))
        .expect_err("refused");
    assert!(
        error.text.contains("multi-ECU gate is off"),
        "{}",
        error.text
    );
    let mut gated = input(&two_ecus());
    gated.multi_ecu_gate = true;
    backend
        .plan_dashboard(&gated)
        .expect("allowed with the gate on");
}

#[test]
fn a_run_shows_its_tiles_writes_its_recording_and_reports_how_it_ended() {
    let (backend, script) = backend();
    let folder =
        std::env::temp_dir().join(format!("opendiag-dashboard-run-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("a folder for the test");
    let mut form = input(DEMO);
    form.record_folder = Some(folder.to_string_lossy().into_owned());
    let plan = backend.plan_dashboard(&form).expect("the plan");
    let result = backend.run_plan(plan.plan_id.as_str()).expect("the run");

    assert_eq!(result.title, "Dashboard: demo-dashboard.yaml");
    let text = result.lines.join("\n");
    assert!(
        text.contains("1 cycle(s), 1 request(s), 0 overrun(s)"),
        "{text}"
    );
    assert!(text.contains("stopped by the user"), "{text}");
    assert!(text.contains("recording saved to"), "{text}");
    assert!(
        script
            .calls
            .lock()
            .unwrap()
            .contains(&"run_dashboard".to_owned())
    );

    let view = backend.dashboard_status();
    assert!(!view.running);
    assert_eq!(view.tiles[0].line, "Engine speed: 1726 rpm");
    assert!(view.recording.is_none());

    let saved: Vec<_> = std::fs::read_dir(&folder)
        .expect("the folder")
        .map(|entry| entry.expect("an entry").path())
        .collect();
    assert_eq!(saved.len(), 1, "one recording was written");
    let csv = std::fs::read_to_string(&saved[0]).expect("the recording");
    assert!(csv.contains("# evidence,bench"), "{csv}");
    assert!(csv.contains("engine-speed,engine-speed state"), "{csv}");
    assert!(csv.contains("100,0,1726,value"), "{csv}");
    std::fs::remove_dir_all(&folder).expect("the test folder is removed");
}

#[test]
fn record_is_refused_when_no_run_is_going_on() {
    let (backend, _) = backend();
    let error = backend.dashboard_record().expect_err("no run");
    assert_eq!(error.text, "no dashboard is running");
}

#[test]
fn record_is_refused_for_a_run_with_no_record_folder_and_asked_for_with_one() {
    let hub = DashboardHub::default();
    let dashboard = parse(DEMO).expect("the demo parses");
    hub.start(&dashboard, None, Locale::EnglishUs);
    let error = hub.ask_record(Locale::EnglishUs).expect_err("no folder");
    assert_eq!(error.text, "choose a record folder before recording");
    hub.start(&dashboard, Some("C:/records".to_owned()), Locale::EnglishUs);
    hub.ask_record(Locale::EnglishUs).expect("asked for");
}

#[test]
fn a_link_error_is_worded_on_its_own_line_after_the_stop() {
    let trace = Trace {
        cycles: 2,
        requests: 5,
        overruns: 0,
        end: DashboardStop::LinkFailed,
        link_error: Some(CoreError::SessionClosed),
        recordings: Vec::new(),
    };
    let lines = result_lines(&trace, Vec::new(), Locale::EnglishUs);
    assert_eq!(
        lines,
        vec![
            "2 cycle(s), 5 request(s), 0 overrun(s)".to_owned(),
            "stopped because the link failed".to_owned(),
            describe(&CoreError::SessionClosed, Locale::EnglishUs),
        ]
    );
}
