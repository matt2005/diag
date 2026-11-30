package org.opendiag.app

import uniffi.opencardev_android.BytePipe
import uniffi.opencardev_android.ScanException
import uniffi.opencardev_android.elm327AdapterInfo
import uniffi.opencardev_android.elm327CurrentData
import uniffi.opencardev_ffi.EcuOutcome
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

    val bitmaps = try {
        elm327CurrentData(pipe, 0x00u)
    } catch (e: ScanException.Failed) {
        return ScanOutcome.Failed(describeFailure(e.error))
    }
    for (reading in bitmaps) {
        val id = reading.id.toInt()
        ids += id
        when (val outcome = reading.outcome) {
            is EcuOutcome.Data -> supported[id] = supportedPids(outcome.bytes)
            is EcuOutcome.Failed ->
                failures.getOrPut(id) { mutableListOf() } += EcuFailure(0x00, describeFailure(outcome.error))
        }
    }
    for ((pid, decode) in DECODED_PIDS) {
        val listing = supported.filterValues { pid in it }.keys
        if (listing.isEmpty()) continue
        val readings = try {
            elm327CurrentData(pipe, pid.toUByte())
        } catch (e: ScanException.Failed) {
            val failure = describeFailure(e.error)
            for (id in listing) failures.getOrPut(id) { mutableListOf() } += EcuFailure(pid, failure)
            continue
        }
        for (reading in readings) {
            val id = reading.id.toInt()
            ids += id
            when (val outcome = reading.outcome) {
                is EcuOutcome.Data -> decode(outcome.bytes)?.let { (label, text) ->
                    values.getOrPut(id) { mutableListOf() } += PidValue(pid, label, text)
                }
                is EcuOutcome.Failed ->
                    failures.getOrPut(id) { mutableListOf() } += EcuFailure(pid, describeFailure(outcome.error))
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
    try {
        AdapterUiState.Info(elm327AdapterInfo(pipe))
    } catch (e: ScanException.Failed) {
        AdapterUiState.Failed(describeFailure(e.error))
    }
