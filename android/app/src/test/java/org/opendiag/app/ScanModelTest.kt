package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.opencardev_android.EcuAnswer
import uniffi.opencardev_ffi.FfiException
import uniffi.opencardev_ffi.RefusalReason
import uniffi.opencardev_ffi.TransportReason

/** Plain JVM tests of the mapping the scan screen uses; no native library is loaded. */
class ScanModelTest {
    @Test
    fun everyFfiErrorVariantMapsToItsOwnKind() {
        val cases = listOf(
            FfiException.Transport(TransportReason.RADIO_OFF) to FailureKind.Transport,
            FfiException.Unsupported("x") to FailureKind.Unsupported,
            FfiException.Adapter(7u, "d") to FailureKind.Adapter,
            FfiException.InvalidArgument("x") to FailureKind.InvalidArgument,
            FfiException.Protocol("x") to FailureKind.Protocol,
            FfiException.NegativeResponse(1u, 0x12u) to FailureKind.NegativeResponse,
            FfiException.Timeout() to FailureKind.Timeout,
            FfiException.NotAuthorized(RefusalReason.IDENTITY_UNKNOWN) to FailureKind.NotAuthorized,
            FfiException.SessionClosed() to FailureKind.SessionClosed,
        )
        assertEquals(FailureKind.entries.toSet(), cases.map { it.second }.toSet())
        for ((error, kind) in cases) assertEquals(kind, describeFailure(error).kind)
    }

    @Test
    fun theKindIsNotTakenFromMessageText() {
        // A Protocol error whose text names another variant is still Protocol.
        assertEquals(FailureKind.Protocol, describeFailure(FfiException.Protocol("Timeout")).kind)
    }

    @Test
    fun variantFieldsAreShownAsDetail() {
        assertEquals("service 0x01, code 0x12", describeFailure(FfiException.NegativeResponse(1u, 0x12u)).detail)
        assertEquals("radio off", describeFailure(FfiException.Transport(TransportReason.RADIO_OFF)).detail)
        assertEquals("?", describeFailure(FfiException.Adapter(0u, "?")).detail)
        assertEquals("code 7: bus busy", describeFailure(FfiException.Adapter(7u, "bus busy")).detail)
        assertEquals(
            "identity mismatch",
            describeFailure(FfiException.NotAuthorized(RefusalReason.IDENTITY_MISMATCH)).detail,
        )
    }

    @Test
    fun everyKindHasADistinctTitle() {
        val titles = FailureKind.entries.map(::failureTitle)
        assertEquals(titles.size, titles.toSet().size)
        assertTrue(titles.none { it.isBlank() })
    }

    @Test
    fun aFindEcusCandidateThatFailedShowsItsFailureNotSilent() {
        assertEquals("answered", findEcusStatus(EcuAnswer(0x7E0u, 0x7E8u, true, null)))
        assertEquals("silent", findEcusStatus(EcuAnswer(0x7E0u, 0x7E8u, false, null)))
        assertEquals(
            "not checked, No reply in time",
            findEcusStatus(EcuAnswer(0x7E1u, 0x7E9u, false, FfiException.Timeout())),
        )
        assertEquals(
            "not checked, Adapter error: CAN ERROR",
            findEcusStatus(EcuAnswer(0x7E1u, 0x7E9u, false, FfiException.Adapter(0u, "CAN ERROR"))),
        )
    }

    @Test
    fun supportedPidBitmapIsDecodedMostSignificantBitFirst() {
        val pids = supportedPids(byteArrayOf(0xBE.toByte(), 0x3E, 0xA8.toByte(), 0x13))
        assertEquals(
            listOf(0x01, 0x03, 0x04, 0x05, 0x06, 0x07, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x11, 0x13, 0x15, 0x1C, 0x1F, 0x20),
            pids,
        )
    }
}
