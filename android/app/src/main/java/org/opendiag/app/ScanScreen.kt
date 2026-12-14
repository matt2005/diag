// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import uniffi.opencardev_android.AdapterInfo
import uniffi.opencardev_android.describeAdapterInfo
import uniffi.opencardev_ffi.describeUsbScan
import uniffi.opencardev_ffi.ecuTitle
import uniffi.opencardev_ffi.pidFailureLine
import uniffi.opencardev_ffi.pidValueLine
import uniffi.opencardev_ffi.supportedPidsLine

sealed interface ScanUiState {
    data object Idle : ScanUiState
    data object Running : ScanUiState
    data class Done(val outcome: ScanOutcome) : ScanUiState

    /** The scan could not start (for example the native library did not load). Not an FfiError. */
    data class NotRun(val reason: String) : ScanUiState
}

/**
 * Scan results over whatever pipe [onRun] uses. The caller says where the bytes come from.
 * The USB button is disabled while [usbEnabled] is false, that is while another section holds
 * the adapter. The USB scan is sent only after the confirmation dialog's "Send scan" is pressed;
 * the dialog text is worded in Rust (`describeUsbScan`).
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
    var confirming by remember { mutableStateOf(false) }

    Section(null, modifier, AdapterUse.SCAN) {
        Button(onClick = onRun, enabled = state != ScanUiState.Running) { Text(runLabel) }
        if (onRunUsb != null) {
            Button(onClick = { confirming = true }, enabled = usbEnabled && state != ScanUiState.Running) { Text(stringResource(R.string.scan_usb_button)) }
            Text(stringResource(R.string.scan_usb_notice))
        }
        when (state) {
            ScanUiState.Idle -> ResultMessage(stringResource(R.string.scan_heading), stringResource(R.string.scan_idle))
            ScanUiState.Running -> ResultMessage(stringResource(R.string.scan_heading), stringResource(R.string.scan_running))
            is ScanUiState.NotRun -> ResultMessage(stringResource(R.string.scan_not_run), state.reason)
            is ScanUiState.Done -> ScanOutcomeView(state.outcome, stringResource(R.string.scan_heading))
        }
    }

    if (confirming && onRunUsb != null) {
        ConfirmSend(
            title = stringResource(R.string.scan_usb_confirm_title),
            text = describeUsbScan(appLocaleTag()),
            confirmLabel = stringResource(R.string.scan_usb_confirm_send),
            onConfirm = onRunUsb,
            onDismiss = { confirming = false },
        )
    }
}

/**
 * The outcome of a current-data scan: the failure, or one box per ECU that answered. The Adapter
 * screen's scan and the Read screen's Current data both show it, so the two show the same result.
 * [heading] is the heading of the "no ECU answered" line.
 */
@Composable
fun ScanOutcomeView(outcome: ScanOutcome, heading: String) {
    when (outcome) {
        is ScanOutcome.Failed -> FailureBox(stringResource(R.string.scan_failed), outcome.failure)
        is ScanOutcome.Report -> {
            if (outcome.ecus.isEmpty()) {
                ResultMessage(heading, stringResource(R.string.scan_no_ecu))
            }
            outcome.ecus.forEach { EcuBox(it) }
        }
    }
}

@Composable
private fun FailureBox(heading: String, failure: String) {
    ResultMessage(heading, failure)
}

@Composable
private fun EcuBox(ecu: EcuReport) {
    ResultBox(ecuTitle(ecu.id.toUInt())) {
        supportedPidsLine(ecu.supportedPids.map { it.toByte() }.toByteArray())?.let { Text(it) }
        ecu.values.forEach { Text(pidValueLine(it.pid.toUByte(), it.label, it.text)) }
        ecu.failures.forEach { Text(pidFailureLine(it.pid.toUByte(), it.failure)) }
    }
}

/** The adapter test, kept apart from the scan: it sends only read-only identity queries. */
sealed interface AdapterUiState {
    data object Idle : AdapterUiState
    data object Running : AdapterUiState
    data class Info(val info: AdapterInfo) : AdapterUiState
    data class Failed(val failure: String) : AdapterUiState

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
    Section(null, modifier, AdapterUse.ADAPTER_TEST) {
        Button(onClick = onTest, enabled = enabled && state != AdapterUiState.Running) { Text(stringResource(R.string.adapter_test_adapter)) }
        Text(
            stringResource(R.string.adapter_test_notice),
        )
        when (state) {
            AdapterUiState.Idle -> Unit
            AdapterUiState.Running -> ResultMessage(stringResource(R.string.adapter_heading), stringResource(R.string.adapter_testing))
            is AdapterUiState.NotRun -> ResultMessage(stringResource(R.string.adapter_test_not_run), state.reason)
            is AdapterUiState.Failed -> FailureBox(stringResource(R.string.adapter_test_failed), state.failure)
            is AdapterUiState.Info -> AdapterInfoBox(state.info)
        }
    }
}

@Composable
private fun AdapterInfoBox(info: AdapterInfo) {
    ResultBox(stringResource(R.string.adapter_heading)) {
        describeAdapterInfo(info).forEach { Text(it) }
    }
}
