package org.opendiag.app

private val PAIR_SEPARATOR = Regex("[,\\r\\n]+")
private const val MAX_ECU_PAIRS = 32

/** One ECU to probe: the CAN ID the tester sends on and the CAN ID the ECU replies on. */
data class EcuPair(val requestId: Int, val responseId: Int)

/**
 * Pairs written as REQUEST:REPLY, for example "7E0:7E8", separated by commas or new lines.
 * Each side is an 11-bit ID as in [parseCanId]. Accepts 1 to 32 pairs; null for anything else,
 * including empty input. Blank entries from doubled or trailing separators are skipped.
 */
fun parseEcuPairs(text: String): List<EcuPair>? {
    val entries = text.split(PAIR_SEPARATOR).map { it.trim() }.filter { it.isNotEmpty() }
    if (entries.isEmpty() || entries.size > MAX_ECU_PAIRS) return null
    val pairs = ArrayList<EcuPair>(entries.size)
    for (entry in entries) {
        val sides = entry.split(":")
        if (sides.size != 2) return null
        val requestId = parseCanId(sides[0]) ?: return null
        val responseId = parseCanId(sides[1]) ?: return null
        pairs.add(EcuPair(requestId, responseId))
    }
    return pairs
}

/** The sentence the confirmation dialog shows before anything is sent. */
fun describeFindEcus(pairs: List<EcuPair>): String {
    val listed = pairs.joinToString(", ") { "%03X (reply %03X)".format(it.requestId, it.responseId) }
    return "Read-only. If the adapter has not found the vehicle's protocol yet, it first searches the bus for it " +
        "(AUTO), which can put its own traffic on the bus. It then transmits TesterPresent (0x3E 00), a diagnostic " +
        "request, not a write service, to each listed request ID: $listed."
}
