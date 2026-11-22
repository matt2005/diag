package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.opencardev_android.ScanException
import uniffi.opencardev_android.elm327CurrentData
import uniffi.opencardev_ffi.EcuOutcome
import uniffi.opencardev_ffi.FfiException
import uniffi.opencardev_ffi.TransportReason

/**
 * SIMULATED evidence. The ELM327 text is hand-written (see [RecordedElm327]), fed through
 * [QueuedBytePipe] into the real Rust core loaded from the host build of the library.
 * Nothing here touches an adapter, a device or an emulator.
 */
class FakePipeScanTest {
    @Test
    fun supportedPidListComesBackFromTwoEcus() {
        val source = RecordedElm327()
        val readings = elm327CurrentData(QueuedBytePipe(source), 0x00u)

        assertEquals(listOf(0x7E8, 0x7E9), readings.map { it.id.toInt() })
        val bitmaps = readings.map { (it.outcome as EcuOutcome.Data).bytes.map { b -> b.toInt() and 0xFF } }
        assertEquals(listOf(listOf(0xBE, 0x3E, 0xA8, 0x13), listOf(0x98, 0x18, 0x00, 0x01)), bitmaps)
        assertEquals(listOf("ATE0", "ATH1", "ATS1", "0100"), source.written)
        assertTrue(0x0C in supportedPids((readings[0].outcome as EcuOutcome.Data).bytes))
    }

    @Test
    fun scanListsPidsValuesAndPerEcuResults() {
        val report = (runScan(QueuedBytePipe(RecordedElm327())) as ScanOutcome.Report).ecus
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
        val report = (runScan(QueuedBytePipe(RecordedElm327(replies))) as ScanOutcome.Report).ecus
        assertTrue(report[0].failures.isEmpty())
        assertEquals(
            listOf(EcuFailure(0x0C, FailureView(FailureKind.NegativeResponse, "service 0x01, code 0x12"))),
            report[1].failures,
        )
    }

    @Test
    fun aSilentBusIsAnEmptyReportNotAnError() {
        val replies = RecordedElm327.SETUP + mapOf("0100" to "0100\rSEARCHING...\rNO DATA\r\r>")
        assertEquals(ScanOutcome.Report(emptyList()), runScan(QueuedBytePipe(RecordedElm327(replies))))
    }

    @Test
    fun aDroppedRunOfBytesIsATransportFailureNotAPartialReply() {
        // Capacity 4 cannot hold a 7-byte chunk, so the queue drops it and counts it.
        val outcome = runScan(QueuedBytePipe(RecordedElm327(), capacityBytes = 4))
        assertEquals(ScanOutcome.Failed(FailureView(FailureKind.Transport, "other")), outcome)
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
