// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.EcuAnswer
import uniffi.opencardev_android.describeEcuAnswer
import uniffi.opencardev_android.describeFindSummary
import uniffi.opencardev_android.EcuCandidate
import uniffi.opencardev_android.elm327FindEcus
import uniffi.opencardev_ffi.EcuIdPair
import uniffi.opencardev_ffi.describeFindEcus
import uniffi.opencardev_ffi.parseEcuPairs11bit

/** One find-ECUs probe, kept apart from the scan, the adapter test and the DID read. */
sealed interface FindEcusUiState {
    data object Idle : FindEcusUiState
    data object Running : FindEcusUiState
    data class Done(val answers: List<EcuAnswer>) : FindEcusUiState

    /** The find did not complete: no adapter, or the adapter failed. Text is already mapped for display. */
    data class NotRun(val message: String) : FindEcusUiState
}

/**
 * Probes each candidate with TesterPresent (0x3E 00) only. Blocks, so call it only from the scan
 * worker thread (OD-A7). Failures use the same mapping and text as the adapter test. A silent
 * ECU is reported as not answering, not as an error.
 */
fun findEcus(pipe: BytePipe, pairs: List<EcuIdPair>): FindEcusUiState =
    scanCall({ FindEcusUiState.NotRun(it) }) {
        val candidates = pairs.map { EcuCandidate(it.requestId, it.responseId) }
        FindEcusUiState.Done(elm327FindEcus(pipe, candidates))
    }

/**
 * The "Find ECUs" fields, button and result. Nothing is sent until the dialog's "Send" is pressed.
 * The button is disabled while [enabled] is false or the pairs input is invalid.
 */
@Composable
fun FindEcusSection(
    state: FindEcusUiState,
    enabled: Boolean,
    onFind: (pairs: List<EcuIdPair>) -> Unit,
    modifier: Modifier = Modifier,
) {
    var pairsText by remember { mutableStateOf("7E0:7E8") }
    var confirming by remember { mutableStateOf(false) }

    val parsedPairs = parsed { parseEcuPairs11bit(pairsText, "ECU pairs") }
    val pairs = parsedPairs.valueOrNull()
    val valid = pairs != null

    Column(modifier = modifier) {
        Text("Find ECUs", style = MaterialTheme.typography.titleMedium)
        OutlinedTextField(
            value = pairsText,
            onValueChange = { pairsText = it },
            label = { Text("ECU pairs (REQUEST:REPLY)") },
            supportingText = { Text(parsedPairs.errorOrNull() ?: "1 to 32 pairs, e.g. 7E0:7E8 or 7E0:7E8, 7E1:7E9") },
            isError = !valid,
            modifier = Modifier.padding(top = 8.dp),
        )
        Button(
            onClick = { confirming = true },
            enabled = enabled && valid && state != FindEcusUiState.Running,
            modifier = Modifier.padding(top = 8.dp),
        ) { Text("Find") }
        Text(
            "Read-only: sends only TesterPresent (0x3E 00) to each listed request ID. You confirm before it is sent.",
            modifier = Modifier.padding(top = 8.dp),
        )
        when (state) {
            FindEcusUiState.Idle -> Unit
            FindEcusUiState.Running -> ResultMessage("Find ECUs", "Finding...")
            is FindEcusUiState.NotRun -> ResultMessage("Find ECUs did not complete", state.message)
            is FindEcusUiState.Done -> FindEcusResultCard(state)
        }
    }

    if (confirming && pairs != null) {
        ConfirmSend(
            title = "Send find?",
            text = describeFindEcus(pairs),
            confirmLabel = "Send",
            onConfirm = { onFind(pairs) },
            onDismiss = { confirming = false },
        )
    }
}

@Composable
private fun FindEcusResultCard(done: FindEcusUiState.Done) {
    ResultBox("Results") {
        for (answer in done.answers) {
            Text(describeEcuAnswer(answer))
        }
        Text(describeFindSummary(done.answers))
    }
}
