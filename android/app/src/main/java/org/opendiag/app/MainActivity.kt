// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.scriptPlan
import uniffi.opencardev_ffi.DtcKind
import uniffi.opencardev_ffi.EcuIdPair
import uniffi.opencardev_ffi.MonitorEvidence
import uniffi.opencardev_ffi.MonitorLogFormat
import uniffi.opencardev_ffi.MonitorSettings
import uniffi.opencardev_ffi.VinMethod
import uniffi.opencardev_ffi.monitorLogExtension
import uniffi.opencardev_ffi.adapterChipText
import uniffi.opencardev_ffi.coreVersion

// Every call into Rust runs on the scan worker thread, never the main thread (OD-A7).
// Two scan sources: the simulated, hand-written ELM327 text, and a USB adapter (read-only).
class MainActivity : ComponentActivity() {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val worker = ScanWorker { mainHandler.post(it) }

    private val usb by lazy { UsbAdapterConnector(this) }

    private var coreVersionText by mutableStateOf<String?>(null)
    private var scanState by mutableStateOf<ScanUiState>(ScanUiState.Idle)
    private var adapterState by mutableStateOf<AdapterUiState>(AdapterUiState.Idle)
    private var readDidState by mutableStateOf<ReadDidUiState>(ReadDidUiState.Idle)
    private var readVinState by mutableStateOf<ReadVinUiState>(ReadVinUiState.Idle)
    private var j2534State by mutableStateOf<J2534UiState>(J2534UiState.Idle)
    private var monitorState by mutableStateOf<MonitorUiState>(MonitorUiState.Idle)

    private var utilities by mutableStateOf(UtilitiesUiState())
    private var monitorSession: MonitorSession? = null
    private var findEcusState by mutableStateOf<FindEcusUiState>(FindEcusUiState.Idle)
    private var dtcState by mutableStateOf<DtcUiState>(DtcUiState.Idle)
    private var currentDataState by mutableStateOf<ScanUiState>(ScanUiState.Idle)
    private var terminalState by mutableStateOf(TerminalUiState())
    private var adapterAttached by mutableStateOf(false)

    /** The debug log switch: off, opening, recording, or ended with its closing line. */
    private var debugLogState by mutableStateOf<DebugLogUiState>(DebugLogUiState.Off)

    /** Records the adapter's console beside whatever holds the data port; it never uses [worker]. */
    private val debugLogger by lazy {
        DebugLogger(usb, getExternalFilesDir(null) ?: filesDir) { block -> mainHandler.post { block() } }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        // Draws behind the system bars and sets their icon colours from the dark or light mode.
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        adapterAttached = usb.isAttached()
        usb.onPlugChanged = { attached ->
            adapterAttached = attached
            if (!attached) adapterState = AdapterUiState.Idle
        }
        worker.submit({ coreVersion() }) { result ->
            coreVersionText = result.getOrElse { getString(R.string.core_version_unavailable, it.javaClass.simpleName) }
        }
        setContent {
            OpenDiagTheme {
                var screen by rememberSaveable { mutableStateOf(Screen.ADAPTER) }
                val running = monitorState as? MonitorUiState.Running
                CompositionLocalProvider(LocalBusyWith provides busy.busyWith) {
                    Scaffold(
                        topBar = { AppTopBar(adapterChipText(adapterAttached, busy.busyWith)) },
                        bottomBar = {
                            Column {
                                // The capture's progress and Stop stay in reach on every screen.
                                if (running != null) MonitorRunBar(running, ::stopMonitorCapture)
                                AppNavigationBar(screen) { screen = it }
                            }
                        },
                    ) { inset ->
                        key(screen) {
                            Column(
                                modifier = Modifier.padding(inset).imePadding().padding(16.dp)
                                    .verticalScroll(rememberScrollState()),
                                verticalArrangement = Arrangement.spacedBy(SCREEN_GAP),
                            ) {
                                when (screen) {
                                    Screen.ADAPTER -> AdapterScreen()
                                    Screen.READ -> ReadScreen()
                                    Screen.MONITOR -> MonitorSection(
                                        state = monitorState,
                                        enabled = !busy.isBusy,
                                        onStart = ::runMonitorCapture,
                                        dbcLine = dbcStatusLine(utilities.dbcInUse, appLocaleTag()),
                                    )
                                    Screen.UTILITIES -> UtilitiesScreen(
                                        state = utilities,
                                        enabled = !busy.isBusy,
                                        onPickScript = ::pickScript,
                                        onPlanScript = ::planScript,
                                        onRunScript = ::runScript,
                                        onDismissPlan = { utilities = utilities.copy(scriptPlan = null) },
                                        onPickDbc = ::pickDbc,
                                        onUseDbc = ::useDbc,
                                        onStopDbc = ::stopDbc,
                                    )
                                    Screen.TERMINAL -> TerminalSection(
                                        state = terminalState,
                                        enabled = !busy.isBusy,
                                        onSend = ::runTerminalCommand,
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /** The adapter's version, the scans and the adapter test, and the core version. */
    @Composable
    private fun AdapterScreen() {
        // Live from USB attach and detach. The version is the last answer from the adapter.
        val answered = adapterState as? AdapterUiState.Info
        Text(
            if (adapterAttached) {
                answered?.let { stringResource(R.string.adapter_last_answered, it.info.version) } ?: stringResource(R.string.adapter_run_test_hint)
            } else {
                stringResource(R.string.adapter_plug_in_hint)
            },
        )
        AdapterTestSection(
            state = adapterState,
            enabled = !busy.isBusy,
            onTest = ::runAdapterTest,
        )
        DebugLogSection(
            state = debugLogState,
            enabled = adapterAttached,
            onChange = ::setDebugLog,
        )
        Text(stringResource(R.string.scan_simulated_notice))
        ScanScreen(
            state = scanState,
            onRun = ::runSimulatedScan,
            onRunUsb = ::runUsbScan,
            runLabel = stringResource(R.string.scan_simulated_button),
            usbEnabled = !busy.isBusy,
        )
        Card {
            Column(modifier = Modifier.padding(16.dp)) {
                Text(
                    stringResource(R.string.core_version, coreVersionText ?: stringResource(R.string.core_version_loading)),
                    style = MaterialTheme.typography.titleMedium)
            }
        }
    }

    /** The read-only requests to an ECU: trouble codes, current data, find ECUs, a data identifier, a J2534 read. */
    @Composable
    private fun ReadScreen() {
        DtcSection(
            state = dtcState,
            enabled = !busy.isBusy,
            onRead = ::runReadDtcs,
        )
        CurrentDataSection(
            state = currentDataState,
            enabled = !busy.isBusy,
            onRead = ::runCurrentData,
        )
        FindEcusSection(
            state = findEcusState,
            enabled = !busy.isBusy,
            onFind = ::runFindEcus,
        )
        ReadDidSection(
            state = readDidState,
            enabled = !busy.isBusy,
            onRead = ::runReadDid,
        )
        ReadVinSection(
            state = readVinState,
            enabled = !busy.isBusy,
            onRead = ::runReadVin,
        )
        J2534Section(
            state = j2534State,
            enabled = !busy.isBusy,
            onRead = ::runJ2534Read,
        )
    }

    /** Who holds the adapter. Only [runOnAdapter] takes and frees it, so no section can skip the check. */
    private val busy = AdapterBusy()

    /**
     * READ-ONLY. The only bytes this scan sends are the ELM327 identity check (ATI, which a port
     * that is not an ELM327 fails before anything else is sent), the setup (ATE0, ATH1, ATS1,
     * ATAR, ATSH7DF), mode 01 requests and the read-only protocol check (ATDPN, and ATDP when the
     * protocol is refused), all written by the Rust `elm327_scan_current_data` over the pipe.
     * There is no write, clear (mode 04) or UDS path here, and none may be added to this method.
     * Bench use only until the user authorizes a vehicle. It runs only after the user confirms the
     * dialog in `ScanScreen`, which names what is sent (`describeUsbScan`).
     */
    private fun runUsbScan() = runScanOverAdapter(AdapterUse.SCAN) { scanState = it }

    /**
     * READ-ONLY. The Read screen's Current data: the same mode 01 scan as [runUsbScan], sent only
     * after the user confirms in the dialog (`CurrentDataSection`). Same bench-only rule as the scan.
     */
    private fun runCurrentData() = runScanOverAdapter(AdapterUse.CURRENT_DATA) { currentDataState = it }

    /**
     * The one mode 01 scan over the adapter, shown through [show]: running, then the outcome, or why
     * it did not run. Both scan entries go through here and [runOnAdapter], so they share the same
     * request and the same busy check.
     */
    private fun runScanOverAdapter(what: String, show: (ScanUiState) -> Unit) = runOnAdapter(
        what = what,
        markRunning = { show(ScanUiState.Running); true },
        notRun = { show(ScanUiState.NotRun(usbReason(it))) },
        work = { pipe -> runScan(pipe) },
    ) { result ->
        show(
            result.fold(
                onSuccess = { ScanUiState.Done(it) },
                onFailure = { ScanUiState.NotRun(usbReason(it)) },
            ),
        )
    }

    /**
     * READ-ONLY. Sends only the adapter identity queries (ATI, AT@1, ATDP, ATDPN, ATRV), all
     * made by the Rust `elm327_adapter_info` over the pipe. No OBD request, no protocol change,
     * and nothing is written to the bus. Same bench-only rule as the scan.
     */
    private fun runAdapterTest() = runOnAdapter(
        what = AdapterUse.ADAPTER_TEST,
        markRunning = { adapterState = AdapterUiState.Running; true },
        notRun = { adapterState = AdapterUiState.NotRun(usbReason(it)) },
        work = { pipe -> identifyAdapter(pipe) },
    ) { result ->
        adapterState = result.getOrElse { AdapterUiState.NotRun(usbReason(it)) }
    }

    /**
     * READ-ONLY. Sends only service 0x22 (ReadDataByIdentifier) for one DID, written by the Rust
     * `elm327_read_did` over the pipe, and only after the user confirms in the dialog. No write,
     * clear, session change, security access or routine path, and none may be added to this
     * method. Same bench-only rule as the scan.
     */
    private fun runReadDid(requestId: Int, responseId: Int, did: Int) = runOnAdapter(
        what = AdapterUse.READ_DID,
        markRunning = { readDidState = ReadDidUiState.Running; true },
        notRun = { readDidState = ReadDidUiState.NotRun(usbReason(it)) },
        work = { pipe -> readDid(pipe, requestId, responseId, did) },
    ) { result ->
        readDidState = result.getOrElse { ReadDidUiState.NotRun(usbReason(it)) }
    }

    /**
     * READ-ONLY. Sends only service 0x22 (ReadDataByIdentifier, DID 0xF190) or OBD mode 09 PID 02,
     * written by the Rust `elm327_read_vin` over the pipe after the same setup as a DID read, or,
     * for [VinTransport.J2534], by the Rust `j2534_read_vin` through the adapter's J2534 mode after
     * the identity check, and only after the user confirms in the dialog. No write, clear, session
     * change, security access or routine path, and none may be added to this method. The VIN is
     * shown in the result and is written nowhere else. Same bench-only rule as the scan.
     */
    private fun runReadVin(transport: VinTransport, method: VinMethod, requestId: Int, responseId: Int) = runOnAdapter(
        what = AdapterUse.READ_VIN,
        markRunning = { readVinState = ReadVinUiState.Running; true },
        notRun = { readVinState = ReadVinUiState.NotRun(usbReason(it)) },
        work = { pipe -> readVin(pipe, transport, method, requestId, responseId) },
    ) { result ->
        readVinState = result.getOrElse { ReadVinUiState.NotRun(usbReason(it)) }
    }

    /**
     * LISTEN-ONLY, READ-ONLY. Switches the adapter to J2534 mode and reads CAN messages through
     * the Rust `j2534_read_messages`, only after the user confirms in the dialog. Nothing is
     * transmitted on the bus. No write, clear, programming or periodic-message path, and none may
     * be added to this method. Leaving the `use` block closes the pipe, and closing the USB
     * connection is how the adapter returns to ELM327 mode. Same bench-only rule as the scan.
     */
    private fun runJ2534Read(requestId: Int, responseId: Int, timeoutMs: Int) = runOnAdapter(
        what = AdapterUse.J2534_READ,
        markRunning = { j2534State = J2534UiState.Running; true },
        notRun = { j2534State = J2534UiState.NotRun(usbReason(it)) },
        // Leaving the `use` block in runOnAdapter closes the pipe, which returns the adapter to ELM327 mode.
        work = { pipe -> readJ2534(pipe, requestId, responseId, timeoutMs) },
    ) { result ->
        j2534State = result.getOrElse { J2534UiState.NotRun(usbReason(it)) }
    }

    /**
     * LISTEN-ONLY, READ-ONLY. Switches the adapter to J2534 mode and listens to the CAN bus through
     * the Rust `can_monitor`, only after the user confirms in the dialog. The adapter does not
     * acknowledge frames, send error frames or transmit. No write, clear, programming or periodic-
     * message path, and none may be added to this method. Rust words and aligns every line; this
     * only shows the newest ones and writes the log file. Leaving the `use` block in runOnAdapter
     * closes the pipe, which returns the adapter to ELM327 mode. Same bench-only rule as the scan.
     */
    private fun runMonitorCapture(
        settings: MonitorSettings,
        evidence: MonitorEvidence,
        format: MonitorLogFormat,
    ) {
        // The DBC database chosen on the Utilities page when the capture starts. Changing it later does
        // not change a capture that is already running.
        val dbc = utilities.dbcInUse
        val session = MonitorSession(newLogFile(format), publish = { snapshot ->
            mainHandler.post {
                val current = monitorState
                if (current is MonitorUiState.Running) {
                    monitorState = current.copy(lines = snapshot.lines, frames = snapshot.frames)
                }
            }
        })
        runOnAdapter(
            what = AdapterUse.CAN_MONITOR,
            markRunning = {
                monitorSession = session
                monitorState = MonitorUiState.Running(settings)
                true
            },
            notRun = {
                monitorSession = null
                monitorState = MonitorUiState.NotRun(usbReason(it))
            },
            work = { pipe -> runMonitor(pipe, settings, evidence, format, session, dbc) },
        ) { result ->
            monitorSession = null
            monitorState = result.getOrElse { MonitorUiState.NotRun(usbReason(it)) }
        }
    }

    /** Asks the running capture to end; it stops at its next frame or quiet read. */
    private fun stopMonitorCapture() {
        monitorSession?.stop()
        val current = monitorState
        if (current is MonitorUiState.Running) monitorState = current.copy(stopping = true)
    }

    /**
     * A new log file in the app's own storage, named by the start time and the format's extension
     * (from Rust). Two captures in one second would clash, and the second is refused rather than
     * overwriting the first (`MonitorSession.open`).
     */
    private fun newLogFile(format: MonitorLogFormat): java.io.File =
        newAppFile("monitor", monitorLogExtension(format))

    /** A new file in the app's own storage, named by [prefix], the start time and [extension]. */
    private fun newAppFile(prefix: String, extension: String): java.io.File {
        val directory = getExternalFilesDir(null) ?: filesDir
        val stamp = SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(Date())
        return java.io.File(directory, "$prefix-$stamp.$extension")
    }

    /** Chooses a script file from the Storage Access Framework and checks it; nothing is sent. */
    private fun pickScript(uri: Uri) {
        val locale = appLocaleTag()
        worker.submit({ loadScriptFile(contentResolver, uri, locale) }) { result ->
            utilities = result.fold(
                onSuccess = { utilities.copy(script = it, scriptOutcome = ScriptOutcome.Idle, scriptPlan = null, scriptNotice = null) },
                onFailure = { utilities.copy(script = null, scriptPlan = null, scriptNotice = getString(R.string.utilities_file_unreadable)) },
            )
        }
    }

    /** Asks Rust for the plan of the chosen script, for the confirmation dialog. Nothing is sent. */
    private fun planScript(evidence: ScriptEvidence) {
        val file = utilities.script ?: return
        val device = getString(R.string.utilities_device_usb)
        worker.submit({ scriptPlan(file.name, file.bytes, device, evidence.value, appLocaleTag()) }) { result ->
            utilities = utilities.copy(scriptPlan = result.getOrNull())
        }
    }

    /**
     * TRANSMITS. Runs the plan the user confirmed over the adapter, through the Rust `script_run`. It
     * sends only the requests the script lists, and a script with a write-class service is refused
     * before the adapter is switched. Leaving the `use` block in runOnAdapter closes the pipe, which
     * returns the adapter to ELM327 mode. Bench-only until a vehicle run is authorised.
     */
    private fun runScript(evidence: ScriptEvidence) {
        val file = utilities.script ?: return
        val device = getString(R.string.utilities_device_usb)
        val record = newAppFile("script-run", "txt")
        runOnAdapter(
            what = AdapterUse.SCRIPT,
            markRunning = {
                utilities = utilities.copy(scriptPlan = null, scriptOutcome = ScriptOutcome.Running)
                true
            },
            notRun = { utilities = utilities.copy(scriptOutcome = ScriptOutcome.NotRun(usbReason(it))) },
            work = { pipe -> runScriptOverAdapter(pipe, file, device, evidence, record, appLocaleTag()) },
        ) { result ->
            utilities = utilities.copy(scriptOutcome = result.getOrElse { ScriptOutcome.NotRun(usbReason(it)) })
        }
    }

    /** Reads a DBC file and asks Rust for its summary. Nothing is decoded until the user uses it. */
    private fun pickDbc(uri: Uri) {
        val locale = appLocaleTag()
        worker.submit({ loadDbcFile(contentResolver, uri, locale) }) { result ->
            utilities = result.fold(
                onSuccess = { (file, summary) -> utilities.copy(dbcChosen = file, dbcSummary = summary, dbcNotice = null) },
                onFailure = { utilities.copy(dbcChosen = null, dbcSummary = null, dbcNotice = getString(R.string.utilities_file_unreadable)) },
            )
        }
    }

    /** Uses the chosen DBC file in Monitor for this session. A file Rust refused cannot be used. */
    private fun useDbc() {
        val chosen = utilities.dbcChosen ?: return
        if (utilities.dbcSummary?.loaded != true) return
        val locale = appLocaleTag()
        worker.submit({ loadDbcDatabase(chosen, locale) }) { result ->
            val (database, notice) = result.getOrElse { null to usbReason(it) }
            utilities = utilities.copy(dbcInUse = database ?: utilities.dbcInUse, dbcNotice = notice)
        }
    }

    private fun stopDbc() {
        utilities = utilities.copy(dbcInUse = null)
    }

    /**
     * READ-ONLY. Sends only TesterPresent (0x3E 00) to each listed request ID, written by the Rust
     * `elm327_find_ecus` over the pipe, and only after the user confirms in the dialog. No write,
     * clear, session change, security access or routine path, and none may be added to this method.
     * Same bench-only rule as the scan.
     */
    private fun runFindEcus(pairs: List<EcuIdPair>) = runOnAdapter(
        what = AdapterUse.FIND_ECUS,
        markRunning = { findEcusState = FindEcusUiState.Running; true },
        notRun = { findEcusState = FindEcusUiState.NotRun(usbReason(it)) },
        work = { pipe -> findEcus(pipe, pairs) },
    ) { result ->
        findEcusState = result.getOrElse { FindEcusUiState.NotRun(usbReason(it)) }
    }

    /**
     * READ-ONLY. Sends only OBD mode 03, 07 or 0A (stored, pending or permanent trouble codes),
     * written by the Rust `elm327_read_dtcs` over the pipe, and only after the user confirms in
     * the dialog. No clear (mode 04), write, session change, security access or routine path, and
     * none may be added to this method. Same bench-only rule as the scan.
     */
    private fun runReadDtcs(kind: DtcKind) = runOnAdapter(
        what = AdapterUse.TROUBLE_CODES,
        markRunning = { dtcState = DtcUiState.Running; true },
        notRun = { dtcState = DtcUiState.NotRun(usbReason(it)) },
        work = { pipe -> readDtcs(pipe, kind) },
    ) { result ->
        dtcState = result.getOrElse { DtcUiState.NotRun(usbReason(it)) }
    }

    /**
     * READ-ONLY. Sends one command the user typed and confirmed, through the shared Rust link (see
     * `sendTerminalCommand`). Only commands on the shared read-only allow-list are sent
     * (see `terminalRefusal`); anything else is refused here and nothing is
     * written. Each send opens the adapter, so it runs under the same single worker as the other
     * sections. Same bench-only rule as the scan.
     */
    private fun runTerminalCommand(command: String) = runOnAdapter(
        what = AdapterUse.TERMINAL,
        markRunning = {
            val refusal = terminalRefusal(command)
            if (refusal != null) {
                terminalState = terminalState.copy(notRun = refusal)
            } else {
                terminalState = terminalState.copy(running = true, notRun = null)
            }
            refusal == null
        },
        notRun = { terminalState = terminalState.copy(running = false, notRun = usbReason(it)) },
        work = { pipe -> sendTerminalCommand(pipe, command) },
    ) { result ->
        terminalState = result.fold(
            onSuccess = { reply ->
                terminalState.copy(
                    running = false,
                    history = (terminalState.history + TerminalEntry(command, reply))
                        .takeLast(TERMINAL_HISTORY_LIMIT),
                )
            },
            onFailure = { terminalState.copy(running = false, notRun = usbReason(it)) },
        )
    }

    /**
     * The one path every USB `run*` method takes, so the busy check cannot be skipped. It takes the
     * adapter for [what] through [busy] and refuses to start while it is held, calls [markRunning] (which
     * returns false to stop before the adapter is touched, for example when the terminal refuses a
     * command), asks for the adapter, then runs [work] on the scan worker thread (OD-A7) with the port open. Leaving the `use` block closes
     * the pipe. [notRun] reports a failure to find the adapter; [done] receives the result of [work].
     */
    private fun <T> runOnAdapter(
        what: String,
        markRunning: () -> Boolean,
        notRun: (Throwable) -> Unit,
        work: (BytePipe) -> T,
        done: (Result<T>) -> Unit,
    ) {
        if (!busy.begin(what)) return
        if (!markRunning()) {
            busy.end()
            return
        }
        usb.requestAdapter { found ->
            val device = found.getOrElse {
                busy.end()
                notRun(it)
                return@requestAdapter
            }
            worker.submit({ usb.open(device).use { pipe -> work(pipe) } }) { result ->
                busy.end()
                done(result)
            }
        }
    }

    /**
     * The debug log switch. On: ask for the adapter (the permission dialog, if it is needed), then
     * the shared Rust capture records the console to a new file until the switch goes off, the port
     * is lost or the adapter is unplugged. Off: ask it to stop; its closing line arrives through
     * `onEnded`. The only writes to the console are the trace switches, sent by the Rust capture.
     */
    private fun setDebugLog(on: Boolean) {
        if (!on) {
            debugLogger.stop()
            return
        }
        if (debugLogger.recording) return
        debugLogState = DebugLogUiState.Starting
        usb.requestAdapter { result ->
            val device = result.getOrElse {
                debugLogState = DebugLogUiState.Ended(usbReason(it))
                return@requestAdapter
            }
            debugLogger.start(
                device,
                onStarted = { started ->
                    debugLogState = started.fold(
                        onSuccess = { DebugLogUiState.On(it) },
                        onFailure = { DebugLogUiState.Ended(usbReason(it)) },
                    )
                },
                onEnded = { summary -> debugLogState = DebugLogUiState.Ended(summary) },
                reason = ::usbReason,
            )
        }
    }

    private fun usbReason(error: Throwable): String = when ((error as? UsbOpenException)?.failure) {
        UsbOpenFailure.NoSupport -> getString(R.string.usb_no_support)
        UsbOpenFailure.NoAdapter -> getString(R.string.usb_no_adapter)
        UsbOpenFailure.PermissionDenied -> getString(R.string.usb_permission_denied)
        UsbOpenFailure.OpenFailed -> getString(R.string.usb_open_failed)
        UsbOpenFailure.RequestPending -> getString(R.string.usb_request_pending)
        null -> error.javaClass.simpleName
    }

    private fun runSimulatedScan() {
        scanState = ScanUiState.Running
        worker.submit({ runScan(QueuedBytePipe(RecordedElm327())) }) { result ->
            // A native load failure is not an FfiError, so it is not shown as one.
            scanState = result.fold(
                onSuccess = { ScanUiState.Done(it) },
                onFailure = { ScanUiState.NotRun(it.javaClass.simpleName) },
            )
        }
    }

    override fun onDestroy() {
        usb.stop()
        worker.shutdown()
        super.onDestroy()
    }
}
