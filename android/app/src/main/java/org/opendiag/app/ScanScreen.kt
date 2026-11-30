package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import uniffi.opencardev_android.AdapterInfo

sealed interface ScanUiState {
    data object Idle : ScanUiState
    data object Running : ScanUiState
    data class Done(val outcome: ScanOutcome) : ScanUiState

    /** The scan could not start (for example the native library did not load). Not an FfiError. */
    data class NotRun(val reason: String) : ScanUiState
}

const val USB_READ_ONLY_NOTICE =
    "Read-only: OBD mode 01 only. Connect the adapter on the bench first; " +
        "do not connect it to a vehicle without authorization."

/** One heading per `FfiError` variant; the exhaustive `when` keeps them in step. */
fun failureTitle(kind: FailureKind): String = when (kind) {
    FailureKind.Transport -> "Transport failure"
    FailureKind.Unsupported -> "Not supported"
    FailureKind.Adapter -> "Adapter error"
    FailureKind.InvalidArgument -> "Invalid argument"
    FailureKind.Protocol -> "Protocol error"
    FailureKind.NegativeResponse -> "ECU refused the request"
    FailureKind.Timeout -> "No reply in time"
    FailureKind.NotAuthorized -> "Not authorized"
    FailureKind.SessionClosed -> "Session closed"
}

fun pidHex(pid: Int): String = "%02X".format(pid)

fun failureLine(failure: FailureView): String =
    if (failure.detail.isEmpty()) failureTitle(failure.kind) else "${failureTitle(failure.kind)}: ${failure.detail}"

/**
 * Scan results over whatever pipe [onRun] uses. The caller says where the bytes come from.
 * The USB button is disabled while [usbEnabled] is false, that is while another section holds
 * the adapter.
 */
@Composable
fun ScanScreen(
    state: ScanUiState,
    onRun: () -> Unit,
    runLabel: String,
    modifier: Modifier = Modifier,
    onRunUsb: (() -> Unit)? = null,
    usbEnabled: Boolean = true,
) {
    Column(modifier = modifier) {
        Button(onClick = onRun, enabled = state != ScanUiState.Running) { Text(runLabel) }
        if (onRunUsb != null) {
            Button(onClick = onRunUsb, enabled = usbEnabled && state != ScanUiState.Running) { Text("Scan over USB") }
            Text(USB_READ_ONLY_NOTICE, modifier = Modifier.padding(top = 8.dp))
        }
        when (state) {
            ScanUiState.Idle -> ResultMessage("Scan", "No scan has run.")
            ScanUiState.Running -> ResultMessage("Scan", "Scanning...")
            is ScanUiState.NotRun -> ResultMessage("Scan did not run", state.reason)
            is ScanUiState.Done -> when (val outcome = state.outcome) {
                is ScanOutcome.Failed -> FailureBox("Scan failed", outcome.failure)
                is ScanOutcome.Report -> {
                    if (outcome.ecus.isEmpty()) {
                        ResultMessage("Scan", "No ECU answered.")
                    }
                    outcome.ecus.forEach { EcuBox(it) }
                }
            }
        }
    }
}

@Composable
private fun FailureBox(heading: String, failure: FailureView) {
    ResultMessage(heading, failureLine(failure))
}

@Composable
private fun EcuBox(ecu: EcuReport) {
    ResultBox("ECU 0x%03X".format(ecu.id)) {
        if (ecu.supportedPids.isNotEmpty()) {
            Text("Supported PIDs: " + ecu.supportedPids.joinToString(" ") { pidHex(it) })
        }
        ecu.values.forEach { Text("PID ${pidHex(it.pid)} ${it.label}: ${it.text}") }
        ecu.failures.forEach { Text("PID ${pidHex(it.pid)} - ${failureLine(it.failure)}") }
    }
}

/** The adapter test, kept apart from the scan: it sends only read-only identity queries. */
sealed interface AdapterUiState {
    data object Idle : AdapterUiState
    data object Running : AdapterUiState
    data class Info(val info: AdapterInfo) : AdapterUiState
    data class Failed(val failure: FailureView) : AdapterUiState

    /** The test could not start, for example no adapter is attached. Not an FfiError. */
    data class NotRun(val reason: String) : AdapterUiState
}

/** The "Test adapter" button and its result. The button is disabled while [enabled] is false. */
@Composable
fun AdapterTestSection(
    state: AdapterUiState,
    enabled: Boolean,
    onTest: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier = modifier) {
        Button(onClick = onTest, enabled = enabled && state != AdapterUiState.Running) { Text("Test adapter") }
        Text(
            "Reads the adapter's version and settings only. Nothing is sent on the bus.",
            modifier = Modifier.padding(top = 8.dp),
        )
        when (state) {
            AdapterUiState.Idle -> Unit
            AdapterUiState.Running -> ResultMessage("Adapter", "Testing adapter...")
            is AdapterUiState.NotRun -> ResultMessage("Adapter test did not run", state.reason)
            is AdapterUiState.Failed -> FailureBox("Adapter test failed", state.failure)
            is AdapterUiState.Info -> AdapterInfoBox(state.info)
        }
    }
}

@Composable
private fun AdapterInfoBox(info: AdapterInfo) {
    ResultBox("Adapter") {
        Text("Version: ${info.version}")
        info.deviceDescription?.let { Text("Device: $it") }
        info.protocol?.let { Text("Protocol (mode): $it") }
        info.protocolNumber?.let { Text("Protocol number: $it") }
        info.batteryVolts?.let { Text("Adapter reads battery: $it") }
    }
}
