// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import org.junit.Assert.assertThrows
import uniffi.opencardev_android.PipeException

/** Fails with [what] unless [block] throws [PipeException.Disconnected] (or a subclass). */
internal fun assertDisconnected(what: String, block: () -> Unit) {
    assertThrows(what, PipeException.Disconnected::class.java) { block() }
}
