// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.opencardev_android.EcuAnswer
import uniffi.opencardev_android.TesterReply
import uniffi.opencardev_android.describeEcuAnswer
import uniffi.opencardev_android.describeFindSummary
import uniffi.opencardev_ffi.FfiException
import uniffi.opencardev_ffi.describeFailure
import uniffi.opencardev_ffi.RefusalReason
import uniffi.opencardev_ffi.TransportReason

/** JVM tests of what the scan screen shows. The host build of the Rust library is loaded. */
class ScanModelTest {
    /** The wording is tested in Rust (`opencardev-present`); this checks the app shows what Rust returns. */
    @Test
    fun aFailureIsShownAsRustWordsIt() {
        assertEquals(
            "ECU refused service 0x01 with response code 0x12",
            describeFailure(FfiException.NegativeResponse(1u, 0x12u)),
        )
        assertEquals("transport failed (RadioOff)", describeFailure(FfiException.Transport(TransportReason.RADIO_OFF)))
        assertEquals(
            "not authorized: ECU identity does not match the vehicle",
            describeFailure(FfiException.NotAuthorized(RefusalReason.IDENTITY_MISMATCH)),
        )
    }

    @Test
    fun aFindEcusCandidateThatFailedShowsItsFailureNotSilent() {
        assertEquals(
            "request 0x7E0: answered at response 0x7E8",
            describeEcuAnswer(EcuAnswer(0x7E0u, 0x7E8u, TesterReply.Answered, null)),
        )
        assertEquals("request 0x7E0: no reply", describeEcuAnswer(EcuAnswer(0x7E0u, 0x7E8u, TesterReply.Silent, null)))
        assertEquals(
            "request 0x7E1: not checked, timed out waiting for a reply",
            describeEcuAnswer(EcuAnswer(0x7E1u, 0x7E9u, TesterReply.Silent, FfiException.Timeout())),
        )
        assertEquals(
            "request 0x7E1: not checked, adapter refused the request (status 0x00): CAN ERROR",
            describeEcuAnswer(EcuAnswer(0x7E1u, 0x7E9u, TesterReply.Silent, FfiException.Adapter(0u, "CAN ERROR"))),
        )
    }

    @Test
    fun aFindEcusRefusalShowsItsCodeAndCountsAsAnswered() {
        val refused = EcuAnswer(0x7E0u, 0x7E8u, TesterReply.Refused(0x12u), null)
        assertEquals(
            "request 0x7E0: answered at response 0x7E8 with a negative response (code 0x12)",
            describeEcuAnswer(refused),
        )
        assertEquals(
            "request 0x7E1: reply on 0x7E9 was malformed (short positive response)",
            describeEcuAnswer(EcuAnswer(0x7E1u, 0x7E9u, TesterReply.Malformed("short positive response"), null)),
        )
        val silent = EcuAnswer(0x7E2u, 0x7EAu, TesterReply.Silent, null)
        assertEquals("1 of 2 ECUs answered.", describeFindSummary(listOf(refused, silent)))
    }
}
