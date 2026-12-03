// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import uniffi.opencardev_ffi.InputException

/** What Rust made of one form field: the value, or the sentence it words for the refusal. */
sealed interface Parsed<out T> {
    data class Ok<T>(val value: T) : Parsed<T>
    data class Bad(val message: String) : Parsed<Nothing>
}

/** Runs one Rust parser. The app words nothing itself, so a refusal shows Rust's text as it is. */
inline fun <T> parsed(parse: () -> T): Parsed<T> =
    try {
        Parsed.Ok(parse())
    } catch (e: InputException.Invalid) {
        Parsed.Bad(e.text)
    }

/** The value, or null while the field is refused. */
fun <T> Parsed<T>.valueOrNull(): T? = (this as? Parsed.Ok)?.value

/** The refusal text, or null while the field is accepted. */
fun Parsed<*>.errorOrNull(): String? = (this as? Parsed.Bad)?.message
