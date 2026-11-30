package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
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
import uniffi.opencardev_android.EcuAnswer
import uniffi.opencardev_android.EcuCandidate
import uniffi.opencardev_android.ScanException
import uniffi.opencardev_android.elm327FindEcus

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
fun findEcus(pipe: BytePipe, pairs: List<EcuPair>): FindEcusUiState =
    try {
        val candidates = pairs.map { EcuCandidate(it.requestId.toUInt(), it.responseId.toUInt()) }
        FindEcusUiState.Done(elm327FindEcus(pipe, candidates))
    } catch (e: ScanException.Failed) {
        FindEcusUiState.NotRun(failureLine(describeFailure(e.error)))
    }

/**
 * One candidate's result line. A candidate that could not be checked shows its failure, not
 * "silent": Rust sets `answered` false whenever `failure` is set.
 */
fun findEcusStatus(answer: EcuAnswer): String {
    val failure = answer.failure
    return when {
        failure != null -> "not checked, " + failureLine(describeFailure(failure))
        answer.answered -> "answered"
        else -> "silent"
    }
}

/**
 * The "Find ECUs" fields, button and result. Nothing is sent until the dialog's "Send" is pressed.
 * The button is disabled while [enabled] is false or the pairs input is invalid.
 */
@Composable
fun FindEcusSection(
    state: FindEcusUiState,
    enabled: Boolean,
    onFind: (pairs: List<EcuPair>) -> Unit,
    modifier: Modifier = Modifier,
) {
    var pairsText by remember { mutableStateOf("7E0:7E8") }
    var confirming by remember { mutableStateOf(false) }

    val pairs = parseEcuPairs(pairsText)
    val valid = pairs != null

    Column(modifier = modifier) {
        Text("Find ECUs", style = MaterialTheme.typography.titleMedium)
        OutlinedTextField(
            value = pairsText,
            onValueChange = { pairsText = it },
            label = { Text("ECU pairs (REQUEST:REPLY)") },
            supportingText = {
                Text(
                    if (valid) "1 to 32 pairs, e.g. 7E0:7E8 or 7E0:7E8, 7E1:7E9"
                    else "Enter 1 to 32 pairs as REQUEST:REPLY (11-bit hex), separated by commas or new lines",
                )
            },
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
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text("Send find?") },
            text = { Text(describeFindEcus(pairs)) },
            confirmButton = {
                TextButton(onClick = {
                    confirming = false
                    onFind(pairs)
                }) { Text("Send") }
            },
            dismissButton = { TextButton(onClick = { confirming = false }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun FindEcusResultCard(done: FindEcusUiState.Done) {
    ResultBox("Results") {
        for (answer in done.answers) {
            val req = "%03X".format(answer.requestId.toInt())
            val resp = "%03X".format(answer.responseId.toInt())
            Text("$req → $resp: ${findEcusStatus(answer)}")
        }
    }
}
