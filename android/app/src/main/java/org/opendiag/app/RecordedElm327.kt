// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

/**
 * SIMULATED. Hand-written ELM327 text in the shape an adapter sends; not captured from
 * any device or vehicle. It answers each command it knows, in chunks of [chunkSize] bytes,
 * and stays silent for anything else (like an adapter with nothing to say).
 */
class RecordedElm327(
    private val replies: Map<String, String> = DEMO_REPLIES,
    private val chunkSize: Int = 7,
) : ByteSource {
    /** Every command received, without its CR, in order. */
    val written = mutableListOf<String>()

    override fun onWrite(written: ByteArray): List<ByteArray> {
        val command = String(written, Charsets.US_ASCII).trimEnd('\r')
        this.written += command
        val reply = replies[command] ?: return emptyList()
        return reply.toByteArray(Charsets.US_ASCII).toList().chunked(chunkSize).map { it.toByteArray() }
    }

    companion object {
        /**
         * The Rust `initialise` sequence, in order: the `ATI` identity check (the first line must
         * start with `ELM327`), then each setting answered OK. The protocol stays on AUTO.
         */
        val SETUP: Map<String, String> = mapOf(
            "ATI" to "ATI\rELM327 v2.3\r\r>",
            "ATE0" to "ATE0\rOK\r\r>",
            "ATH1" to "ATH1\rOK\r\r>",
            "ATS1" to "ATS1\rOK\r\r>",
            "ATAR" to "ATAR\rOK\r\r>",
            "ATSH7DF" to "ATSH7DF\rOK\r\r>",
        )

        /**
         * Two ECUs, 0x7E8 and 0x7E9, both answering every request in `decodedPidNumbers()`. AUTO has
         * found protocol 6 (ISO 15765-4 CAN 11/500), which the Rust `ATDPN` check after a bus
         * request accepts.
         */
        val DEMO_REPLIES: Map<String, String> = SETUP + mapOf(
            "ATDPN" to "ATDPN\rA6\r\r>",
            "0100" to "0100\rSEARCHING...\r7E8 06 41 00 BE 3E A8 13 \r7E9 06 41 00 98 18 00 01 \r\r>",
            "0105" to "0105\r7E8 03 41 05 5A \r7E9 03 41 05 5C \r\r>",
            "010C" to "010C\r7E8 04 41 0C 1A F8 \r7E9 04 41 0C 0B B8 \r\r>",
            "010D" to "010D\r7E8 03 41 0D 3C \r7E9 03 41 0D 3C \r\r>",
        )
    }
}
