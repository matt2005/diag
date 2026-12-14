// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import uniffi.opencardev_ffi.describeUsbScan

/**
 * The Current data button and its result (OBD mode 01). The request is the one the Adapter screen's
 * scan sends (`runScan`, Rust's `elm327_scan_current_data`), so this section adds only the
 * confirmation. Nothing is sent until the dialog's "Send read" is pressed. Read-only: there is no
 * write, clear or session path here.
 */
@Composable
fun CurrentDataSection(
    state: ScanUiState,
    enabled: Boolean,
    onRead: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var confirming by remember { mutableStateOf(false) }

    Section(stringResource(R.string.current_data_title), modifier, AdapterUse.CURRENT_DATA) {
        Button(
            onClick = { confirming = true },
            enabled = enabled && state != ScanUiState.Running,
        ) { Text(stringResource(R.string.current_data_button)) }
        Text(stringResource(R.string.current_data_notice))
        when (state) {
            ScanUiState.Idle -> Unit
            ScanUiState.Running -> ResultMessage(
                stringResource(R.string.current_data_title),
                stringResource(R.string.current_data_running),
            )
            is ScanUiState.NotRun -> ResultMessage(stringResource(R.string.current_data_not_completed), state.reason)
            is ScanUiState.Done -> ScanOutcomeView(state.outcome, stringResource(R.string.current_data_title))
        }
    }

    if (confirming) {
        ConfirmSend(
            title = stringResource(R.string.current_data_confirm_title),
            text = describeUsbScan(appLocaleTag()),
            confirmLabel = stringResource(R.string.current_data_confirm_send),
            onConfirm = onRead,
            onDismiss = { confirming = false },
        )
    }
}
