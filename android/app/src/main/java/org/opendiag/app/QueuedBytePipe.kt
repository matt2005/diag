// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.PipeException

/**
 * Where the pipe's received bytes come from. Each write the pipe gets is handed to
 * [onWrite], which returns the chunks the "adapter" answers with. A real transport (not
 * built yet) would instead push bytes from its own thread with [QueuedBytePipe.push].
 */
fun interface ByteSource {
    fun onWrite(written: ByteArray): List<ByteArray>
}

/**
 * The Kotlin side of the byte pipe (OD-A7): a queue owned here with a fixed capacity in
 * bytes. A chunk that does not fit is dropped whole and counted; [takeDroppedBytes] hands
 * the count to Rust, which fails the exchange rather than read a partial reply.
 *
 * Rust calls [read] from the single scan worker thread and may block there for up to the
 * timeout. The main thread never calls this class. [push] may be called from any thread
 * and never blocks.
 *
 * Not connected to any adapter: bytes come only from the injected [source].
 */
class QueuedBytePipe(
    private val source: ByteSource,
    private val capacityBytes: Int = DEFAULT_CAPACITY_BYTES,
) : BytePipe {
    private val lock = ReentrantLock()
    private val notEmpty = lock.newCondition()
    private val chunks = ArrayDeque<ByteArray>()
    private var queuedBytes = 0
    private var droppedBytes = 0L
    private var closed = false

    init {
        require(capacityBytes > 0) { "capacity must be positive" }
    }

    /** Queues received bytes, or drops and counts them if the queue is full. */
    fun push(bytes: ByteArray) {
        if (bytes.isEmpty()) return
        lock.withLock {
            if (queuedBytes + bytes.size > capacityBytes) {
                droppedBytes += bytes.size
                return
            }
            chunks.addLast(bytes)
            queuedBytes += bytes.size
            notEmpty.signalAll()
        }
    }

    /** Makes later and blocked calls fail with `Disconnected`. */
    fun close() {
        lock.withLock {
            closed = true
            notEmpty.signalAll()
        }
    }

    override fun write(bytes: ByteArray) {
        lock.withLock { if (closed) throw PipeException.Disconnected() }
        source.onWrite(bytes).forEach(::push)
    }

    override fun read(timeoutMs: UInt): ByteArray? {
        var remainingNanos = TimeUnit.MILLISECONDS.toNanos(timeoutMs.toLong())
        lock.withLock {
            while (chunks.isEmpty()) {
                if (closed) throw PipeException.Disconnected()
                if (remainingNanos <= 0L) return null
                remainingNanos = notEmpty.awaitNanos(remainingNanos)
            }
            val out = ByteArray(queuedBytes)
            var at = 0
            while (chunks.isNotEmpty()) {
                val chunk = chunks.removeFirst()
                chunk.copyInto(out, at)
                at += chunk.size
            }
            queuedBytes = 0
            return out
        }
    }

    override fun takeDroppedBytes(): UInt = lock.withLock {
        val count = droppedBytes.coerceAtMost(UInt.MAX_VALUE.toLong()).toUInt()
        droppedBytes = 0
        count
    }

    companion object {
        const val DEFAULT_CAPACITY_BYTES = 4096
    }
}
