// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * Who holds the adapter, in one place. The adapter has one port, so at most one section may use
 * it at a time. [begin] is the only way in and [end] the only way out, and `runOnAdapter` is the
 * only caller of either, so no section can skip the check or forget to clear it. The screen reads
 * [busyWith] to disable buttons and to say what is running.
 */
class AdapterBusy {
    /** What holds the adapter now (for example "CAN monitor"), or null when it is free. */
    var busyWith by mutableStateOf<String?>(null)
        private set

    val isBusy: Boolean get() = busyWith != null

    /** Takes the adapter for [what]. Returns false, and changes nothing, if something holds it. */
    fun begin(what: String): Boolean {
        if (busyWith != null) return false
        busyWith = what
        return true
    }

    /** Frees the adapter. Harmless when it is already free. */
    fun end() {
        busyWith = null
    }
}

/** The names sections give when they take the adapter; the screen shows them in the "waiting" line. */
object AdapterUse {
    const val SCAN = "Scan"
    const val CURRENT_DATA = "Current data"
    const val ADAPTER_TEST = "Adapter test"
    const val READ_DID = "Read data identifier"
    const val READ_VIN = "Read VIN"
    const val J2534_READ = "J2534 read"
    const val CAN_MONITOR = "CAN monitor"
    const val FIND_ECUS = "Find ECUs"
    const val TROUBLE_CODES = "Trouble codes"
    const val TERMINAL = "Terminal"
    const val SCRIPT = "Script"
    const val DASHBOARD = "Dashboard"
}
