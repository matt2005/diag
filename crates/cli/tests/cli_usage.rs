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
fn help_prints_the_four_commands_to_stdout_and_exits_zero() {
    for flag in ["--help", "-h", "help"] {
        let result = run(&[flag]);
        assert_eq!(result.code, Some(0), "{flag}");
        for command in ["adapters", "voltage", "scan", "read-did"] {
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
fn version_prints_the_package_version() {
    let result = run(&["--version"]);
    assert_eq!(result.code, Some(0));
    assert_eq!(
        result.stdout.trim(),
        format!("opencardev {}", env!("CARGO_PKG_VERSION"))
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
