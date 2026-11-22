package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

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

/** Scan results over whatever pipe [onRun] uses. The caller says where the bytes come from. */
@Composable
fun ScanScreen(
    state: ScanUiState,
    onRun: () -> Unit,
    runLabel: String,
    modifier: Modifier = Modifier,
    onRunUsb: (() -> Unit)? = null,
) {
    Column(modifier = modifier) {
        Button(onClick = onRun, enabled = state != ScanUiState.Running) { Text(runLabel) }
        if (onRunUsb != null) {
            Button(onClick = onRunUsb, enabled = state != ScanUiState.Running) { Text("Scan over USB") }
            Text(USB_READ_ONLY_NOTICE, modifier = Modifier.padding(top = 8.dp))
        }
        when (state) {
            ScanUiState.Idle -> Text("No scan has run.", modifier = Modifier.padding(top = 8.dp))
            ScanUiState.Running -> Text("Scanning...", modifier = Modifier.padding(top = 8.dp))
            is ScanUiState.NotRun -> Text("Scan did not run: ${state.reason}", modifier = Modifier.padding(top = 8.dp))
            is ScanUiState.Done -> when (val outcome = state.outcome) {
                is ScanOutcome.Failed -> FailureCard("Scan failed", outcome.failure)
                is ScanOutcome.Report -> {
                    if (outcome.ecus.isEmpty()) {
                        Text("No ECU answered.", modifier = Modifier.padding(top = 8.dp))
                    }
                    outcome.ecus.forEach { EcuCard(it) }
                }
            }
        }
    }
}

@Composable
private fun FailureCard(heading: String, failure: FailureView) {
    Card(modifier = Modifier.padding(top = 8.dp)) {
        Column(modifier = Modifier.padding(16.dp)) {
            Text(heading, style = MaterialTheme.typography.titleMedium)
            Text(failureLine(failure))
        }
    }
}

@Composable
private fun EcuCard(ecu: EcuReport) {
    Card(modifier = Modifier.padding(top = 8.dp)) {
        Column(modifier = Modifier.padding(16.dp)) {
            Text("ECU 0x%03X".format(ecu.id), style = MaterialTheme.typography.titleMedium)
            if (ecu.supportedPids.isNotEmpty()) {
                Text("Supported PIDs: " + ecu.supportedPids.joinToString(" ") { pidHex(it) })
            }
            ecu.values.forEach { Text("PID ${pidHex(it.pid)} ${it.label}: ${it.text}") }
            ecu.failures.forEach { Text("PID ${pidHex(it.pid)} - ${failureLine(it.failure)}") }
        }
    }
}
