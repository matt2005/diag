// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import java.io.BufferedWriter
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardOpenOption
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.MonitorListener
import uniffi.opencardev_android.canMonitor
import uniffi.opencardev_ffi.MonitorEvidence
import uniffi.opencardev_ffi.MonitorLogFormat
import uniffi.opencardev_ffi.MonitorSettings
import uniffi.opencardev_ffi.describeMonitor
import uniffi.opencardev_ffi.monitorEvidenceLabel
import uniffi.opencardev_ffi.monitorLogFormatLabel
import uniffi.opencardev_ffi.monitorFormHint
import uniffi.opencardev_ffi.parseMonitorSettings

/** How many of the newest lines the screen keeps. The log file has every frame. */
const val MONITOR_SCREEN_LINES = 500

/** What the adapter is called in the log header: the phone only knows it opened the USB port. */
const val MONITOR_ADAPTER_LABEL = "OpenDIAG adapter over USB"

/** How often a running capture refreshes the screen, in milliseconds. */
const val MONITOR_REFRESH_MS = 250L

/** One CAN capture, kept apart from the scan, the adapter test and the other sections. */
sealed interface MonitorUiState {
    data object Idle : MonitorUiState

    /** [lines] are the newest screen lines so far, already worded in Rust. */
    data class Running(val lines: List<String> = emptyList(), val stopping: Boolean = false) : MonitorUiState

    /** [summary] is Rust's closing line; [logPath] is where the log was written, if it was. */
    data class Done(val lines: List<String>, val summary: String, val logPath: String?) : MonitorUiState

    /** The capture did not complete: no adapter, or the adapter failed. Text is already mapped for display. */
    data class NotRun(val message: String) : MonitorUiState
}

/**
 * Where a capture's lines go: a bounded list for the screen and, when [logFile] is given, the log
 * file. Rust calls [screenLine], [logLine] and [keepGoing] from the scan worker thread; the main
 * thread calls [stop]. Rust words and aligns every line, and this class changes none of them.
 */
class MonitorSession(
    private val logFile: File?,
    private val publish: (List<String>) -> Unit,
    private val now: () -> Long = System::currentTimeMillis,
) : MonitorListener {
    @Volatile
    private var stopRequested = false
    private val lines = ArrayDeque<String>()
    private var writer: BufferedWriter? = null
    private var lastPublished = 0L

    /** The log file's path once it is open, for the result card. */
    val logPath: String? get() = if (writer != null) logFile?.absolutePath else null

    /** Asks the capture to end at the next frame or quiet read. Safe from any thread. */
    fun stop() {
        stopRequested = true
    }

    /** Opens the log file, if one was asked for. Returns why it could not, or null. */
    fun open(): String? {
        val file = logFile ?: return null
        return try {
            // CREATE_NEW: an existing log is never overwritten; a clash is refused.
            writer = Files.newBufferedWriter(
                file.toPath(),
                StandardOpenOption.CREATE_NEW,
                StandardOpenOption.WRITE,
            )
            null
        } catch (e: IOException) {
            "cannot create the log file ${file.absolutePath}: ${e.message}"
        }
    }

    override fun screenLine(line: String) {
        synchronized(lines) {
            lines.addLast(line)
            if (lines.size > MONITOR_SCREEN_LINES) lines.removeFirst()
        }
        val time = now()
        if (time - lastPublished >= MONITOR_REFRESH_MS) {
            lastPublished = time
            publish(snapshot())
        }
    }

    override fun logLine(line: String) {
        writer?.apply {
            write(line)
            newLine()
        }
    }

    override fun keepGoing(): Boolean = !stopRequested

    fun snapshot(): List<String> = synchronized(lines) { lines.toList() }

    /** Flushes and closes the log file. Call once the capture has ended. */
    fun close() {
        try {
            writer?.close()
        } catch (_: IOException) {
            // The capture is over; a failed close leaves the lines already flushed.
        }
    }
}

/**
 * Runs one capture over the pipe (the Rust `can_monitor`) and returns its end state. Blocks until
 * a limit is reached or [session] is stopped, so call it only from the scan worker thread (OD-A7).
 * Failures use the same mapping and text as the adapter test.
 */
fun runMonitor(
    pipe: BytePipe,
    settings: MonitorSettings,
    evidence: MonitorEvidence,
    format: MonitorLogFormat,
    session: MonitorSession,
): MonitorUiState {
    session.open()?.let { return MonitorUiState.NotRun(it) }
    try {
        return scanCall({ MonitorUiState.NotRun(it) }) {
            val outcome = canMonitor(pipe, settings, evidence, format, MONITOR_ADAPTER_LABEL, session)
            MonitorUiState.Done(session.snapshot(), outcome.summary, session.logPath)
        }
    } finally {
        session.close()
    }
}

/**
 * The "CAN monitor" fields, buttons and result. Nothing is started until the dialog's "Start
 * capture" is pressed. Listen-only: the adapter receives frames and never transmits. The start
 * button is disabled while [enabled] is false or a field is refused.
 */
@Composable
fun MonitorSection(
    state: MonitorUiState,
    enabled: Boolean,
    onStart: (MonitorSettings, MonitorEvidence, MonitorLogFormat) -> Unit,
    onStop: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var bitrateText by remember { mutableStateOf("") }
    var secondsText by remember { mutableStateOf("") }
    var framesText by remember { mutableStateOf("") }
    var evidence by remember { mutableStateOf(MonitorEvidence.NOT_STATED) }
    var format by remember { mutableStateOf(MonitorLogFormat.CANDUMP) }
    var confirming by remember { mutableStateOf(false) }

    // One Rust check of the three fields. Its sentence names the field it refuses, so it is shown
    // as it is, once, under the fields.
    val settings = parsed { parseMonitorSettings(bitrateText, secondsText, framesText) }
    val refusal = settings.errorOrNull()
    val running = state is MonitorUiState.Running

    Column(modifier = modifier) {
        Text("CAN monitor", style = MaterialTheme.typography.titleMedium)
        Text(monitorFormHint(), modifier = Modifier.padding(top = 4.dp))
        IdField("Bit rate (empty: default)", bitrateText, null) { bitrateText = it }
        IdField("Seconds (empty: default)", secondsText, null) { secondsText = it }
        IdField("Frames (empty: default)", framesText, null) { framesText = it }
        refusal?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(top = 4.dp)) }
        Text("This capture is", modifier = Modifier.padding(top = 8.dp))
        for (choice in MonitorEvidence.entries) {
            Row {
                RadioButton(selected = evidence == choice, onClick = { evidence = choice })
                Text(monitorEvidenceLabel(choice), modifier = Modifier.padding(top = 12.dp))
            }
        }
        Text("Log format", modifier = Modifier.padding(top = 8.dp))
        for (choice in MonitorLogFormat.entries) {
            Row {
                RadioButton(selected = format == choice, onClick = { format = choice })
                Text(monitorLogFormatLabel(choice), modifier = Modifier.padding(top = 12.dp))
            }
        }
        Button(
            onClick = { confirming = true },
            enabled = enabled && settings.valueOrNull() != null && !running,
            modifier = Modifier.padding(top = 8.dp),
        ) { Text("Start capture") }
        if (running) {
            Button(
                onClick = onStop,
                enabled = (state as? MonitorUiState.Running)?.stopping == false,
                modifier = Modifier.padding(top = 8.dp),
            ) { Text("Stop capture") }
        }
        Text(
            "Listen-only: the adapter receives frames and never transmits. You confirm before it starts.",
            modifier = Modifier.padding(top = 8.dp),
        )
        when (state) {
            MonitorUiState.Idle -> Unit
            is MonitorUiState.Running -> ResultBox("CAN monitor") {
                Text(if (state.stopping) "Stopping..." else "Listening...")
                MonitorLines(state.lines)
            }
            is MonitorUiState.NotRun -> ResultMessage("CAN monitor did not complete", state.message)
            is MonitorUiState.Done -> ResultBox("CAN monitor") {
                Text(state.summary)
                state.logPath?.let { Text("Log: $it") }
                MonitorLines(state.lines)
            }
        }
    }

    val checked = settings.valueOrNull()
    if (confirming && checked != null) {
        ConfirmSend(
            title = "Start capture?",
            text = describeMonitor(checked),
            confirmLabel = "Start capture",
            onConfirm = { onStart(checked, evidence, format) },
            onDismiss = { confirming = false },
        )
    }
}

@Composable
private fun MonitorLines(lines: List<String>) {
    Text(
        lines.joinToString("\n"),
        fontFamily = FontFamily.Monospace,
        style = MaterialTheme.typography.bodySmall,
        modifier = Modifier.padding(top = 8.dp),
    )
}
