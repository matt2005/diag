package org.opendiag.app

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.fail
import org.junit.Test
import uniffi.opencardev_android.PipeException

/** Plain JVM tests of the queue; no native library is loaded. Simulated: no adapter. */
class QueuedBytePipeTest {
    private val silent = ByteSource { emptyList() }

    @Test
    fun readReturnsNullAfterTheTimeoutWhenNothingArrived() {
        assertNull(QueuedBytePipe(silent).read(10u))
    }

    @Test
    fun pushedChunksComeBackAsOneRunInOrder() {
        val pipe = QueuedBytePipe(silent)
        pipe.push(byteArrayOf(1, 2))
        pipe.push(byteArrayOf(3))
        assertArrayEquals(byteArrayOf(1, 2, 3), pipe.read(10u))
        assertNull(pipe.read(1u))
    }

    @Test
    fun aWriteReleasesTheSourcesReply() {
        val pipe = QueuedBytePipe(ByteSource { listOf(it.reversedArray()) })
        pipe.write(byteArrayOf(1, 2))
        assertArrayEquals(byteArrayOf(2, 1), pipe.read(10u))
    }

    @Test
    fun aChunkThatDoesNotFitIsDroppedWholeAndCountedOnce() {
        val pipe = QueuedBytePipe(silent, capacityBytes = 4)
        pipe.push(byteArrayOf(1, 2, 3))
        pipe.push(byteArrayOf(4, 5))
        pipe.push(byteArrayOf(6, 7, 8))
        assertEquals(5u, pipe.takeDroppedBytes())
        assertEquals(0u, pipe.takeDroppedBytes())
        assertArrayEquals(byteArrayOf(1, 2, 3), pipe.read(1u))
    }

    @Test
    fun aBlockedReadWakesWhenAnotherThreadPushes() {
        val pipe = QueuedBytePipe(silent)
        val producer = Thread {
            Thread.sleep(20)
            pipe.push(byteArrayOf(9))
        }
        producer.start()
        assertArrayEquals(byteArrayOf(9), pipe.read(5000u))
        producer.join()
    }

    @Test
    fun closeFailsLaterCallsAsDisconnected() {
        val pipe = QueuedBytePipe(silent)
        pipe.close()
        try {
            pipe.write(byteArrayOf(1))
            fail("write after close")
        } catch (_: PipeException.Disconnected) {
        }
        try {
            pipe.read(1u)
            fail("read after close")
        } catch (_: PipeException.Disconnected) {
        }
    }
}
