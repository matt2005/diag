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
import uniffi.opencardev_android.elm327TerminalCommand
import uniffi.opencardev_android.elm327TerminalRefusal
import uniffi.opencardev_ffi.describeTerminalSend
import uniffi.opencardev_ffi.normaliseTerminalCommand
import uniffi.opencardev_ffi.terminalNotice
import uniffi.opencardev_ffi.terminalReplyText

/** One command the user sent and the adapter's reply to it. */
data class TerminalEntry(val command: String, val reply: String)

/** The terminal's state. [history] is the last commands sent, newest last. */
data class TerminalUiState(
    val history: List<TerminalEntry> = emptyList(),
    val running: Boolean = false,
    val notRun: String? = null,
)

/** How many commands the terminal keeps on screen. */
const val TERMINAL_HISTORY_LIMIT = 20

/**
 * Why [command] cannot be sent, or null if it can. The read-only allow-list is the Rust one
 * (`elm327_terminal_refusal`), shared with the desktop transport; this side keeps no copy.
 */
fun terminalRefusal(command: String): String? = elm327TerminalRefusal(command)

/**
 * Sends [command] through the Rust link (`elm327_terminal_command`) and returns the reply lines.
 * The link checks the command against the shared allow-list, runs the `ATI` identity check and,
 * for a bus request, the setup, the functional header and the `ATDPN` protocol check, so nothing
 * here writes to [pipe] itself. The caller owns [pipe]. A command [terminalRefusal] refuses throws
 * before the pipe is touched.
 */
fun sendTerminalCommand(pipe: BytePipe, command: String): String {
    // Checked here for the exception type; the Rust entry point checks again and cannot send a
    // command the list refuses.
    terminalRefusal(command)?.let { throw IllegalArgumentException(it) }
    return elm327TerminalCommand(pipe, command)
}

/**
 * The read-only terminal. It sends only what [terminalRefusal] allows, and nothing is sent until
 * the dialog's "Send" is pressed. The button is disabled while [enabled] is false, a command is
 * refused, or a send is already running.
 */
@Composable
fun TerminalSection(
    state: TerminalUiState,
    enabled: Boolean,
    onSend: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    var commandText by remember { mutableStateOf("") }
    var pending by remember { mutableStateOf<String?>(null) }

    val refusal = terminalRefusal(commandText)
    val showRefusal = refusal != null && commandText.isNotEmpty()

    Section(stringResource(R.string.terminal_title), modifier, AdapterUse.TERMINAL) {
        OutlinedTextField(
            value = commandText,
            onValueChange = { commandText = it },
            label = { Text(stringResource(R.string.terminal_command)) },
            singleLine = true,
            isError = showRefusal,
            supportingText = if (showRefusal) ({ Text(refusal) }) else null,
            modifier = Modifier.fillMaxWidth(),
        )
        Button(
            onClick = { pending = normaliseTerminalCommand(commandText) },
            enabled = enabled && refusal == null && !state.running,
        ) { Text(stringResource(R.string.terminal_send_button)) }
        Text(terminalNotice())
        when {
            state.running -> ResultMessage(stringResource(R.string.terminal_title), stringResource(R.string.terminal_sending))
            state.notRun != null -> ResultMessage(stringResource(R.string.terminal_not_completed), state.notRun)
        }
        if (state.history.isNotEmpty()) {
            ResultBox(stringResource(R.string.terminal_output)) {
                state.history.forEach { entry ->
                    Text(stringResource(R.string.terminal_echo, entry.command))
                    Text(terminalReplyText(entry.reply))
                }
            }
        }
    }

    pending?.let { command ->
        ConfirmSend(
            title = stringResource(R.string.terminal_confirm_title),
            text = describeTerminalSend(command),
            confirmLabel = stringResource(R.string.terminal_confirm_send),
            onConfirm = { onSend(command) },
            onDismiss = { pending = null },
        )
    }
}
