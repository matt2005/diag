// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** SIMULATED evidence (JVM): the one holder of the adapter, with no adapter involved. */
class AdapterBusyTest {
    @Test
    fun theAdapterStartsFree() {
        val busy = AdapterBusy()
        assertFalse(busy.isBusy)
        assertNull(busy.busyWith)
    }

    @Test
    fun onlyOneHolderAtATimeAndTheFirstKeepsIt() {
        val busy = AdapterBusy()
        assertTrue(busy.begin("CAN monitor"))
        assertFalse(busy.begin("Terminal"))
        assertEquals("CAN monitor", busy.busyWith)
        assertTrue(busy.isBusy)
    }

    @Test
    fun endingFreesTheAdapterAndIsHarmlessTwice() {
        val busy = AdapterBusy()
        busy.begin("Scan")
        busy.end()
        busy.end()
        assertFalse(busy.isBusy)
        assertTrue(busy.begin("Terminal"))
    }
}
