// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp

/**
 * The six places the app is split into. Each holds the sections for one job, so a screen is short
 * enough to see at once. The names are labels only; what each section sends is unchanged. The
 * Dashboard is the first tab; the app still opens on Adapter.
 */
enum class Screen(@StringRes val labelRes: Int, val icon: ImageVector) {
    DASHBOARD(R.string.nav_dashboard, NavIcons.Dashboard),
    ADAPTER(R.string.nav_adapter, NavIcons.Adapter),
    READ(R.string.nav_read, NavIcons.Read),
    MONITOR(R.string.nav_monitor, NavIcons.Monitor),
    TERMINAL(R.string.nav_terminal, NavIcons.Terminal),
    UTILITIES(R.string.nav_utilities, NavIcons.Utilities),
}

/**
 * The bar at the top of every screen: the app name and the adapter status. [adapterText] is the
 * sentence Rust words from "attached or not" and "what holds the adapter".
 */
@Composable
fun AppTopBar(adapterText: String, modifier: Modifier = Modifier) {
    Surface(modifier = modifier.fillMaxWidth(), tonalElevation = 2.dp) {
        Row(
            modifier = Modifier.statusBarsPadding().padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(stringResource(R.string.app_title), style = MaterialTheme.typography.titleLarge)
            Text(adapterText, style = MaterialTheme.typography.labelLarge)
        }
    }
}

/** The bottom navigation: one item per [Screen]. Choosing one only changes what is shown. */
@Composable
fun AppNavigationBar(selected: Screen, onSelect: (Screen) -> Unit) {
    NavigationBar {
        for (screen in Screen.entries) {
            NavigationBarItem(
                selected = screen == selected,
                onClick = { onSelect(screen) },
                icon = { Icon(screen.icon, contentDescription = null) },
                label = { Text(stringResource(screen.labelRes)) },
            )
        }
    }
}
