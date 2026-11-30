package org.opendiag.app

import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.ScanException
import uniffi.opencardev_android.elm327AdapterInfo
import uniffi.opencardev_android.elm327CurrentData
import uniffi.opencardev_ffi.EcuOutcome
import uniffi.opencardev_ffi.EcuReading
import uniffi.opencardev_ffi.FfiException
import uniffi.opencardev_ffi.RefusalReason
import uniffi.opencardev_ffi.TransportReason

/** One entry per `FfiError` variant. The screen branches on this, never on message text. */
enum class FailureKind {
    Transport,
    Unsupported,
    Adapter,
    InvalidArgument,
    Protocol,
    NegativeResponse,
    Timeout,
    NotAuthorized,
    SessionClosed,
}

/** A failure by variant, with the variant's own fields as [detail] (empty if it has none). */
data class FailureView(val kind: FailureKind, val detail: String)

/** The `when` is exhaustive over the sealed `FfiException`, so a new variant breaks the build. */
fun describeFailure(error: FfiException): FailureView = when (error) {
    is FfiException.Transport -> FailureView(
        FailureKind.Transport,
        when (error.reason) {
            TransportReason.DISCONNECTED -> "disconnected"
            TransportReason.PERMISSION_DENIED -> "permission denied"
            TransportReason.RADIO_OFF -> "radio off"
            TransportReason.OTHER -> "other"
        },
    )
    is FfiException.Unsupported -> FailureView(FailureKind.Unsupported, error.capability)
    // An ELM327 reply has no numeric status, so its code is 0 and only the text is shown.
    is FfiException.Adapter -> FailureView(
        FailureKind.Adapter,
        if (error.code == 0u) error.description else "code ${error.code}: ${error.description}",
    )
    is FfiException.InvalidArgument -> FailureView(FailureKind.InvalidArgument, error.what)
    is FfiException.Protocol -> FailureView(FailureKind.Protocol, error.what)
    is FfiException.NegativeResponse -> FailureView(
        FailureKind.NegativeResponse,
        "service 0x%02X, code 0x%02X".format(error.service.toInt(), error.code.toInt()),
    )
    is FfiException.Timeout -> FailureView(FailureKind.Timeout, "")
    is FfiException.NotAuthorized -> FailureView(
        FailureKind.NotAuthorized,
        when (error.reason) {
            RefusalReason.EXPLICIT_VEHICLE -> "explicit vehicle required"
            RefusalReason.IDENTITY_ECU_MISMATCH -> "identity read from a different ECU"
            RefusalReason.IDENTITY_MISMATCH -> "identity mismatch"
            RefusalReason.IDENTITY_UNKNOWN -> "identity unknown"
            RefusalReason.CONFIRMATION_DECLINED -> "confirmation declined"
            RefusalReason.TOKEN_MISMATCH -> "authorization does not match this write"
        },
    )
    is FfiException.SessionClosed -> FailureView(FailureKind.SessionClosed, "")
}

data class PidValue(val pid: Int, val label: String, val text: String)

data class EcuFailure(val pid: Int, val failure: FailureView)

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
    data class Failed(val failure: FailureView) : ScanOutcome
}

/**
 * Runs one Rust call. A `ScanException.Failed` is mapped with [describeFailure] and handed to
 * [onFailure], so every screen turns the same failure into the same text.
 */
inline fun <T> scanCall(onFailure: (FailureView) -> T, call: () -> T): T =
    try {
        call()
    } catch (e: ScanException.Failed) {
        onFailure(describeFailure(e.error))
    }

/** Supported-PID bitmap: the most significant bit of byte 0 is PID `base + 1`. */
fun supportedPids(bitmap: ByteArray, base: Int = 0): List<Int> {
    val out = ArrayList<Int>()
    bitmap.forEachIndexed { byteIndex, byte ->
        for (bit in 0 until 8) {
            if (byte.toInt() and (0x80 shr bit) != 0) out += base + byteIndex * 8 + bit + 1
        }
    }
    return out
}

/** The PIDs the scan reads after the bitmap, with their SAE J1979 scaling. */
val DECODED_PIDS: Map<Int, (ByteArray) -> Pair<String, String>?> = mapOf(
    0x05 to { b -> b.firstOrNull()?.let { "Coolant temperature" to "${(it.toInt() and 0xFF) - 40} °C" } },
    0x0C to { b ->
        if (b.size >= 2) {
            val raw = ((b[0].toInt() and 0xFF) shl 8) or (b[1].toInt() and 0xFF)
            "Engine speed" to "${raw / 4} rpm"
        } else {
            null
        }
    },
    0x0D to { b -> b.firstOrNull()?.let { "Vehicle speed" to "${it.toInt() and 0xFF} km/h" } },
)

/**
 * Reads the supported-PID bitmap, then each PID in [DECODED_PIDS] that some ECU lists.
 * Blocks until the adapter answers or Rust times out, so call it only from the scan
 * worker thread, never the main thread (OD-A7).
 *
 * A failure of the first call (the adapter setup and the PID 0x00 bitmap) fails the whole
 * scan, because nothing has been read. A later call that fails as a whole is recorded as a
 * failure for that PID on each ECU that listed it, and the scan keeps what it already read.
 * Each call repeats the setup, so a setup failure on a later call is recorded the same way:
 * the error does not say which step failed.
 */
fun runScan(pipe: BytePipe): ScanOutcome {
    val supported = HashMap<Int, List<Int>>()
    val values = HashMap<Int, MutableList<PidValue>>()
    val failures = HashMap<Int, MutableList<EcuFailure>>()
    val ids = sortedSetOf<Int>()

    fun addFailure(id: Int, pid: Int, failure: FailureView) {
        failures.getOrPut(id) { mutableListOf() } += EcuFailure(pid, failure)
    }

    // Each ECU's result for one PID: remember the ECU, then keep its bytes or record its failure.
    fun record(pid: Int, readings: List<EcuReading>, onData: (id: Int, bytes: ByteArray) -> Unit) {
        for (reading in readings) {
            val id = reading.id.toInt()
            ids += id
            when (val outcome = reading.outcome) {
                is EcuOutcome.Data -> onData(id, outcome.bytes)
                is EcuOutcome.Failed -> addFailure(id, pid, describeFailure(outcome.error))
            }
        }
    }

    val bitmaps = scanCall({ return ScanOutcome.Failed(it) }) { elm327CurrentData(pipe, 0x00u) }
    record(0x00, bitmaps) { id, bytes -> supported[id] = supportedPids(bytes) }
    for ((pid, decode) in DECODED_PIDS) {
        val listing = supported.filterValues { pid in it }.keys
        if (listing.isEmpty()) continue
        val readings = scanCall({ failure ->
            for (id in listing) addFailure(id, pid, failure)
            null
        }) { elm327CurrentData(pipe, pid.toUByte()) } ?: continue
        record(pid, readings) { id, bytes ->
            decode(bytes)?.let { (label, text) ->
                values.getOrPut(id) { mutableListOf() } += PidValue(pid, label, text)
            }
        }
    }
    return ScanOutcome.Report(
        ids.map { id ->
            EcuReport(id, supported[id].orEmpty(), values[id].orEmpty(), failures[id].orEmpty())
        },
    )
}

/**
 * Reads the adapter's identity (read-only queries only). Blocks, so call it only from the
 * scan worker thread (OD-A7).
 */
fun identifyAdapter(pipe: BytePipe): AdapterUiState =
    scanCall({ AdapterUiState.Failed(it) }) { AdapterUiState.Info(elm327AdapterInfo(pipe)) }
