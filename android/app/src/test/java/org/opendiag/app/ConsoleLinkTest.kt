// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.io.IOException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** The debug log's console link: reads pass through; a write reaches the port only when allowed. JVM, fake port. */
class ConsoleLinkTest {
    private class FakeLink : SerialLink {
        val written = mutableListOf<ByteArray>()
        var closed = false

        override fun read(buffer: ByteArray, timeoutMs: Int): Int {
            "I (1) a: x\n".toByteArray().copyInto(buffer)
            return 11
        }

        override fun write(bytes: ByteArray) {
            written += bytes
        }

        override fun close() {
            closed = true
        }
    }

    private val traceSwitch = "trace elm327 on\r\n".toByteArray()

    @Test
    fun readsGoThroughAndCloseIsPassedOn() {
        val inner = FakeLink()
        val link = ConsoleLink(inner) { false }
        val buffer = ByteArray(32)

        val n = link.read(buffer, 100)
        link.close()

        assertEquals(11, n)
        assertArrayEquals("I (1) a: x\n".toByteArray(), buffer.copyOf(n))
        assertTrue(inner.closed)
    }

    @Test
    fun aWriteTheCoreAllowsReachesTheConsole() {
        val inner = FakeLink()
        val link = ConsoleLink(inner) { it.contentEquals(traceSwitch) }

        link.write(traceSwitch)

        assertEquals(1, inner.written.size)
        assertArrayEquals(traceSwitch, inner.written[0])
    }

    @Test
    fun aWriteTheCoreRefusesFailsAndNeverReachesTheConsole() {
        val inner = FakeLink()
        val link = ConsoleLink(inner) { false }

        try {
            link.write(byteArrayOf(0x76, 0x0D))
            fail("a refused write was accepted")
        } catch (e: IOException) {
            assertTrue(e.message!!.contains("trace switches"))
        }

        assertEquals(0, inner.written.size)
    }
}
