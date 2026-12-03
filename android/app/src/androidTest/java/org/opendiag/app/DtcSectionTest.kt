// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.opencardev_ffi.DtcKind
import uniffi.opencardev_ffi.DtcOutcome
import uniffi.opencardev_ffi.EcuDtcs

/** Emulator or device UI tests of the trouble code section over canned results; no adapter involved. */
class DtcSectionTest {
    @get:Rule
    val rule = createComposeRule()

    @Test
    fun showsEachEcusCodesAndTheKindRead() {
        rule.setContent {
            DtcSection(
                state = DtcUiState.Done(
                    DtcKind.STORED,
                    listOf(
                        EcuDtcs(0x7E8u, DtcOutcome.Codes(listOf("P0133"))),
                        EcuDtcs(0x7E9u, DtcOutcome.Codes(emptyList())),
                    ),
                ),
                enabled = true,
                onRead = {},
            )
        }
        rule.onNodeWithText("Trouble codes: stored (mode 03)").assertExists()
        rule.onNodeWithText("0x7E8: P0133").assertExists()
        rule.onNodeWithText("0x7E9: no codes").assertExists()
    }

    @Test
    fun nothingIsSentUntilTheDialogIsConfirmed() {
        var asked: DtcKind? = null
        rule.setContent { DtcSection(state = DtcUiState.Idle, enabled = true, onRead = { asked = it }) }
        rule.onNodeWithText("Read pending (mode 07)").performClick()
        assertEquals(null, asked)
        rule.onNodeWithText("Send").performClick()
        assertEquals(DtcKind.PENDING, asked)
    }

    @Test
    fun buttonsAreDisabledWhileTheAdapterIsBusy() {
        rule.setContent { DtcSection(state = DtcUiState.Idle, enabled = false, onRead = {}) }
        rule.onNodeWithText("Read stored (mode 03)").assertIsNotEnabled()
    }
}
