package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.J2534Message
import uniffi.opencardev_android.j2534ReadMessages

/** One listen-only J2534 read, kept apart from the scan, the adapter test and the DID read. */
sealed interface J2534UiState {
    data object Idle : J2534UiState
    data object Running : J2534UiState
    data class Done(val messages: List<J2534Message>) : J2534UiState

    /** The read did not complete: no adapter, or the adapter failed. Text is already mapped for display. */
    data class NotRun(val message: String) : J2534UiState
}

/**
 * Reads CAN messages in listen-only mode. Blocks, so call it only from the scan worker thread
 * (OD-A7). Failures use the same mapping and text as the adapter test.
 */
fun readJ2534(pipe: BytePipe, requestId: Int, responseId: Int, timeoutMs: Int): J2534UiState =
    scanCall({ J2534UiState.NotRun(failureLine(it)) }) {
        J2534UiState.Done(j2534ReadMessages(pipe, requestId.toUInt(), responseId.toUInt(), timeoutMs.toUInt()))
    }

/**
 * The "J2534 read" fields, button and result. Nothing is sent until the dialog's "Send read" is
 * pressed. The button is disabled while [enabled] is false or a field is invalid.
 */
@Composable
fun J2534Section(
    state: J2534UiState,
    enabled: Boolean,
    onRead: (requestId: Int, responseId: Int, timeoutMs: Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    var requestText by remember { mutableStateOf("7E0") }
    var responseText by remember { mutableStateOf("7E8") }
    var timeoutText by remember { mutableStateOf("2000") }
    var confirming by remember { mutableStateOf(false) }

    val requestId = parseCanId(requestText)
    val responseId = parseCanId(responseText)
    val timeoutMs = parseTimeoutMs(timeoutText)
    val valid = requestId != null && responseId != null && timeoutMs != null

    Column(modifier = modifier) {
        Text("J2534 read", style = MaterialTheme.typography.titleMedium)
        IdField("Request ID (11-bit hex)", requestText, requestId == null, "Enter 3 hex digits, 000 to 7FF") { requestText = it }
        IdField("Reply ID (11-bit hex)", responseText, responseId == null, "Enter 3 hex digits, 000 to 7FF") { responseText = it }
        IdField("Timeout (ms)", timeoutText, timeoutMs == null, "Enter a whole number, 1 to 30000") { timeoutText = it }
        Button(
            onClick = { confirming = true },
            enabled = enabled && valid && state != J2534UiState.Running,
            modifier = Modifier.padding(top = 8.dp),
        ) { Text("Read messages") }
        Text(
            "Listen-only, read-only: switches the adapter to J2534 mode and reads CAN messages. You confirm before it starts.",
            modifier = Modifier.padding(top = 8.dp),
        )
        when (state) {
            J2534UiState.Idle -> Unit
            J2534UiState.Running -> ResultMessage("J2534 read", "Reading...")
            is J2534UiState.NotRun -> ResultMessage("J2534 read did not complete", state.message)
            is J2534UiState.Done -> J2534ResultCard(state)
        }
    }

    if (confirming && requestId != null && responseId != null && timeoutMs != null) {
        ConfirmSend(
            title = "Send read?",
            text = describeJ2534Read(requestId, responseId, timeoutMs),
            confirmLabel = "Send read",
            onConfirm = { onRead(requestId, responseId, timeoutMs) },
            onDismiss = { confirming = false },
        )
    }
}

@Composable
private fun J2534ResultCard(done: J2534UiState.Done) {
    ResultBox("${done.messages.size} messages") {
        for (message in done.messages) {
            Text("%03X: %s".format(message.id.toInt(), hexBytes(message.data)))
        }
    }
}
