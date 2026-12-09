// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * British English is the American strings with the few differently spelt words replaced
 * (`res/values-en-rGB/strings.xml`); Android falls back to `res/values/strings.xml` for the rest.
 * This keeps the two files honest, and fails when a new string uses an American spelling that has
 * no British override, so a spelling difference is not forgotten when a string is added.
 */
class EnglishGbStringsTest {
    private val default = strings("src/main/res/values/strings.xml")
    private val british = strings("src/main/res/values-en-rGB/strings.xml")

    private fun strings(path: String): Map<String, String> {
        val file = File(path)
        assertTrue("$path not found from ${File(".").absolutePath}", file.isFile)
        return Regex("""<string name="([a-z0-9_]+)">(.*?)</string>""", RegexOption.DOT_MATCHES_ALL)
            .findAll(file.readText())
            .associate { it.groupValues[1] to it.groupValues[2] }
    }

    private fun placeholders(text: String) = Regex("""%\d\$[sd]""").findAll(text).map { it.value }.toList()

    @Test
    fun everyBritishStringOverridesAnAmericanOneAndDiffersFromIt() {
        assertTrue(british.isNotEmpty())
        for ((name, text) in british) {
            val american = default[name]
            assertTrue("$name is in values-en-rGB but not in values", american != null)
            assertNotEquals("$name is the same in en-GB: delete it from values-en-rGB", american, text)
            assertEquals("$name changes its placeholders", placeholders(american!!), placeholders(text))
        }
    }

    @Test
    fun anAmericanSpellingHasABritishOverride() {
        // Word stems that differ between the two. A string containing one needs an en-GB entry.
        val american = Regex(
            "(?i)authoriz|color|normaliz|behavior|organiz|analyz|recogniz|initializ|" +
                "summariz|customiz|minimiz|maximiz|synchroniz|center|catalog(?!ue)|gray|license|favorite",
        )
        for ((name, text) in default) {
            if (american.containsMatchIn(text)) {
                assertTrue(
                    "$name uses an American spelling ($text): add its British form to " +
                        "res/values-en-rGB/strings.xml",
                    name in british,
                )
            }
        }
    }
}
