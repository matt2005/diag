package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Plain JVM tests of the J2534 read input rules; no native library is loaded. */
class J2534InputTest {
    @Test
    fun timeoutAcceptsOneToThirtyThousand() {
        assertEquals(1, parseTimeoutMs("1"))
        assertEquals(2000, parseTimeoutMs("2000"))
        assertEquals(30000, parseTimeoutMs("30000"))
    }

    @Test
    fun timeoutRejectsEverythingElse() {
        for (text in listOf("0", "30001", "", "abc", "-5")) {
            assertNull(text, parseTimeoutMs(text))
        }
    }

    @Test
    fun describeStatesTheSafetyFacts() {
        val text = describeJ2534Read(0x7E0, 0x7E8, 2000)
        for (needle in listOf("7E0", "7E8", "ELM327", "J2534")) {
            assertTrue(needle, text.contains(needle))
        }
        for (needle in listOf("listen-only", "read-only")) {
            assertTrue(needle, text.contains(needle, ignoreCase = true))
        }
    }
}
