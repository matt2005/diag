package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Plain JVM tests of the Read data identifier input rules; no native library is loaded. */
class ReadDidInputTest {
    @Test
    fun canIdAcceptsThreeHexDigitsWithOrWithoutPrefix() {
        assertEquals(0x7E0, parseCanId("7E0"))
        assertEquals(0x7E0, parseCanId("0x7e0"))
        assertEquals(0x7E0, parseCanId("7e0"))
        assertEquals(0x000, parseCanId("000"))
        assertEquals(0x7FF, parseCanId("7FF"))
    }

    @Test
    fun canIdRejectsEverythingElse() {
        for (text in listOf("", "800", "7EG", "1FFFFFFF", "7E00", "7E", "0x", " ")) {
            assertNull(text, parseCanId(text))
        }
    }

    @Test
    fun didAcceptsOneToFourHexDigits() {
        assertEquals(0xF190, parseDid("F190"))
        assertEquals(0xF190, parseDid("0xf190"))
        assertEquals(0, parseDid("0"))
        assertEquals(0xFFFF, parseDid("FFFF"))
    }

    @Test
    fun didRejectsEverythingElse() {
        for (text in listOf("", "10000", "XYZ", "0x")) assertNull(text, parseDid(text))
    }

    @Test
    fun requestDescriptionNamesTheServiceDidAndIds() {
        val text = describeRequest(0x7E0, 0x7E8, 0xF190)
        for (part in listOf("0x22", "F190", "7E0", "7E8", "Read-only", "AUTO", "transmits")) assertTrue(part, part in text)
        // The protocol search and the request both use the bus, so no "nothing is written" claim.
        assertTrue(text, "nothing" !in text.lowercase())
    }

    @Test
    fun resultFormatting() {
        assertEquals("41 42 00", hexBytes(byteArrayOf(0x41, 0x42, 0)))
        assertEquals("AB", printableAscii("AB".toByteArray()))
        assertNull(printableAscii(byteArrayOf(0x41, 0x0A)))
        assertNull(printableAscii(byteArrayOf(0x80.toByte())))
    }
}
