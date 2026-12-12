// SPDX-License-Identifier: GPL-3.0-only
//! The built `opencardev` binary's help, version, and usage-error behaviour. Host only and
//! simulated: no driver is loaded, no adapter or vehicle is involved. The one test that names
//! a driver path names a file that does not exist, so the load fails before anything opens.

use std::process::{Command, Stdio};

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str]) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_opencardev"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run opencardev");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[test]
fn help_prints_the_commands_to_stdout_and_exits_zero() {
    for flag in ["--help", "-h", "help"] {
        let result = run(&[flag]);
        assert_eq!(result.code, Some(0), "{flag}");
        for command in ["adapters", "voltage", "scan", "read-did", "read-vin"] {
            assert!(result.stdout.contains(command), "{flag}: {}", result.stdout);
        }
        assert!(result.stdout.contains("skips the question only"));
        assert!(result.stderr.is_empty(), "{}", result.stderr);
    }
}

#[test]
fn no_arguments_print_help_and_exit_zero() {
    let result = run(&[]);
    assert_eq!(result.code, Some(0));
    assert!(result.stdout.contains("Usage:"));
}

#[test]
fn version_prints_the_shared_build_version() {
    let result = run(&["--version"]);
    assert_eq!(result.code, Some(0));
    assert_eq!(
        result.stdout.trim(),
        format!("opencardev {}", opencardev_core::VERSION)
    );
}

#[test]
fn a_usage_error_exits_two_and_prints_the_usage_on_stderr() {
    let result = run(&["flash", "--driver", "x"]);
    assert_eq!(result.code, Some(2));
    assert!(
        result.stderr.contains("unknown command `flash`"),
        "{}",
        result.stderr
    );
    assert!(result.stderr.contains("Usage:"), "{}", result.stderr);
    assert!(result.stdout.is_empty(), "{}", result.stdout);
}

#[test]
fn a_scan_without_its_target_list_exits_two_and_sends_nothing() {
    let result = run(&[
        "scan",
        "--driver",
        "x",
        "--device",
        "d",
        "--bus",
        "can11",
        "--bitrate",
        "500000",
        "--rx-offset",
        "8",
        "--yes",
    ]);
    assert_eq!(result.code, Some(2));
    assert!(result.stderr.contains("--ids"), "{}", result.stderr);
}

#[test]
fn a_missing_driver_file_is_an_operational_failure_not_a_usage_error() {
    let result = run(&[
        "voltage",
        "--driver",
        "/nonexistent/opencardev-test-driver.so",
        "--device",
        "OpenDIAG",
    ]);
    assert_eq!(result.code, Some(1));
    assert!(
        result.stderr.contains("cannot load driver"),
        "{}",
        result.stderr
    );
    assert!(!result.stderr.contains("Usage:"), "{}", result.stderr);
}

/// SIMULATED. An unknown `--transport` value is refused at parse time: exit 2 with the
/// usage, before any driver is loaded or any serial port is listed or opened.
#[test]
fn an_unknown_transport_exits_two_and_opens_nothing() {
    let result = run(&["voltage", "--transport", "serial", "--port", "COM5"]);
    assert_eq!(result.code, Some(2));
    assert!(
        result.stderr.contains("--transport takes j2534 or elm327"),
        "{}",
        result.stderr
    );
    assert!(result.stderr.contains("Usage:"), "{}", result.stderr);
    assert!(result.stdout.is_empty(), "{}", result.stdout);
}

/// SIMULATED. `--port` without `--transport elm327` is a usage error (exit 2), parsed
/// before anything is opened.
#[test]
fn a_port_without_the_elm327_transport_exits_two() {
    let result = run(&["voltage", "--driver", "x", "--port", "COM5"]);
    assert_eq!(result.code, Some(2));
    assert!(result.stderr.contains("--port"), "{}", result.stderr);
}

/// SIMULATED. The help text names the driver's config variable (D5, documentation only)
/// and says that an unidentified driver is refused for voltage too (D3). No driver is
/// loaded.
#[test]
fn help_documents_the_driver_config_and_the_identity_gate() {
    let result = run(&["--help"]);
    assert_eq!(result.code, Some(0));
    for text in ["OPENDIAG_DRIVER_CONFIG", "This includes voltage."] {
        assert!(result.stdout.contains(text), "{text}: {}", result.stdout);
    }
}

/// SIMULATED. The help text documents the ELM327 transport, the 1209:D1A6 filter and
/// that adapters opens no port.
#[test]
fn help_documents_the_elm327_transport() {
    let result = run(&["--help"]);
    assert_eq!(result.code, Some(0));
    for text in ["--transport", "--port", "1209:D1A6", "opens no port"] {
        assert!(result.stdout.contains(text), "{text}: {}", result.stdout);
    }
}

/// SIMULATED. A monitor limit outside its range is refused at parse time: exit 2 with the
/// shared wording, before any serial port is listed or opened.
#[test]
fn a_monitor_limit_out_of_range_exits_two_and_opens_nothing() {
    let result = run(&["monitor", "--seconds", "3601"]);
    assert_eq!(result.code, Some(2));
    assert!(
        result
            .stderr
            .contains("time limit takes whole seconds, 1 to 3600"),
        "{}",
        result.stderr
    );
    assert!(result.stdout.is_empty(), "{}", result.stdout);
}

/// SIMULATED. Monitoring over a J2534 driver is refused, not guessed at.
#[test]
fn monitor_over_a_j2534_driver_exits_two() {
    let result = run(&["monitor", "--transport", "j2534"]);
    assert_eq!(result.code, Some(2));
    assert!(
        result
            .stderr
            .contains("monitor takes --transport elm327 only"),
        "{}",
        result.stderr
    );
}

/// SIMULATED. The help says the capture is listen-only and bench only.
#[test]
fn help_documents_the_monitor() {
    let result = run(&["--help"]);
    assert_eq!(result.code, Some(0));
    let help = result.stdout.replace('\n', " ");
    for text in [
        "opencardev monitor",
        "does not acknowledge frames",
        "never overwritten",
        "Bench only",
    ] {
        assert!(help.contains(text), "{text}: {help}");
    }
}
