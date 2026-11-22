//! Phase 8: the built `opencardev` binary against the real Linux J2534 driver and a
//! loopback peer. Host only and simulated; no adapter and no vehicle is involved.
//!
//! `tools/docker/driver-loopback.sh` starts the peer, writes the driver's config, and sets
//! `OPENCARDEV_J2534_DRIVER` and `OPENCARDEV_LOOPBACK_PEER`. The expectations below were
//! taken from a run against the firmware peer (the firmware J2534 core with a faked bus,
//! where nothing answers a request). The mock peer loops frames back, so its replies to a
//! scan mean nothing and these tests skip there.
//!
//! The commands pass `--yes`, which skips the question only. The target lists are explicit.

#![cfg(feature = "cli-loopback")]

use std::process::{Command, Stdio};
use std::sync::Mutex;

/// The peer serves one connection at a time, so the processes must not overlap.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Runs `opencardev <command> --driver <so> --device OpenDIAG <rest>`, or returns `None`
/// when the peer is not the firmware peer.
fn run(command: &str, rest: &[&str]) -> Option<Run> {
    if std::env::var("OPENCARDEV_LOOPBACK_PEER").as_deref() != Ok("firmware") {
        eprintln!("skipped: these results are the firmware peer's, not the mock peer's");
        return None;
    }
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
    Some(Run {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

const BUS: [&str; 4] = ["--bus", "can11", "--bitrate", "500000"];

#[test]
fn voltage_reads_the_faked_pin_16_value_through_the_driver() {
    let Some(run) = run("voltage", &[]) else {
        return;
    };
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_eq!(run.stdout, "Battery voltage (pin 16): 12600 mV\n");
    assert_eq!(run.stderr, "");
}

#[test]
fn scan_reports_every_listed_id_silent_when_nothing_answers() {
    let mut rest = BUS.to_vec();
    rest.extend(["--ids", "7E0,7E1", "--rx-offset", "8", "--yes"]);
    let Some(run) = run("scan", &rest) else {
        return;
    };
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

#[test]
fn read_did_with_no_ecu_answering_exits_1_with_a_timeout() {
    let mut rest = BUS.to_vec();
    rest.extend(["--ecu", "7E0", "--rx-offset", "8", "--did", "F190", "--yes"]);
    let Some(run) = run("read-did", &rest) else {
        return;
    };
    assert_eq!(run.code, Some(1));
    assert!(
        run.stdout.contains("ReadDataByIdentifier (0x22 F190)"),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains("bytes:"), "{}", run.stdout);
    assert_eq!(run.stderr, "opencardev: timed out waiting for a reply\n");
}
