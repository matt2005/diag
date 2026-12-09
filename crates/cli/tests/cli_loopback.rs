// SPDX-License-Identifier: GPL-3.0-only
//! Phase 8 and Phase 10 step 2: the built `opencardev` binary against the real Linux J2534
//! driver and a loopback peer. Host only and EMULATOR evidence; no adapter and no vehicle is
//! involved.
//!
//! `tools/docker/driver-loopback.sh` starts the peer, writes the driver's config, and sets
//! `OPENCARDEV_J2534_DRIVER` and `OPENCARDEV_LOOPBACK_PEER`. The two peers give two answers:
//!
//! - firmware: the firmware J2534 core with a faked bus, where nothing answers a request. Its
//!   version text (`"OpenDIAG host-test; protobuf wire 3; J2534 05.00 subset"`) is identified,
//!   so the OpenDIAG profile is declared and the expectations below were taken from a run.
//! - mock: the driver's `mock_peer.py`. Its version text (`"OpenDIAG deterministic test
//!   peer"`) has no wire revision, so it is unidentified and every command is refused before
//!   any connect or pin read (D3). Before Phase 10 step 2 these tests skipped on the mock peer.
//!
//! The commands pass `--yes`, which skips the question only. The target lists are explicit.

#![cfg(feature = "cli-loopback")]

use std::process::{Command, Stdio};
use std::sync::Mutex;

/// The peer serves one connection at a time, so the processes must not overlap.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Peer {
    Firmware,
    Mock,
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn peer() -> Peer {
    match std::env::var("OPENCARDEV_LOOPBACK_PEER").as_deref() {
        Ok("firmware") => Peer::Firmware,
        Ok("mock") => Peer::Mock,
        other => panic!("OPENCARDEV_LOOPBACK_PEER must be firmware or mock, not {other:?}"),
    }
}

/// Runs `opencardev <command> --driver <so> --device OpenDIAG <rest>`.
fn run(command: &str, rest: &[&str]) -> Run {
    let driver = std::env::var("OPENCARDEV_J2534_DRIVER")
        .expect("OPENCARDEV_J2534_DRIVER must name libopendiag.so");
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let output = Command::new(env!("CARGO_BIN_EXE_opencardev"))
        .arg(command)
        .args(["--driver", &driver, "--device", "OpenDIAG"])
        .args(rest)
        .stdin(Stdio::null())
        .output()
        .expect("run opencardev");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// The mock peer's outcome for every command: exit 1, nothing on stdout (no plan, no
/// reading), and the identity check's reason with the peer's version text on stderr.
fn assert_refused_as_unidentified(run: &Run) {
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_eq!(run.stdout, "", "nothing may be printed before the refusal");
    for text in [
        "opencardev: refused: the driver did not identify an OpenDIAG adapter",
        "(the firmware reports no protobuf wire revision)",
        "firmware \"OpenDIAG deterministic test peer\"",
        "refused before any bus connect or pin read",
    ] {
        assert!(run.stderr.contains(text), "{text}: {}", run.stderr);
    }
    assert!(!run.stderr.contains("Usage:"), "{}", run.stderr);
}

const BUS: [&str; 4] = ["--bus", "can11", "--bitrate", "500000"];

/// EMULATOR. Firmware peer: the faked pin 16 value through the driver. Mock peer:
/// refused before the pin read (D3 applies the empty set to voltage too).
#[test]
fn voltage_reads_the_faked_pin_16_value_through_the_driver() {
    let run = run("voltage", &[]);
    match peer() {
        Peer::Firmware => {
            assert_eq!(run.code, Some(0), "{}", run.stderr);
            assert_eq!(run.stdout, "Battery voltage (pin 16): 12600 mV\n");
            assert_eq!(run.stderr, "");
        }
        Peer::Mock => assert_refused_as_unidentified(&run),
    }
}

/// EMULATOR. Firmware peer: every listed ID is silent on the faked bus. Mock peer: refused
/// before the plan, the connect and any frame.
#[test]
fn scan_reports_every_listed_id_silent_when_nothing_answers() {
    let mut rest = BUS.to_vec();
    rest.extend(["--ids", "7E0,7E1", "--rx-offset", "8", "--yes"]);
    let run = run("scan", &rest);
    if peer() == Peer::Mock {
        assert_refused_as_unidentified(&run);
        return;
    }
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(
        run.stdout.contains("request 0x7E0: no reply\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("request 0x7E1: no reply\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.ends_with("0 of 2 ECUs answered.\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("--yes given: not asking for confirmation."),
        "{}",
        run.stdout
    );
    assert_eq!(run.stderr, "");
}

/// EMULATOR. Firmware peer: the request is sent and times out. Mock peer: refused before
/// the plan, the connect and any frame.
#[test]
fn read_did_with_no_ecu_answering_exits_1_with_a_timeout() {
    let mut rest = BUS.to_vec();
    rest.extend(["--ecu", "7E0", "--rx-offset", "8", "--did", "F190", "--yes"]);
    let run = run("read-did", &rest);
    if peer() == Peer::Mock {
        assert_refused_as_unidentified(&run);
        return;
    }
    assert_eq!(run.code, Some(1));
    assert!(
        run.stdout.contains("ReadDataByIdentifier (0x22 F190)"),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains("bytes:"), "{}", run.stdout);
    assert_eq!(
        run.stderr,
        "opencardev: timed out waiting for a reply. Next: check the connection, then run Test adapter\n"
    );
}
