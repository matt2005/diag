// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Rule
import org.junit.Test
import uniffi.opencardev_ffi.coreVersion

/** Emulator or device UI tests over the simulated scan (hand-written ELM327 text, no adapter). */
class ScanScreenTest {
    @get:Rule
    val rule = createAndroidComposeRule<MainActivity>()

    @Test
    fun showsTheCoreVersionTheAppGets() {
        val expected = "Core version: ${coreVersion()}"
        rule.waitUntil(timeoutMillis = 10_000) {
            rule.onAllNodesWithTextCount(expected) > 0
        }
        rule.onNodeWithText(expected).assertExists()
    }

    @Test
    fun simulatedScanShowsEcuCardAndDecodedPid() {
        rule.onNodeWithText("Run simulated scan").performClick()
        rule.waitUntil(timeoutMillis = 10_000) { rule.onAllNodesWithTextCount("ECU 0x7E8") > 0 }
        rule.onAllNodesWithText("Supported PIDs", substring = true)[0].assertExists()
        // Both simulated ECUs answer PID 05, so more than one node matches.
        rule.onAllNodesWithText("PID 05 Coolant temperature", substring = true)[0].assertExists()
    }

    @Test
    fun labelsTheScanAsSimulated() {
        rule.onNodeWithText("Simulated scan: hand-written ELM327 text, no adapter involved.").assertExists()
    }
}

private fun androidx.compose.ui.test.junit4.AndroidComposeTestRule<*, *>.onAllNodesWithTextCount(text: String): Int =
    onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
