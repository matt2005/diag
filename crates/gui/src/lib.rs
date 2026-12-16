// SPDX-License-Identifier: GPL-3.0-only
//! The desktop GUI's backend (Phase 12).
//!
//! This crate holds what the GUI decides, and none of how it is drawn: which commands exist,
//! the plan-then-run rule, and which operation owns the adapter. It calls the shared crates for
//! parsing, requests and wording (`opencardev-commands`, `opencardev-present`), so it keeps no
//! copy of that logic. The window and the webview belong to the Tauri shell, a separate crate
//! outside this workspace, so no UI toolkit can reach the core graph or this crate through here.
//!
//! Read-only by construction: there is no write command here, no raw "send bytes" command, and
//! no caller of the core's write authorization. `COMMANDS` is the whole list, and a test keeps
//! the sources free of the names a write path would need.

mod backend;
mod dashboard;
mod error;
mod plans;
mod platform;
mod worker;

pub use backend::{
    Backend, DebugLogInput, DtcChoice, FileTextInput, FindEcusInput, Lines, MonitorInput, PlanView,
    ReadCurrentDataInput, ReadDidInput, ReadDtcsInput, ReadVinInput, RunResult, ScanInput,
    ScriptInput, TerminalCheck, TerminalInput, TransportSpec, VinMethodChoice,
};
pub use dashboard::{DashboardInput, DashboardView, TileView};
pub use error::{ErrorKind, GuiError};
pub use plans::{Clock, MAX_PENDING_PLANS, PLAN_LIFETIME, PlanId, PlanStore, SystemClock};
pub use platform::{
    AdapterChoice, AdapterOption, DebugLogRun, Listing, Platform, ReadRequest, ReadVinRequest,
    RealPlatform, Request, StopFlag,
};
pub use worker::Worker;

/// Sets the language results are worded in, from the webview's language tag
/// (`navigator.language`). The window calls it once, at start-up; it changes no state on an
/// adapter or a bus, only the words. Only the first call counts (`set_output_locale`).
pub fn set_language(tag: &str) {
    opencardev_commands::set_output_locale(opencardev_present::Locale::from_tag(tag));
}

/// The commands the webview may call, and nothing else. The Tauri shell registers exactly these
/// and its capability file grants exactly these (a test in the shell, step 5).
pub const COMMANDS: &[&str] = &[
    "list_adapters",
    "adapter_info",
    "read_voltage",
    "plan_read_did",
    "plan_read_vin",
    "plan_read_dtcs",
    "plan_current_data",
    "plan_find_ecus",
    "plan_monitor",
    "plan_scan",
    "review_script",
    "dbc_summary",
    "use_dbc",
    "stop_dbc",
    "dbc_status",
    "plan_script",
    "plan_dashboard",
    "dashboard_status",
    "dashboard_record",
    "terminal_refusal",
    "plan_terminal",
    "run_plan",
    "discard_plan",
    "stop_run",
    "debug_log_start",
    "debug_log_stop",
    "set_language",
];

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;

    #[test]
    fn the_command_list_is_exactly_the_listed_commands() {
        assert_eq!(
            COMMANDS,
            [
                "list_adapters",
                "adapter_info",
                "read_voltage",
                "plan_read_did",
                "plan_read_vin",
                "plan_read_dtcs",
                "plan_current_data",
                "plan_find_ecus",
                "plan_monitor",
                "plan_scan",
                "review_script",
                "dbc_summary",
                "use_dbc",
                "stop_dbc",
                "dbc_status",
                "plan_script",
                "plan_dashboard",
                "dashboard_status",
                "dashboard_record",
                "terminal_refusal",
                "plan_terminal",
                "run_plan",
                "discard_plan",
                "stop_run",
                "debug_log_start",
                "debug_log_stop",
                "set_language"
            ]
        );
        let mut sorted = COMMANDS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), COMMANDS.len(), "a command is listed twice");
    }

    /// Read VIN is reachable only as a plan: the one way to run anything is `run_plan`, by the id
    /// of a plan the user confirmed, so no command reads a VIN before the dialog.
    #[test]
    fn read_vin_is_a_plan_command_and_runs_only_through_run_plan() {
        assert!(COMMANDS.contains(&"plan_read_vin"));
        let runners: Vec<&&str> = COMMANDS
            .iter()
            .filter(|name| name.starts_with("run_") || name.starts_with("read_vin"))
            .collect();
        assert_eq!(runners, [&"run_plan"]);
    }

    /// The backend crate may call only the shared logic crates and serde. A new dependency, for
    /// example the transports or a raw link, is a decision for the plan, not a convenience. The
    /// dashboard and script crates are shared logic with no transport of their own: the dashboard
    /// plan (phase 3) added the first, and `file_hash` for the recording header needs the second.
    #[test]
    fn the_crate_depends_only_on_the_shared_logic_crates_and_serde() {
        let manifest = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
            .expect("manifest");
        let dependencies: Vec<&str> = manifest
            .split("[dependencies]")
            .nth(1)
            .expect("dependencies table")
            .split("[dev-dependencies]")
            .next()
            .expect("table end")
            .lines()
            .filter_map(|line| line.split('=').next())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect();
        assert_eq!(
            dependencies,
            [
                "opencardev-commands",
                "opencardev-core",
                "opencardev-dashboard",
                "opencardev-present",
                "opencardev-script",
                "opencardev-services",
                "serde"
            ]
        );
    }

    /// The first change that adds a write path has to change this test knowingly.
    #[test]
    fn no_source_in_this_crate_names_a_write_path() {
        let forbidden = [
            "WriteAction",
            "authorize_write",
            "Authorized<",
            "WriteDataByIdentifier",
            "ClearDiagnosticInformation",
            "SecurityAccess",
            "RequestDownload",
            "ECUReset",
            "set_programming_voltage",
            // The CLI's confirmation path: a GUI read is confirmed by its backend-held plan,
            // and a call to `authorize` here would be a write path in waiting.
            "authorize(",
            "StdinConfirm",
            "commands::Confirm",
        ];
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in fs::read_dir(&source).expect("src dir") {
            let path = entry.expect("entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = fs::read_to_string(&path).expect("read source");
            // lib.rs lists the forbidden names in its tests, so only its code before them is
            // checked; every other file is checked whole.
            let text = if path.file_name().and_then(|n| n.to_str()) == Some("lib.rs") {
                text.split("#[cfg(test)]")
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            } else {
                text
            };
            for name in forbidden {
                assert!(
                    !text.contains(name),
                    "{} mentions {name}: a write path needs its own plan and approval",
                    path.display()
                );
            }
        }
    }
}
