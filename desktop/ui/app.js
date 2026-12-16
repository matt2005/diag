// SPDX-License-Identifier: GPL-3.0-only
"use strict";

// The window only renders and forwards. It parses no field, words no message and decides
// nothing: every check, every sentence and every result line comes from the Rust backend, and
// an operation runs only after the backend's own plan is confirmed by its id. Its own words are
// the STRINGS object in strings.js, which loads before this file.

// Fills the static text from STRINGS. The script is the last thing in the body and the page and
// script are local files, so this runs before the first paint of a window that matters. A key
// that is missing throws, so a typo shows at once instead of leaving an empty button.
function fillStrings() {
  const word = (key) => {
    if (!Object.hasOwn(STRINGS, key)) {
      throw new Error("no STRINGS entry for " + key);
    }
    return STRINGS[key];
  };
  document.querySelectorAll("[data-text]").forEach((element) => {
    element.textContent = word(element.dataset.text);
  });
  document.querySelectorAll("[data-placeholder]").forEach((element) => {
    element.placeholder = word(element.dataset.placeholder);
  });
}
fillStrings();

const { invoke } = window.__TAURI__.core;

// Tell the backend the window's language, so what it words comes back in it.
invoke("set_language", { tag: navigator.language });

const $ = (id) => document.getElementById(id);
// The rail buttons switch screens and stay usable during a run, so they are not in this list.
// The live button (Record on the dashboard) is outside this list: it works while a run goes on.
const buttons = [...document.querySelectorAll("button:not([data-nav]):not([data-live])")];
let pendingPlan = null;
let pendingDashboard = false;
let busy = false;
let terminalRefused = true;

function transport() {
  const kind = document.querySelector("input[name=transport]:checked").value;
  if (kind === "elm327") {
    return { transport: "elm327", port: $("port").value };
  }
  return { transport: "j2534", driver: $("driver").value, device: $("device").value };
}

function port() {
  return $("port").value;
}

// A button that needs the other transport is greyed out. The backend takes only the fields of
// the one transport each operation uses, so this is a convenience, not the rule.
function unavailable(button) {
  const needs = button.dataset.needs;
  return (needs !== undefined && needs !== transport().transport) ||
    (button.id === "plan-terminal" && terminalRefused) ||
    (button.id === "plan-dashboard" && $("dashboard-evidence").value === "");
}

function updateButtons() {
  // Stop is how a running capture is ended, so it is the one button that waits for the run.
  buttons.forEach((button) => {
    button.disabled = button.id === "stop-run" ? !busy : busy || unavailable(button);
  });
  // A greyed button for the other transport says why, beside it. The terminal's refusal is shown
  // by the backend's own sentence, so only the transport reason is set here.
  document.querySelectorAll("[data-reason-for]").forEach((reason) => {
    const button = $(reason.dataset.reasonFor);
    reason.hidden = button.dataset.needs === undefined || button.dataset.needs === transport().transport;
  });
}

// The top bar shows what the window is set to talk to. It copies the form; it asks nothing of the adapter.
function updateChips() {
  const elm = transport().transport === "elm327";
  const target = elm ? port() : $("device").value;
  $("chip-transport").textContent = elm ? STRINGS.adapterElm327Label : STRINGS.adapterJ2534Label;
  $("chip-device").textContent = target;
}

function showTransport() {
  const elm = transport().transport === "elm327";
  $("j2534-fields").hidden = elm;
  $("elm327-fields").hidden = !elm;
  updateChips();
  updateButtons();
}

// The rail: each screen is a page; the output pane stays beside all of them.
function showScreen(name) {
  document.querySelectorAll("[data-page]").forEach((page) => {
    page.hidden = page.dataset.page !== name;
  });
  document.querySelectorAll("[data-nav]").forEach((item) => {
    item.setAttribute("aria-current", item.dataset.nav === name ? "page" : "false");
  });
}

function setStatus(text, kind) {
  const status = $("status");
  status.textContent = text;
  status.className = kind || "";
}

function showLines(title, lines) {
  $("output-title").textContent = title;
  $("output").textContent = lines.join("\n");
}

function showError(error) {
  // A typed error from the backend: { kind, text }. Anything else is shown as it came.
  if (error && typeof error.text === "string") {
    setStatus(error.text, error.kind);
  } else {
    setStatus(String(error), "operation");
  }
}

async function whileBusy(work) {
  busy = true;
  updateButtons();
  setStatus(STRINGS.working, "");
  try {
    await work();
  } catch (error) {
    showError(error);
  } finally {
    busy = false;
    updateButtons();
  }
}

let options = [];

// Copies a found adapter's own fields into the form; the choice decides nothing here.
function applyChoice() {
  const option = options[Number($("choice").value)];
  if (!option) {
    return;
  }
  if (option.transport.transport === "j2534") {
    $("driver").value = option.transport.driver;
    $("device").value = option.transport.device;
  } else {
    $("port").value = option.transport.port || "";
  }
  updateChips();
}

// Shows the backend's found adapters, unusable ones greyed out with their reason, and selects
// the first one when it is usable (the backend lists the best choice first).
function showOptions(listing) {
  options = listing.options;
  const select = $("choice");
  select.replaceChildren();
  options.forEach((option, index) => {
    const item = document.createElement("option");
    item.value = String(index);
    item.textContent = option.label;
    item.disabled = !option.usable;
    select.appendChild(item);
  });
  select.disabled = options.length === 0;
  if (options.length > 0 && options[0].usable) {
    select.value = "0";
    applyChoice();
  }
}

async function refreshAdapters() {
  showOptions({ options: [] });
  const result = await invoke("list_adapters", { transport: transport() });
  showOptions(result);
  showLines(STRINGS.adaptersTitle, result.lines);
  setStatus("", "");
}

function listing(title, command) {
  return () => whileBusy(async () => {
    const result = await command();
    showLines(title, result.lines);
    setStatus("", "");
  });
}

$("list-adapters").addEventListener("click", () => whileBusy(refreshAdapters));
$("choice").addEventListener("change", applyChoice);
["driver", "device", "port"].forEach((id) => $(id).addEventListener("input", updateChips));
document.querySelectorAll("[data-nav]").forEach((item) => item.addEventListener("click", () => showScreen(item.dataset.nav)));
$("adapter-info").addEventListener("click", listing(STRINGS.adapterInfoTitle, () => invoke("adapter_info", { transport: transport() })));
$("read-voltage").addEventListener("click", listing(STRINGS.voltageTitle, () => invoke("read_voltage", { transport: transport() })));

// Every operation is the same two steps: the backend plans it and answers with the text to
// confirm and a plan id; a confirmation sends back only that id.
function planning(command, args) {
  return () => whileBusy(async () => {
    const plan = await invoke(command, await args());
    pendingPlan = plan.plan_id;
    pendingDashboard = command === "plan_dashboard";
    $("confirm-lines").textContent = plan.lines.join("\n");
    $("confirm-expiry").textContent = plan.expires_line;
    setStatus("", "");
    $("confirm").showModal();
  });
}

$("plan-read").addEventListener("click", planning("plan_read_did", () => ({
  input: {
    transport: transport(),
    request_id: $("target-request-id").value,
    response_id: $("target-response-id").value,
    did: $("did").value,
  },
})));
$("plan-vin").addEventListener("click", planning("plan_read_vin", () => ({
  input: {
    transport: transport(),
    method: $("vin-method").value,
    request_id: $("target-request-id").value,
    response_id: $("target-response-id").value,
  },
})));
// The functional method asks every ECU, so the Target card's IDs do not apply to it. The reason says so.
function showVinMethod() {
  $("vin-target-reason").hidden = $("vin-method").value !== "functional";
}
$("vin-method").addEventListener("change", showVinMethod);
showVinMethod();
$("plan-dtcs").addEventListener("click", planning("plan_read_dtcs", () => ({
  input: { port: port(), list: $("dtc-list").value },
})));
$("plan-current").addEventListener("click", planning("plan_current_data", () => ({
  input: { port: port() },
})));
$("plan-find").addEventListener("click", planning("plan_find_ecus", () => ({
  input: { port: port(), pairs: $("find-pairs").value },
})));
$("plan-scan").addEventListener("click", planning("plan_scan", () => ({
  input: { driver: $("driver").value, device: $("device").value, pairs: $("scan-pairs").value },
})));
$("plan-monitor").addEventListener("click", planning("plan_monitor", () => ({
  input: {
    port: port(),
    bitrate: $("monitor-bitrate").value,
    seconds: $("monitor-seconds").value,
    frames: $("monitor-frames").value,
    evidence: $("monitor-evidence").value,
    format: $("monitor-format").value,
    out: $("monitor-out").value,
  },
})));
$("plan-terminal").addEventListener("click", planning("plan_terminal", () => ({
  input: { port: port(), command: $("terminal-command").value },
})));

// The Utilities page. The window reads the chosen file and sends its name and text; the backend
// checks them. A file that was not chosen is a usage error with its words from strings.js.
async function chosenFile(id) {
  const file = $(id).files[0];
  if (!file) {
    throw { kind: "usage", text: STRINGS.utilitiesNoFile };
  }
  return { source: file.name, text: await file.text() };
}

// The run record goes where the debug log goes, unless the user types another folder.
$("script-record-folder").value = $("debug-folder").value;

function showUtility(name) {
  document.querySelectorAll("[data-utility]").forEach((part) => {
    part.hidden = part.dataset.utility !== name;
  });
  document.querySelectorAll("[data-utility-tab]").forEach((tab) => {
    tab.setAttribute("aria-pressed", String(tab.dataset.utilityTab === name));
  });
}
document.querySelectorAll("[data-utility-tab]").forEach((tab) => tab.addEventListener("click", () => showUtility(tab.dataset.utilityTab)));
showUtility("script");

$("review-script").addEventListener("click", () => whileBusy(async () => {
  const review = await invoke("review_script", { input: await chosenFile("script-file") });
  showLines(STRINGS.scriptReviewTitle, review.lines);
}));
$("plan-script").addEventListener("click", planning("plan_script", async () => ({
  input: {
    driver: $("driver").value,
    device: $("device").value,
    evidence: $("script-evidence").value,
    ...(await chosenFile("script-file")),
    record_folder: $("script-record-folder").value,
  },
})));
// The dashboard is a plan like the others. Its run lasts until Stop, so the window polls the
// backend's state every half second for the tiles, and once more when the run ends.
const DASHBOARD_POLL_MS = 500;
let dashboardTimer = null;

$("dashboard-record-folder").value = $("debug-folder").value;
$("dashboard-evidence").addEventListener("change", updateButtons);
$("plan-dashboard").addEventListener("click", planning("plan_dashboard", async () => ({
  input: {
    driver: $("driver").value,
    device: $("device").value,
    port: $("port").value,
    transport: $("dashboard-transport").value,
    evidence: $("dashboard-evidence").value,
    ...(await chosenFile("dashboard-file")),
    record_folder: $("dashboard-record-folder").value,
    multi_ecu_gate: $("dashboard-multi-ecu").checked,
  },
})));
$("dashboard-record").addEventListener("click", async () => {
  try {
    await invoke("dashboard_record");
  } catch (error) {
    showError(error);
  }
});

function renderDashboard(view) {
  $("dashboard-summary").textContent = view.summary;
  $("dashboard-recording").textContent = view.recording ?? "";
  $("dashboard-record").disabled = !view.running;
  $("dashboard-idle").hidden = view.tiles.length > 0;
  // A tile's look comes from its state id; its words come from the backend.
  $("dashboard-tiles").replaceChildren(...view.tiles.map((tile) => {
    const card = document.createElement("div");
    card.className = "tile";
    card.dataset.state = tile.state;
    const line = document.createElement("p");
    line.className = "tile-line";
    line.textContent = tile.line;
    const evidence = document.createElement("p");
    evidence.className = "tile-evidence";
    evidence.textContent = tile.evidence;
    card.append(line, evidence);
    return card;
  }));
}

async function pollDashboard() {
  try {
    renderDashboard(await invoke("dashboard_status"));
  } catch (error) {
    showError(error);
  }
}

$("summarise-dbc").addEventListener("click", () => whileBusy(async () => {
  const summary = await invoke("dbc_summary", { input: await chosenFile("dbc-file") });
  showLines(STRINGS.dbcSummaryTitle, summary.lines);
}));

// The DBC file Monitor decodes with, for this session. Rust words the line; the window shows it on
// the Utilities page and on the Monitor screen.
async function refreshDbcStatus() {
  const status = await invoke("dbc_status");
  $("dbc-status").textContent = status.lines.join("
");
  $("monitor-dbc").textContent = status.lines.join("
");
}
$("use-dbc").addEventListener("click", () => whileBusy(async () => {
  const result = await invoke("use_dbc", { input: await chosenFile("dbc-file") });
  showLines(STRINGS.dbcSummaryTitle, result.lines);
  await refreshDbcStatus();
}));
$("stop-dbc").addEventListener("click", () => whileBusy(async () => {
  const result = await invoke("stop_dbc");
  showLines(STRINGS.dbcSummaryTitle, result.lines);
  await refreshDbcStatus();
}));
refreshDbcStatus().catch(showError);

async function finishPlan(confirmed) {
  const planId = pendingPlan;
  pendingPlan = null;
  $("confirm").close();
  if (planId === null) {
    return;
  }
  if (!confirmed) {
    await invoke("discard_plan", { plan_id: planId });
    setStatus("", "");
    return;
  }
  const dashboard = pendingDashboard;
  pendingDashboard = false;
  await whileBusy(async () => {
    if (dashboard) {
      dashboardTimer = setInterval(pollDashboard, DASHBOARD_POLL_MS);
    }
    try {
      const result = await invoke("run_plan", { plan_id: planId });
      showLines(result.title, result.lines);
      setStatus("", "");
    } finally {
      if (dashboard) {
        clearInterval(dashboardTimer);
        dashboardTimer = null;
        await pollDashboard();
      }
    }
  });
}

// Asks the backend to end the running capture. The run that is waiting returns its frames.
$("stop-run").addEventListener("click", async () => {
  try {
    await invoke("stop_run");
  } catch (error) {
    showError(error);
  }
});

// The debug log switch. The backend checks the form, opens the console and words every line; this
// only forwards the switch and shows the lines. A refused start puts the switch back off.
$("debug-on").addEventListener("change", async () => {
  const on = $("debug-on").checked;
  const input = {
    folder: $("debug-folder").value,
    port: $("debug-port").value === "" ? null : $("debug-port").value,
    evidence: $("debug-evidence").value,
  };
  try {
    const result = on
      ? await invoke("debug_log_start", { input })
      : await invoke("debug_log_stop");
    $("debug-status").textContent = result.lines.join("\n");
    for (const id of ["debug-folder", "debug-port", "debug-evidence"]) {
      $(id).disabled = on;
    }
  } catch (error) {
    $("debug-on").checked = !on;
    showError(error);
  }
});

$("confirm-run").addEventListener("click", () => finishPlan(true));
$("confirm-cancel").addEventListener("click", () => finishPlan(false));
// Escape closes the dialog: that is a cancel, and the backend drops the plan.
$("confirm").addEventListener("cancel", (event) => {
  event.preventDefault();
  finishPlan(false);
});

// The terminal asks the backend, on every keystroke, whether the allow-list takes the command.
// The sentence is shown only once something is typed; the send button waits for an allowed one.
let terminalAsk = 0;
async function checkTerminal() {
  const ask = ++terminalAsk;
  const command = $("terminal-command").value;
  try {
    const check = await invoke("terminal_refusal", { command });
    if (ask !== terminalAsk) {
      return;
    }
    $("terminal-notice").textContent = check.notice;
    terminalRefused = check.refusal !== null;
    $("terminal-refusal").textContent = terminalRefused && command !== "" ? check.refusal : "";
  } catch (error) {
    terminalRefused = true;
    showError(error);
  }
  updateButtons();
}

$("terminal-command").addEventListener("input", checkTerminal);

function switchTransport() {
  showTransport();
  whileBusy(refreshAdapters);
}

document.querySelectorAll("input[name=transport]").forEach((radio) => radio.addEventListener("change", switchTransport));
showScreen("adapter");
$("output").textContent = STRINGS.resultNothingRun;
showTransport();
checkTerminal();
// Fill the adapter list on start, so nothing has to be typed or pasted when an adapter is found.
whileBusy(refreshAdapters);
