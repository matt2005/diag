// SPDX-License-Identifier: GPL-3.0-only
//! `opencardev adapters` off Windows must say it cannot enumerate. An empty list would
//! read as "no adapters are installed", which is a different statement.
#![cfg(not(windows))]

use std::process::{Command, Stdio};

#[test]
fn adapters_off_windows_fails_with_a_clear_message_and_prints_no_list() {
    let output = Command::new(env!("CARGO_BIN_EXE_opencardev"))
        .arg("adapters")
        .stdin(Stdio::null())
        .output()
        .expect("run opencardev");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains("No J2534 devices"),
        "must not report an empty list as success: {stdout}"
    );
    assert!(
        stderr.contains("not supported on this platform"),
        "{stderr}"
    );
    assert!(stderr.contains("--driver"), "{stderr}");
}
