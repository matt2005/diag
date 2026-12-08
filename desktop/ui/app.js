// SPDX-License-Identifier: GPL-3.0-only
"use strict";

// The window only renders and forwards. It parses no field, words no message and decides
// nothing: every check, every sentence and every result line comes from the Rust backend, and
// an operation runs only after the backend's own plan is confirmed by its id.

const { invoke } = window.__TAURI__.core;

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
  setStatus("Working...", "");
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
  showLines("Adapters", result.lines);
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
$("adapter-info").addEventListener("click", listing("Adapter info", () => invoke("adapter_info", { transport: transport() })));
$("read-voltage").addEventListener("click", listing("Voltage", () => invoke("read_voltage", { transport: transport() })));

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
    $("debug-status").textContent = result.lines.join("
");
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
