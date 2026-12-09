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
import uniffi.opencardev_android.elm327ReadDtcs
import uniffi.opencardev_ffi.DtcKind
import uniffi.opencardev_ffi.EcuDtcs
import uniffi.opencardev_ffi.describeDtcRead
import uniffi.opencardev_ffi.dtcKindLabel
import uniffi.opencardev_ffi.dtcResultLines
import uniffi.opencardev_ffi.dtcResultTitle

/** One DTC read, kept apart from the scan, the adapter test and the other sections. */
sealed interface DtcUiState {
    data object Idle : DtcUiState
    data object Running : DtcUiState
    data class Done(val kind: DtcKind, val ecus: List<EcuDtcs>) : DtcUiState

    /** The read did not complete: no adapter, or the adapter failed. Text is already mapped for display. */
    data class NotRun(val message: String) : DtcUiState
}

/**
 * Reads one DTC list (modes 03, 07 or 0A only). Blocks, so call it only from the scan worker
 * thread (OD-A7). Failures use the same mapping and text as the adapter test.
 */
fun readDtcs(pipe: BytePipe, kind: DtcKind): DtcUiState =
    scanCall({ DtcUiState.NotRun(it) }) {
        DtcUiState.Done(kind, elm327ReadDtcs(pipe, kind))
    }

/**
 * The trouble code buttons and result. Nothing is sent until the dialog's "Send" is pressed.
 * Read-only: there is no clear-codes button, and none may be added here.
 */
@Composable
fun DtcSection(
    state: DtcUiState,
    enabled: Boolean,
    onRead: (kind: DtcKind) -> Unit,
    modifier: Modifier = Modifier,
) {
    var confirming by remember { mutableStateOf<DtcKind?>(null) }

    Section(stringResource(R.string.dtc_title), modifier, AdapterUse.TROUBLE_CODES) {
        for (kind in DtcKind.entries) {
            Button(
                onClick = { confirming = kind },
                enabled = enabled && state != DtcUiState.Running,
            ) { Text(stringResource(R.string.dtc_read_button, dtcKindLabel(kind))) }
        }
        Text(
            stringResource(R.string.dtc_notice),
        )
        when (state) {
            DtcUiState.Idle -> Unit
            DtcUiState.Running -> ResultMessage(stringResource(R.string.dtc_title), stringResource(R.string.dtc_running))
            is DtcUiState.NotRun -> ResultMessage(stringResource(R.string.dtc_not_completed), state.message)
            is DtcUiState.Done -> ResultBox(dtcResultTitle(state.kind)) {
                for (line in dtcResultLines(state.ecus, appLocaleTag())) Text(line)
            }
        }
    }

    confirming?.let { kind ->
        ConfirmSend(
            title = stringResource(R.string.dtc_confirm_title),
            text = describeDtcRead(kind),
            confirmLabel = stringResource(R.string.dtc_confirm_send),
            onConfirm = { onRead(kind) },
            onDismiss = { confirming = null },
        )
    }
}
