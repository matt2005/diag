// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.opencardev_android.DbcFile
import uniffi.opencardev_android.dbcSummary
import uniffi.opencardev_android.scriptPlan
import uniffi.opencardev_android.scriptReview

/**
 * The Utilities helpers that call Rust. The words are Rust's: these tests pin the English text the
 * desktop and the CLI show for the same file, so a change to the catalogue shows here too. Nothing
 * here opens an adapter.
 */
class UtilitiesTest {
    private val bms = DbcFile(
        "bms.dbc",
        """
        VERSION ""

        BO_ 1024 BMS_STATUS: 8 BMS
         SG_ Voltage : 0|16@1+ (0.01,0) [0|655] "V" Gateway
         SG_ Current : 16|16@1- (0.1,0) [0|0] "A" Gateway

        BO_ 1025 BMS_TEMP: 8 BMS
         SG_ Cell : 0|8@1+ (1,0) [0|255] "C" Gateway
        """.trimIndent(),
    )

    @Test
    fun theDbcSummaryCountsTheMessagesAndSignals() {
        val summary = dbcSummary(bms, "en-US")
        assertTrue(summary.loaded)
        assertEquals("bms.dbc loaded: 2 message(s), 3 signal(s)", summary.lines.first())
    }

    @Test
    fun aRefusedDbcFileNamesTheFileAndIsNotLoaded() {
        val summary = dbcSummary(DbcFile("bad.dbc", "BO_ x"), "en-US")
        assertFalse(summary.loaded)
        assertTrue(summary.lines.single().contains("bad.dbc"))
    }

    @Test
    fun monitorSaysNoDbcFileIsLoadedUntilOneIsUsed() {
        assertEquals("No DBC file is loaded for Monitor.", dbcStatusLine(null, "en-US"))
    }

    @Test
    fun monitorUsesTheParsedDbcFileAndNamesIt() {
        val (database, notice) = loadDbcDatabase(bms, "en-US")
        assertNotNull(database)
        assertNull(notice)
        assertEquals("Monitor decodes frames with bms.dbc", dbcStatusLine(database, "en-US"))
    }

    @Test
    fun aRefusedDbcFileGivesNoDatabaseAndRustsWords() {
        val (database, notice) = loadDbcDatabase(DbcFile("bad.dbc", "BO_ x"), "en-US")
        assertNull(database)
        assertTrue(notice!!.contains("bad.dbc"))
    }

    @Test
    fun aScriptThatBreaksTheFormatIsRefusedInReview() {
        val review = scriptReview("junk.yaml", "not a script".toByteArray(), "en-US")
        assertTrue(review.refused)
        assertEquals(1, review.lines.size)
    }

    @Test
    fun anEvidenceLabelOtherThanBenchOrVehicleIsRefusedInThePlan() {
        val plan = scriptPlan("junk.yaml", "not a script".toByteArray(), "USB adapter", "car", "en-US")
        assertTrue(plan.refused)
        assertEquals("takes bench or vehicle, not `car`", plan.lines.single())
    }
}
