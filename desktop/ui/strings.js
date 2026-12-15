// SPDX-License-Identifier: GPL-3.0-only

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
  debugHint: "Needs the OpenDIAG adapter on USB. Records the adapter's own log lines, from its console (its second serial port), to a new file while the switch is on. It turns the adapter's traces on while it records and off when it stops; nothing else is sent to the console. Leave the port empty to find the console by its USB interface; name it when two adapters are connected.",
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
  // Top bar, rail and the four screens
  navAdapter: "Adapter",
  navRead: "Read",
  navMonitor: "Monitor",
  navTerminal: "Terminal",
  readOnlyBadge: "Read-only",
  adapterTransportLabel: "Adapter type",
  readScreenSub: "Reads only. Each request is shown for review and sent only after you confirm it.",
  monitorScreenSub: "Listens to the bus. Nothing is sent.",
  terminalScreenSub: "One read-only command at a time.",
  needsElm327Reason: "Needs the ELM327 serial adapter. Switch the adapter type on the Adapter screen.",
  scanNeedsJ2534: "Needs the J2534 driver. Switch the adapter type above.",
  resultNothingRun: "Nothing has been run yet.",
  // Target card: one request and reply ID for the reads on the Read screen
  targetHeading: "Target",
  targetHint: "Used by the DID read and the VIN read on this screen. Set once here.",
  vinTargetReason: "The functional method asks every ECU, so it uses no request or reply ID.",
  // Utilities page: the diagnostic script and the DBC file
  navUtilities: "Utilities",
  utilitiesScreenSub: "Tools for files. A script runs only after you confirm its plan; a DBC file sends nothing.",
  utilitiesScriptTab: "Script",
  utilitiesDbcTab: "DBC file",
  utilitiesScriptHeading: "Diagnostic script",
  utilitiesScriptHint: "A reviewed flow of read requests. Review it first: the review lists every request it can send.",
  utilitiesDbcHeading: "DBC file",
  utilitiesDbcHint: "Reads a DBC file and shows what it holds. Nothing is sent to an adapter.",
  utilitiesFileLabel: "File",
  utilitiesScriptEvidenceLabel: "Evidence",
  utilitiesRecordFolderLabel: "Record folder",
  utilitiesRecordHint: "Each run writes its record to this folder. Leave it empty to keep no record.",
  utilitiesScriptReviewButton: "Review script",
  utilitiesScriptPlanButton: "Review run",
  utilitiesDbcButton: "Summarise",
  utilitiesDbcUseButton: "Use in Monitor",
  utilitiesDbcClearButton: "Stop using it in Monitor",
  utilitiesNoFile: "Choose a file first.",
  scriptReviewTitle: "Script review",
  dbcSummaryTitle: "DBC file",
};
