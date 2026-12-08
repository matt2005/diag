// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.ui.unit.dp
import org.junit.Test
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue

class NavIconsTest {
    /** JVM: every screen has its own 24 dp icon with something drawn in it. */
    @Test
    fun everyScreenHasADistinctDrawnIcon() {
        val icons = Screen.entries.map { it.icon }
        assertEquals(icons.size, icons.toSet().size)
        for (icon in icons) {
            assertEquals(24.dp, icon.defaultWidth)
            assertEquals(24.dp, icon.defaultHeight)
            assertTrue(icon.name, icon.root.size > 0)
        }
    }
}
