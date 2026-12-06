// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import android.os.Bundle
import android.os.Handler
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_ffi.DtcKind
import uniffi.opencardev_ffi.EcuIdPair
import uniffi.opencardev_ffi.MonitorEvidence
import uniffi.opencardev_ffi.MonitorLogFormat
import uniffi.opencardev_ffi.MonitorSettings
import uniffi.opencardev_ffi.monitorLogExtension
import uniffi.opencardev_ffi.coreVersion

// Every call into Rust runs on the scan worker thread, never the main thread (OD-A7).
// Two scan sources: the simulated, hand-written ELM327 text, and a USB adapter (read-only).
class MainActivity : ComponentActivity() {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val worker = ScanWorker { mainHandler.post(it) }

    private val usb by lazy { UsbAdapterConnector(this) }

    private var coreVersionText by mutableStateOf("loading")
    private var scanState by mutableStateOf<ScanUiState>(ScanUiState.Idle)
    private var adapterState by mutableStateOf<AdapterUiState>(AdapterUiState.Idle)
    private var readDidState by mutableStateOf<ReadDidUiState>(ReadDidUiState.Idle)
    private var j2534State by mutableStateOf<J2534UiState>(J2534UiState.Idle)
    private var monitorState by mutableStateOf<MonitorUiState>(MonitorUiState.Idle)
    private var monitorSession: MonitorSession? = null
    private var findEcusState by mutableStateOf<FindEcusUiState>(FindEcusUiState.Idle)
    private var dtcState by mutableStateOf<DtcUiState>(DtcUiState.Idle)
    private var terminalState by mutableStateOf(TerminalUiState())
    private var adapterAttached by mutableStateOf(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        adapterAttached = usb.isAttached()
        usb.onPlugChanged = { attached ->
            adapterAttached = attached
            if (!attached) adapterState = AdapterUiState.Idle
        }
        worker.submit({ coreVersion() }) { result ->
            coreVersionText = result.getOrElse { "unavailable (${it.javaClass.simpleName})" }
        }
        setContent {
            MaterialTheme {
                Surface(modifier = Modifier.fillMaxSize()) {
                    Column(modifier = Modifier.padding(16.dp).verticalScroll(rememberScrollState())) {
                        Text("OpenDIAG", style = MaterialTheme.typography.headlineMedium)
                        Card(modifier = Modifier.padding(top = 16.dp)) {
                            Column(modifier = Modifier.padding(16.dp)) {
                                Text("Core version: $coreVersionText", style = MaterialTheme.typography.titleMedium)
                            }
                        }
                        // Live from USB attach and detach. The version is the last answer from the adapter.
                        val answered = adapterState as? AdapterUiState.Info
                        if (adapterAttached) {
                            Text("Adapter connected", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 16.dp))
                            Text(answered?.let { "Last answered: ${it.info.version}" } ?: "Run Test adapter to read its version.")
                        } else {
                            Text("No adapter connected", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 16.dp))
                            Text("Plug in the adapter, or run Scan over USB to check.")
                        }
                        Text(
                            "Simulated scan: hand-written ELM327 text, no adapter involved.",
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        ScanScreen(
                            state = scanState,
                            onRun = ::runSimulatedScan,
                            onRunUsb = ::runUsbScan,
                            runLabel = "Run simulated scan",
                            usbEnabled = !usbBusy(),
                        )
                        AdapterTestSection(
                            state = adapterState,
                            enabled = !usbBusy(),
                            onTest = ::runAdapterTest,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        ReadDidSection(
                            state = readDidState,
                            enabled = !usbBusy(),
                            onRead = ::runReadDid,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        J2534Section(
                            state = j2534State,
                            enabled = !usbBusy(),
                            onRead = ::runJ2534Read,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        MonitorSection(
                            state = monitorState,
                            enabled = !usbBusy(),
                            onStart = ::runMonitorCapture,
                            onStop = ::stopMonitorCapture,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        FindEcusSection(
                            state = findEcusState,
                            enabled = !usbBusy(),
                            onFind = ::runFindEcus,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        DtcSection(
                            state = dtcState,
                            enabled = !usbBusy(),
                            onRead = ::runReadDtcs,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        TerminalSection(
                            state = terminalState,
                            enabled = !usbBusy(),
                            onSend = ::runTerminalCommand,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                    }
                }
            }
        }
    }

    /**
     * True while any section holds the adapter. Every USB `run*` method refuses to start while
     * this is true, so no two of them ask for permission or open the port at once. The buttons
     * are disabled on the same states.
     */
    private fun usbBusy(): Boolean =
        scanState == ScanUiState.Running || adapterState == AdapterUiState.Running ||
            readDidState == ReadDidUiState.Running || j2534State == J2534UiState.Running ||
            monitorState is MonitorUiState.Running ||
            findEcusState == FindEcusUiState.Running || dtcState == DtcUiState.Running ||
            terminalState.running

    /**
     * READ-ONLY. The only bytes this scan sends are the ELM327 identity check (ATI, which a port
     * that is not an ELM327 fails before anything else is sent), the setup (ATE0, ATH1, ATS1,
     * ATAR, ATSH7DF), mode 01 requests and the read-only protocol check (ATDPN, and ATDP when the
     * protocol is refused), all written by the Rust `elm327_current_data` over the pipe.
     * There is no write, clear (mode 04) or UDS path here, and none may be added to this method.
     * Bench use only until the user authorizes a vehicle.
     */
    private fun runUsbScan() = runOnAdapter(
        markRunning = { scanState = ScanUiState.Running; true },
        notRun = { scanState = ScanUiState.NotRun(usbReason(it)) },
        work = { pipe -> runScan(pipe) },
    ) { result ->
        scanState = result.fold(
            onSuccess = { ScanUiState.Done(it) },
            onFailure = { ScanUiState.NotRun(usbReason(it)) },
        )
    }

    /**
     * READ-ONLY. Sends only the adapter identity queries (ATI, AT@1, ATDP, ATDPN, ATRV), all
     * made by the Rust `elm327_adapter_info` over the pipe. No OBD request, no protocol change,
     * and nothing is written to the bus. Same bench-only rule as the scan.
     */
    private fun runAdapterTest() = runOnAdapter(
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
        markRunning = { readDidState = ReadDidUiState.Running; true },
        notRun = { readDidState = ReadDidUiState.NotRun(usbReason(it)) },
        work = { pipe -> readDid(pipe, requestId, responseId, did) },
    ) { result ->
        readDidState = result.getOrElse { ReadDidUiState.NotRun(usbReason(it)) }
    }

    /**
     * LISTEN-ONLY, READ-ONLY. Switches the adapter to J2534 mode and reads CAN messages through
     * the Rust `j2534_read_messages`, only after the user confirms in the dialog. Nothing is
     * transmitted on the bus. No write, clear, programming or periodic-message path, and none may
     * be added to this method. Leaving the `use` block closes the pipe, and closing the USB
     * connection is how the adapter returns to ELM327 mode. Same bench-only rule as the scan.
     */
    private fun runJ2534Read(requestId: Int, responseId: Int, timeoutMs: Int) = runOnAdapter(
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
        val session = MonitorSession(newLogFile(format), publish = { lines ->
            mainHandler.post {
                val current = monitorState
                if (current is MonitorUiState.Running) monitorState = current.copy(lines = lines)
            }
        })
        runOnAdapter(
            markRunning = {
                monitorSession = session
                monitorState = MonitorUiState.Running()
                true
            },
            notRun = {
                monitorSession = null
                monitorState = MonitorUiState.NotRun(usbReason(it))
            },
            work = { pipe -> runMonitor(pipe, settings, evidence, format, session) },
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
    private fun newLogFile(format: MonitorLogFormat): java.io.File {
        val directory = getExternalFilesDir(null) ?: filesDir
        val stamp = SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(Date())
        return java.io.File(directory, "monitor-$stamp.${monitorLogExtension(format)}")
    }

    /**
     * READ-ONLY. Sends only TesterPresent (0x3E 00) to each listed request ID, written by the Rust
     * `elm327_find_ecus` over the pipe, and only after the user confirms in the dialog. No write,
     * clear, session change, security access or routine path, and none may be added to this method.
     * Same bench-only rule as the scan.
     */
    private fun runFindEcus(pairs: List<EcuIdPair>) = runOnAdapter(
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
     * The one path every USB `run*` method takes, so the busy check cannot be skipped. It refuses
     * to start while [usbBusy], calls [markRunning] (which returns false to stop before the adapter
     * is touched, for example when the terminal refuses a command), asks for the adapter, then runs
     * [work] on the scan worker thread (OD-A7) with the port open. Leaving the `use` block closes
     * the pipe. [notRun] reports a failure to find the adapter; [done] receives the result of [work].
     */
    private fun <T> runOnAdapter(
        markRunning: () -> Boolean,
        notRun: (Throwable) -> Unit,
        work: (BytePipe) -> T,
        done: (Result<T>) -> Unit,
    ) {
        if (usbBusy()) return
        if (!markRunning()) return
        usb.requestAdapter { found ->
            val device = found.getOrElse {
                notRun(it)
                return@requestAdapter
            }
            worker.submit({ usb.open(device).use { pipe -> work(pipe) } }, done)
        }
    }

    private fun usbReason(error: Throwable): String = when ((error as? UsbOpenException)?.failure) {
        UsbOpenFailure.NoSupport -> "this phone has no USB host support"
        UsbOpenFailure.NoAdapter -> "no OpenDIAG adapter attached"
        UsbOpenFailure.PermissionDenied -> "USB permission denied"
        UsbOpenFailure.OpenFailed -> "could not open the adapter's data port"
        UsbOpenFailure.RequestPending -> "a USB permission request is already waiting for an answer"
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
