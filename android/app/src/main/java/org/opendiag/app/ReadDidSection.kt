package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.ScanException
import uniffi.opencardev_android.elm327ReadDid

/** One data identifier read, kept apart from the scan and the adapter test. */
sealed interface ReadDidUiState {
    data object Idle : ReadDidUiState
    data object Running : ReadDidUiState
    data class Done(val requestId: Int, val responseId: Int, val did: Int, val data: ByteArray) : ReadDidUiState

    /** The read did not complete: no adapter, or the ECU or adapter failed. Text is already mapped for display. */
    data class NotRun(val message: String) : ReadDidUiState
}

/** Hex bytes separated by spaces, for example "AB 01". */
fun hexBytes(data: ByteArray): String = data.joinToString(" ") { "%02X".format(it.toInt() and 0xFF) }

/** The bytes as text if every byte is printable ASCII (0x20 to 0x7E), otherwise null. */
fun printableAscii(data: ByteArray): String? =
    if (data.all { (it.toInt() and 0xFF) in 0x20..0x7E }) String(data, Charsets.US_ASCII) else null

/**
 * Reads one DID (service 0x22 only). Blocks, so call it only from the scan worker thread
 * (OD-A7). Failures use the same mapping and text as the adapter test.
 */
fun readDid(pipe: BytePipe, requestId: Int, responseId: Int, did: Int): ReadDidUiState =
    try {
        ReadDidUiState.Done(
            requestId,
            responseId,
            did,
            elm327ReadDid(pipe, requestId.toUInt(), responseId.toUInt(), did.toUShort()),
        )
    } catch (e: ScanException.Failed) {
        ReadDidUiState.NotRun(failureLine(describeFailure(e.error)))
    }

/**
 * The "Read data identifier" fields, button and result. Nothing is sent until the dialog's
 * "Send read" is pressed. The button is disabled while [enabled] is false or a field is invalid.
 */
@Composable
fun ReadDidSection(
    state: ReadDidUiState,
    enabled: Boolean,
    onRead: (requestId: Int, responseId: Int, did: Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    var requestText by remember { mutableStateOf("7E0") }
    var responseText by remember { mutableStateOf("7E8") }
    var didText by remember { mutableStateOf("F190") }
    var confirming by remember { mutableStateOf(false) }

    val requestId = parseCanId(requestText)
    val responseId = parseCanId(responseText)
    val did = parseDid(didText)
    val valid = requestId != null && responseId != null && did != null

    Column(modifier = modifier) {
        Text("Read data identifier", style = MaterialTheme.typography.titleMedium)
        IdField("Request ID (11-bit hex)", requestText, requestId == null, "Enter 3 hex digits, 000 to 7FF") { requestText = it }
        IdField("Reply ID (11-bit hex)", responseText, responseId == null, "Enter 3 hex digits, 000 to 7FF") { responseText = it }
        IdField("DID (hex)", didText, did == null, "Enter 1 to 4 hex digits") { didText = it }
        Button(
            onClick = { confirming = true },
            enabled = enabled && valid && state != ReadDidUiState.Running,
            modifier = Modifier.padding(top = 8.dp),
        ) { Text("Read") }
        Text(
            "Read-only: sends ReadDataByIdentifier (0x22) for one DID. You confirm before it is sent.",
            modifier = Modifier.padding(top = 8.dp),
        )
        when (state) {
            ReadDidUiState.Idle -> Unit
            ReadDidUiState.Running -> Text("Reading...", modifier = Modifier.padding(top = 8.dp))
            is ReadDidUiState.NotRun -> Text("Read did not complete: ${state.message}", modifier = Modifier.padding(top = 8.dp))
            is ReadDidUiState.Done -> ReadDidResultCard(state)
        }
    }

    if (confirming && requestId != null && responseId != null && did != null) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text("Send read?") },
            text = { Text(describeRequest(requestId, responseId, did)) },
            confirmButton = {
                TextButton(onClick = {
                    confirming = false
                    onRead(requestId, responseId, did)
                }) { Text("Send read") }
            },
            dismissButton = { TextButton(onClick = { confirming = false }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun IdField(label: String, value: String, isError: Boolean, errorText: String, onChange: (String) -> Unit) {
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(label) },
        singleLine = true,
        isError = isError,
        supportingText = if (isError) ({ Text(errorText) }) else null,
        modifier = Modifier.padding(top = 8.dp),
    )
}

@Composable
private fun ReadDidResultCard(done: ReadDidUiState.Done) {
    Card(modifier = Modifier.padding(top = 8.dp)) {
        Column(modifier = Modifier.padding(16.dp)) {
            Text("DID %04X from ECU %03X".format(done.did, done.requestId), style = MaterialTheme.typography.titleMedium)
            Text("${done.data.size} bytes")
            Text("Hex: ${hexBytes(done.data)}")
            Text("ASCII: ${printableAscii(done.data) ?: "not printable"}")
        }
    }
}
