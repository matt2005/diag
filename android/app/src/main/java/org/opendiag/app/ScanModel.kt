// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.ScanException
import uniffi.opencardev_android.elm327AdapterInfo
import uniffi.opencardev_android.elm327ScanCurrentData
import uniffi.opencardev_ffi.describeFailure

data class PidValue(val pid: Int, val label: String, val text: String)

/** [failure] is the text Rust words for the error, shown as it is. */
data class EcuFailure(val pid: Int, val failure: String)

/** What one responding ECU returned over the whole scan. */
data class EcuReport(
    val id: Int,
    /** Mode 01 PIDs from the PID 0x00 bitmap. Empty if that read failed for this ECU. */
    val supportedPids: List<Int>,
    val values: List<PidValue>,
    val failures: List<EcuFailure>,
)

sealed interface ScanOutcome {
    data class Report(val ecus: List<EcuReport>) : ScanOutcome
    data class Failed(val failure: String) : ScanOutcome
}

/**
 * Runs one Rust call. A `ScanException.Failed` is worded by Rust's `describeFailure` and the text
 * handed to [onFailure], so every screen, and the CLI, shows the same text for the same failure.
 */
inline fun <T> scanCall(onFailure: (String) -> T, call: () -> T): T =
    try {
        call()
    } catch (e: ScanException.Failed) {
        onFailure(describeFailure(e.error, appLocaleTag()))
    }

/**
 * Runs the current-data scan in Rust (`elm327_scan_current_data`): the supported-PID bitmap, then each
 * PID the scan decodes that some ECU lists. Rust decodes and words every value and failure, and the
 * desktop GUI runs the same scan. Blocks until the adapter answers or Rust times out, so call it
 * only from the scan worker thread, never the main thread (OD-A7).
 *
 * A failure of the first call (the adapter setup and the PID 0x00 bitmap) fails the whole scan,
 * because nothing has been read. A later call that fails as a whole is recorded as a failure for
 * that PID on each ECU that listed it, and the scan keeps what it already read.
 */
fun runScan(pipe: BytePipe): ScanOutcome =
    scanCall({ ScanOutcome.Failed(it) }) {
        ScanOutcome.Report(
            elm327ScanCurrentData(pipe, appLocaleTag()).map { ecu ->
                EcuReport(
                    id = ecu.id.toInt(),
                    supportedPids = ecu.supportedPids.map { it.toInt() },
                    values = ecu.values.map { PidValue(it.pid.toInt(), it.label, it.text) },
                    failures = ecu.failures.map { EcuFailure(it.pid.toInt(), it.failure) },
                )
            },
        )
    }

/**
 * Reads the adapter's identity (read-only queries only). Blocks, so call it only from the
 * scan worker thread (OD-A7).
 */
fun identifyAdapter(pipe: BytePipe): AdapterUiState =
    scanCall({ AdapterUiState.Failed(it) }) { AdapterUiState.Info(elm327AdapterInfo(pipe)) }
