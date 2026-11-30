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
    private var findEcusState by mutableStateOf<FindEcusUiState>(FindEcusUiState.Idle)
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
                        )
                        AdapterTestSection(
                            state = adapterState,
                            enabled = scanState != ScanUiState.Running && j2534State != J2534UiState.Running &&
                                findEcusState != FindEcusUiState.Running && !terminalState.running,
                            onTest = ::runAdapterTest,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        ReadDidSection(
                            state = readDidState,
                            enabled = scanState != ScanUiState.Running && adapterState != AdapterUiState.Running &&
                                j2534State != J2534UiState.Running && findEcusState != FindEcusUiState.Running &&
                                !terminalState.running,
                            onRead = ::runReadDid,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        J2534Section(
                            state = j2534State,
                            enabled = scanState != ScanUiState.Running && adapterState != AdapterUiState.Running &&
                                readDidState != ReadDidUiState.Running && findEcusState != FindEcusUiState.Running &&
                                !terminalState.running,
                            onRead = ::runJ2534Read,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        FindEcusSection(
                            state = findEcusState,
                            enabled = scanState != ScanUiState.Running && adapterState != AdapterUiState.Running &&
                                readDidState != ReadDidUiState.Running && j2534State != J2534UiState.Running &&
                                !terminalState.running,
                            onFind = ::runFindEcus,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        TerminalSection(
                            state = terminalState,
                            enabled = scanState != ScanUiState.Running && adapterState != AdapterUiState.Running &&
                                readDidState != ReadDidUiState.Running && j2534State != J2534UiState.Running &&
                                findEcusState != FindEcusUiState.Running,
                            onSend = ::runTerminalCommand,
                            modifier = Modifier.padding(top = 16.dp),
                        )
                    }
                }
            }
        }
    }

    /**
     * READ-ONLY. The only bytes this scan sends are the ELM327 setup (ATE0, ATH1, ATS1) and
     * mode 01 requests, all written by the Rust `elm327_current_data` over the pipe. There is
     * no write, clear (mode 04) or UDS path here, and none may be added to this method.
     * Bench use only until the user authorizes a vehicle.
     */
    private fun runUsbScan() {
        if (adapterState == AdapterUiState.Running || j2534State == J2534UiState.Running ||
            findEcusState == FindEcusUiState.Running
        ) return
        scanState = ScanUiState.Running
        usb.requestAdapter { found ->
            val device = found.getOrElse {
                scanState = ScanUiState.NotRun(usbReason(it))
                return@requestAdapter
            }
            worker.submit({
                // Rust calls stay on the scan worker thread (OD-A7).
                usb.open(device).use { pipe -> runScan(pipe) }
            }) { result ->
                scanState = result.fold(
                    onSuccess = { ScanUiState.Done(it) },
                    onFailure = { ScanUiState.NotRun(usbReason(it)) },
                )
            }
        }
    }

    /**
     * READ-ONLY. Sends only the adapter identity queries (ATI, AT@1, ATDP, ATDPN, ATRV), all
     * made by the Rust `elm327_adapter_info` over the pipe. No OBD request, no protocol change,
     * and nothing is written to the bus. Same bench-only rule as the scan.
     */
    private fun runAdapterTest() {
        if (scanState == ScanUiState.Running || j2534State == J2534UiState.Running ||
            findEcusState == FindEcusUiState.Running
        ) return
        adapterState = AdapterUiState.Running
        usb.requestAdapter { found ->
            val device = found.getOrElse {
                adapterState = AdapterUiState.NotRun(usbReason(it))
                return@requestAdapter
            }
            worker.submit({ usb.open(device).use { pipe -> identifyAdapter(pipe) } }) { result ->
                adapterState = result.getOrElse { AdapterUiState.NotRun(usbReason(it)) }
            }
        }
    }

    /**
     * READ-ONLY. Sends only service 0x22 (ReadDataByIdentifier) for one DID, written by the Rust
     * `elm327_read_did` over the pipe, and only after the user confirms in the dialog. No write,
     * clear, session change, security access or routine path, and none may be added to this
     * method. Same bench-only rule as the scan.
     */
    private fun runReadDid(requestId: Int, responseId: Int, did: Int) {
        if (scanState == ScanUiState.Running || adapterState == AdapterUiState.Running ||
            j2534State == J2534UiState.Running || findEcusState == FindEcusUiState.Running
        ) return
        readDidState = ReadDidUiState.Running
        usb.requestAdapter { found ->
            val device = found.getOrElse {
                readDidState = ReadDidUiState.NotRun(usbReason(it))
                return@requestAdapter
            }
            worker.submit({ usb.open(device).use { pipe -> readDid(pipe, requestId, responseId, did) } }) { result ->
                readDidState = result.getOrElse { ReadDidUiState.NotRun(usbReason(it)) }
            }
        }
    }

    /**
     * LISTEN-ONLY, READ-ONLY. Switches the adapter to J2534 mode and reads CAN messages through
     * the Rust `j2534_read_messages`, only after the user confirms in the dialog. Nothing is
     * transmitted on the bus. No write, clear, programming or periodic-message path, and none may
     * be added to this method. Leaving the `use` block closes the pipe, and closing the USB
     * connection is how the adapter returns to ELM327 mode. Same bench-only rule as the scan.
     */
    private fun runJ2534Read(requestId: Int, responseId: Int, timeoutMs: Int) {
        if (scanState == ScanUiState.Running || adapterState == AdapterUiState.Running ||
            readDidState == ReadDidUiState.Running || findEcusState == FindEcusUiState.Running
        ) return
        j2534State = J2534UiState.Running
        usb.requestAdapter { found ->
            val device = found.getOrElse {
                j2534State = J2534UiState.NotRun(usbReason(it))
                return@requestAdapter
            }
            worker.submit({
                // Rust calls stay on the scan worker thread (OD-A7). The use block closes the pipe,
                // which returns the adapter to ELM327 mode.
                usb.open(device).use { pipe -> readJ2534(pipe, requestId, responseId, timeoutMs) }
            }) { result ->
                j2534State = result.getOrElse { J2534UiState.NotRun(usbReason(it)) }
            }
        }
    }

    /**
     * READ-ONLY. Sends only TesterPresent (0x3E 00) to each listed request ID, written by the Rust
     * `elm327_find_ecus` over the pipe, and only after the user confirms in the dialog. No write,
     * clear, session change, security access or routine path, and none may be added to this method.
     * Same bench-only rule as the scan.
     */
    private fun runFindEcus(pairs: List<EcuPair>) {
        if (scanState == ScanUiState.Running || adapterState == AdapterUiState.Running ||
            readDidState == ReadDidUiState.Running || j2534State == J2534UiState.Running
        ) return
        findEcusState = FindEcusUiState.Running
        usb.requestAdapter { found ->
            val device = found.getOrElse {
                findEcusState = FindEcusUiState.NotRun(usbReason(it))
                return@requestAdapter
            }
            worker.submit({ usb.open(device).use { pipe -> findEcus(pipe, pairs) } }) { result ->
                findEcusState = result.getOrElse { FindEcusUiState.NotRun(usbReason(it)) }
            }
        }
    }

    /**
     * READ-ONLY. Sends one command the user typed and confirmed, in its normalised form (see
     * `normaliseTerminalCommand`). Only the read-only AT queries and OBD modes on the terminal's
     * allow-list are sent (see `terminalRefusal`); anything else is refused here and nothing is
     * written. Each send opens the adapter, so it runs under the same single worker as the other
     * sections. Same bench-only rule as the scan.
     */
    private fun runTerminalCommand(command: String) {
        if (scanState == ScanUiState.Running || adapterState == AdapterUiState.Running ||
            readDidState == ReadDidUiState.Running || j2534State == J2534UiState.Running ||
            findEcusState == FindEcusUiState.Running || terminalState.running
        ) return
        terminalRefusal(command)?.let {
            terminalState = terminalState.copy(notRun = it)
            return
        }
        terminalState = terminalState.copy(running = true, notRun = null)
        usb.requestAdapter { found ->
            val device = found.getOrElse {
                terminalState = terminalState.copy(running = false, notRun = usbReason(it))
                return@requestAdapter
            }
            worker.submit({ usb.open(device).use { pipe -> sendTerminalCommand(pipe, command) } }) { result ->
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
        }
    }

    private fun usbReason(error: Throwable): String = when ((error as? UsbOpenException)?.failure) {
        UsbOpenFailure.NoSupport -> "this phone has no USB host support"
        UsbOpenFailure.NoAdapter -> "no OpenDIAG adapter attached"
        UsbOpenFailure.PermissionDenied -> "USB permission denied"
        UsbOpenFailure.OpenFailed -> "could not open the adapter's data port"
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
