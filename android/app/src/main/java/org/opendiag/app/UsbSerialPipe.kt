// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.io.IOException
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.PipeException

/**
 * The OpenDIAG adapter's USB identity. Source: opendiag-firmware/main/usb_cdc.c, the
 * `cdc_device_descriptor` (idVendor = 0x1209 at line 53, idProduct = 0xd1a6 at line 54);
 * the same pair is in opendiag-firmware/j2534_driver/config/port_classify.cpp lines 7-8.
 * Read from source only; not checked against an enumerated adapter.
 */
object AdapterUsbId {
    const val VENDOR_ID = 0x1209
    const val PRODUCT_ID = 0xD1A6

    /** The device-matching filter: exact vendor and product, nothing inferred from names. */
    fun matches(vendorId: Int, productId: Int): Boolean =
        vendorId == VENDOR_ID && productId == PRODUCT_ID
}

/**
 * Line coding for the data port. The firmware ignores it (usb_cdc.c registers no
 * line-coding callback, so a CDC ACM link has no real baud rate); 115200 8N1 is the
 * conventional value the firmware's own tools/serial_term.py defaults to.
 */
object AdapterLineCoding {
    const val BAUD = 115200
    const val DATA_BITS = 8
}

/** The serial port as the pipe sees it, so tests can fake it. Not a UniFFI type. */
interface SerialLink {
    /** Reads up to `buffer.size` bytes; returns 0 on timeout. Throws [IOException] if the port is gone. */
    fun read(buffer: ByteArray, timeoutMs: Int): Int

    /** Writes all of [bytes] or throws [IOException]. */
    fun write(bytes: ByteArray)

    fun close()
}

/**
 * The adapter's console link. Reads pass through. A write reaches the port only when [allowed] says
 * so: the Rust core decides which bytes the console may take (the trace switches, and nothing else),
 * because the firmware shell behind that port can change the adapter. Anything refused fails here and
 * never reaches the console.
 */
internal class ConsoleLink(
    private val inner: SerialLink,
    private val allowed: (ByteArray) -> Boolean,
) : SerialLink {
    override fun read(buffer: ByteArray, timeoutMs: Int): Int = inner.read(buffer, timeoutMs)

    override fun write(bytes: ByteArray) {
        if (!allowed(bytes)) throw IOException("the adapter's console accepts only the trace switches")
        inner.write(bytes)
    }

    override fun close() = inner.close()
}

/**
 * [BytePipe] over a USB serial port. Received bytes go through [QueuedBytePipe] (OD-A7):
 * a bounded queue owned here that counts drops. Rust calls [read], [write] and
 * [takeDroppedBytes] from the scan worker thread; the reader thread here only pushes.
 * If the port fails (for example the cable is pulled) the queue is closed and Rust sees
 * `Disconnected`.
 */
class UsbSerialPipe(
    private val link: SerialLink,
    capacityBytes: Int = QueuedBytePipe.DEFAULT_CAPACITY_BYTES,
    startReader: Boolean = true,
) : BytePipe, AutoCloseable {
    private val queue: QueuedBytePipe = QueuedBytePipe(
        source = ByteSource { bytes ->
            try {
                link.write(bytes)
            } catch (_: IOException) {
                queue.close()
                throw PipeException.Disconnected()
            }
            emptyList()
        },
        capacityBytes = capacityBytes,
    )

    @Volatile
    private var closed = false
    private val buffer = ByteArray(READ_CHUNK_BYTES)

    init {
        if (startReader) {
            Thread({ while (pumpOnce()) { /* keep reading */ } }, "opendiag-usb-reader")
                .apply { isDaemon = true }
                .start()
        }
    }

    /** One port read into the queue. False once the port has failed or the pipe is closed. */
    internal fun pumpOnce(): Boolean {
        if (closed) return false
        val n = try {
            link.read(buffer, READ_TIMEOUT_MS)
        } catch (_: IOException) {
            queue.close()
            return false
        }
        if (n > 0) queue.push(buffer.copyOf(n))
        return !closed
    }

    override fun write(bytes: ByteArray) = queue.write(bytes)

    override fun read(timeoutMs: UInt): ByteArray? = queue.read(timeoutMs)

    override fun takeDroppedBytes(): UInt = queue.takeDroppedBytes()

    /** Stops the reader, fails later pipe calls as `Disconnected`, and closes the port. */
    override fun close() {
        closed = true
        queue.close()
        try {
            link.close()
        } catch (_: IOException) {
        }
    }

    companion object {
        const val READ_CHUNK_BYTES = 256
        const val READ_TIMEOUT_MS = 100
    }
}
