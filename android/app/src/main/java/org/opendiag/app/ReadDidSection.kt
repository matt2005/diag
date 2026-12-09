// SPDX-License-Identifier: GPL-3.0-only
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
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.elm327ReadDid
import uniffi.opencardev_ffi.describeReadDid
import uniffi.opencardev_ffi.didResultLines
import uniffi.opencardev_ffi.didTitle
import uniffi.opencardev_ffi.parseCanId11bit
import uniffi.opencardev_ffi.parseDid

/** One data identifier read, kept apart from the scan and the adapter test. */
sealed interface ReadDidUiState {
    data object Idle : ReadDidUiState
    data object Running : ReadDidUiState
    data class Done(val requestId: Int, val responseId: Int, val did: Int, val data: ByteArray) : ReadDidUiState

    /** The read did not complete: no adapter, or the ECU or adapter failed. Text is already mapped for display. */
    data class NotRun(val message: String) : ReadDidUiState
}

/**
 * Reads one DID (service 0x22 only). Blocks, so call it only from the scan worker thread
 * (OD-A7). Failures use the same mapping and text as the adapter test.
 */
fun readDid(pipe: BytePipe, requestId: Int, responseId: Int, did: Int): ReadDidUiState =
    scanCall({ ReadDidUiState.NotRun(it) }) {
        ReadDidUiState.Done(
            requestId,
            responseId,
            did,
            elm327ReadDid(pipe, requestId.toUInt(), responseId.toUInt(), did.toUShort()),
        )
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

    val request = parsed { parseCanId11bit(requestText, "request ID").toInt() }
    val response = parsed { parseCanId11bit(responseText, "reply ID").toInt() }
    val didField = parsed { parseDid(didText, "DID").toInt() }
    val requestId = request.valueOrNull()
    val responseId = response.valueOrNull()
    val did = didField.valueOrNull()
    val valid = requestId != null && responseId != null && did != null

    Section(stringResource(R.string.read_did_title), modifier, AdapterUse.READ_DID) {
        IdField(stringResource(R.string.read_did_request_id), requestText, request.errorOrNull()) { requestText = it }
        IdField(stringResource(R.string.read_did_reply_id), responseText, response.errorOrNull()) { responseText = it }
        IdField(stringResource(R.string.read_did_did), didText, didField.errorOrNull()) { didText = it }
        Button(
            onClick = { confirming = true },
            enabled = enabled && valid && state != ReadDidUiState.Running,
        ) { Text(stringResource(R.string.read_did_button)) }
        Text(
            stringResource(R.string.read_did_notice),
        )
        when (state) {
            ReadDidUiState.Idle -> Unit
            ReadDidUiState.Running -> ResultMessage(stringResource(R.string.read_did_button), stringResource(R.string.read_did_running))
            is ReadDidUiState.NotRun -> ResultMessage(stringResource(R.string.read_did_not_completed), state.message)
            is ReadDidUiState.Done -> ReadDidResultCard(state)
        }
    }

    if (confirming && requestId != null && responseId != null && did != null) {
        ConfirmSend(
            title = stringResource(R.string.read_did_confirm_title),
            text = describeReadDid(requestId.toUInt(), responseId.toUInt(), did.toUShort()),
            confirmLabel = stringResource(R.string.read_did_confirm_send),
            onConfirm = { onRead(requestId, responseId, did) },
            onDismiss = { confirming = false },
        )
    }
}

@Composable
private fun ReadDidResultCard(done: ReadDidUiState.Done) {
    ResultBox(didTitle(done.did.toUShort(), done.requestId.toUInt())) {
        didResultLines(done.data).forEach { Text(it) }
    }
}
