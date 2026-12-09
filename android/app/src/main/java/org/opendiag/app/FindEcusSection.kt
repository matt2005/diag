// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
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
import androidx.compose.ui.res.stringResource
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

    Section(stringResource(R.string.find_ecus_title), modifier, AdapterUse.FIND_ECUS) {
        OutlinedTextField(
            value = pairsText,
            onValueChange = { pairsText = it },
            label = { Text(stringResource(R.string.find_ecus_pairs_label)) },
            supportingText = { Text(parsedPairs.errorOrNull() ?: stringResource(R.string.find_ecus_pairs_hint)) },
            isError = !valid,
            modifier = Modifier.fillMaxWidth(),
        )
        Button(
            onClick = { confirming = true },
            enabled = enabled && valid && state != FindEcusUiState.Running,
        ) { Text(stringResource(R.string.find_ecus_button)) }
        Text(
            stringResource(R.string.find_ecus_notice),
        )
        when (state) {
            FindEcusUiState.Idle -> Unit
            FindEcusUiState.Running -> ResultMessage(stringResource(R.string.find_ecus_title), stringResource(R.string.find_ecus_running))
            is FindEcusUiState.NotRun -> ResultMessage(stringResource(R.string.find_ecus_not_completed), state.message)
            is FindEcusUiState.Done -> FindEcusResultCard(state)
        }
    }

    if (confirming && pairs != null) {
        ConfirmSend(
            title = stringResource(R.string.find_ecus_confirm_title),
            text = describeFindEcus(pairs),
            confirmLabel = stringResource(R.string.find_ecus_confirm_send),
            onConfirm = { onFind(pairs) },
            onDismiss = { confirming = false },
        )
    }
}

@Composable
private fun FindEcusResultCard(done: FindEcusUiState.Done) {
    ResultBox(stringResource(R.string.find_ecus_results)) {
        for (answer in done.answers) {
            Text(describeEcuAnswer(answer, appLocaleTag()))
        }
        Text(describeFindSummary(done.answers))
    }
}
