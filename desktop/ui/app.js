// SPDX-License-Identifier: GPL-3.0-only
"use strict";

// The window only renders and forwards. It parses no field, words no message and decides
// nothing: every check, every sentence and every result line comes from the Rust backend, and
// an operation runs only after the backend's own plan is confirmed by its id. Its own words are
// the STRINGS object below.

// The window's own words, in one place so a translation has one object to replace. Text that
// the Rust backend sends (plan lines, results, failure lines) is not here: it arrives worded.
// Static text sits in index.html as data-text="key" (data-placeholder="key" for a placeholder)
// and is filled from here at start-up; every sentence this script sets itself comes from here
// too. Keep each entry on one line, and add new words here, never as a literal elsewhere
// (a desktop test fails on a literal).
const STRINGS = {
  // Window and banner
  pageTitle: "OpenCarDev-Diag",
  bannerReadOnly: "Read-only. This window reads from an adapter and never changes anything on a vehicle.",
  // Adapter
  adapterHeading: "Adapter",
  adapterJ2534Label: "J2534 driver",
  adapterElm327Label: "ELM327 serial",
  adapterFoundLabel: "Found adapters",
  adapterRefreshButton: "Refresh list",
  adapterDriverLabel: "Driver path",
  adapterDeviceLabel: "Device name",
  adapterPortLabel: "Serial port (empty: the OpenDIAG port)",
  adapterInfoButton: "Adapter info",
  adapterVoltageButton: "Read voltage",
  // Read a data identifier
  didHeading: "Read a data identifier (DID)",
  didRequestLabel: "Request ID",
  didReplyLabel: "Reply ID",
  didDidLabel: "DID",
  didReviewButton: "Review read",
  // Read the VIN
  vinHeading: "Read the VIN",
  vinHint: "Reads the vehicle identification number and sends nothing else. Uses the adapter chosen above. The VIN is shown in the result only; this window does not log or save it.",
  vinMethodLabel: "Method",
  vinMethodDid: "DID F190, one ECU",
  vinMethodObd: "OBD mode 09, one ECU",
  vinMethodFunctional: "OBD mode 09, every ECU",
  vinReviewButton: "Review VIN read",
  // Trouble codes
  dtcsHeading: "Trouble codes",
  dtcsHint: "Needs the ELM327 serial adapter. Reads only; codes are never cleared.",
  dtcsListLabel: "List",
  dtcsListStored: "Stored",
  dtcsListPending: "Pending",
  dtcsListPermanent: "Permanent",
  dtcsReviewButton: "Review read",
  // Current data
  currentHeading: "Current data",
  currentHint: "Needs the ELM327 serial adapter. Reads OBD mode 01 only.",
  currentReviewButton: "Review read",
  // Find ECUs
  findHeading: "Find ECUs",
  findHint: "Needs the ELM327 serial adapter. Sends only TesterPresent to each pair.",
  findPairsLabel: "ECU pairs (REQUEST:REPLY)",
  findReviewButton: "Review find",
  // Scan
  scanHeading: "Scan",
  scanHint: "Needs the J2534 driver. Sends only TesterPresent to each pair.",
  scanPairsLabel: "ECU pairs (REQUEST:REPLY)",
  scanReviewButton: "Review scan",
  // Terminal
  terminalHeading: "Terminal",
  terminalHint: "Needs the ELM327 serial adapter.",
  terminalCommandLabel: "Command",
  terminalReviewButton: "Review send",
  // CAN monitor
  monitorHeading: "CAN monitor",
  monitorHint: "Needs the ELM327 serial adapter. Listens to the bus without acknowledging or sending anything, and shows the frames when the capture ends. Empty fields take their defaults. Seconds alone is a timed capture: it listens for that long. Stop ends a capture early.",
  monitorBitrateLabel: "Bit rate",
  monitorSecondsLabel: "Seconds",
  monitorFramesLabel: "Frames",
  monitorDefaultPlaceholder: "default",
  monitorEvidenceLabel: "This capture is",
  monitorFormatLabel: "Log format",
  monitorFormatCandump: "candump",
  monitorFormatCsv: "csv",
  monitorOutLabel: "Save to file (empty: do not save)",
  monitorReviewButton: "Review capture",
  // Debug log
  debugHeading: "Debug log",
  debugHint: "Needs the OpenDIAG adapter on USB. Records the adapter's own log lines, from its console (its second serial port), to a new file while the switch is on. The console is only read; nothing is sent to it. Leave the port empty to find the console by its USB interface; name it when two adapters are connected.",
  debugOnLabel: "Record the adapter's console",
  debugFolderLabel: "Folder",
  debugPortLabel: "Console port (empty: find it)",
  debugEvidenceLabel: "This log is",
  // Evidence choices, shared by the monitor and the debug log
  evidenceNotStated: "not stated",
  evidenceBench: "bench",
  evidenceVehicle: "vehicle",
  // Output
  outputHeading: "Output",
  outputStopButton: "Stop capture",
  working: "Working...",
  adaptersTitle: "Adapters",
  adapterInfoTitle: "Adapter info",
  voltageTitle: "Voltage",
  // Confirmation dialog
  confirmHeading: "Confirm the read",
  confirmRunButton: "Confirm",
  confirmCancelButton: "Cancel",
};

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
const buttons = [...document.querySelectorAll("button")];
let pendingPlan = null;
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
    (button.id === "plan-terminal" && terminalRefused);
}

function updateButtons() {
  // Stop is how a running capture is ended, so it is the one button that waits for the run.
  buttons.forEach((button) => {
    button.disabled = button.id === "stop-run" ? !busy : busy || unavailable(button);
  });
}

function showTransport() {
  const elm = transport().transport === "elm327";
  $("j2534-fields").hidden = elm;
  $("elm327-fields").hidden = !elm;
  updateButtons();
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
$("adapter-info").addEventListener("click", listing(STRINGS.adapterInfoTitle, () => invoke("adapter_info", { transport: transport() })));
$("read-voltage").addEventListener("click", listing(STRINGS.voltageTitle, () => invoke("read_voltage", { transport: transport() })));

// Every operation is the same two steps: the backend plans it and answers with the text to
// confirm and a plan id; a confirmation sends back only that id.
function planning(command, args) {
  return () => whileBusy(async () => {
    const plan = await invoke(command, args());
    pendingPlan = plan.plan_id;
    $("confirm-lines").textContent = plan.lines.join("\n");
    $("confirm-expiry").textContent = plan.expires_line;
    setStatus("", "");
    $("confirm").showModal();
  });
}

$("plan-read").addEventListener("click", planning("plan_read_did", () => ({
  input: {
    transport: transport(),
    request_id: $("request-id").value,
    response_id: $("response-id").value,
    did: $("did").value,
  },
})));
$("plan-vin").addEventListener("click", planning("plan_read_vin", () => ({
  input: {
    transport: transport(),
    method: $("vin-method").value,
    request_id: $("vin-request-id").value,
    response_id: $("vin-response-id").value,
  },
})));
// The functional method asks every ECU, so it has no ECU fields to fill.
function showVinMethod() {
  $("vin-ecu-fields").hidden = $("vin-method").value === "functional";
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
  await whileBusy(async () => {
    const result = await invoke("run_plan", { plan_id: planId });
    showLines(result.title, result.lines);
    setStatus("", "");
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
showTransport();
checkTerminal();
// Fill the adapter list on start, so nothing has to be typed or pasted when an adapter is found.
whileBusy(refreshAdapters);
