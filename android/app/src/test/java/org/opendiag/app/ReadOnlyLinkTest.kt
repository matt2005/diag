// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.io.IOException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** The debug log's console link: reads pass through, every write fails. JVM, fake port. */
class ReadOnlyLinkTest {
    private class FakeLink : SerialLink {
        var written = 0
        var closed = false

        override fun read(buffer: ByteArray, timeoutMs: Int): Int {
            "I (1) a: x\n".toByteArray().copyInto(buffer)
            return 11
        }

        override fun write(bytes: ByteArray) {
            written++
        }

        override fun close() {
            closed = true
        }
    }

    @Test
    fun readsGoThroughAndCloseIsPassedOn() {
        val inner = FakeLink()
        val link = ReadOnlyLink(inner)
        val buffer = ByteArray(32)

        val n = link.read(buffer, 100)
        link.close()

        assertEquals(11, n)
        assertArrayEquals("I (1) a: x\n".toByteArray(), buffer.copyOf(n))
        assertTrue(inner.closed)
    }

    @Test
    fun aWriteFailsAndNeverReachesTheConsole() {
        val inner = FakeLink()
        val link = ReadOnlyLink(inner)

        try {
            link.write(byteArrayOf(0x76, 0x0D))
            fail("a write to the console was accepted")
        } catch (e: IOException) {
            assertTrue(e.message!!.contains("read only"))
        }

        assertEquals(0, inner.written)
    }
}
