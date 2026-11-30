package org.opendiag.app

private val CAN_ID_11_BIT = Regex("(?:0[xX])?[0-9A-Fa-f]{3}")
private val DID_TEXT = Regex("(?:0[xX])?[0-9A-Fa-f]{1,4}")

/**
 * An 11-bit CAN ID as exactly 3 hex digits, with or without a 0x prefix, 0x000 to 0x7FF.
 * Null for anything else. 29-bit IDs are refused in this step, so "1FFFFFFF" is null.
 */
fun parseCanId(text: String): Int? {
    val trimmed = text.trim()
    if (!CAN_ID_11_BIT.matches(trimmed)) return null
    val value = trimmed.removePrefix("0x").removePrefix("0X").toInt(16)
    return value.takeIf { it <= 0x7FF }
}

/** A data identifier as 1 to 4 hex digits, with or without a 0x prefix. Null for anything else. */
fun parseDid(text: String): Int? {
    val trimmed = text.trim()
    if (!DID_TEXT.matches(trimmed)) return null
    return trimmed.removePrefix("0x").removePrefix("0X").toInt(16)
}

/** The first two sentences of the send dialogs that may start the adapter's AUTO protocol search. */
const val AUTO_SEARCH_NOTICE =
    "Read-only. If the adapter has not found the vehicle's protocol yet, it first searches the bus for it " +
        "(AUTO), which can put its own traffic on the bus."

/** The sentence the confirmation dialog shows before anything is sent. */
fun describeRequest(requestId: Int, responseId: Int, did: Int): String =
    (
        "$AUTO_SEARCH_NOTICE It then transmits ReadDataByIdentifier 0x22 %04X, " +
            "a diagnostic read, not a write service, to ECU %03X (reply %03X)."
        ).format(did, requestId, responseId)
