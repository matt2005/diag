package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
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
import java.util.concurrent.TimeUnit

/** One command the user sent and the adapter's reply to it. */
data class TerminalEntry(val command: String, val reply: String)

/** The terminal's state. [history] is the last commands sent, newest last. */
data class TerminalUiState(
    val history: List<TerminalEntry> = emptyList(),
    val running: Boolean = false,
    val notRun: String? = null,
)

const val TERMINAL_NOTICE =
    "Sends the text exactly as typed, after you confirm each one. Bench only: a command can " +
        "transmit on the bus, so do not connect the adapter to a vehicle without authorization."

/** ELM327 command lines are short; the limit stops a paste becoming a flood of writes. */
private const val MAX_COMMAND_LENGTH = 64

/** How many commands the terminal keeps on screen. */
const val TERMINAL_HISTORY_LIMIT = 20

/** How long one command may take before the terminal stops waiting for the prompt. */
private const val TERMINAL_REPLY_TIMEOUT_MS = 5000L
private const val TERMINAL_POLL_MS = 200u

/**
 * Commands the terminal refuses. PROGV drives an OBD pin and VIF switches the adapter frontend;
 * both change hardware or mode, so they stay on their reviewed paths and are not typed here.
 */
private val REFUSED_COMMANDS = listOf("PROGV", "VIF")

/** Why [command] cannot be sent, or null if it can. */
fun terminalRefusal(command: String): String? {
    val text = command.trim()
    // The adapter removes spaces before it dispatches a command, so "AT PROGV" is "ATPROGV".
    // Match on the same squashed form, or a spaced command gets past the refusal list.
    val squashed = text.uppercase().filterNot { it.isWhitespace() }
    return when {
        text.isEmpty() -> "Type a command first."
        text.length > MAX_COMMAND_LENGTH -> "Commands are limited to $MAX_COMMAND_LENGTH characters."
        text.any { it.code !in 0x20..0x7E } -> "Use plain printable characters only."
        REFUSED_COMMANDS.any { squashed.startsWith(it) || squashed.removePrefix("AT").startsWith(it) } ->
            "Refused: the terminal does not send pin or frontend commands."
        else -> null
    }
}

/**
 * Writes [command] with a carriage return, then reads until the adapter's '>' prompt or the
 * timeout. Returns the reply lines with the prompt removed. The caller owns [pipe].
 */
fun sendTerminalCommand(pipe: BytePipe, command: String): String {
    pipe.write("${command.trim()}\r".toByteArray(Charsets.US_ASCII))
    val reply = StringBuilder()
    val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(TERMINAL_REPLY_TIMEOUT_MS)
    while (!reply.contains('>') && System.nanoTime() < deadline) {
        pipe.read(TERMINAL_POLL_MS)?.let { reply.append(String(it, Charsets.US_ASCII)) }
    }
    return reply.toString()
        .replace('>', ' ')
        .lines()
        .map { it.trim() }
        .filter { it.isNotEmpty() }
        .joinToString("\n")
}

/**
 * The direct terminal. Nothing is sent until the dialog's "Send" is pressed. The button is
 * disabled while [enabled] is false, a command is refused, or a send is already running.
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
            supportingText = if (showRefusal) ({ Text(refusal!!) }) else null,
            modifier = Modifier.fillMaxWidth(),
        )
        Button(
            onClick = { pending = commandText.trim() },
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
        AlertDialog(
            onDismissRequest = { pending = null },
            title = { Text("Send to adapter?") },
            text = { Text("Sends \"$command\" to the adapter.") },
            confirmButton = {
                TextButton(onClick = {
                    pending = null
                    onSend(command)
                }) { Text("Send") }
            },
            dismissButton = { TextButton(onClick = { pending = null }) { Text("Cancel") } },
        )
    }
}
