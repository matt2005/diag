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
    "Sends read-only requests only, after you confirm each one: ATI, AT@1, ATRV, ATDP, ATDPN, " +
        "and OBD modes 01, 02, 03, 07, 09 and 0A. Other AT commands, mode 04 (clear DTCs), " +
        "mode 08 and UDS or KWP services are refused. Bench only: a request still transmits on " +
        "the bus, so do not connect the adapter to a vehicle without authorization."

/** ELM327 command lines are short; the limit stops a paste becoming a flood of writes. */
private const val MAX_COMMAND_LENGTH = 64

/** How many commands the terminal keeps on screen. */
const val TERMINAL_HISTORY_LIMIT = 20

/** How long one command may take before the terminal stops waiting for the prompt. */
private const val TERMINAL_REPLY_TIMEOUT_MS = 5000L
private const val TERMINAL_POLL_MS = 200u

/**
 * The only AT commands the terminal sends. Each one reads adapter state and changes nothing.
 * Every other AT command is refused: settings (ATE, ATH, ATS, ATSP, ATSH, ATCRA and the rest)
 * would change what a later scan sends or accepts, ATZ and ATD reset the adapter, and the
 * OpenDIAG extensions PROGV and VIF drive an OBD pin or switch the adapter frontend.
 */
private val ALLOWED_AT_QUERIES = setOf("ATI", "AT@1", "ATRV", "ATDP", "ATDPN")

/**
 * The OBD-II services the terminal sends: current data, freeze frame, stored, pending and
 * permanent DTCs, and vehicle information. All are reads. Mode 04 (clear DTCs), mode 08 (test
 * control) and every UDS or KWP service (0x10 and up) are refused.
 */
private val ALLOWED_OBD_SERVICES = setOf("01", "02", "03", "07", "09", "0A")

/** A CAN single frame carries at most 7 request bytes; anything longer is not one of these reads. */
private const val MAX_REQUEST_BYTES = 7

private val HEX_GROUP = Regex("([0-9A-F]{2})+")

/**
 * [command] as the terminal checks and sends it: trimmed, uppercase, and with each run of spaces
 * collapsed to one. The allow-list is matched on this form, and this form is what is written, so
 * what was checked is what reaches the adapter.
 */
fun normaliseTerminalCommand(command: String): String =
    command.trim().uppercase().split(Regex(" +")).joinToString(" ")

/**
 * Why [command] cannot be sent, or null if it can. The terminal sends only the read-only
 * requests in [ALLOWED_AT_QUERIES] and [ALLOWED_OBD_SERVICES]; anything else is refused.
 */
fun terminalRefusal(command: String): String? {
    val text = command.trim()
    if (text.isEmpty()) return "Type a command first."
    if (text.length > MAX_COMMAND_LENGTH) return "Commands are limited to $MAX_COMMAND_LENGTH characters."
    if (text.any { it.code !in 0x20..0x7E }) return "Use plain printable characters only."
    val tokens = normaliseTerminalCommand(text).split(' ')

    // The adapter removes spaces before it dispatches, so "AT PROGV 6 ..." reaches PROGV. The
    // check is therefore an exact match on the whole command, never a prefix test: "AT" plus one
    // query token, or the query as one token. Anything after the query is refused.
    if (tokens[0].startsWith("AT")) {
        val query = when {
            tokens.size == 1 -> tokens[0]
            tokens.size == 2 && tokens[0] == "AT" -> "AT" + tokens[1]
            else -> null
        }
        return if (query in ALLOWED_AT_QUERIES) {
            null
        } else {
            "Refused: the terminal sends only the AT queries ATI, AT@1, ATRV, ATDP and ATDPN."
        }
    }

    // An OBD request: whole hex bytes only, each space-separated group an even number of digits.
    if (!tokens.all { HEX_GROUP.matches(it) }) {
        return "Refused: type an AT query or an OBD request as whole hex bytes, for example 0100."
    }
    val hex = tokens.joinToString("")
    val service = hex.take(2)
    return when {
        service !in ALLOWED_OBD_SERVICES ->
            "Refused: service $service is not a read. Only modes 01, 02, 03, 07, 09 and 0A are sent."
        hex.length / 2 > MAX_REQUEST_BYTES -> "Requests are limited to $MAX_REQUEST_BYTES bytes."
        else -> null
    }
}

/**
 * Writes [command] in its normalised form with a carriage return, then reads until the adapter's
 * '>' prompt or the timeout. Returns the reply lines with the prompt removed. The caller owns
 * [pipe]. A command [terminalRefusal] refuses throws before anything is written.
 */
fun sendTerminalCommand(pipe: BytePipe, command: String): String {
    // Checked again here so no caller can reach the adapter with a command the screen refuses.
    terminalRefusal(command)?.let { throw IllegalArgumentException(it) }
    pipe.write("${normaliseTerminalCommand(command)}\r".toByteArray(Charsets.US_ASCII))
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
            supportingText = if (showRefusal) ({ Text(refusal!!) }) else null,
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
