// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.opencardev_ffi.parseCanId11bit

/** JVM tests of the form glue. The parsing rules are tested in Rust (`opencardev-present`). */
class FormInputTest {
    @Test
    fun aValidFieldGivesItsValue() {
        val field = parsed { parseCanId11bit("7E0", "request ID") }
        assertEquals(0x7E0u, field.valueOrNull())
        assertNull(field.errorOrNull())
    }

    @Test
    fun aRefusedFieldShowsRustsText() {
        val field = parsed { parseCanId11bit("800", "request ID") }
        assertNull(field.valueOrNull())
        assertEquals("request ID 0x800 does not fit in 11 bits (largest 0x7FF)", field.errorOrNull())
    }
}
