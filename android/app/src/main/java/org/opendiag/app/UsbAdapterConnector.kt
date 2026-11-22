package org.opendiag.app

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.os.Build
import com.hoho.android.usbserial.driver.CdcAcmSerialDriver
import com.hoho.android.usbserial.driver.ProbeTable
import com.hoho.android.usbserial.driver.UsbSerialPort
import com.hoho.android.usbserial.driver.UsbSerialProber
import java.io.IOException

/** Why no pipe was opened. The screen shows these; none is an `FfiError`. */
enum class UsbOpenFailure { NoSupport, NoAdapter, PermissionDenied, OpenFailed }

class UsbOpenException(val failure: UsbOpenFailure) : Exception(failure.name)

/** [UsbSerialPort] as a [SerialLink]. */
private class PortLink(private val port: UsbSerialPort) : SerialLink {
    override fun read(buffer: ByteArray, timeoutMs: Int): Int = port.read(buffer, timeoutMs)
    override fun write(bytes: ByteArray) = port.write(bytes, WRITE_TIMEOUT_MS)
    override fun close() = port.close()

    private companion object {
        const val WRITE_TIMEOUT_MS = 1000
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
    private var pendingResult: ((Result<UsbDevice>) -> Unit)? = null
    private var pendingDevice: UsbDevice? = null

    /** Called on the main thread when the adapter is plugged in (true) or unplugged (false). */
    var onPlugChanged: ((Boolean) -> Unit)? = null

    /** Whether an adapter is attached now. Main thread. */
    fun isAttached(): Boolean =
        usbManager?.deviceList?.values?.any { AdapterUsbId.matches(it.vendorId, it.productId) } == true

    @Volatile
    private var openDevice: UsbDevice? = null

    @Volatile
    private var openPipe: UsbSerialPipe? = null

    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(c: Context, intent: Intent) {
            when (intent.action) {
                permissionAction -> {
                    // The permission result is matched by the device we asked about, not by
                    // EXTRA_DEVICE: an immutable PendingIntent may not carry that extra, and
                    // without it the scan waited forever on the first approval.
                    val device = pendingDevice ?: return
                    val callback = pendingResult ?: return
                    pendingResult = null
                    pendingDevice = null
                    callback(
                        if (usbManager?.hasPermission(device) == true) {
                            Result.success(device)
                        } else {
                            Result.failure(UsbOpenException(UsbOpenFailure.PermissionDenied))
                        },
                    )
                }
                UsbManager.ACTION_USB_DEVICE_ATTACHED, UsbManager.ACTION_USB_DEVICE_DETACHED -> {
                    val device = intent.deviceExtra() ?: return
                    if (!AdapterUsbId.matches(device.vendorId, device.productId)) return
                    val attached = intent.action == UsbManager.ACTION_USB_DEVICE_ATTACHED
                    if (!attached && device.deviceName == openDevice?.deviceName) closePipe()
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

    /** Calls [onResult] with the permitted adapter, or why there is none. Main thread. */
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
        pendingResult = onResult
        pendingDevice = device
        val intent = Intent(permissionAction).setPackage(context.packageName)
        manager.requestPermission(
            device,
            PendingIntent.getBroadcast(context, 0, intent, PendingIntent.FLAG_IMMUTABLE),
        )
    }

    /**
     * Opens the first port (index 0) of [device]. The firmware's first CDC interface is the
     * protocol data link; the second is the console and is never opened (opendiag-firmware
     * main/usb_cdc.c). Blocking USB setup: call from the scan worker.
     */
    fun open(device: UsbDevice): UsbSerialPipe {
        val manager = usbManager ?: throw UsbOpenException(UsbOpenFailure.NoSupport)
        val table = ProbeTable().addProduct(AdapterUsbId.VENDOR_ID, AdapterUsbId.PRODUCT_ID, CdcAcmSerialDriver::class.java)
        val driver = UsbSerialProber(table).probeDevice(device)
        val port = driver?.ports?.firstOrNull() ?: throw UsbOpenException(UsbOpenFailure.OpenFailed)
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
            runCatching { port.close() }
            throw UsbOpenException(UsbOpenFailure.OpenFailed)
        }
        val pipe = UsbSerialPipe(PortLink(port))
        openDevice = device
        openPipe = pipe
        return pipe
    }

    fun closePipe() {
        openPipe?.close()
        openPipe = null
        openDevice = null
    }

    fun stop() {
        closePipe()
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
