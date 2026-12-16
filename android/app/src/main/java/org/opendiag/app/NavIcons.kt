// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

/**
 * The navigation icons, drawn here as 24 by 24 paths so the app needs no icon library (the
 * extended Material icon set is several megabytes). They are filled shapes tinted by the
 * navigation bar, so they follow the theme.
 */
object NavIcons {
    private fun icon(name: String, path: String): ImageVector =
        ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f)
            .addPath(pathData = addPathNodes(path), fill = SolidColor(Color.Black))
            .build()

    /** A plug: the adapter. */
    val Adapter: ImageVector by lazy {
        icon(
            "adapter",
            "M8,2h2v4h4V2h2v4h1a1,1 0 0 1 1,1v4a5,5 0 0 1 -4,4.9V22h-4v-5.1A5,5 0 0 1 6,11V7a1,1 0 0 1 1,-1h1z",
        )
    }

    /** Four tiles: the dashboard. */
    val Dashboard: ImageVector by lazy {
        icon(
            "dashboard",
            "M3,3h8v8H3zM13,3h8v8h-8zM3,13h8v8H3zM13,13h8v8h-8z",
        )
    }

    /** A list: reading codes and data. */
    val Read: ImageVector by lazy {
        icon(
            "read",
            "M3,5h2v2H3zM7,5h14v2H7zM3,11h2v2H3zM7,11h14v2H7zM3,17h2v2H3zM7,17h14v2H7z",
        )
    }

    /** A waveform: the CAN monitor. */
    val Monitor: ImageVector by lazy {
        icon(
            "monitor",
            "M3,10h2v4H3zM7,6h2v12H7zM11,3h2v18h-2zM15,8h2v8h-2zM19,10h2v4h-2z",
        )
    }

    /** A prompt: the terminal. */
    val Terminal: ImageVector by lazy {
        icon(
            "terminal",
            "M4,6.4L5.4,5L12,11.6L5.4,18.2L4,16.8L9.2,11.6zM13,17h8v2h-8z",
        )
    }

    /** A toolbox: the script and DBC tools. */
    val Utilities: ImageVector by lazy {
        icon(
            "utilities",
            "M9,3h6v3H9zM3,7h18v13H3z",
        )
    }
}
