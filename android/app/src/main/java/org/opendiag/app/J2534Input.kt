package org.opendiag.app

private val TIMEOUT_TEXT = Regex("[0-9]{1,5}")

/** A read timeout as a decimal integer, 1 to 30000 ms. Null for anything else. */
fun parseTimeoutMs(text: String): Int? {
    val trimmed = text.trim()
    if (!TIMEOUT_TEXT.matches(trimmed)) return null
    return trimmed.toInt().takeIf { it in 1..30000 }
}

/** The sentence the confirmation dialog shows before the adapter is switched to J2534 mode. */
fun describeJ2534Read(requestId: Int, responseId: Int, timeoutMs: Int): String =
    ("Listen-only, read-only. The adapter is switched to J2534 mode and listens for CAN messages for up to %d ms " +
        "(request ID %03X, reply ID %03X). Nothing is transmitted on the bus. " +
        "The adapter returns to ELM327 mode when the USB connection closes.")
        .format(timeoutMs, requestId, responseId)
