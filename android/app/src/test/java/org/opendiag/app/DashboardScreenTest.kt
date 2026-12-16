// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.opencardev_android.DashboardMode
import uniffi.opencardev_android.DashboardRun
import uniffi.opencardev_android.dashboardPlan
import uniffi.opencardev_android.dashboardReview

/**
 * The Dashboard screen's pure parts, and the Rust the screen calls for a file's check. The tile
 * looks are checked against every state id Rust can send. Nothing here touches an adapter; the
 * Rust check reads the file from the repository's examples and sends nothing.
 */
class DashboardScreenTest {
    /** Every state id `TileState::id` returns, plus the `waiting` a run starts with. */
    private val rustStates = listOf(
        "value", "out_of_range", "warning", "negative", "timeout", "stale", "no_reply", "bad_reply", "waiting",
    )

    @Test
    fun everyStateRustCanSendHasADeliberateLook() {
        val looks = rustStates.associateWith { tileLook(it) }
        // A solid border is the normal look: only a value that is in range has one.
        assertEquals(TileLook(dashed = false, warning = false), looks.getValue("value"))
        assertEquals(setOf("value"), looks.filterValues { !it.dashed && !it.warning }.keys)
    }

    @Test
    fun noFreshValueIsDashedAndOutsideTheLimitsIsAmber() {
        for (state in listOf("stale", "timeout", "no_reply", "waiting")) {
            assertTrue(state, tileLook(state).dashed)
            assertFalse(state, tileLook(state).warning)
        }
        for (state in listOf("out_of_range", "warning", "negative", "bad_reply")) {
            assertTrue(state, tileLook(state).warning)
            assertFalse(state, tileLook(state).dashed)
        }
    }

    @Test
    fun anUnknownStateIsTheNormalLookNotAnError() {
        assertEquals(TileLook(dashed = false, warning = false), tileLook("something_new"))
    }

    @Test
    fun theDemoFileIsCheckedByRustAndItsReviewIsNotRefused() {
        val bytes = File("../../examples/demo-dashboard.yaml").readBytes()
        val review = dashboardReview("demo-dashboard.yaml", bytes, "en-US")
        assertFalse(review.refused)
        assertTrue(review.lines.isNotEmpty())
    }

    @Test
    fun aFileThatIsNotADashboardIsRefusedByRust() {
        val review = dashboardReview("notes.txt", "not a dashboard".toByteArray(), "en-US")
        assertTrue(review.refused)
        assertEquals(1, review.lines.size)
    }

    /** The gate and the channel limit, checked by the Rust plan before any adapter is touched. */
    @Test
    fun aSecondEcuNeedsTheGateAndMoreThanTheChannelLimitIsRefusedWithIt() {
        val demo = File("../../examples/demo-dashboard.yaml").readText()
        val twoEcus = demo.replace(
            "source: { pid: 0x05 }",
            "source: { pid: 0x05, ecu: 0x7E1, reply: 0x7E9 }",
        ).toByteArray()
        val threeEcus = String(twoEcus).replace(
            "source: { pid: 0x0D }",
            "source: { pid: 0x0D, ecu: 0x7E2, reply: 0x7EA }",
        ).toByteArray()

        assertTrue(dashboardPlan("two.yaml", twoEcus, "USB", "bench", DashboardMode.J2534, false, "en-US").refused)
        assertFalse(dashboardPlan("two.yaml", twoEcus, "USB", "bench", DashboardMode.J2534, true, "en-US").refused)

        val refused = dashboardPlan("three.yaml", threeEcus, "USB", "bench", DashboardMode.J2534, true, "en-US")
        assertTrue(refused.refused)
        assertEquals(1, refused.lines.size)
    }

    /** A file runs on the adapter path it names; the other path is refused before anything is sent. */
    @Test
    fun aFileRunsOnTheAdapterPathItNamesAndTheOtherIsRefused() {
        val elm = File("../../examples/demo-dashboard.yaml").readText()
            .replace("transport: j2534", "transport: elm327").toByteArray()

        assertFalse(dashboardPlan("elm.yaml", elm, "USB", "bench", DashboardMode.ELM327, false, "en-US").refused)
        val refused = dashboardPlan("elm.yaml", elm, "USB", "bench", DashboardMode.J2534, false, "en-US")
        assertTrue(refused.refused)
        assertEquals(listOf("the dashboard runs over elm327, not j2534"), refused.lines)
    }

    @Test
    fun aNewRunIsIdleAndRecordingIsRefusedUntilOneIsGoing() {
        val run = DashboardRun()
        assertFalse(run.snapshot().running)
        assertTrue(run.snapshot().tiles.isEmpty())
        assertTrue(run.takeRecordings().isEmpty())
        assertTrue(run.record("en-US") != null)
    }
}
