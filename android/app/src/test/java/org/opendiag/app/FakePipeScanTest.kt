// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.opencardev_android.ScanException
import uniffi.opencardev_android.elm327CurrentData
import uniffi.opencardev_ffi.EcuOutcome
import uniffi.opencardev_ffi.FfiException
import uniffi.opencardev_ffi.TransportReason
import uniffi.opencardev_ffi.supportedPidNumbers

/**
 * SIMULATED evidence. The ELM327 text is hand-written (see [RecordedElm327]), fed through
 * [QueuedBytePipe] into the real Rust core loaded from the host build of the library.
 * Nothing here touches an adapter, a device or an emulator.
 */
class FakePipeScanTest {
    private fun scanWith(source: RecordedElm327): ScanOutcome = runScan(QueuedBytePipe(source))

    @Test
    fun supportedPidListComesBackFromTwoEcus() {
        val source = RecordedElm327()
        val readings = elm327CurrentData(QueuedBytePipe(source), 0x00u)

        assertEquals(listOf(0x7E8, 0x7E9), readings.map { it.id.toInt() })
        val bitmaps = readings.map { (it.outcome as EcuOutcome.Data).bytes.map { b -> b.toInt() and 0xFF } }
        assertEquals(listOf(listOf(0xBE, 0x3E, 0xA8, 0x13), listOf(0x98, 0x18, 0x00, 0x01)), bitmaps)
        assertEquals(listOf("ATI", "ATE0", "ATH1", "ATS1", "ATAR", "ATSH7DF", "0100", "ATDPN"), source.written)
        assertTrue(0x0C.toByte() in supportedPidNumbers((readings[0].outcome as EcuOutcome.Data).bytes))
    }

    @Test
    fun scanListsPidsValuesAndPerEcuResults() {
        val report = (scanWith(RecordedElm327()) as ScanOutcome.Report).ecus
        assertEquals(listOf(0x7E8, 0x7E9), report.map { it.id })
        assertEquals(17, report[0].supportedPids.size)
        assertEquals(
            listOf(
                PidValue(0x05, "Coolant temperature", "50 °C"),
                PidValue(0x0C, "Engine speed", "1726 rpm"),
                PidValue(0x0D, "Vehicle speed", "60 km/h"),
            ),
            report[0].values,
        )
        assertEquals("750 rpm", report[1].values.single { it.pid == 0x0C }.text)
        assertTrue(report.all { it.failures.isEmpty() })
    }

    @Test
    fun anEcuRefusalStaysOnThatEcuAndShowsAsItsVariant() {
        val replies = RecordedElm327.DEMO_REPLIES + mapOf(
            "010C" to "010C\r7E8 04 41 0C 1A F8 \r7E9 03 7F 01 12 \r\r>",
        )
        val report = (scanWith(RecordedElm327(replies)) as ScanOutcome.Report).ecus
        assertTrue(report[0].failures.isEmpty())
        assertEquals(
            listOf(EcuFailure(0x0C, "ECU refused service 0x01 with response code 0x12 (sub-function not supported). Next: this ECU answered, so the connection works; it did not accept that request")),
            report[1].failures,
        )
    }

    @Test
    fun aLaterCallThatFailsKeepsWhatWasReadAndRecordsThePid() {
        // The whole 010C call fails on an adapter error line; the bitmap, 0105 and 010D stay.
        val replies = RecordedElm327.DEMO_REPLIES + mapOf("010C" to "010C\rCAN ERROR\r\r>")
        val source = RecordedElm327(replies)
        val report = (scanWith(source) as ScanOutcome.Report).ecus
        assertEquals(listOf(0x7E8, 0x7E9), report.map { it.id })
        assertEquals(17, report[0].supportedPids.size)
        assertEquals(listOf(0x05, 0x0D), report[0].values.map { it.pid })
        assertEquals(listOf(0x05, 0x0D), report[1].values.map { it.pid })
        for (ecu in report) {
            val failure = ecu.failures.single()
            assertEquals(0x0C, failure.pid)
            assertTrue(failure.failure, failure.failure.startsWith("the adapter reported CAN ERROR"))
        }
        assertTrue("010D" in source.written)
    }

    @Test
    fun aFailedFirstCallIsAWholeFailure() {
        val replies = RecordedElm327.SETUP + mapOf("0100" to "0100\rCAN ERROR\r\r>")
        val outcome = scanWith(RecordedElm327(replies))
        assertTrue(outcome.toString(), outcome is ScanOutcome.Failed)
    }

    @Test
    fun aPortThatIsNotAnElm327IsAWholeFailureAfterOneWrite() {
        // The first ATI line does not start with ELM327: nothing but ATI may reach the port.
        val replies = RecordedElm327.DEMO_REPLIES + mapOf("ATI" to "ATI\rSTN1110 v4.0\r\r>")
        val source = RecordedElm327(replies)
        val outcome = scanWith(source)
        assertEquals(
            ScanOutcome.Failed("protocol error: the port did not identify as an ELM327. Next: try again; if it repeats, record it with the debug log and report it"),
            outcome,
        )
        assertEquals(listOf("ATI"), source.written)
    }

    @Test
    fun aProtocolOtherThanCan11At500FailsTheScan() {
        // AUTO reached ISO 9141-2 (3); the ATDPN check refuses it, so the bitmap is not used.
        val replies = RecordedElm327.DEMO_REPLIES + mapOf(
            "ATDPN" to "ATDPN\rA3\r\r>",
            "ATDP" to "ATDP\rAUTO, ISO 9141-2\r\r>",
        )
        val outcome = scanWith(RecordedElm327(replies))
        val failure = (outcome as ScanOutcome.Failed).failure
        assertTrue(failure, failure.startsWith("adapter refused the request"))
    }

    @Test
    fun aSilentBusIsAnEmptyReportNotAnError() {
        // AUTO found no protocol, so ATDPN answers A0, which is not an error after NO DATA.
        val replies = RecordedElm327.SETUP + mapOf(
            "0100" to "0100\rSEARCHING...\rNO DATA\r\r>",
            "ATDPN" to "ATDPN\rA0\r\r>",
        )
        assertEquals(ScanOutcome.Report(emptyList()), scanWith(RecordedElm327(replies)))
    }

    @Test
    fun aDroppedRunOfBytesIsATransportFailureNotAPartialReply() {
        // Capacity 4 cannot hold a 7-byte chunk, so the queue drops it and counts it.
        val outcome = runScan(QueuedBytePipe(RecordedElm327(), capacityBytes = 4))
        assertEquals(ScanOutcome.Failed("transport failed (Other). Next: run Test adapter; if it fails again, unplug and replug the adapter"), outcome)
    }

    @Test
    fun theRawExceptionIsTheTransportVariantAfterADrop() {
        val pipe = QueuedBytePipe(RecordedElm327(), capacityBytes = 4)
        try {
            elm327CurrentData(pipe, 0x00u)
            throw AssertionError("expected a scan failure")
        } catch (e: ScanException.Failed) {
            val error = e.error
            assertTrue(error is FfiException.Transport && error.reason == TransportReason.OTHER)
        }
    }
}
