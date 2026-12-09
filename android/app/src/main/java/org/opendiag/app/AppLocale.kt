// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.util.Locale

/**
 * The language tag passed to the Rust core with every call that words a failure. The core turns it
 * into its own locale and words the message in it; a language it has no translation for gets the
 * default. This is the one place the app reads the phone's language.
 */
fun appLocaleTag(): String = Locale.getDefault().toLanguageTag()
