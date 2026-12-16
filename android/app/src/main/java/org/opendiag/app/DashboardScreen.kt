// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import android.content.ContentResolver
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import uniffi.opencardev_android.DashboardMode
import uniffi.opencardev_android.DashboardSnapshot
import uniffi.opencardev_android.DashboardTile
import uniffi.opencardev_android.ScriptResult
import uniffi.opencardev_android.dashboardReview

/**
 * What the Dashboard screen shows: the chosen file and its check, the plan waiting for the user's
 * confirmation, the latest state of the run, the outcome of the last run and a notice. A file is only
 * read and checked here; nothing is sent until a plan is confirmed.
 */
data class DashboardUiState(
    val file: ScriptFile? = null,
    /** Why the chosen file could not be read, in place of its check. */
    val fileNotice: String? = null,
    /** The plan the confirmation shows. Null while no confirmation is open. */
    val plan: ScriptResult? = null,
    /** The tiles and counts of the run in progress, or of the last one. */
    val snapshot: DashboardSnapshot? = null,
    val outcome: ScriptOutcome = ScriptOutcome.Idle,
    /** A recording's line, or the reason a recording was refused. */
    val notice: String? = null,
    /** Whether a file that reads more than one ECU may be planned. Off by default; Rust still caps the channels. */
    val multiEcuGate: Boolean = false,
    /** The adapter path the run uses. The file must name the same one; Rust refuses a mismatch. */
    val mode: DashboardMode = DashboardMode.ELM327,
)

/**
 * How a tile is drawn for its state id. The words come from Rust (`DashboardTile.line`); this only
 * chooses the border. A dashed border has no fresh value; an amber one is outside its range, past a
 * warning limit or was not decoded.
 */
data class TileLook(val dashed: Boolean, val warning: Boolean)

/** The label of an adapter path. The path's meaning is Rust's; this only names it. */
fun DashboardMode.labelRes(): Int = when (this) {
    DashboardMode.ELM327 -> R.string.dashboard_mode_elm327
    DashboardMode.J2534 -> R.string.dashboard_mode_j2534
}

/** The look for one state id from Rust's `TileState::id`, or the run's `waiting` before a first reply. */
fun tileLook(state: String): TileLook = when (state) {
    "stale", "timeout", "no_reply", "waiting" -> TileLook(dashed = true, warning = false)
    "out_of_range", "warning", "negative", "bad_reply" -> TileLook(dashed = false, warning = true)
    else -> TileLook(dashed = false, warning = false)
}

/**
 * Reads a picked dashboard file and asks Rust for its check (the cycle plan, or why it is refused).
 * Blocks, so call it only from the scan worker thread (OD-A7).
 */
fun loadDashboardFile(resolver: ContentResolver, uri: Uri, locale: String): ScriptFile {
    val (name, bytes) = readPickedFile(resolver, uri)
    return ScriptFile(name, bytes, dashboardReview(name, bytes, locale))
}

/**
 * The Dashboard screen. It forwards the user's actions and draws the state Rust gives it; the file's
 * rules, the plan, the run and the words all come from Rust. [enabled] is false while another use
 * holds the adapter. Stop and Record belong to the run, so they stay live while it goes on.
 */
@Composable
fun DashboardScreen(
    state: DashboardUiState,
    enabled: Boolean,
    onPick: (Uri) -> Unit,
    onPlan: (ScriptEvidence) -> Unit,
    onRun: (ScriptEvidence) -> Unit,
    onDismissPlan: () -> Unit,
    onStop: () -> Unit,
    onRecord: () -> Unit,
    onMultiEcuGate: (Boolean) -> Unit,
    onMode: (DashboardMode) -> Unit,
    modifier: Modifier = Modifier,
) {
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) onPick(uri)
    }
    var evidence by rememberSaveable { mutableStateOf<ScriptEvidence?>(null) }
    val running = state.outcome == ScriptOutcome.Running
    val file = state.file

    Section(stringResource(R.string.dashboard_title), modifier) {
        Text(stringResource(R.string.dashboard_hint))
        Text(stringResource(R.string.dashboard_mode_label))
        for (option in DashboardMode.entries) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                RadioButton(
                    selected = state.mode == option,
                    onClick = { onMode(option) },
                    enabled = enabled && !running,
                )
                Text(stringResource(option.labelRes()))
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Checkbox(
                checked = state.multiEcuGate,
                onCheckedChange = onMultiEcuGate,
                enabled = enabled && !running,
            )
            Text(stringResource(R.string.dashboard_multi_ecu_label))
        }
        Text(stringResource(R.string.dashboard_multi_ecu_hint))
        Button(onClick = { picker.launch(arrayOf("*/*")) }, enabled = enabled && !running) {
            Text(stringResource(R.string.dashboard_pick))
        }
        state.fileNotice?.let { Text(it) }
        if (file != null) {
            ResultBox(stringResource(R.string.dashboard_checked)) {
                file.review.lines.forEach { Text(it) }
            }
            Text(stringResource(R.string.utilities_evidence))
            for (option in ScriptEvidence.entries) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    RadioButton(selected = evidence == option, onClick = { evidence = option })
                    Text(stringResource(option.labelRes))
                }
            }
            Button(
                onClick = { evidence?.let(onPlan) },
                enabled = enabled && !running && !file.review.refused && evidence != null,
            ) { Text(stringResource(R.string.utilities_plan_button)) }
        }
        if (running) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(onClick = onStop) { Text(stringResource(R.string.dashboard_stop_button)) }
                Button(onClick = onRecord) { Text(stringResource(R.string.dashboard_record_button)) }
            }
        }
        val snapshot = state.snapshot
        if (snapshot == null || snapshot.tiles.isEmpty()) {
            Text(stringResource(R.string.dashboard_idle))
        } else {
            Text(snapshot.summary)
            snapshot.recording?.let { Text(it) }
            DashboardTiles(snapshot.tiles)
        }
        when (val outcome = state.outcome) {
            ScriptOutcome.Idle -> Unit
            ScriptOutcome.Running -> ResultMessage(
                stringResource(R.string.dashboard_result_title),
                stringResource(R.string.utilities_running),
            )
            is ScriptOutcome.NotRun -> ResultMessage(
                stringResource(R.string.utilities_run_not_completed),
                outcome.message,
            )
            is ScriptOutcome.Done -> ResultBox(stringResource(R.string.dashboard_result_title)) {
                outcome.lines.forEach { Text(it) }
            }
        }
        state.notice?.let { Text(it) }
        Text(stringResource(R.string.dashboard_run_notice))
    }

    state.plan?.let { plan ->
        val chosen = evidence
        if (chosen != null) {
            ScriptPlanDialog(
                plan = plan,
                titleRes = R.string.dashboard_plan_title,
                runRes = R.string.dashboard_run_button,
                onRun = {
                    onDismissPlan()
                    onRun(chosen)
                },
                onDismiss = onDismissPlan,
            )
        }
    }
}

/** The tiles in the file's order, two to a row. */
@Composable
private fun DashboardTiles(tiles: List<DashboardTile>) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        tiles.chunked(2).forEach { pair ->
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                for (tile in pair) DashboardTileCard(tile, Modifier.weight(1f))
                if (pair.size == 1) Spacer(Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun DashboardTileCard(tile: DashboardTile, modifier: Modifier) {
    val look = tileLook(tile.state)
    val outline = if (look.warning) Color(0xFFB45309) else MaterialTheme.colorScheme.outline
    Column(
        modifier = modifier
            .drawBehind {
                drawRoundRect(
                    color = outline,
                    cornerRadius = CornerRadius(12.dp.toPx()),
                    style = Stroke(
                        width = 2.dp.toPx(),
                        pathEffect = if (look.dashed) PathEffect.dashPathEffect(floatArrayOf(10f, 8f)) else null,
                    ),
                )
            }
            .padding(12.dp),
    ) {
        Text(tile.line, style = MaterialTheme.typography.titleMedium)
        Text(tile.evidence, style = MaterialTheme.typography.bodySmall)
    }
}
