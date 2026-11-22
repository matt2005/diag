package org.opendiag.app

import java.io.IOException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import uniffi.opencardev_android.PipeException

/** Fake port, no real USB. Simulated evidence only. */
class UsbSerialPipeTest {
    private class FakeLink(private val incoming: ArrayDeque<ByteArray> = ArrayDeque()) : SerialLink {
        val written = mutableListOf<ByteArray>()
        var failReads = false
        var failWrites = false
        var closed = false

        override fun read(buffer: ByteArray, timeoutMs: Int): Int {
            if (failReads) throw IOException("detached")
            val chunk = incoming.removeFirstOrNull() ?: return 0
            chunk.copyInto(buffer)
            return chunk.size
        }

        override fun write(bytes: ByteArray) {
            if (failWrites) throw IOException("gone")
            written += bytes
        }

        override fun close() {
            closed = true
        }
    }

    private fun pipe(link: FakeLink, capacity: Int = 16) = UsbSerialPipe(link, capacity, startReader = false)

    @Test
    fun filterMatchesOnlyTheAdapterVendorAndProduct() {
        assertTrue(AdapterUsbId.matches(0x1209, 0xD1A6))
        assertFalse(AdapterUsbId.matches(0x1209, 0xD1A7))
        assertFalse(AdapterUsbId.matches(0x303A, 0xD1A6))
        assertFalse(AdapterUsbId.matches(0, 0))
    }

    @Test
    fun readBytesReachRustAsOneRun() {
        val link = FakeLink(ArrayDeque(listOf(byteArrayOf(1, 2), byteArrayOf(3))))
        val p = pipe(link)
        assertTrue(p.pumpOnce())
        assertTrue(p.pumpOnce())
        assertArrayEquals(byteArrayOf(1, 2, 3), p.read(1u))
    }

    @Test
    fun aFullQueueDropsAndCountsBytesThenResets() {
        val link = FakeLink(ArrayDeque(listOf(ByteArray(10) { 1 }, ByteArray(8) { 2 }, ByteArray(2) { 3 })))
        val p = pipe(link, capacity = 12)
        repeat(3) { p.pumpOnce() }
        assertEquals(8u, p.takeDroppedBytes())
        assertEquals(0u, p.takeDroppedBytes())
        assertEquals(12, p.read(1u)!!.size)
    }

    @Test
    fun writesGoToThePortUnchanged() {
        val link = FakeLink()
        pipe(link).write("ATE0\r".toByteArray())
        assertArrayEquals("ATE0\r".toByteArray(), link.written.single())
    }

    @Test
    fun aFailedReadClosesThePipeAsDisconnected() {
        val link = FakeLink().apply { failReads = true }
        val p = pipe(link)
        assertFalse(p.pumpOnce())
        try {
            p.read(1u)
            fail("read after port failure")
        } catch (_: PipeException.Disconnected) {
        }
    }

    @Test
    fun aFailedWriteIsDisconnected() {
        val link = FakeLink().apply { failWrites = true }
        try {
            pipe(link).write(byteArrayOf(1))
            fail("write on failed port")
        } catch (_: PipeException.Disconnected) {
        }
    }

    @Test
    fun closeClosesThePortAndStopsReading() {
        val link = FakeLink(ArrayDeque(listOf(byteArrayOf(1))))
        val p = pipe(link)
        p.close()
        assertTrue(link.closed)
        assertFalse(p.pumpOnce())
        try {
            p.read(1u)
            fail("read after close")
        } catch (_: PipeException.Disconnected) {
        }
    }

    @Test
    fun nothingArrivingIsNullNotAnError() {
        assertNull(pipe(FakeLink()).read(1u))
    }
}
