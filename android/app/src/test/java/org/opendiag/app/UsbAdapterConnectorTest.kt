// SPDX-License-Identifier: GPL-3.0-only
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

    /** Records the port calls and the clear failures a connector reports; [port] hands out the fake. */
    private inner class PortRecorder {
        val calls = mutableListOf<String>()
        val failures = mutableListOf<String>()
        val onClearFailed: (String, Exception) -> Unit = { line, _ -> failures += line }

        fun port(failing: Set<String> = emptySet()): UsbSerialPort = fakePort(calls, failing)
    }

    @Test
    fun closeClearsDtrAndRtsBeforeClosingThePort() {
        val rec = PortRecorder()
        PortLink(rec.port(), rec.onClearFailed).close()
        assertEquals(listOf("setDTR(false)", "setRTS(false)", "close"), rec.calls)
        assertTrue(rec.failures.isEmpty())
    }

    @Test
    fun thePipeCloseGoesThroughTheLineClear() {
        val rec = PortRecorder()
        UsbSerialPipe(PortLink(rec.port(), rec.onClearFailed), startReader = false).close()
        assertEquals(listOf("setDTR(false)", "setRTS(false)", "close"), rec.calls)
    }

    @Test
    fun aFailedClearIsReportedAndThePortIsStillClosed() {
        val rec = PortRecorder()
        PortLink(rec.port(failing = setOf("setDTR(false)")), rec.onClearFailed).close()
        assertEquals(listOf("setDTR(false)", "setRTS(false)", "close"), rec.calls)
        assertEquals(listOf("DTR"), rec.failures)
    }

    @Test
    fun bothClearsFailingStillClose() {
        val rec = PortRecorder()
        clearLinesThenClose(rec.port(failing = setOf("setDTR(false)", "setRTS(false)")), rec.onClearFailed)
        assertEquals("close", rec.calls.last())
        assertEquals(listOf("DTR", "RTS"), rec.failures)
    }

    private fun newPending() = PendingPermission<String> { a, b -> a == b }

    private fun failureOf(result: Result<String>?): UsbOpenFailure? =
        (result?.exceptionOrNull() as? UsbOpenException)?.failure

    @Test
    fun aSecondRequestIsRefusedAndTheFirstKeepsItsCallback() {
        val pending = newPending()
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
        val pending = newPending()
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
        val pending = newPending()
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
