// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.os.Build
import android.util.Log
import com.hoho.android.usbserial.driver.CdcAcmSerialDriver
import com.hoho.android.usbserial.driver.ProbeTable
import com.hoho.android.usbserial.driver.UsbSerialPort
import com.hoho.android.usbserial.driver.UsbSerialProber
import java.io.IOException
import uniffi.opencardev_android.consoleWriteAllowed

/** Why no pipe was opened. The screen shows these; none is an `FfiError`. */
enum class UsbOpenFailure { NoSupport, NoAdapter, PermissionDenied, OpenFailed, RequestPending }

class UsbOpenException(val failure: UsbOpenFailure) : Exception(failure.name)

private const val TAG = "OpenDIAG-USB"

/** The firmware's first CDC port carries the protocol; the second is its console (main/usb_cdc.c). */
private const val DATA_PORT_INDEX = 0
private const val CONSOLE_PORT_INDEX = 1

/**
 * Drops DTR, then RTS, then closes [port]. The firmware treats the port as open only while both
 * lines are asserted (opendiag-firmware main/usb_cdc.c tinyusb_cdc_line_state_cb), and the J2534
 * path relies on that to return the adapter to ELM327 mode. usb-serial-for-android 3.11.0 does not
 * clear the lines itself: CommonUsbSerialPort.close() and CdcAcmSerialPort.closeInt() only cancel
 * requests, release the interfaces and close the connection. Each clear is tried on its own, and a
 * failure is passed to [onClearFailed] and never stops the close.
 */
internal fun clearLinesThenClose(port: UsbSerialPort, onClearFailed: (String, Exception) -> Unit) {
    try {
        port.dtr = false
    } catch (e: Exception) {
        onClearFailed("DTR", e)
    }
    try {
        port.rts = false
    } catch (e: Exception) {
        onClearFailed("RTS", e)
    }
    port.close()
}

private val logClearFailure: (String, Exception) -> Unit = { line, e ->
    Log.w(TAG, "could not clear $line before closing the adapter port", e)
}

/** [UsbSerialPort] as a [SerialLink]. */
internal class PortLink(
    private val port: UsbSerialPort,
    private val onClearFailed: (String, Exception) -> Unit = logClearFailure,
) : SerialLink {
    override fun read(buffer: ByteArray, timeoutMs: Int): Int = port.read(buffer, timeoutMs)
    override fun write(bytes: ByteArray) = port.write(bytes, WRITE_TIMEOUT_MS)
    override fun close() = clearLinesThenClose(port, onClearFailed)

    private companion object {
        const val WRITE_TIMEOUT_MS = 1000
    }
}

/**
 * The one USB permission request that may wait for the system dialog. A second request while one
 * waits is refused, so the first caller's callback is never overwritten. Main thread only.
 * Generic over the device so JVM tests can use plain values.
 */
internal class PendingPermission<D : Any>(private val sameDevice: (D, D) -> Boolean) {
    private var device: D? = null
    private var callback: ((Result<D>) -> Unit)? = null

    val waiting: Boolean get() = callback != null

    /** Holds [onResult] for [requested]. False, and nothing changed, if a request is already waiting. */
    fun begin(requested: D, onResult: (Result<D>) -> Unit): Boolean {
        if (callback != null) return false
        device = requested
        callback = onResult
        return true
    }

    /** Answers the waiting request, if any, by [granted]; the callback runs once. */
    fun complete(granted: (D) -> Boolean) {
        val d = device ?: return
        val c = callback ?: return
        device = null
        callback = null
        c(if (granted(d)) Result.success(d) else Result.failure(UsbOpenException(UsbOpenFailure.PermissionDenied)))
    }

    /** Fails the waiting request as [UsbOpenFailure.NoAdapter] if [gone] is its device. */
    fun detached(gone: D) {
        val d = device ?: return
        val c = callback ?: return
        if (!sameDevice(d, gone)) return
        device = null
        callback = null
        c(Result.failure(UsbOpenException(UsbOpenFailure.NoAdapter)))
    }
}

/**
 * Finds the adapter, asks for USB permission, and opens its first CDC port. Call
 * [requestAdapter] and [stop] on the main thread; use the returned [UsbSerialPipe] from the
 * scan worker. Detach of the open device closes its pipe.
 */
class UsbAdapterConnector(private val context: Context) {
    private val usbManager = context.getSystemService(Context.USB_SERVICE) as UsbManager?
    private val permissionAction = "${context.packageName}.USB_PERMISSION"
    private val pending = PendingPermission<UsbDevice> { a, b -> a.deviceName == b.deviceName }

    /** Called on the main thread when the adapter is plugged in (true) or unplugged (false). */
    var onPlugChanged: ((Boolean) -> Unit)? = null

    /** Whether an adapter is attached now. Main thread. */
    fun isAttached(): Boolean =
        usbManager?.deviceList?.values?.any { AdapterUsbId.matches(it.vendorId, it.productId) } == true

    @Volatile
    private var openDevice: UsbDevice? = null

    @Volatile
    private var openPipe: UsbSerialPipe? = null

    /** The console pipe of the debug log, when it is on. Separate from [openPipe]. */
    @Volatile
    private var consolePipe: UsbSerialPipe? = null

    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(c: Context, intent: Intent) {
            when (intent.action) {
                permissionAction -> {
                    // The permission result is matched by the device we asked about, not by
                    // EXTRA_DEVICE: an immutable PendingIntent may not carry that extra, and
                    // without it the scan waited forever on the first approval.
                    pending.complete { usbManager?.hasPermission(it) == true }
                }
                UsbManager.ACTION_USB_DEVICE_ATTACHED, UsbManager.ACTION_USB_DEVICE_DETACHED -> {
                    val device = intent.deviceExtra() ?: return
                    if (!AdapterUsbId.matches(device.vendorId, device.productId)) return
                    val attached = intent.action == UsbManager.ACTION_USB_DEVICE_ATTACHED
                    if (!attached) {
                        if (device.deviceName == openDevice?.deviceName) closePipe()
                        // The console goes with the adapter; its capture ends as a lost port.
                        closeConsole()
                        // A request for an unplugged device may never get its permission broadcast.
                        pending.detached(device)
                    }
                    onPlugChanged?.invoke(attached)
                }
            }
        }
    }

    init {
        val filter = IntentFilter(permissionAction).apply {
            addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
            addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
        }
        if (Build.VERSION.SDK_INT >= 33) {
            context.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("UnspecifiedRegisterReceiverFlag")
            context.registerReceiver(receiver, filter)
        }
    }

    /**
     * Calls [onResult] with the permitted adapter, or why there is none. Main thread. While an
     * earlier request waits for the permission dialog, a new one fails at once with
     * [UsbOpenFailure.RequestPending] and the earlier one keeps its callback.
     */
    fun requestAdapter(onResult: (Result<UsbDevice>) -> Unit) {
        val manager = usbManager
        if (manager == null || !context.packageManager.hasSystemFeature("android.hardware.usb.host")) {
            onResult(Result.failure(UsbOpenException(UsbOpenFailure.NoSupport)))
            return
        }
        val device = manager.deviceList.values.firstOrNull { AdapterUsbId.matches(it.vendorId, it.productId) }
        if (device == null) {
            onResult(Result.failure(UsbOpenException(UsbOpenFailure.NoAdapter)))
            return
        }
        if (manager.hasPermission(device)) {
            onResult(Result.success(device))
            return
        }
        if (!pending.begin(device, onResult)) {
            onResult(Result.failure(UsbOpenException(UsbOpenFailure.RequestPending)))
            return
        }
        val intent = Intent(permissionAction).setPackage(context.packageName)
        manager.requestPermission(
            device,
            PendingIntent.getBroadcast(context, 0, intent, PendingIntent.FLAG_IMMUTABLE),
        )
    }

    /**
     * Opens the first port (index 0) of [device]. The firmware's first CDC interface is the
     * protocol data link; the second is the console, which only [openConsole] opens, read only
     * (opendiag-firmware main/usb_cdc.c). Blocking USB setup: call from the scan worker.
     */
    fun open(device: UsbDevice): UsbSerialPipe {
        val port = openPort(device, DATA_PORT_INDEX)
        val pipe = UsbSerialPipe(PortLink(port))
        openDevice = device
        openPipe = pipe
        return pipe
    }

    /**
     * Opens the adapter's console (port index 1) for the debug log, on a connection of its own so
     * it runs beside whatever holds the data port. The link refuses every write except the trace
     * switches, which the Rust core checks (the console shell can change the adapter). Blocking USB
     * setup: call from the debug log's own thread, not the scan worker.
     */
    fun openConsole(device: UsbDevice): UsbSerialPipe {
        val port = openPort(device, CONSOLE_PORT_INDEX)
        val pipe = UsbSerialPipe(ConsoleLink(PortLink(port), ::consoleWriteAllowed))
        consolePipe = pipe
        return pipe
    }

    fun closeConsole() {
        consolePipe?.close()
        consolePipe = null
    }

    /** One CDC port of [device] opened and set up, on its own [android.hardware.usb.UsbDeviceConnection]. */
    private fun openPort(device: UsbDevice, index: Int): UsbSerialPort {
        val manager = usbManager ?: throw UsbOpenException(UsbOpenFailure.NoSupport)
        val table = ProbeTable().addProduct(AdapterUsbId.VENDOR_ID, AdapterUsbId.PRODUCT_ID, CdcAcmSerialDriver::class.java)
        val driver = UsbSerialProber(table).probeDevice(device)
        val port = driver?.ports?.getOrNull(index) ?: throw UsbOpenException(UsbOpenFailure.OpenFailed)
        val connection = manager.openDevice(device) ?: throw UsbOpenException(UsbOpenFailure.PermissionDenied)
        try {
            port.open(connection)
            port.setParameters(
                AdapterLineCoding.BAUD,
                AdapterLineCoding.DATA_BITS,
                UsbSerialPort.STOPBITS_1,
                UsbSerialPort.PARITY_NONE,
            )
            // The firmware treats the port as open only while DTR and RTS are both asserted
            // (opendiag-firmware main/usb_cdc.c tinyusb_cdc_line_state_cb). Without RTS it never replies.
            port.dtr = true
            port.rts = true
        } catch (e: IOException) {
            // DTR may already be asserted when RTS fails, so this close drops the lines too.
            runCatching { clearLinesThenClose(port, logClearFailure) }
            throw UsbOpenException(UsbOpenFailure.OpenFailed)
        }
        return port
    }

    fun closePipe() {
        openPipe?.close()
        openPipe = null
        openDevice = null
    }

    fun stop() {
        closePipe()
        closeConsole()
        runCatching { context.unregisterReceiver(receiver) }
    }
}

@Suppress("DEPRECATION")
private fun Intent.deviceExtra(): UsbDevice? =
    if (Build.VERSION.SDK_INT >= 33) {
        getParcelableExtra(UsbManager.EXTRA_DEVICE, UsbDevice::class.java)
    } else {
        getParcelableExtra(UsbManager.EXTRA_DEVICE)
    }
