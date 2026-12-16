// SPDX-License-Identifier: GPL-3.0-only
//! Host tests for the dashboard file: its rules, the request each tile builds, the decode of a
//! reply, the words the screen shows. Every reply here is simulated; no test opens a transport.

use opencardev_present::{DashboardProblem, ExpressionProblem, Locale, TileState};

use crate::*;

// The literals use `concat!`, not a `\` line continuation, because a continuation strips the
// leading spaces of the next line, and YAML needs them.
const HEADER: &str = concat!(
    "schema: opendiag-dashboard/1\n",
    "name: test\n",
    "licence: GPL-3.0-only\n",
    "source: \"test file\"\n",
    "transport: j2534\n",
);

const RPM: &str = concat!(
    "  - name: rpm\n",
    "    label: \"Engine speed\"\n",
    "    source: { pid: 0x0C }\n",
    "    equation: \"(256 * b[2] + b[3]) / 4\"\n",
    "    unit: rpm\n",
    "    range: [0, 8000]\n",
    "    status: confirmed\n",
    "    evidence: \"standard\"\n",
);

const DPF_FILL: &str = concat!(
    "  - name: dpf-fill\n",
    "    source: { ecu: 0x7E0, reply: \"0x7E8\", did: 0x3275 }\n",
    "    equation: \"b[3] * 200 / 255\"\n",
    "    unit: \"%\"\n",
    "    range: [0, 100]\n",
    "    evidence: \"community list\"\n",
);

fn file(tiles: &str) -> String {
    format!("{HEADER}tiles:\n{tiles}")
}

fn refused(text: &str) -> DashboardProblem {
    parse(text).expect_err("the file is refused").problem
}

fn demo() -> Dashboard {
    parse(include_str!("../../../examples/demo-dashboard.yaml")).expect("the demo parses")
}

#[test]
fn the_demo_in_examples_parses_with_three_standard_reads() {
    let dashboard = demo();
    assert_eq!(dashboard.tiles.len(), 3);
    assert_eq!(dashboard.unverified_count(), 0);
    assert_eq!(dashboard.addresses().len(), 1);
    assert_eq!(dashboard.cycle_ms, 500);
    assert_eq!(dashboard.max_requests_per_cycle, 8);
}

#[test]
fn a_pid_tile_asks_the_obd_functional_request_and_hears_the_engine() {
    let dashboard = parse(&file(RPM)).expect("the file parses");
    let rpm = &dashboard.tiles[0];
    assert_eq!(rpm.source, Source::Pid(0x0C));
    assert_eq!(rpm.request, vec![0x01, 0x0C]);
    assert_eq!(
        rpm.addressing,
        opencardev_script::Addressing {
            request_id: 0x7DF,
            reply_id: 0x7E8,
        }
    );
    assert!(!rpm.unverified);
}

#[test]
fn a_did_tile_is_read_on_the_ecu_it_names_and_is_unverified_by_default() {
    let dashboard = parse(&file(DPF_FILL)).expect("the file parses");
    let fill = &dashboard.tiles[0];
    assert_eq!(fill.source, Source::Did(0x3275));
    assert_eq!(fill.request, vec![0x22, 0x32, 0x75]);
    assert_eq!(
        fill.addressing,
        opencardev_script::Addressing {
            request_id: 0x7E0,
            reply_id: 0x7E8,
        }
    );
    assert!(fill.unverified);
    assert_eq!(dashboard.unverified_count(), 1);
}

#[test]
fn a_file_cannot_write_a_raw_request() {
    let text = file(&RPM.replace(
        "    source: { pid: 0x0C }\n",
        "    request: [0x2E, 0xF1, 0x90]\n    source: { pid: 0x0C }\n",
    ));
    assert!(matches!(refused(&text), DashboardProblem::Yaml { .. }));
}

#[test]
fn a_tile_names_one_source_and_its_ecu_when_it_reads_a_did() {
    let rpm_source = |source: &str| file(&RPM.replace("source: { pid: 0x0C }", source));
    assert_eq!(
        refused(&rpm_source("source: { pid: 0x0C, did: 0x3275 }")),
        DashboardProblem::SourceAmbiguous {
            name: "rpm".to_owned()
        }
    );
    assert_eq!(
        refused(&rpm_source("source: { ecu: 0x7E0, reply: 0x7E8 }")),
        DashboardProblem::SourceIncomplete {
            name: "rpm".to_owned()
        }
    );
    assert_eq!(
        refused(&rpm_source("source: { did: 0x3275 }")),
        DashboardProblem::SourceIncomplete {
            name: "rpm".to_owned()
        }
    );
    assert_eq!(
        refused(&rpm_source("source: { pid: 0x0C, ecu: 0x7E0 }")),
        DashboardProblem::SourceIncomplete {
            name: "rpm".to_owned()
        }
    );
}

#[test]
fn identifiers_are_11_bit_and_the_request_and_reply_differ() {
    let did_on = |ids: &str| file(&DPF_FILL.replace("ecu: 0x7E0, reply: \"0x7E8\"", ids));
    assert_eq!(
        refused(&did_on("ecu: 0x800, reply: 0x7E8")),
        DashboardProblem::BadIdentifier { id: 0x800 }
    );
    assert_eq!(
        refused(&did_on("ecu: 0x7E8, reply: 0x7E8")),
        DashboardProblem::SameIdentifiers { id: 0x7E8 }
    );
}

#[test]
fn evidence_status_and_range_are_checked() {
    let no_evidence = file(&RPM.replace("    evidence: \"standard\"\n", ""));
    assert_eq!(
        refused(&no_evidence),
        DashboardProblem::MissingEvidence {
            name: "rpm".to_owned()
        }
    );
    let bad_status = file(&RPM.replace("status: confirmed", "status: maybe"));
    assert_eq!(
        refused(&bad_status),
        DashboardProblem::BadStatus {
            status: "maybe".to_owned()
        }
    );
    let backwards = file(&RPM.replace("range: [0, 8000]", "range: [8000, 0]"));
    assert_eq!(
        refused(&backwards),
        DashboardProblem::BadRange {
            name: "rpm".to_owned()
        }
    );
}

#[test]
fn equations_take_numbers_and_reply_bytes_only() {
    let with_equation = |equation: &str| file(&RPM.replace("(256 * b[2] + b[3]) / 4", equation));
    assert_eq!(
        refused(&with_equation("b[2] + x")),
        DashboardProblem::UndeclaredVariable {
            name: "x".to_owned()
        }
    );
    assert!(matches!(
        refused(&with_equation("b[2] > 3")),
        DashboardProblem::Expression {
            problem: ExpressionProblem::NotAnEquation,
            ..
        }
    ));
    assert!(matches!(
        refused(&with_equation("last.reply")),
        DashboardProblem::Expression {
            problem: ExpressionProblem::NotAnEquation,
            ..
        }
    ));
}

#[test]
fn the_names_are_plain_and_unique_and_there_is_at_least_one_tile() {
    let bad = file(&RPM.replace("name: rpm", "name: 1rpm"));
    assert_eq!(
        refused(&bad),
        DashboardProblem::BadName {
            name: "1rpm".to_owned()
        }
    );
    let twice = file(&format!("{RPM}{RPM}"));
    assert_eq!(
        refused(&twice),
        DashboardProblem::DuplicateName {
            name: "rpm".to_owned()
        }
    );
    assert_eq!(refused(&file("")), DashboardProblem::NoTiles);
}

#[test]
fn one_cycle_may_not_send_more_requests_than_the_file_allows() {
    let nine: String = (0..9)
        .map(|i| RPM.replace("name: rpm", &format!("name: t{i}")))
        .collect();
    assert_eq!(
        refused(&file(&nine)),
        DashboardProblem::TooManyRequests {
            requests: 9,
            cap: 8
        }
    );
}

#[test]
fn the_cycle_time_and_the_cap_have_ranges() {
    let fast = format!("{HEADER}poll:\n  cycle_ms: 100\ntiles:\n{RPM}");
    assert_eq!(
        refused(&fast),
        DashboardProblem::OutOfRange {
            what: "poll.cycle_ms".to_owned(),
            value: 100,
            min: 200,
            cap: 5000,
        }
    );
    let many = format!("{HEADER}poll:\n  max_requests_per_cycle: 21\ntiles:\n{RPM}");
    assert_eq!(
        refused(&many),
        DashboardProblem::OutOfRange {
            what: "poll.max_requests_per_cycle".to_owned(),
            value: 21,
            min: 1,
            cap: 20,
        }
    );
}

#[test]
fn the_two_adapter_transports_are_accepted_and_nothing_else() {
    for (name, transport) in [("j2534", Transport::J2534), ("elm327", Transport::Elm327)] {
        let text = HEADER.replace("transport: j2534", &format!("transport: {name}"));
        let dashboard = parse(&format!("{text}tiles:\n{RPM}")).expect("accepted");
        assert_eq!(dashboard.transport, transport, "{name}");
        assert_eq!(transport.id(), name);
    }
    let other = HEADER.replace("transport: j2534", "transport: can-tp");
    assert_eq!(
        refused(&format!("{other}tiles:\n{RPM}")),
        DashboardProblem::BadTransport {
            text: "can-tp".to_owned()
        }
    );
}

#[test]
fn a_positive_reply_decodes_through_the_equation() {
    let dashboard = parse(&file(RPM)).expect("the file parses");
    let reading = read(
        &dashboard.tiles[0],
        Answer::Positive(&[0x41, 0x0C, 0x1A, 0xF8]),
    );
    assert_eq!(reading.state, TileState::Value);
    assert_eq!(reading.value, Some(1726.0));
}

#[test]
fn values_outside_the_range_and_past_the_warning_limit_are_marked() {
    let dashboard = demo();
    let speed = read(&dashboard.tiles[1], Answer::Positive(&[0x41, 0x0D, 0xFF]));
    assert_eq!(speed.state, TileState::OutOfRange);
    assert_eq!(speed.value, Some(255.0));
    let coolant = read(&dashboard.tiles[2], Answer::Positive(&[0x41, 0x05, 0x9E]));
    assert_eq!(coolant.state, TileState::Warning);
    assert_eq!(coolant.value, Some(118.0));
}

#[test]
fn negative_timeout_and_missing_replies_are_states_not_errors() {
    let dashboard = demo();
    let tile = &dashboard.tiles[0];
    assert_eq!(read(tile, Answer::Negative).state, TileState::Negative);
    assert_eq!(read(tile, Answer::Timeout).state, TileState::Timeout);
    assert_eq!(read(tile, Answer::NoReply).state, TileState::NoReply);
    assert_eq!(read(tile, Answer::NoReply).value, None);
    // A positive reply too short for the equation's byte index is not decoded.
    assert_eq!(
        read(tile, Answer::Positive(&[0x41, 0x0C])).state,
        TileState::BadReply
    );
}

#[test]
fn a_tile_line_shows_its_value_unit_and_state_in_words() {
    let dashboard = demo();
    let locale = Locale::EnglishUs;
    let rpm = &dashboard.tiles[0];
    let speed = &dashboard.tiles[1];
    let coolant = &dashboard.tiles[2];
    assert_eq!(
        tile_line(
            rpm,
            &read(rpm, Answer::Positive(&[0x41, 0x0C, 0x1A, 0xF8])),
            locale
        ),
        "Engine speed: 1726 rpm"
    );
    assert_eq!(
        tile_line(
            speed,
            &read(speed, Answer::Positive(&[0x41, 0x0D, 0xFF])),
            locale
        ),
        "Speed: 255 km/h (out of range)"
    );
    assert_eq!(
        tile_line(
            coolant,
            &read(coolant, Answer::Positive(&[0x41, 0x05, 0x9E])),
            locale
        ),
        "Coolant: 118 degC (warning)"
    );
    assert_eq!(
        tile_line(rpm, &read(rpm, Answer::Negative), locale),
        "Engine speed: negative response"
    );
    assert_eq!(
        tile_line(rpm, &read(rpm, Answer::NoReply), locale),
        "Engine speed: no reply"
    );
}

#[test]
fn a_refusal_names_the_file() {
    let other = HEADER.replace("transport: j2534", "transport: can-tp");
    let error = parse(&format!("{other}tiles:\n{RPM}")).expect_err("refused");
    assert_eq!(
        refusal_line("demo.yaml", &error, Locale::EnglishUs),
        "dashboard file demo.yaml is refused: transport can-tp is not supported; use elm327 or j2534"
    );
}

#[test]
fn more_than_one_address_is_refused_until_the_multi_ecu_gate_is_on() {
    let dashboard = parse(&file(&format!("{RPM}{DPF_FILL}"))).expect("the file parses");
    assert_eq!(dashboard.addresses().len(), 2);
    assert_eq!(
        check_ecus(&dashboard, false, Locale::EnglishUs),
        Err(
            "this file addresses 2 ECU(s). The multi-ECU gate is off, so the file is refused"
                .to_owned()
        )
    );
    assert_eq!(check_ecus(&dashboard, true, Locale::EnglishUs), Ok(()));
    assert_eq!(check_ecus(&demo(), false, Locale::EnglishUs), Ok(()));
}

#[test]
fn the_plan_states_the_cycle_and_counts_unverified_tiles_only_when_there_are_some() {
    assert_eq!(
        plan_lines(&demo(), Locale::EnglishUs),
        vec!["cycle 500 ms, 3 request(s) per cycle, at most 6 per second".to_owned()]
    );
    let unverified = parse(&file(&format!("{RPM}{DPF_FILL}"))).expect("the file parses");
    assert_eq!(
        plan_lines(&unverified, Locale::EnglishUs),
        vec![
            "cycle 500 ms, 2 request(s) per cycle, at most 4 per second".to_owned(),
            "1 tile(s) read unverified identifiers; their values are marked in the record"
                .to_owned(),
        ]
    );
}
