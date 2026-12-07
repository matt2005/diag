// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import uniffi.opencardev_ffi.adapterBusyLine

/** The gap between the parts of one section, and between a section's parts and its results. */
val SECTION_GAP = 8.dp

/** The gap between two sections on a screen. */
val SCREEN_GAP = 16.dp

/** What holds the adapter now, or null. Set once at the top of the screen; every [Section] reads it. */
val LocalBusyWith = compositionLocalOf<String?> { null }

/**
 * The one frame every section is built in: an optional [title], then the [content], all spaced by
 * [SECTION_GAP], so no section sets its own paddings. [use] names what this section takes the adapter
 * for. While something else holds the adapter, the section says so, in the sentence Rust words, so a
 * disabled button always has a visible reason. A null [title] is for a section whose first
 * line is already its own heading. The children keep their own order and text; this only lays them out.
 */
@Composable
fun Section(
    title: String?,
    modifier: Modifier = Modifier,
    use: String? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(SECTION_GAP)) {
        if (title != null) Text(title, style = MaterialTheme.typography.titleMedium)
        val busyWith = LocalBusyWith.current
        if (use != null && busyWith != null && busyWith != use) Text(adapterBusyLine(busyWith))
        content()
    }
}
