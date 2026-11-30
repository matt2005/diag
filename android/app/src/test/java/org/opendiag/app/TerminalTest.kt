package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * SIMULATED. The adapter is [RecordedElm327] with hand-written text, not a device. These tests
 * check what the terminal writes and how it reads the reply; nothing touches an adapter.
 */
class TerminalTest {
    @Test
    fun eachAllowedAtQueryIsAccepted() {
        listOf("ATI", "AT@1", "ATRV", "ATDP", "ATDPN").forEach { assertNull(it, terminalRefusal(it)) }
    }

    @Test
    fun allowedAtQueriesAreAcceptedSpacedAndInAnyCase() {
        assertNull(terminalRefusal("AT I"))
        assertNull(terminalRefusal("  at  rv  "))
        assertNull(terminalRefusal("atdpn"))
        assertNull(terminalRefusal("AT @1"))
    }

    @Test
    fun eachAllowedObdModeIsAccepted() {
        listOf("0100", "020C00", "03", "07", "0902", "0A").forEach { assertNull(it, terminalRefusal(it)) }
    }

    @Test
    fun allowedObdModesAreAcceptedSpacedAndUnspaced() {
        assertNull(terminalRefusal("01 00"))
        assertNull(terminalRefusal("  01   0C  "))
        assertNull(terminalRefusal("09 02"))
        assertNull(terminalRefusal("0a"))
        assertNull(terminalRefusal("01 000C0D"))
    }

    @Test
    fun spacedPinAndFrontendCommandsAreRefused() {
        // The adapter drops the spaces, so these reach the same commands as the unspaced forms.
        assertNotNull(terminalRefusal("AT PROGV 6 00002EE0"))
        assertNotNull(terminalRefusal("AT VIF PASSTHRU"))
        assertNotNull(terminalRefusal("AT  VIF  PASSTHRU"))
        assertNotNull(terminalRefusal("at progv 3 1"))
        assertNotNull(terminalRefusal("A T PROGV 3 1"))
    }

    @Test
    fun pinAndFrontendCommandsAreRefusedWhetherOrNotTheAtPrefixIsTyped() {
        assertNotNull(terminalRefusal("PROGV 3 1"))
        assertNotNull(terminalRefusal("ATPROGV 3 1"))
        assertNotNull(terminalRefusal("progv 3 1"))
        assertNotNull(terminalRefusal("VIF PASSTHRU"))
        assertNotNull(terminalRefusal("ATVIF SLCAN"))
    }

    @Test
    fun atSettingsAndResetsAreRefused() {
        listOf("ATSH7E0", "AT SH 7E0", "ATCRA7E9", "ATZ", "ATSP6", "AT SP 0", "ATE0", "ATH1", "ATS0", "ATD")
            .forEach { assertNotNull(it, terminalRefusal(it)) }
    }

    @Test
    fun anAllowedQueryWithAnythingAfterItIsRefused() {
        assertNotNull(terminalRefusal("ATI 1"))
        assertNotNull(terminalRefusal("ATDPN0"))
        assertNotNull(terminalRefusal("AT DP N"))
        assertNotNull(terminalRefusal("ATRVX"))
    }

    @Test
    fun writeResetAndUdsServicesAreRefused() {
        listOf(
            "04", "08", "1101", "10 02", "2EF19001", "31010203", "2701", "3400", "3500", "3600", "3700",
            "22F190", "3E00", "14FFFFFF", "85", "00", "0B", "FF",
        ).forEach { assertNotNull(it, terminalRefusal(it)) }
    }

    @Test
    fun malformedHexIsRefused() {
        assertNotNull(terminalRefusal("010"))
        assertNotNull(terminalRefusal("0100 1"))
        assertNotNull(terminalRefusal("0 100"))
        assertNotNull(terminalRefusal("01G0"))
        assertNotNull(terminalRefusal("0100\r0400"))
        assertNotNull(terminalRefusal("01 00 00 00 00 00 00 00"))
    }

    @Test
    fun emptyAndOverlongCommandsAreRefused() {
        assertNotNull(terminalRefusal(""))
        assertNotNull(terminalRefusal("   "))
        assertNotNull(terminalRefusal("0".repeat(65)))
        assertNull(terminalRefusal("01" + " ".repeat(60) + "00"))
    }

    @Test
    fun controlCharactersAreRefused() {
        assertNotNull(terminalRefusal("ATI\tX"))
        assertNotNull(terminalRefusal("AT\u0001I"))
    }

    @Test
    fun aRefusedCommandWritesNothing() {
        val source = RecordedElm327(replies = emptyMap())

        assertThrows(IllegalArgumentException::class.java) {
            sendTerminalCommand(QueuedBytePipe(source), "AT PROGV 6 00002EE0")
        }
        assertThrows(IllegalArgumentException::class.java) {
            sendTerminalCommand(QueuedBytePipe(source), "04")
        }

        assertTrue(source.written.isEmpty())
    }

    @Test
    fun aCommandWritesItsTextAndReturnsTheReplyWithoutThePrompt() {
        val source = RecordedElm327(replies = mapOf("ATI" to "ATI\rELM327 v2.3\r\r>"))

        val reply = sendTerminalCommand(QueuedBytePipe(source), "ATI")

        assertEquals(listOf("ATI"), source.written)
        assertEquals("ATI\nELM327 v2.3", reply)
    }

    @Test
    fun theCommandIsTrimmedBeforeItIsSent() {
        val source = RecordedElm327(replies = mapOf("ATI" to "ATI\r>"))

        sendTerminalCommand(QueuedBytePipe(source), "  ATI  ")

        assertEquals(listOf("ATI"), source.written)
    }

    @Test
    fun theCommandIsSentInItsNormalisedForm() {
        val source = RecordedElm327(replies = mapOf("01 00" to "41 00 BE 3F A8 13\r>"))

        sendTerminalCommand(QueuedBytePipe(source), "  01   00 ")

        assertEquals(listOf("01 00"), source.written)
    }
}
