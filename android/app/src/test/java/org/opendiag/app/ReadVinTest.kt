// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.opencardev_ffi.VinMethod
import uniffi.opencardev_ffi.describeReadVin

/** SIMULATED evidence (JVM): the selector's mapping onto the method Rust is told, with no adapter. */
class ReadVinTest {
    @Test
    fun theSelectorOffersTheThreeMethodsAndTheFirstIsTheDidRead() {
        assertEquals(listOf(VinChoice.DID, VinChoice.OBD, VinChoice.FUNCTIONAL), VinChoice.entries)
        assertEquals(VinChoice.DID, VinChoice.entries.first())
    }

    @Test
    fun eachChoiceIsTheMethodOfTheSameName() {
        assertEquals(VinMethod.DID, VinChoice.DID.method)
        assertEquals(VinMethod.OBD, VinChoice.OBD.method)
        assertEquals(VinMethod.FUNCTIONAL, VinChoice.FUNCTIONAL.method)
    }

    @Test
    fun onlyTheFunctionalChoiceNamesNoEcu() {
        assertTrue(VinChoice.DID.namesOneEcu)
        assertTrue(VinChoice.OBD.namesOneEcu)
        assertFalse(VinChoice.FUNCTIONAL.namesOneEcu)
    }

    @Test
    fun theToggleOffersElm327ThenJ2534AndTheFirstIsTheExistingPath() {
        assertEquals(listOf(VinTransport.ELM327, VinTransport.J2534), VinTransport.entries)
        assertEquals(VinTransport.ELM327, VinTransport.entries.first())
    }

    @Test
    fun theDialogIsTheTextRustWordsForTheChosenTransport() {
        val elm327 = vinDialogText(VinTransport.ELM327, VinMethod.DID, 0x7E0u, 0x7E8u)
        val j2534 = vinDialogText(VinTransport.J2534, VinMethod.DID, 0x7E0u, 0x7E8u)
        // ELM327 keeps the text it had; J2534 is Rust's own and says the request is transmitted.
        assertEquals(describeReadVin(VinMethod.DID, 0x7E0u, 0x7E8u), elm327)
        assertTrue(j2534.contains("J2534"))
        assertTrue(j2534.contains("is transmitted on the bus"))
        assertFalse(j2534 == elm327)
    }

    @Test
    fun theDialogIsTheTextRustWordsForTheChosenMethod() {
        assertTrue(describeReadVin(VinMethod.DID, 0x7E0u, 0x7E8u).contains("0x22 F190"))
        assertTrue(describeReadVin(VinMethod.OBD, 0x7E0u, 0x7E8u).contains("mode 09 PID 02"))
        assertTrue(describeReadVin(VinMethod.FUNCTIONAL, 0u, 0u).contains("every ECU"))
    }
}
