// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import android.hardware.usb.UsbDevice
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.Modifier
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
import uniffi.opencardev_android.ConsoleListener
import uniffi.opencardev_android.consoleCapture
import uniffi.opencardev_ffi.MonitorEvidence
import uniffi.opencardev_ffi.debugLogFileName
import uniffi.opencardev_ffi.debugLogNotice
import uniffi.opencardev_ffi.debugLogStartedLine

/** What the app says the adapter's console is, for the log header. The core words the rest. */
const val DEBUG_LOG_ADAPTER = "OpenDIAG adapter console over USB"

/** Where the console is, in the started line. Android has no port name; the console is USB interface 2. */
const val DEBUG_LOG_SOURCE = "USB interface 2"

/** Where the debug log is, as the switch shows it. Every sentence is worded in Rust. */
sealed interface DebugLogUiState {
    data object Off : DebugLogUiState

    /** The console is being opened. */
    data object Starting : DebugLogUiState

    /** Recording: [line] is the started line from Rust. */
    data class On(val line: String) : DebugLogUiState

    /** Ended: [summary] is the closing line from Rust, or the reason it could not start. */
    data class Ended(val summary: String) : DebugLogUiState
}

/**
 * The debug log: records the adapter's console (its second USB serial port) to a new file from the
 * switch going on to it going off. The capture, the cleaning and timing of the lines, the header
 * and the summary are the shared Rust (`console_capture`); this opens the port, owns the file and
 * the thread, and nothing more. The only writes it allows are the trace switches the Rust capture sends.
 *
 * It runs on a thread of its own and never uses the scan worker, so it records beside whatever
 * holds the adapter's data port. [deliver] hands a callback to the main thread.
 */
class DebugLogger(
    private val connector: UsbAdapterConnector,
    private val directory: File,
    private val deliver: (() -> Unit) -> Unit,
) {
    private val stopRequested = AtomicBoolean(false)

    @Volatile
    private var running = false

    /** Whether a log is recording. Main thread. */
    val recording: Boolean get() = running

    /**
     * Starts recording from [device]. [onStarted] gets the started line, or the reason it could not
     * start; [onEnded] gets the closing line when the log ends, whether stopped or the port was lost.
     * Both run on the main thread.
     */
    fun start(
        device: UsbDevice,
        onStarted: (Result<String>) -> Unit,
        onEnded: (String) -> Unit,
        reason: (Throwable) -> String,
    ) {
        if (running) return
        running = true
        stopRequested.set(false)
        Thread({ run(device, onStarted, onEnded, reason) }, "opendiag-debug-log")
            .apply { isDaemon = true }
            .start()
    }

    /** Asks the capture to end; it does within a read or two, then reports through `onEnded`. */
    fun stop() {
        stopRequested.set(true)
    }

    private fun run(
        device: UsbDevice,
        onStarted: (Result<String>) -> Unit,
        onEnded: (String) -> Unit,
        reason: (Throwable) -> String,
    ) {
        var failed: Throwable? = null
        var summary: String? = null
        var started = false
        try {
            val pipe = connector.openConsole(device)
            val file = File(directory, debugLogFileName((System.currentTimeMillis() / 1000L).toULong()))
            // An existing log is never overwritten.
            if (!file.createNewFile()) throw IllegalStateException("${file.name} already exists")
            file.bufferedWriter().use { writer ->
                started = true
                deliver { onStarted(Result.success(debugLogStartedLine(file.path, DEBUG_LOG_SOURCE))) }
                val listener = object : ConsoleListener {
                    override fun logLine(line: String) {
                        writer.write(line)
                        writer.newLine()
                    }

                    override fun keepGoing(): Boolean = !stopRequested.get()
                }
                summary = consoleCapture(pipe, DEBUG_LOG_ADAPTER, MonitorEvidence.NOT_STATED, listener).summary
            }
        } catch (t: Throwable) {
            failed = t
        } finally {
            connector.closeConsole()
            running = false
        }
        val problem = failed
        if (problem != null && !started) {
            // It never started: the switch goes back off with the reason.
            deliver { onStarted(Result.failure(problem)) }
        } else if (problem != null) {
            deliver { onEnded(reason(problem)) }
        } else {
            deliver { onEnded(summary ?: "") }
        }
    }
}

/**
 * The debug log switch and what it says. [enabled] is false while no adapter is attached. The
 * sentence beside the switch is the one Rust words, so every frontend says the same.
 */
@Composable
fun DebugLogSection(
    state: DebugLogUiState,
    enabled: Boolean,
    onChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    Section(stringResource(R.string.debug_log_title), modifier) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SECTION_GAP),
        ) {
            Switch(
                checked = state is DebugLogUiState.On || state == DebugLogUiState.Starting,
                onCheckedChange = onChange,
                // Off needs an attached adapter; once recording it can always be switched off, and
                // while the console opens it waits.
                enabled = (enabled && state != DebugLogUiState.Starting) || state is DebugLogUiState.On,
            )
            Text(stringResource(R.string.debug_log_switch))
        }
        Text(debugLogNotice())
        when (state) {
            DebugLogUiState.Off -> Unit
            DebugLogUiState.Starting -> ResultMessage(stringResource(R.string.debug_log_title), stringResource(R.string.debug_log_opening))
            is DebugLogUiState.On -> ResultMessage(stringResource(R.string.debug_log_title), state.line)
            is DebugLogUiState.Ended -> ResultMessage(stringResource(R.string.debug_log_ended), state.summary)
        }
    }
}
