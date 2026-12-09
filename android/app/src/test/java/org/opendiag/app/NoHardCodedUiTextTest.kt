// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Keeps the app's own UI text in `res/values/strings.xml`, so it can be translated. A string literal in
 * a Compose text call (`Text(`, `Section(`, `ResultMessage(`, `ResultBox(`, `IdField(`, `FailureBox(`,
 * `ConfirmSend(`) or in a `label =`, `title =`, `text =`, `confirmLabel =`, `runLabel =`,
 * `contentDescription =`, `supportingText =` argument fails this test unless it is in [ALLOWED].
 * Text worded by the Rust core arrives as a value, not as a literal, so it never trips this.
 *
 * It reads the Kotlin source, so it is a guard, not a parser: it strips comments, finds the call, and
 * looks for literals inside its balanced argument list.
 */
class NoHardCodedUiTextTest {
    companion object {
        /** The literals that may stay in a text call, each with the reason it is not translatable text. */
        val ALLOWED: Map<String, String> = mapOf(
            // The separator that joins the lines Rust worded into one monospace block; no words in it.
            "\\n" to "line separator between Rust-worded lines",
        )

        private val CALLS = Regex("""\b(Text|Section|ResultMessage|ResultBox|IdField|FailureBox|ConfirmSend)\s*\(""")
        private val NAMED_ARGS =
            Regex("""\b(label|title|text|confirmLabel|runLabel|contentDescription|supportingText)\s*=(?!=)""")
        private val DECLARATION_BEFORE = Regex("""(\bfun\s+|\bval\s+|\bvar\s+)$""")
    }

    /** One literal found where UI text belongs. */
    data class Violation(val file: String, val line: Int, val literal: String)

    @Test
    fun appSourceHasNoHardCodedUiText() {
        val dir = File("src/main/java/org/opendiag/app")
        assertTrue("source directory not found from ${File(".").absolutePath}", dir.isDirectory)
        val violations = dir.walkTopDown()
            .filter { it.isFile && it.extension == "kt" }
            .flatMap { file -> findHardCodedUiText(file.readText(), file.name).asSequence() }
            .toList()
        assertTrue(
            "Hard-coded UI text found. Add the text to res/values/strings.xml and use " +
                "stringResource(R.string.name) instead (or add it to ALLOWED in this test with a reason " +
                "if it is not words):\n" +
                violations.joinToString("\n") { "  ${it.file}:${it.line}: \"${it.literal}\"" },
            violations.isEmpty(),
        )
    }

    @Test
    fun theCheckSeesLiteralsInTextCalls() {
        val samples = listOf(
            """Text("Hello")""",
            """Section("Hello", modifier)""",
            "Text(\n    \"Hello\",\n)",
            """Button(onClick = {}) { Text("Hello") }""",
            """ConfirmSend(title = "Hello", text = x, confirmLabel = y)""",
            """val x = Foo(label = { Text("Hello ${'$'}{a}") })""",
            """Text(if (b) "Hello" else other)""",
            """ResultMessage(heading, "Hello")""",
        )
        for (sample in samples) {
            assertTrue("not detected: $sample", findHardCodedUiText(sample, "Sample.kt").isNotEmpty())
        }
    }

    @Test
    fun theCheckIgnoresResourcesCommentsAndOtherCode() {
        val samples = listOf(
            """Text(stringResource(R.string.hello))""",
            """Text(state.message)""",
            """// Text("Hello") in a comment""",
            "/* Text(\"Hello\") */",
            """fun Section(title: String?, modifier: Modifier) {}""",
            """val text = "Hello"""",
            """Text(lines.joinToString("\n"))""",
            """log("Hello")""",
        )
        for (sample in samples) {
            assertEquals("wrongly flagged: $sample", emptyList<Violation>(), findHardCodedUiText(sample, "Sample.kt"))
        }
    }

    private fun findHardCodedUiText(source: String, file: String): List<Violation> {
        val code = blankComments(source)
        val spans = mutableListOf<IntRange>()
        for (m in CALLS.findAll(code)) {
            if (DECLARATION_BEFORE.containsMatchIn(code.substring(0, m.range.first))) continue
            spans += argumentSpan(code, m.range.last + 1, closing = ')')
        }
        for (m in NAMED_ARGS.findAll(code)) {
            if (DECLARATION_BEFORE.containsMatchIn(code.substring(0, m.range.first))) continue
            spans += namedArgumentSpan(code, m.range.last + 1)
        }
        val found = sortedMapOf<Int, String>()
        for (span in spans) {
            for ((start, text) in literalsIn(code, span)) {
                if (text !in ALLOWED) found[start] = text
            }
        }
        return found.map { (start, text) ->
            Violation(file, code.substring(0, start).count { it == '\n' } + 1, text)
        }
    }

    /** [code] with comments replaced by spaces (newlines kept), so line numbers stay right. */
    private fun blankComments(code: String): String {
        val out = StringBuilder(code)
        var i = 0
        while (i < code.length) {
            val c = code[i]
            when {
                c == '"' -> i = skipString(code, i)
                c == '\'' -> i = skipChar(code, i)
                code.startsWith("//", i) -> {
                    while (i < code.length && code[i] != '\n') out[i++] = ' '
                }
                code.startsWith("/*", i) -> {
                    var depth = 0
                    while (i < code.length) {
                        if (code.startsWith("/*", i)) {
                            depth++
                            out[i++] = ' '
                            out[i++] = ' '
                        } else if (code.startsWith("*/", i)) {
                            depth--
                            out[i++] = ' '
                            out[i++] = ' '
                            if (depth == 0) break
                        } else {
                            if (code[i] != '\n') out[i] = ' '
                            i++
                        }
                    }
                }
                else -> i++
            }
        }
        return out.toString()
    }

    /** Index just after the character literal at [from] (`'x'`, `'\n'`), or after the quote if it is not one. */
    private fun skipChar(code: String, from: Int): Int {
        val end = code.indexOf('\'', from + (if (code.getOrNull(from + 1) == '\\') 3 else 2))
        return if (end in from + 1..from + 8) end + 1 else from + 1
    }

    /** Index just after the string literal starting at [from] (handles `\"`, `${...}` and raw strings). */
    private fun skipString(code: String, from: Int): Int {
        if (code.startsWith("\"\"\"", from)) {
            val end = code.indexOf("\"\"\"", from + 3)
            return if (end < 0) code.length else end + 3
        }
        var i = from + 1
        while (i < code.length) {
            when {
                code[i] == '\\' -> i += 2
                code[i] == '"' -> return i + 1
                code.startsWith("\${", i) -> i = skipBraces(code, i + 1)
                else -> i++
            }
        }
        return code.length
    }

    /** Index just after the `{...}` that opens at [from], skipping strings inside it. */
    private fun skipBraces(code: String, from: Int): Int {
        var depth = 0
        var i = from
        while (i < code.length) {
            when (code[i]) {
                '"' -> { i = skipString(code, i); continue }
                '{' -> depth++
                '}' -> { depth--; if (depth == 0) return i + 1 }
            }
            i++
        }
        return code.length
    }

    /** The range from [from] to the [closing] bracket that ends the argument list opened just before it. */
    private fun argumentSpan(code: String, from: Int, closing: Char): IntRange {
        var depth = 0
        var i = from
        while (i < code.length) {
            val c = code[i]
            when {
                c == '"' -> { i = skipString(code, i); continue }
                c == '\'' -> { i = skipChar(code, i); continue }
                c == '(' || c == '{' || c == '[' -> depth++
                c == ')' || c == '}' || c == ']' -> {
                    if (depth == 0) return from until i
                    depth--
                }
            }
            i++
        }
        return from until code.length
    }

    /** The expression of one named argument: up to the next comma, or closing bracket, at its own level. */
    private fun namedArgumentSpan(code: String, from: Int): IntRange {
        var depth = 0
        var i = from
        while (i < code.length) {
            val c = code[i]
            when {
                c == '"' -> { i = skipString(code, i); continue }
                c == '\'' -> { i = skipChar(code, i); continue }
                c == '(' || c == '{' || c == '[' -> depth++
                c == ')' || c == '}' || c == ']' -> {
                    if (depth == 0) return from until i
                    depth--
                }
                c == ',' && depth == 0 -> return from until i
                c == '\n' && depth == 0 && code.substring(from, i).isNotBlank() -> return from until i
            }
            i++
        }
        return from until code.length
    }

    /** Every string literal inside [span] (start index and raw content), including ones inside `${...}`. */
    private fun literalsIn(code: String, span: IntRange): List<Pair<Int, String>> {
        val found = mutableListOf<Pair<Int, String>>()
        var i = span.first
        while (i < span.last + 1 && i < code.length) {
            if (code[i] == '"') {
                val end = skipString(code, i)
                val raw = code.substring(i + 1, maxOf(i + 1, end - 1))
                found += i to raw
                // A literal inside a template of this one counts too.
                var j = i + 1
                while (j < end - 1) {
                    if (code.startsWith("\${", j)) {
                        val close = skipBraces(code, j + 1)
                        found += literalsIn(code, (j + 2) until (close - 1))
                        j = close
                    } else {
                        j++
                    }
                }
                i = end
            } else {
                i++
            }
        }
        return found
    }
}
