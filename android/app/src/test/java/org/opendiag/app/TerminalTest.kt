package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * SIMULATED. The adapter is [RecordedElm327] with hand-written text, not a device. These tests
 * check what the terminal writes and how it reads the reply; nothing touches an adapter.
 */
class TerminalTest {
    @Test
    fun ordinaryCommandsAreAllowed() {
        assertNull(terminalRefusal("ATI"))
        assertNull(terminalRefusal("  22F190  "))
        assertNull(terminalRefusal("ATSH7E0"))
    }

    @Test
    fun emptyAndOverlongCommandsAreRefused() {
        assertNotNull(terminalRefusal(""))
        assertNotNull(terminalRefusal("   "))
        assertNotNull(terminalRefusal("A".repeat(65)))
        assertNull(terminalRefusal("A".repeat(64)))
    }

    @Test
    fun controlCharactersAreRefused() {
        assertNotNull(terminalRefusal("ATI\tX"))
        assertNotNull(terminalRefusal("AT\u0001I"))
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
    fun spacedPinAndFrontendCommandsAreRefused() {
        // The adapter drops the spaces, so these reach the same commands as the unspaced forms.
        assertNotNull(terminalRefusal("AT PROGV 6 00002EE0"))
        assertNotNull(terminalRefusal("AT VIF PASSTHRU"))
        assertNotNull(terminalRefusal("AT  VIF  PASSTHRU"))
        assertNotNull(terminalRefusal("at progv 3 1"))
        assertNotNull(terminalRefusal("PROGV 3 1"))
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
}
