package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Plain JVM tests of the Find ECUs input rules; no native library is loaded. */
class FindEcusInputTest {
    private fun pairs(count: Int, separator: String): String =
        (0 until count).joinToString(separator) { "%03X:%03X".format(0x700 + it, 0x708 + it) }

    @Test
    fun onePairIsAccepted() {
        assertEquals(listOf(EcuPair(0x7E0, 0x7E8)), parseEcuPairs("7E0:7E8"))
    }

    @Test
    fun severalPairsWithCommasAndNewLines() {
        val expected = listOf(EcuPair(0x7E0, 0x7E8), EcuPair(0x7E1, 0x7E9), EcuPair(0x7E2, 0x7EA))
        assertEquals(expected, parseEcuPairs("7E0:7E8, 7E1:7E9,7E2:7EA"))
        assertEquals(expected, parseEcuPairs("7E0:7E8\n7E1:7E9\r\n7E2:7EA\n"))
        assertEquals(expected, parseEcuPairs("7E0:7E8,\n7E1:7E9\n7E2:7EA"))
    }

    @Test
    fun prefixAndCaseAreAccepted() {
        assertEquals(listOf(EcuPair(0x7E0, 0x7E8)), parseEcuPairs("0x7e0:0X7E8"))
    }

    @Test
    fun thirtyTwoPairsAcceptedAndThirtyThreeRefused() {
        assertEquals(32, parseEcuPairs(pairs(32, ","))?.size)
        assertNull(parseEcuPairs(pairs(33, ",")))
    }

    @Test
    fun emptyInputIsRefused() {
        for (text in listOf("", " ", "\n", ",")) assertNull(text, parseEcuPairs(text))
    }

    @Test
    fun malformedPairsAreRefused() {
        for (text in listOf("7E0", "7E07E8", "7E0:", ":7E8", "7E0:7E8:7E9", "7E0:7E8,7E1", "7E0:XYZ", "7E0 7E8")) {
            assertNull(text, parseEcuPairs(text))
        }
    }

    @Test
    fun idAboveSevenFFIsRefused() {
        assertNull(parseEcuPairs("800:7E8"))
        assertNull(parseEcuPairs("7E0:800"))
        assertNull(parseEcuPairs("7E0:7E8,1FFFFFFF:7E9"))
    }

    @Test
    fun descriptionStatesTheReadOnlyTesterPresentCheck() {
        val text = describeFindEcus(listOf(EcuPair(0x7E0, 0x7E8), EcuPair(0x18, 0x19)))
        for (part in listOf("TesterPresent", "3E 00", "read-only", "7E0", "7E8", "018", "019", "AUTO", "transmits")) {
            assertTrue(part, part.lowercase() in text.lowercase())
        }
        // The protocol search and the request both use the bus, so no "nothing is written" claim.
        assertTrue(text, "nothing" !in text.lowercase())
        assertNotNull(text)
    }
}
