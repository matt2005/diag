// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.io.BufferedWriter
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardOpenOption
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.DbcDatabase
import uniffi.opencardev_android.MonitorListener
import uniffi.opencardev_android.canMonitor
import uniffi.opencardev_ffi.MonitorEvidence
import uniffi.opencardev_ffi.MonitorLogFormat
import uniffi.opencardev_ffi.MonitorSettings
import uniffi.opencardev_ffi.describeMonitor
import uniffi.opencardev_ffi.monitorEvidenceLabel
import uniffi.opencardev_ffi.monitorLogFormatLabel
import uniffi.opencardev_ffi.monitorFormHint
import uniffi.opencardev_ffi.monitorLostNotice
import uniffi.opencardev_ffi.monitorProgressLine
import uniffi.opencardev_ffi.parseMonitorSettings

/** How many of the newest lines the screen keeps. The log file has every frame. */
const val MONITOR_SCREEN_LINES = 500

/** What the adapter is called in the log header: the phone only knows it opened the USB port. */
const val MONITOR_ADAPTER_LABEL = "OpenDIAG adapter over USB"

/** How often a running capture refreshes the screen, in milliseconds. */
const val MONITOR_REFRESH_MS = 250L

/** What a running capture shows: the newest lines and how many frames it has seen. */
data class MonitorSnapshot(val lines: List<String>, val frames: Int)

/** One CAN capture, kept apart from the scan, the adapter test and the other sections. */
sealed interface MonitorUiState {
    data object Idle : MonitorUiState

    /** [lines] are the newest screen lines so far, already worded in Rust; [frames] counts the frames seen. */
    data class Running(
        val settings: MonitorSettings,
        val lines: List<String> = emptyList(),
        val frames: Int = 0,
        val stopping: Boolean = false,
    ) : MonitorUiState

    /** [summary] is Rust's closing line; [logPath] is where the log was written, if it was. */
    data class Done(
        val lines: List<String>,
        val summary: String,
        val logPath: String?,
        val lost: Boolean = false,
    ) : MonitorUiState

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
    private val publish: (MonitorSnapshot) -> Unit,
    private val now: () -> Long = System::currentTimeMillis,
) : MonitorListener {
    @Volatile
    private var stopRequested = false
    @Volatile
    private var frames = 0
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
    }

    /** Rust reports the frame count after each frame, so the screen is refreshed here, with the count. */
    override fun progress(frames: UInt) {
        this.frames = frames.toInt()
        val time = now()
        if (time - lastPublished >= MONITOR_REFRESH_MS) {
            lastPublished = time
            publish(MonitorSnapshot(snapshot(), this.frames))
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
    dbc: DbcDatabase? = null,
): MonitorUiState {
    session.open()?.let { return MonitorUiState.NotRun(it) }
    try {
        return scanCall({ MonitorUiState.NotRun(it) }) {
            val outcome = canMonitor(pipe, settings, evidence, format, MONITOR_ADAPTER_LABEL, dbc, session)
            MonitorUiState.Done(session.snapshot(), outcome.summary, session.logPath, outcome.lost)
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
    modifier: Modifier = Modifier,
    dbcLine: String? = null,
) {
    var bitrateText by remember { mutableStateOf("") }
    var secondsText by remember { mutableStateOf("") }
    var framesText by remember { mutableStateOf("") }
    var evidence by remember { mutableStateOf(MonitorEvidence.NOT_STATED) }
    var format by remember { mutableStateOf(MonitorLogFormat.CANDUMP) }
    var confirming by remember { mutableStateOf(false) }

    // One Rust check of the three fields. Its sentence names the field it refuses, so it is shown
    // as it is, once, under the fields.
    val settings = parsed { parseMonitorSettings(bitrateText, secondsText, framesText, appLocaleTag()) }
    val refusal = settings.errorOrNull()
    val running = state is MonitorUiState.Running

    Section(stringResource(R.string.monitor_title), modifier, AdapterUse.CAN_MONITOR) {
        // Rust words which DBC file, if any, frames are decoded with. It is shown before the fields.
        dbcLine?.let { Text(it) }
        Text(monitorFormHint())
        IdField(stringResource(R.string.monitor_bit_rate), bitrateText, null) { bitrateText = it }
        IdField(stringResource(R.string.monitor_seconds), secondsText, null) { secondsText = it }
        IdField(stringResource(R.string.monitor_frames), framesText, null) { framesText = it }
        refusal?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        Text(stringResource(R.string.monitor_evidence_heading))
        for (choice in MonitorEvidence.entries) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selected = evidence == choice, onClick = { evidence = choice })
                Text(monitorEvidenceLabel(choice))
            }
        }
        Text(stringResource(R.string.monitor_log_format))
        for (choice in MonitorLogFormat.entries) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selected = format == choice, onClick = { format = choice })
                Text(monitorLogFormatLabel(choice))
            }
        }
        Button(
            onClick = { confirming = true },
            enabled = enabled && settings.valueOrNull() != null && !running,
        ) { Text(stringResource(R.string.monitor_start_button)) }
        Text(
            stringResource(R.string.monitor_notice),
        )
        when (state) {
            MonitorUiState.Idle -> Unit
            is MonitorUiState.Running -> ResultBox(stringResource(R.string.monitor_title)) {
                MonitorLines(state.lines)
            }
            is MonitorUiState.NotRun -> ResultMessage(stringResource(R.string.monitor_not_completed), state.message)
            is MonitorUiState.Done -> ResultBox(stringResource(R.string.monitor_title)) {
                // Rust words the banner; a capture that lost frames is never shown as a complete one.
                if (state.lost) Text(monitorLostNotice(), color = MaterialTheme.colorScheme.error)
                Text(state.summary)
                state.logPath?.let { Text(stringResource(R.string.monitor_log_path, it)) }
                MonitorLines(state.lines)
            }
        }
    }

    val checked = settings.valueOrNull()
    if (confirming && checked != null) {
        ConfirmSend(
            title = stringResource(R.string.monitor_confirm_title),
            text = describeMonitor(checked, appLocaleTag()),
            confirmLabel = stringResource(R.string.monitor_start_button),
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
    )
}

/**
 * The bar that stays on screen, whichever screen is open, while a capture runs: Rust's progress
 * line and the Stop button. Stop asks the capture to end at its next frame or quiet read.
 */
@Composable
fun MonitorRunBar(state: MonitorUiState.Running, onStop: () -> Unit, modifier: Modifier = Modifier) {
    Surface(modifier = modifier.fillMaxWidth(), tonalElevation = 3.dp) {
        Row(
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SECTION_GAP),
        ) {
            Text(
                if (state.stopping) stringResource(R.string.monitor_stopping) else monitorProgressLine(state.frames.toUInt(), state.settings),
                modifier = Modifier.weight(1f),
            )
            Button(onClick = onStop, enabled = !state.stopping) { Text(stringResource(R.string.monitor_stop_button)) }
        }
    }
}
