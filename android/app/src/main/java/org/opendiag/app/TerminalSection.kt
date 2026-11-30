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
import androidx.compose.ui.unit.dp
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.elm327TerminalCommand
import uniffi.opencardev_android.elm327TerminalRefusal

/** One command the user sent and the adapter's reply to it. */
data class TerminalEntry(val command: String, val reply: String)

/** The terminal's state. [history] is the last commands sent, newest last. */
data class TerminalUiState(
    val history: List<TerminalEntry> = emptyList(),
    val running: Boolean = false,
    val notRun: String? = null,
)

const val TERMINAL_NOTICE =
    "Sends read-only requests only, after you confirm each one: ATI, AT@1, ATRV, ATDP, ATDPN, " +
        "OBD modes 01, 02, 03, 07, 09 and 0A, UDS read by identifier (22), DTC read (19) and " +
        "tester present (3E 00). Other AT commands, mode 04 (clear DTCs), mode 08, session " +
        "changes (10) and every write or reset service are refused. Bench only: a request " +
        "still transmits on the bus, so do not connect the adapter to a vehicle without " +
        "authorization."

/** How many commands the terminal keeps on screen. */
const val TERMINAL_HISTORY_LIMIT = 20

/**
 * [command] as the terminal confirms it: trimmed, uppercase, and with each run of spaces
 * collapsed to one. Display only: what is checked and written is decided by the Rust core.
 */
fun normaliseTerminalCommand(command: String): String =
    command.trim().uppercase().split(Regex(" +")).joinToString(" ")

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

    Column(modifier = modifier) {
        Text("Terminal", style = MaterialTheme.typography.titleMedium)
        OutlinedTextField(
            value = commandText,
            onValueChange = { commandText = it },
            label = { Text("Command") },
            singleLine = true,
            isError = showRefusal,
            supportingText = if (showRefusal) ({ Text(refusal) }) else null,
            modifier = Modifier.fillMaxWidth(),
        )
        Button(
            onClick = { pending = normaliseTerminalCommand(commandText) },
            enabled = enabled && refusal == null && !state.running,
            modifier = Modifier.padding(top = 8.dp),
        ) { Text("Send") }
        Text(TERMINAL_NOTICE, modifier = Modifier.padding(top = 8.dp))
        when {
            state.running -> ResultMessage("Terminal", "Sending...")
            state.notRun != null -> ResultMessage("Terminal did not complete", state.notRun)
        }
        if (state.history.isNotEmpty()) {
            ResultBox("Terminal output") {
                state.history.forEach { entry ->
                    Text("> ${entry.command}")
                    Text(entry.reply.ifEmpty { "(no reply)" })
                }
            }
        }
    }

    pending?.let { command ->
        ConfirmSend(
            title = "Send to adapter?",
            text = "Sends \"$command\" to the adapter.",
            confirmLabel = "Send",
            onConfirm = { onSend(command) },
            onDismiss = { pending = null },
        )
    }
}
