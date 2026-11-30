package org.opendiag.app

import com.hoho.android.usbserial.driver.UsbSerialPort
import java.io.IOException
import java.lang.reflect.InvocationHandler
import java.lang.reflect.Proxy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Fake port and fake devices, no real USB. Simulated evidence only: this checks the order of the
 * calls this app makes, not what the adapter sees on the wire.
 */
class UsbAdapterConnectorTest {
    /** A [UsbSerialPort] that records the line and close calls; [failing] names calls that throw. */
    private fun fakePort(calls: MutableList<String>, failing: Set<String> = emptySet()): UsbSerialPort {
        val handler = InvocationHandler { _, method, args ->
            val call = when (method.name) {
                "setDTR", "setRTS", "setBreak" -> "${method.name}(${args[0]})"
                else -> method.name
            }
            when (method.name) {
                "toString" -> return@InvocationHandler "FakePort"
                "hashCode" -> return@InvocationHandler 0
                "equals" -> return@InvocationHandler false
            }
            calls += call
            if (call in failing) throw IOException("fake $call failed")
            null
        }
        return Proxy.newProxyInstance(
            UsbSerialPort::class.java.classLoader,
            arrayOf(UsbSerialPort::class.java),
            handler,
        ) as UsbSerialPort
    }

    @Test
    fun closeClearsDtrAndRtsBeforeClosingThePort() {
        val calls = mutableListOf<String>()
        val failures = mutableListOf<String>()
        PortLink(fakePort(calls)) { line, _ -> failures += line }.close()
        assertEquals(listOf("setDTR(false)", "setRTS(false)", "close"), calls)
        assertTrue(failures.isEmpty())
    }

    @Test
    fun thePipeCloseGoesThroughTheLineClear() {
        val calls = mutableListOf<String>()
        UsbSerialPipe(PortLink(fakePort(calls)) { _, _ -> }, startReader = false).close()
        assertEquals(listOf("setDTR(false)", "setRTS(false)", "close"), calls)
    }

    @Test
    fun aFailedClearIsReportedAndThePortIsStillClosed() {
        val calls = mutableListOf<String>()
        val failures = mutableListOf<String>()
        PortLink(fakePort(calls, failing = setOf("setDTR(false)"))) { line, _ -> failures += line }.close()
        assertEquals(listOf("setDTR(false)", "setRTS(false)", "close"), calls)
        assertEquals(listOf("DTR"), failures)
    }

    @Test
    fun bothClearsFailingStillClose() {
        val calls = mutableListOf<String>()
        val failures = mutableListOf<String>()
        clearLinesThenClose(fakePort(calls, failing = setOf("setDTR(false)", "setRTS(false)"))) { line, _ ->
            failures += line
        }
        assertEquals("close", calls.last())
        assertEquals(listOf("DTR", "RTS"), failures)
    }

    private fun failureOf(result: Result<String>?): UsbOpenFailure? =
        (result?.exceptionOrNull() as? UsbOpenException)?.failure

    @Test
    fun aSecondRequestIsRefusedAndTheFirstKeepsItsCallback() {
        val pending = PendingPermission<String> { a, b -> a == b }
        var first: Result<String>? = null
        var second: Result<String>? = null
        assertTrue(pending.begin("dev1") { first = it })
        assertFalse(pending.begin("dev1") { second = it })
        assertEquals(null, second)
        pending.complete { true }
        assertEquals("dev1", first?.getOrNull())
        assertFalse(pending.waiting)
    }

    @Test
    fun aDeniedAnswerIsPermissionDeniedAndRunsOnce() {
        val pending = PendingPermission<String> { a, b -> a == b }
        var calls = 0
        var result: Result<String>? = null
        pending.begin("dev1") {
            calls++
            result = it
        }
        pending.complete { false }
        pending.complete { true }
        assertEquals(1, calls)
        assertEquals(UsbOpenFailure.PermissionDenied, failureOf(result))
    }

    @Test
    fun detachOfTheRequestedDeviceFailsThePendingRequest() {
        val pending = PendingPermission<String> { a, b -> a == b }
        var result: Result<String>? = null
        pending.begin("dev1") { result = it }
        pending.detached("dev2")
        assertTrue(pending.waiting)
        pending.detached("dev1")
        assertEquals(UsbOpenFailure.NoAdapter, failureOf(result))
        assertFalse(pending.waiting)
        // A new request can start once the old one is answered.
        assertTrue(pending.begin("dev1") { })
    }
}
