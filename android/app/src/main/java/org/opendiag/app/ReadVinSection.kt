// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Button
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.elm327ReadVin
import uniffi.opencardev_android.j2534ReadVin
import uniffi.opencardev_ffi.VinMethod
import uniffi.opencardev_ffi.describeReadVin
import uniffi.opencardev_ffi.describeReadVinJ2534
import uniffi.opencardev_ffi.parseCanId11bit

/**
 * How the VIN is asked for, in the order the selector shows it; the first is the default. [method]
 * is what Rust is told. The functional request names no ECU ([namesOneEcu] is false), so its ID
 * fields are not shown and Rust ignores the IDs.
 */
enum class VinChoice(val method: VinMethod, val namesOneEcu: Boolean) {
    DID(VinMethod.DID, true),
    OBD(VinMethod.OBD, true),
    FUNCTIONAL(VinMethod.FUNCTIONAL, false),
}

/**
 * Which adapter mode carries the read, in the order the selector shows it; the first is the default.
 * ELM327 is the existing path. J2534 switches the adapter to its J2534 mode and transmits through it;
 * Rust words what that sends ([describeReadVinJ2534]) and refuses what it cannot do.
 */
enum class VinTransport { ELM327, J2534 }

/** One VIN read, kept apart from the other reads. */
sealed interface ReadVinUiState {
    data object Idle : ReadVinUiState
    data object Running : ReadVinUiState

    /** The lines Rust worded: the VIN, or one line per ECU, or the line saying the reply was not a VIN. */
    data class Done(val lines: List<String>) : ReadVinUiState

    /** The read did not complete: no adapter, or the ECU or adapter failed. Text is already mapped for display. */
    data class NotRun(val message: String) : ReadVinUiState
}

/**
 * Reads the VIN (ReadDataByIdentifier 0xF190, or OBD mode 09 PID 02) through the adapter mode
 * [transport] names, and takes the lines Rust words. Blocks, so call it only from the scan worker thread (OD-A7). The VIN is in the returned lines
 * and is written nowhere else. Failures use the same mapping and text as the adapter test.
 */
fun readVin(
    pipe: BytePipe,
    transport: VinTransport,
    method: VinMethod,
    requestId: Int,
    responseId: Int,
): ReadVinUiState =
    scanCall({ ReadVinUiState.NotRun(it) }) {
        val request = requestId.toUInt()
        val reply = responseId.toUInt()
        ReadVinUiState.Done(
            when (transport) {
                VinTransport.ELM327 -> elm327ReadVin(pipe, method, request, reply, appLocaleTag())
                VinTransport.J2534 -> j2534ReadVin(pipe, method, request, reply, appLocaleTag())
            },
        )
    }

/** The sentence the confirmation shows, as Rust words it for the chosen mode. */
fun vinDialogText(transport: VinTransport, method: VinMethod, requestId: UInt, responseId: UInt): String =
    when (transport) {
        VinTransport.ELM327 -> describeReadVin(method, requestId, responseId)
        VinTransport.J2534 -> describeReadVinJ2534(method, requestId, responseId, appLocaleTag())
    }

/**
 * The "Read VIN" method selector, ECU fields, button and result. Nothing is sent until the dialog's
 * "Send request" is pressed. The button is disabled while [enabled] is false or a shown field is invalid.
 */
@Composable
fun ReadVinSection(
    state: ReadVinUiState,
    enabled: Boolean,
    onRead: (transport: VinTransport, method: VinMethod, requestId: Int, responseId: Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    var transport by remember { mutableStateOf(VinTransport.ELM327) }
    var choice by remember { mutableStateOf(VinChoice.DID) }
    var requestText by remember { mutableStateOf("7E0") }
    var responseText by remember { mutableStateOf("7E8") }
    var confirming by remember { mutableStateOf(false) }

    val request = parsed { parseCanId11bit(requestText, "request ID").toInt() }
    val response = parsed { parseCanId11bit(responseText, "reply ID").toInt() }
    // The functional request names no ECU, so the IDs are neither shown nor checked.
    val requestId = if (choice.namesOneEcu) request.valueOrNull() else 0
    val responseId = if (choice.namesOneEcu) response.valueOrNull() else 0
    val valid = requestId != null && responseId != null

    Section(stringResource(R.string.read_vin_title), modifier, AdapterUse.READ_VIN) {
        Text(stringResource(R.string.read_vin_transport))
        for (option in VinTransport.entries) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selected = transport == option, onClick = { transport = option })
                Text(vinTransportLabel(option))
            }
        }
        Text(stringResource(R.string.read_vin_method))
        for (option in VinChoice.entries) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selected = choice == option, onClick = { choice = option })
                Text(vinChoiceLabel(option))
            }
        }
        if (choice.namesOneEcu) {
            IdField(stringResource(R.string.read_vin_request_id), requestText, request.errorOrNull()) { requestText = it }
            IdField(stringResource(R.string.read_vin_reply_id), responseText, response.errorOrNull()) { responseText = it }
        }
        Button(
            onClick = { confirming = true },
            enabled = enabled && valid && state != ReadVinUiState.Running,
        ) { Text(stringResource(R.string.read_vin_button)) }
        Text(
            stringResource(
                when (transport) {
                    VinTransport.ELM327 -> R.string.read_vin_notice
                    VinTransport.J2534 -> R.string.read_vin_notice_j2534
                },
            ),
        )
        when (state) {
            ReadVinUiState.Idle -> Unit
            ReadVinUiState.Running -> ResultMessage(stringResource(R.string.read_vin_button), stringResource(R.string.read_vin_running))
            is ReadVinUiState.NotRun -> ResultMessage(stringResource(R.string.read_vin_not_completed), state.message)
            is ReadVinUiState.Done -> ResultBox(stringResource(R.string.read_vin_result_title)) {
                state.lines.forEach { Text(it) }
            }
        }
    }

    if (confirming && requestId != null && responseId != null) {
        ConfirmSend(
            title = stringResource(R.string.read_vin_confirm_title),
            text = vinDialogText(transport, choice.method, requestId.toUInt(), responseId.toUInt()),
            confirmLabel = stringResource(R.string.read_vin_confirm_send),
            onConfirm = { onRead(transport, choice.method, requestId, responseId) },
            onDismiss = { confirming = false },
        )
    }
}

@Composable
private fun vinTransportLabel(transport: VinTransport): String =
    stringResource(
        when (transport) {
            VinTransport.ELM327 -> R.string.read_vin_transport_elm327
            VinTransport.J2534 -> R.string.read_vin_transport_j2534
        },
    )

@Composable
private fun vinChoiceLabel(choice: VinChoice): String =
    stringResource(
        when (choice) {
            VinChoice.DID -> R.string.read_vin_method_did
            VinChoice.OBD -> R.string.read_vin_method_obd
            VinChoice.FUNCTIONAL -> R.string.read_vin_method_functional
        },
    )
