// SPDX-License-Identifier: GPL-3.0-only
//! The Tauri shell: one window over `opencardev-gui`. Every command forwards to the backend and
//! returns what it returns. Nothing is parsed, checked or worded here (Phase 12 logic rule).

#![cfg_attr(not(test), windows_subsystem = "windows")]

use opencardev_gui::{
    Backend, DashboardInput, DashboardView, DebugLogInput, FileTextInput, FindEcusInput, GuiError,
    Lines, Listing, MonitorInput, PlanView, ReadCurrentDataInput, ReadDidInput, ReadDtcsInput,
    ReadVinInput, RunResult, ScanInput, ScriptInput, TerminalCheck, TerminalInput, TransportSpec,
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

/// Plans a VIN read. It runs only through `run_plan`, after the user confirms the plan.
#[tauri::command(rename_all = "snake_case")]
async fn plan_read_vin(
    backend: State<'_, Backend>,
    input: ReadVinInput,
) -> Result<PlanView, GuiError> {
    backend.plan_read_vin(&input)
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

/// Checks a script's text and returns its review. Sends nothing.
#[tauri::command(rename_all = "snake_case")]
async fn review_script(
    backend: State<'_, Backend>,
    input: FileTextInput,
) -> Result<Lines, GuiError> {
    backend.review_script(&input)
}

/// Summarises a DBC file's text. Opens no adapter.
#[tauri::command(rename_all = "snake_case")]
async fn dbc_summary(backend: State<'_, Backend>, input: FileTextInput) -> Result<Lines, GuiError> {
    backend.dbc_summary(&input)
}

/// Loads a DBC file for Monitor for this session. Opens no adapter.
#[tauri::command(rename_all = "snake_case")]
async fn use_dbc(backend: State<'_, Backend>, input: FileTextInput) -> Result<Lines, GuiError> {
    backend.use_dbc(&input)
}

/// Stops Monitor decoding with the loaded DBC file.
#[tauri::command(rename_all = "snake_case")]
async fn stop_dbc(backend: State<'_, Backend>) -> Result<Lines, GuiError> {
    backend.stop_dbc()
}

/// Says which DBC file Monitor decodes with, or that none is loaded.
#[tauri::command(rename_all = "snake_case")]
async fn dbc_status(backend: State<'_, Backend>) -> Result<Lines, GuiError> {
    Ok(backend.dbc_status())
}

/// Checks a dashboard file and describes its run. Opens nothing; the run goes only through `run_plan`.
#[tauri::command(rename_all = "snake_case")]
async fn plan_dashboard(
    backend: State<'_, Backend>,
    input: DashboardInput,
) -> Result<PlanView, GuiError> {
    backend.plan_dashboard(&input)
}

/// The state of the dashboard run, which the window polls while the run goes on.
#[tauri::command(rename_all = "snake_case")]
fn dashboard_status(backend: State<'_, Backend>) -> DashboardView {
    backend.dashboard_status()
}

/// Asks the running dashboard to record the next 10 seconds.
#[tauri::command(rename_all = "snake_case")]
fn dashboard_record(backend: State<'_, Backend>) -> Result<(), GuiError> {
    backend.dashboard_record()
}

/// Plans a script run. It runs only through `run_plan`, after the user confirms the plan.
#[tauri::command(rename_all = "snake_case")]
async fn plan_script(
    backend: State<'_, Backend>,
    input: ScriptInput,
) -> Result<PlanView, GuiError> {
    backend.plan_script(&input)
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

/// Tells the backend the window's language, once at start-up, so results are worded in it.
#[tauri::command(rename_all = "snake_case")]
fn set_language(tag: String) {
    opencardev_gui::set_language(&tag);
}

fn main() {
    tauri::Builder::default()
        .manage(Backend::new())
        .invoke_handler(tauri::generate_handler![
            list_adapters,
            adapter_info,
            read_voltage,
            plan_read_did,
            plan_read_vin,
            plan_read_dtcs,
            plan_current_data,
            plan_find_ecus,
            plan_monitor,
            plan_scan,
            review_script,
            dbc_summary,
            use_dbc,
            stop_dbc,
            dbc_status,
            plan_script,
            plan_dashboard,
            dashboard_status,
            dashboard_record,
            terminal_refusal,
            plan_terminal,
            run_plan,
            discard_plan,
            stop_run,
            debug_log_start,
            debug_log_stop,
            set_language,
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
    const STRINGS_FILE: &str = include_str!("../ui/strings.js");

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

    /// Read VIN is planned from the page and run only by the plan's id, after the dialog: the
    /// shell registers a plan command and no command of its own that reads a VIN, and the page's
    /// button goes through `planning`, the helper that opens the confirmation dialog.
    #[test]
    fn read_vin_is_planned_by_the_page_and_has_no_run_command_of_its_own() {
        let registered = registered();
        assert!(registered.contains(&"plan_read_vin".to_owned()));
        assert!(
            registered
                .iter()
                .all(|name| !name.starts_with("read_vin") && !name.starts_with("run_read")),
            "{registered:?}"
        );
        assert!(
            SCRIPT
                .contains("$(\"plan-vin\").addEventListener(\"click\", planning(\"plan_read_vin\"")
        );
        assert!(!SCRIPT.contains("invoke(\"plan_read_vin\""));
        // The functional method names no ECU, so the reason says the Target card's IDs do not apply.
        assert!(SCRIPT.contains("!== \"functional\""));
        // The VIN and DID reads take their IDs from the Target card, not from fields of their own.
        assert!(SCRIPT.contains("$(\"target-request-id\").value"));
        assert!(!SCRIPT.contains("vin-request-id"));
        for id in [
            "vin-method",
            "vin-target-reason",
            "target-request-id",
            "target-response-id",
        ] {
            assert!(PAGE.contains(&format!("id=\"{id}\"")), "{id}");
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
        for text in [PAGE, SCRIPT, STRINGS_FILE] {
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

    const STRINGS_START: &str = "const STRINGS = {";
    const TELL: &str = "Add the text to the STRINGS object in desktop/ui/strings.js \
        (key in camelCase, text unchanged) and refer to it: data-text=\"key\" in index.html, \
        STRINGS.key in app.js. The window's own words live there so they can be translated.";

    /// The STRINGS object, from `const STRINGS = {` to its closing `};`, in strings.js.
    fn strings_block() -> &'static str {
        let start = STRINGS_FILE
            .find(STRINGS_START)
            .expect("STRINGS object in strings.js");
        let end = start + STRINGS_FILE[start..].find("\n};").expect("end of STRINGS");
        &STRINGS_FILE[start..end + 3]
    }

    /// The script without `//` comments. The words are not in it: they are in strings.js.
    fn script_outside_strings() -> String {
        SCRIPT
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The keys of the STRINGS object: one `key: "text",` entry per line.
    fn string_keys() -> Vec<String> {
        strings_block()
            .lines()
            .skip(1)
            .filter_map(|line| {
                let (key, _) = line.trim().split_once(": ")?;
                key.chars()
                    .all(|c| c.is_ascii_alphanumeric())
                    .then(|| key.to_owned())
            })
            .collect()
    }

    /// The string literals in `text`, in order, without their quotes.
    fn literals(text: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut chars = text.chars();
        while let Some(quote) = chars.next() {
            if !matches!(quote, '"' | '\'' | '`') {
                continue;
            }
            let mut literal = String::new();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    literal.push(c);
                    literal.extend(chars.next());
                } else if c == quote {
                    break;
                } else {
                    literal.push(c);
                }
            }
            found.push(literal);
        }
        found
    }

    /// Words a person would read: a literal with a letter in it, once `\n` is taken out.
    fn is_words(literal: &str) -> bool {
        literal.replace("\\n", "").chars().any(char::is_alphabetic)
    }

    /// Every user-visible literal the script sets outside STRINGS, described for the message.
    fn script_literals() -> Vec<String> {
        let code = script_outside_strings();
        let mut found = Vec::new();
        // Assignments to a property a person reads.
        for property in [
            ".textContent",
            ".innerText",
            ".innerHTML",
            ".placeholder",
            ".title",
            ".label",
            ".ariaLabel",
        ] {
            for (at, _) in code.match_indices(property) {
                let after = code[at + property.len()..].trim_start();
                if after.starts_with('=') && !after.starts_with("==") {
                    let statement = after[1..].split(';').next().unwrap_or("");
                    found.extend(
                        literals(statement)
                            .into_iter()
                            .filter(|literal| is_words(literal))
                            .map(|literal| format!("{property} = \"{literal}\"")),
                    );
                }
            }
        }
        // Calls whose first argument is shown: a literal there is a sentence or a title.
        for call in ["setStatus(", "showLines(", "listing(", "alert("] {
            for (at, _) in code.match_indices(call) {
                let first = code[at + call.len()..].trim_start();
                if first.starts_with(['"', '\'', '`']) {
                    found.extend(
                        literals(first)
                            .into_iter()
                            .take(1)
                            .filter(|literal| is_words(literal))
                            .map(|literal| format!("{call}\"{literal}\"")),
                    );
                }
            }
        }
        // setAttribute("title" | "placeholder" | "aria-label" | "alt" | "label", "words").
        for (at, _) in code.match_indices("setAttribute(") {
            let all = literals(code[at..].split(')').next().unwrap_or(""));
            let shown = ["title", "placeholder", "aria-label", "alt", "label"];
            if all.len() > 1 && shown.contains(&all[0].as_str()) && is_words(&all[1]) {
                found.push(format!("setAttribute(\"{}\", \"{}\")", all[0], all[1]));
            }
        }
        found
    }

    /// The page without comments and script blocks.
    fn page_markup() -> String {
        let mut page = PAGE.to_owned();
        for (open, close) in [("<!--", "-->"), ("<script", "</script>")] {
            while let Some(start) = page.find(open) {
                let end = page[start..].find(close).expect("closed block") + close.len();
                page.replace_range(start..start + end, "");
            }
        }
        page
    }

    /// The visible English the page holds itself: text between tags and words in the attributes
    /// a person reads. Elements filled from STRINGS are empty, so any text here is a literal.
    fn page_literals() -> Vec<String> {
        let page = page_markup();
        let mut found = Vec::new();
        let mut rest = page.as_str();
        while let Some(open) = rest.find('<') {
            let text = rest[..open].trim();
            if text.chars().any(char::is_alphabetic) {
                found.push(format!("text \"{text}\""));
            }
            let close = rest[open..].find('>').expect("end of tag") + open;
            let tag = &rest[open..close];
            for attribute in ["placeholder", "title", "alt", "aria-label", "label"] {
                let marker = format!(" {attribute}=\"");
                if let Some(at) = tag.find(&marker) {
                    let value = tag[at + marker.len()..].split('"').next().unwrap_or("");
                    if value.chars().any(char::is_alphabetic) {
                        found.push(format!("{attribute}=\"{value}\""));
                    }
                }
            }
            rest = &rest[close + 1..];
        }
        found
    }

    /// The values of `attribute="..."` in the page, for `data-text` and `data-placeholder`.
    fn page_keys(attribute: &str) -> Vec<String> {
        let marker = format!(" {attribute}=\"");
        let page = page_markup();
        page.match_indices(&marker)
            .map(|(at, _)| {
                page[at + marker.len()..]
                    .split('"')
                    .next()
                    .unwrap_or("")
                    .to_owned()
            })
            .collect()
    }

    /// The words live in strings.js, which the page loads before app.js. app.js holds none of them.
    #[test]
    fn the_words_live_in_their_own_file_loaded_before_the_script() {
        assert!(!SCRIPT.contains("const STRINGS"));
        assert!(STRINGS_FILE.starts_with("// SPDX-License-Identifier: GPL-3.0-only"));
        let strings_at = PAGE
            .find("src=\"strings.js\"")
            .expect("strings.js is loaded");
        let script_at = PAGE.find("src=\"app.js\"").expect("app.js is loaded");
        assert!(strings_at < script_at);
    }

    /// The script sets no user-visible text of its own: every sentence is in STRINGS.
    #[test]
    fn the_script_sets_no_text_outside_strings() {
        let found = script_literals();
        assert!(
            found.is_empty(),
            "app.js sets text outside STRINGS: {found:?}. {TELL}"
        );
    }

    /// The page holds no English: its text comes from STRINGS through data-text.
    #[test]
    fn the_page_holds_no_text_outside_strings() {
        let found = page_literals();
        assert!(
            found.is_empty(),
            "index.html holds text outside STRINGS: {found:?}. {TELL}"
        );
    }

    /// The scans are not blind: they find literals when there are some.
    #[test]
    fn the_text_scans_see_a_literal() {
        assert_eq!(literals(r#"a "x y" + 'z\'w'"#), ["x y", "z\\'w"]);
        assert!(is_words("Working...") && !is_words("\\n") && !is_words(""));
        assert!(string_keys().len() > 50);
        assert!(string_keys().contains(&"working".to_owned()));
    }

    /// Every key the page or the script uses is in STRINGS, and every entry is used.
    #[test]
    fn strings_and_their_uses_match() {
        let keys = string_keys();
        let mut used = page_keys("data-text");
        used.extend(page_keys("data-placeholder"));
        let code = script_outside_strings();
        for (at, _) in code.match_indices("STRINGS.") {
            used.push(
                code[at + 8..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect(),
            );
        }
        for key in &used {
            assert!(keys.contains(key), "{key} is used but is not in STRINGS");
        }
        for key in &keys {
            assert!(used.contains(key), "{key} is in STRINGS but never used");
        }
    }
}
