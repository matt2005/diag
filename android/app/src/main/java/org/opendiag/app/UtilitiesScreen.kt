// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import java.io.File
import java.io.IOException
import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.DbcDatabase
import uniffi.opencardev_android.DbcFile
import uniffi.opencardev_android.DbcSummary
import uniffi.opencardev_android.ScriptResult
import uniffi.opencardev_android.dbcInUseLine
import uniffi.opencardev_android.dbcLoad
import uniffi.opencardev_android.dbcNotLoadedLine
import uniffi.opencardev_android.dbcSummary
import uniffi.opencardev_android.scriptRecordLine
import uniffi.opencardev_android.scriptReview
import uniffi.opencardev_android.scriptRun

/** The two tabs of the Utilities page, in the order the tabs show them. The first is the default. */
enum class UtilityTab(@StringRes val labelRes: Int) {
    SCRIPT(R.string.utilities_script_tab),
    DBC(R.string.utilities_dbc_tab),
}

/**
 * What a script run is recorded as. There is no default: Show plan stays off until one is chosen.
 * [value] is what Rust is given, and is never shown.
 */
enum class ScriptEvidence(val value: String, @StringRes val labelRes: Int) {
    BENCH("bench", R.string.utilities_evidence_bench),
    VEHICLE("vehicle", R.string.utilities_evidence_vehicle),
}

/** A script the user chose: its name, its bytes, and Rust's review of them. */
class ScriptFile(val name: String, val bytes: ByteArray, val review: ScriptResult)

/** The last script run: not started, running, the lines Rust wrote, or the reason it did not complete. */
sealed interface ScriptOutcome {
    data object Idle : ScriptOutcome
    data object Running : ScriptOutcome
    data class Done(val lines: List<String>) : ScriptOutcome
    data class NotRun(val message: String) : ScriptOutcome
}

/**
 * Everything the Utilities page shows. A script or DBC file is only read and checked here; nothing
 * is sent until a plan is confirmed. [dbcInUse] is the file Monitor decodes with, for this session.
 */
data class UtilitiesUiState(
    val script: ScriptFile? = null,
    val scriptOutcome: ScriptOutcome = ScriptOutcome.Idle,
    /** The plan the confirmation shows. Null while no confirmation is open. */
    val scriptPlan: ScriptResult? = null,
    /** Why the chosen file could not be read, in place of its review. */
    val scriptNotice: String? = null,
    val dbcChosen: DbcFile? = null,
    val dbcSummary: DbcSummary? = null,
    val dbcInUse: DbcDatabase? = null,
    val dbcNotice: String? = null,
)

/**
 * Reads a picked file's display name and bytes through the content resolver. Blocks, so call it
 * only from the scan worker thread (OD-A7).
 */
fun readPickedFile(resolver: ContentResolver, uri: Uri): Pair<String, ByteArray> {
    val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
        if (cursor.moveToFirst()) cursor.getString(0) else null
    } ?: uri.lastPathSegment.orEmpty()
    val bytes = resolver.openInputStream(uri)?.use { it.readBytes() } ?: throw IOException("no stream for $uri")
    return name to bytes
}

/** The script's review, as Rust words it. Blocks, so call it only from the worker thread. */
fun loadScriptFile(resolver: ContentResolver, uri: Uri, locale: String): ScriptFile {
    val (name, bytes) = readPickedFile(resolver, uri)
    return ScriptFile(name, bytes, scriptReview(name, bytes, locale))
}

/** The DBC file and Rust's summary of it. Blocks, so call it only from the worker thread. */
fun loadDbcFile(resolver: ContentResolver, uri: Uri, locale: String): Pair<DbcFile, DbcSummary> {
    val (name, bytes) = readPickedFile(resolver, uri)
    val file = DbcFile(name, String(bytes, Charsets.UTF_8))
    return file to dbcSummary(file, locale)
}

/**
 * Runs the script over the adapter the caller holds (the Rust `script_run`) and writes the record
 * to [record]. Blocks until the run ends, so call it only from the scan worker thread (OD-A7). A
 * refused script sends nothing and has no record. A record that cannot be written is said so in
 * the lines, never silently dropped.
 */
fun runScriptOverAdapter(
    pipe: BytePipe,
    file: ScriptFile,
    device: String,
    evidence: ScriptEvidence,
    record: File,
    locale: String,
): ScriptOutcome =
    scanCall({ ScriptOutcome.NotRun(it) }) {
        val result = scriptRun(pipe, file.name, file.bytes, device, evidence.value, locale)
        if (result.refused) {
            ScriptOutcome.Done(result.lines)
        } else {
            ScriptOutcome.Done(result.lines + recordLine(result.lines, record, locale))
        }
    }

/**
 * Writes [lines] to a new [record] file. Returns why it could not be written, or null when it was.
 * It never overwrites: a file that already exists is a failure, so no earlier record is lost.
 */
fun writeRecordFile(lines: List<String>, record: File): String? = try {
    if (!record.createNewFile()) throw IOException("${record.name} already exists")
    record.writeText(lines.joinToString("\n", postfix = "\n"))
    null
} catch (e: IOException) {
    e.message ?: e.javaClass.simpleName
}

/** Writes the run's lines to a new record file and returns Rust's line for where it went or why not. */
private fun recordLine(lines: List<String>, record: File, locale: String): String =
    scriptRecordLine(record.path, writeRecordFile(lines, record), locale)

/** The Monitor line that says which DBC file it decodes with, or that none is loaded. */
fun dbcStatusLine(inUse: DbcDatabase?, locale: String): String =
    inUse?.let { dbcInUseLine(it.source(), locale) } ?: dbcNotLoadedLine(locale)

/**
 * The database Monitor decodes with, parsed from the chosen file. A file Rust refuses here gives
 * Rust's words in place of a database. Blocks, so call it only from the worker thread.
 */
fun loadDbcDatabase(file: DbcFile, locale: String): Pair<DbcDatabase?, String?> =
    scanCall<Pair<DbcDatabase?, String?>>({ null to it }) { dbcLoad(file, locale) to null }

/**
 * The Utilities page: a script (check, plan, run) and a DBC file (summary, use in Monitor). The
 * tabs switch between the two; the screens render what Rust wrote and forward the user's choices.
 * [onPlanScript] and [onRunScript] take the evidence the user chose, which Rust records.
 */
@Composable
fun UtilitiesScreen(
    state: UtilitiesUiState,
    enabled: Boolean,
    onPickScript: (Uri) -> Unit,
    onPlanScript: (ScriptEvidence) -> Unit,
    onRunScript: (ScriptEvidence) -> Unit,
    onDismissPlan: () -> Unit,
    onPickDbc: (Uri) -> Unit,
    onUseDbc: () -> Unit,
    onStopDbc: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var tab by rememberSaveable { mutableStateOf(UtilityTab.SCRIPT) }
    var evidence by rememberSaveable { mutableStateOf<ScriptEvidence?>(null) }

    Section(stringResource(R.string.utilities_title), modifier) {
        TabRow(selectedTabIndex = UtilityTab.entries.indexOf(tab)) {
            for (option in UtilityTab.entries) {
                Tab(
                    selected = tab == option,
                    onClick = { tab = option },
                    text = { Text(stringResource(option.labelRes)) },
                )
            }
        }
        when (tab) {
            UtilityTab.SCRIPT -> ScriptSection(state, enabled, evidence, { evidence = it }, onPickScript, onPlanScript)
            UtilityTab.DBC -> DbcSection(state, enabled, onPickDbc, onUseDbc, onStopDbc)
        }
    }

    state.scriptPlan?.let { plan ->
        val chosen = evidence
        if (chosen != null) {
            ScriptPlanDialog(
                plan = plan,
                titleRes = R.string.utilities_plan_title,
                runRes = R.string.utilities_run_button,
                onRun = {
                    onDismissPlan()
                    onRunScript(chosen)
                },
                onDismiss = onDismissPlan,
            )
        }
    }
}

@Composable
private fun ScriptSection(
    state: UtilitiesUiState,
    enabled: Boolean,
    evidence: ScriptEvidence?,
    onEvidence: (ScriptEvidence) -> Unit,
    onPick: (Uri) -> Unit,
    onPlan: (ScriptEvidence) -> Unit,
) {
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) onPick(uri)
    }
    val script = state.script
    Text(stringResource(R.string.utilities_script_hint))
    Button(onClick = { picker.launch(arrayOf("*/*")) }, enabled = enabled) {
        Text(stringResource(R.string.utilities_pick_script))
    }
    state.scriptNotice?.let { Text(it) }
    if (script != null) {
        ResultBox(stringResource(R.string.utilities_script_checked)) {
            script.review.lines.forEach { Text(it) }
        }
        Text(stringResource(R.string.utilities_evidence))
        for (option in ScriptEvidence.entries) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selected = evidence == option, onClick = { onEvidence(option) })
                Text(stringResource(option.labelRes))
            }
        }
        Button(
            onClick = { evidence?.let(onPlan) },
            enabled = enabled && !script.review.refused && evidence != null && state.scriptOutcome != ScriptOutcome.Running,
        ) { Text(stringResource(R.string.utilities_plan_button)) }
    }
    when (val outcome = state.scriptOutcome) {
        ScriptOutcome.Idle -> Unit
        ScriptOutcome.Running -> ResultMessage(stringResource(R.string.utilities_run_title), stringResource(R.string.utilities_running))
        is ScriptOutcome.NotRun -> ResultMessage(stringResource(R.string.utilities_run_not_completed), outcome.message)
        is ScriptOutcome.Done -> ResultBox(stringResource(R.string.utilities_run_title)) {
            outcome.lines.forEach { Text(it) }
        }
    }
    Text(stringResource(R.string.utilities_run_notice))
}

@Composable
private fun DbcSection(
    state: UtilitiesUiState,
    enabled: Boolean,
    onPick: (Uri) -> Unit,
    onUse: () -> Unit,
    onStop: () -> Unit,
) {
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) onPick(uri)
    }
    Text(stringResource(R.string.utilities_dbc_hint))
    Button(onClick = { picker.launch(arrayOf("*/*")) }, enabled = enabled) {
        Text(stringResource(R.string.utilities_pick_dbc))
    }
    state.dbcNotice?.let { Text(it) }
    state.dbcSummary?.let { summary ->
        ResultBox(stringResource(R.string.utilities_dbc_summary_title)) {
            summary.lines.forEach { Text(it) }
        }
        Button(onClick = onUse, enabled = enabled && summary.loaded) {
            Text(stringResource(R.string.utilities_dbc_use_button))
        }
    }
    if (state.dbcInUse != null) {
        Button(onClick = onStop, enabled = enabled) { Text(stringResource(R.string.utilities_dbc_stop_button)) }
    }
}

/**
 * The confirmation before a script run. Rust worded every line. A refused script has no Run button:
 * its one line says why nothing will be sent.
 */
/** The confirmation a run shows before anything is sent. Used by the script and the dashboard alike. */
@Composable
internal fun ScriptPlanDialog(
    plan: ScriptResult,
    @StringRes titleRes: Int,
    @StringRes runRes: Int,
    onRun: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(titleRes)) },
        text = { Text(plan.lines.joinToString("\n")) },
        confirmButton = {
            if (!plan.refused) {
                TextButton(onClick = onRun) { Text(stringResource(runRes)) }
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.common_cancel)) } },
    )
}
