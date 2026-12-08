// SPDX-License-Identifier: GPL-3.0-only
//! The Tauri shell: one window over `opencardev-gui`. Every command forwards to the backend and
//! returns what it returns. Nothing is parsed, checked or worded here (Phase 12 logic rule).

#![cfg_attr(not(test), windows_subsystem = "windows")]

use opencardev_gui::{
    Backend, DebugLogInput, FindEcusInput, GuiError, Lines, Listing, MonitorInput, PlanView,
    ReadCurrentDataInput, ReadDidInput, ReadDtcsInput, RunResult, ScanInput, TerminalCheck,
    TerminalInput, TransportSpec,
};
use tauri::State;

#[tauri::command(rename_all = "snake_case")]
async fn list_adapters(
    backend: State<'_, Backend>,
    transport: TransportSpec,
) -> Result<Listing, GuiError> {
    backend.list_adapters(&transport)
}

#[tauri::command(rename_all = "snake_case")]
async fn adapter_info(
    backend: State<'_, Backend>,
    transport: TransportSpec,
) -> Result<Lines, GuiError> {
    backend.adapter_info(&transport)
}

#[tauri::command(rename_all = "snake_case")]
async fn read_voltage(
    backend: State<'_, Backend>,
    transport: TransportSpec,
) -> Result<Lines, GuiError> {
    backend.read_voltage(&transport)
}

#[tauri::command(rename_all = "snake_case")]
async fn plan_read_did(
    backend: State<'_, Backend>,
    input: ReadDidInput,
) -> Result<PlanView, GuiError> {
    backend.plan_read_did(&input)
}

#[tauri::command(rename_all = "snake_case")]
async fn plan_read_dtcs(
    backend: State<'_, Backend>,
    input: ReadDtcsInput,
) -> Result<PlanView, GuiError> {
    backend.plan_read_dtcs(&input)
}

#[tauri::command(rename_all = "snake_case")]
async fn plan_current_data(
    backend: State<'_, Backend>,
    input: ReadCurrentDataInput,
) -> Result<PlanView, GuiError> {
    backend.plan_current_data(&input)
}

#[tauri::command(rename_all = "snake_case")]
async fn plan_find_ecus(
    backend: State<'_, Backend>,
    input: FindEcusInput,
) -> Result<PlanView, GuiError> {
    backend.plan_find_ecus(&input)
}

#[tauri::command(rename_all = "snake_case")]
async fn plan_monitor(
    backend: State<'_, Backend>,
    input: MonitorInput,
) -> Result<PlanView, GuiError> {
    backend.plan_monitor(&input)
}

#[tauri::command(rename_all = "snake_case")]
async fn plan_scan(backend: State<'_, Backend>, input: ScanInput) -> Result<PlanView, GuiError> {
    backend.plan_scan(&input)
}

#[tauri::command(rename_all = "snake_case")]
async fn terminal_refusal(
    backend: State<'_, Backend>,
    command: String,
) -> Result<TerminalCheck, GuiError> {
    Ok(backend.terminal_refusal(&command))
}

#[tauri::command(rename_all = "snake_case")]
async fn plan_terminal(
    backend: State<'_, Backend>,
    input: TerminalInput,
) -> Result<PlanView, GuiError> {
    backend.plan_terminal(&input)
}

#[tauri::command(rename_all = "snake_case")]
async fn run_plan(backend: State<'_, Backend>, plan_id: String) -> Result<RunResult, GuiError> {
    backend.run_plan(&plan_id)
}

#[tauri::command(rename_all = "snake_case")]
async fn discard_plan(backend: State<'_, Backend>, plan_id: String) -> Result<(), GuiError> {
    backend.discard_plan(&plan_id);
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn stop_run(backend: State<'_, Backend>) -> Result<(), GuiError> {
    backend.stop_run();
    Ok(())
}

/// Switches the debug log on: records the adapter's console to a file. Read-only.
#[tauri::command(rename_all = "snake_case")]
async fn debug_log_start(
    backend: State<'_, Backend>,
    input: DebugLogInput,
) -> Result<Lines, GuiError> {
    backend.debug_log_start(&input)
}

/// Switches the debug log off and reports what it recorded.
#[tauri::command(rename_all = "snake_case")]
async fn debug_log_stop(backend: State<'_, Backend>) -> Result<Lines, GuiError> {
    backend.debug_log_stop()
}

fn main() {
    tauri::Builder::default()
        .manage(Backend::new())
        .invoke_handler(tauri::generate_handler![
            list_adapters,
            adapter_info,
            read_voltage,
            plan_read_did,
            plan_read_dtcs,
            plan_current_data,
            plan_find_ecus,
            plan_monitor,
            plan_scan,
            terminal_refusal,
            plan_terminal,
            run_plan,
            discard_plan,
            stop_run,
            debug_log_start,
            debug_log_stop,
        ])
        .run(tauri::generate_context!())
        .expect("the OpenCarDev-Diag window failed to start");
}

#[cfg(test)]
mod tests {
    use opencardev_gui::COMMANDS;

    const SHELL: &str = include_str!("main.rs");
    const CAPABILITY: &str = include_str!("../capabilities/default.json");
    const CONFIG: &str = include_str!("../tauri.conf.json");
    const PAGE: &str = include_str!("../ui/index.html");
    const SCRIPT: &str = include_str!("../ui/app.js");

    /// The shell's own code, without this test module.
    fn shell_code() -> &'static str {
        SHELL
            .split("#[cfg(test)]")
            .next()
            .expect("code before tests")
    }

    /// The names inside the first `generate_handler![ ... ]` in the shell's own source.
    fn registered() -> Vec<String> {
        let code = shell_code();
        let start = code.find("generate_handler![").expect("handler list") + 18;
        let end = start + code[start..].find(']').expect("end of list");
        code[start..end]
            .split(',')
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .collect()
    }

    /// The command names the script passes to `invoke("...")` or to `planning("...`, the helper
    /// that invokes a planning command.
    fn invoked() -> Vec<String> {
        let mut names = Vec::new();
        for opener in ["invoke(\"", "planning(\""] {
            let mut rest = SCRIPT;
            while let Some(at) = rest.find(opener) {
                rest = &rest[at + opener.len()..];
                let end = rest.find('"').expect("closing quote");
                names.push(rest[..end].to_owned());
            }
        }
        names
    }

    /// The shell registers exactly the backend's command list, in the same order.
    #[test]
    fn the_shell_registers_exactly_the_backend_commands() {
        assert_eq!(registered(), COMMANDS);
    }

    /// The frontend calls only listed commands, and uses every one of them.
    #[test]
    fn the_script_invokes_only_listed_commands() {
        let invoked = invoked();
        assert!(!invoked.is_empty());
        for name in &invoked {
            assert!(
                COMMANDS.contains(&name.as_str()),
                "{name} is not a listed command"
            );
        }
        for name in COMMANDS {
            assert!(
                invoked.iter().any(|call| call == name),
                "{name} is never called"
            );
        }
    }

    /// The window is granted no plugin permission: no file, shell, http, opener or fs access.
    #[test]
    fn the_capability_grants_no_permissions() {
        let compact: String = CAPABILITY.split_whitespace().collect();
        assert!(compact.contains("\"permissions\":[]"), "{CAPABILITY}");
        assert!(compact.contains("\"windows\":[\"main\"]"), "{CAPABILITY}");
    }

    /// The page loads only its own files, and the CSP keeps it that way.
    #[test]
    fn the_page_loads_nothing_remote_and_the_csp_is_strict() {
        for text in [PAGE, SCRIPT] {
            for banned in [
                "http://",
                "https://",
                "eval(",
                "new Function",
                "innerHTML",
                "fetch(",
                "XMLHttpRequest",
            ] {
                assert!(!text.contains(banned), "found {banned}");
            }
        }
        assert!(CONFIG.contains("default-src 'self'"));
        assert!(!CONFIG.contains("unsafe-inline"));
        assert!(!CONFIG.contains("unsafe-eval"));
        assert!(!CONFIG.contains("\"csp\": null"));
    }

    /// No write-path name appears in the shell, the page or the script.
    #[test]
    fn no_write_path_is_named_here() {
        for text in [shell_code(), PAGE, SCRIPT] {
            for banned in [
                "authorize_write",
                "WriteAction",
                "send_raw",
                "clear_dtc",
                "flash",
                "erase",
            ] {
                assert!(!text.contains(banned), "found {banned}");
            }
        }
    }
}
