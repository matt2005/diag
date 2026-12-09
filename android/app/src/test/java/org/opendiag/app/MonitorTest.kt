// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.io.File
import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_ffi.MonitorEvidence
import uniffi.opencardev_ffi.MonitorLogFormat
import uniffi.opencardev_ffi.adapterBusyLine
import uniffi.opencardev_ffi.adapterChipText
import uniffi.opencardev_ffi.MonitorSettings
import uniffi.opencardev_ffi.monitorLostNotice
import uniffi.opencardev_ffi.monitorProgressLine
import uniffi.opencardev_ffi.describeMonitor
import uniffi.opencardev_ffi.monitorFormHint
import uniffi.opencardev_ffi.monitorEvidenceLabel
import uniffi.opencardev_ffi.monitorLogExtension
import uniffi.opencardev_ffi.parseMonitorSettings

/**
 * SIMULATED evidence (JVM). The settings checks and the wording come from the real Rust core loaded
 * from the host build of the library; the pipe is a fake that records what Rust writes. Nothing
 * here touches an adapter, a device or an emulator.
 */
class MonitorTest {
    private fun tempFile(name: String): File {
        val dir = Files.createTempDirectory("opendiag-monitor").toFile()
        dir.deleteOnExit()
        return File(dir, name).also { it.deleteOnExit() }
    }

    @Test
    fun theFormIsCheckedAndWordedByRust() {
        val defaults = parseMonitorSettings("", "", "")
        assertEquals(MonitorSettings(500000u, 10u, 2000u), defaults)
        assertTrue(describeMonitor(defaults).contains("Listen-only"))
        assertTrue(describeMonitor(defaults).contains("Bench only"))

        val refused = parsed { parseMonitorSettings("400000", "", "") }
        assertEquals("bit rate takes 50000, 125000, 250000, 500000 or 1000000", refused.errorOrNull())
        assertEquals(
            "time limit takes whole seconds, 1 to 3600",
            parsed { parseMonitorSettings("", "3601", "") }.errorOrNull(),
        )
        // Seconds alone is a timed capture: the frame limit rises to its largest value.
        assertEquals(MonitorSettings(500000u, 30u, 100000u), parseMonitorSettings("", "30", ""))
        assertEquals(MonitorSettings(500000u, 30u, 500u), parseMonitorSettings("", "30", "500"))
        assertTrue(monitorFormHint().contains("timed capture"))
        assertEquals("not stated", monitorEvidenceLabel(MonitorEvidence.NOT_STATED))
        assertEquals("csv", monitorLogExtension(MonitorLogFormat.CSV))
    }

    @Test
    fun theProgressLineAndTheAdapterChipAreWordedByRust() {
        val settings = MonitorSettings(500000u, 30u, 100000u)
        assertEquals(
            "12 frames so far. It stops at 100000 frames or 30 seconds, or when you stop it.",
            monitorProgressLine(12u, settings),
        )
        assertEquals("Adapter connected", adapterChipText(true, null))
        assertEquals("No adapter connected", adapterChipText(false, null))
        assertEquals("Adapter busy: Scan", adapterChipText(true, "Scan"))
    }

    @Test
    fun theLostFramesBannerAndTheBusyLineAreWordedByRust() {
        assertTrue(monitorLostNotice().contains("not complete"))
        assertEquals(
            "Waiting: CAN monitor is using the adapter. It has one port, so one thing runs at a time.",
            adapterBusyLine("CAN monitor"),
        )
    }

    @Test
    fun theSessionKeepsOnlyTheNewestLinesAndTheLogKeepsEveryOne() {
        val file = tempFile("run.log")
        val published = mutableListOf<MonitorSnapshot>()
        var clock = 0L
        val session = MonitorSession(file, { published.add(it) }, { clock })
        assertNull(session.open())

        for (number in 1..(MONITOR_SCREEN_LINES + 20)) {
            clock += MONITOR_REFRESH_MS
            session.screenLine("screen $number")
            session.progress(number.toUInt())
            session.logLine("log $number")
        }
        session.close()

        val shown = session.snapshot()
        assertEquals(MONITOR_SCREEN_LINES, shown.size)
        assertEquals("screen 21", shown.first())
        assertEquals("screen ${MONITOR_SCREEN_LINES + 20}", shown.last())
        assertEquals(MONITOR_SCREEN_LINES + 20, file.readLines().size)
        assertEquals("log 1", file.readLines().first())
        assertEquals(file.absolutePath, session.logPath)
        // Each line was far enough apart in time to publish, and a snapshot is a copy that carries the
        // frame count Rust reported.
        assertEquals(MONITOR_SCREEN_LINES + 20, published.size)
        assertEquals(MONITOR_SCREEN_LINES + 20, published.last().frames)
    }

    @Test
    fun theScreenIsRefreshedAtMostOnceEveryRefreshInterval() {
        val published = mutableListOf<MonitorSnapshot>()
        var clock = 1_000L
        val session = MonitorSession(null, { published.add(it) }, { clock })
        for (number in 1..10) {
            session.screenLine("frame $number")
            session.progress(number.toUInt())
            clock += 10
        }
        assertEquals(1, published.size)
        clock += MONITOR_REFRESH_MS
        session.screenLine("frame 11")
        session.progress(11u)
        assertEquals(2, published.size)
        assertEquals(11, published.last().lines.size)
        assertEquals(11, published.last().frames)
    }

    @Test
    fun stopEndsTheCaptureAtTheNextQuestion() {
        val session = MonitorSession(null, {})
        assertTrue(session.keepGoing())
        session.stop()
        assertFalse(session.keepGoing())
    }

    @Test
    fun anExistingLogIsNeverOverwritten() {
        val file = tempFile("keep.log")
        file.writeText("the first capture\n")
        val session = MonitorSession(file, {})

        val why = session.open()

        assertNotNull(why)
        assertTrue(why!!, why.startsWith("cannot create the log file"))
        assertEquals("the first capture\n", file.readText())
        assertNull(session.logPath)
    }

    @Test
    fun aSilentAdapterIsATimeoutWordedByRustAndOnlyTheIdentityQueryIsWritten() {
        val written = mutableListOf<String>()
        val silent = object : BytePipe {
            override fun write(bytes: ByteArray) {
                written.add(String(bytes, Charsets.ISO_8859_1))
            }

            override fun read(timeoutMs: UInt): ByteArray? {
                Thread.sleep(minOf(timeoutMs.toLong(), 5L))
                return null
            }

            override fun takeDroppedBytes(): UInt = 0u
        }
        val file = tempFile("silent.log")
        val session = MonitorSession(file, {})

        val state = runMonitor(
            silent,
            MonitorSettings(500000u, 1u, 1u),
            MonitorEvidence.BENCH,
            MonitorLogFormat.CANDUMP,
            session,
        )

        assertEquals(MonitorUiState.NotRun("timed out waiting for a reply. Next: check the connection, then run Test adapter"), state)
        // The adapter never says it is an ELM327, so the mode switch is never written.
        assertEquals(listOf("ATI\r"), written)
        // The log was created and closed, with the header and the failure and no frames.
        val log = file.readLines()
        assertTrue(log.first().startsWith("# OpenCarDev-Diag CAN monitor log"))
        assertTrue(log.contains("# evidence: bench"))
        assertEquals("# capture failed: timed out waiting for a reply. Next: check the connection, then run Test adapter", log.last())
    }
}
