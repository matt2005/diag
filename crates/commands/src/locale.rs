// SPDX-License-Identifier: GPL-3.0-only
//! The language the command line and the desktop window word their results in.
//!
//! The Android app passes its locale to the shared core with each call. The command line and
//! the desktop window reach the same wording through this crate, where a failure is worded as
//! it is converted (`Failure::from(CoreError)`), which has no room for an argument, so they set
//! the locale once for the process: the command line from the environment, the desktop window
//! from the webview's language. Everything else takes the locale as an argument.

use std::sync::OnceLock;

use opencardev_present::Locale;

static OUTPUT_LOCALE: OnceLock<Locale> = OnceLock::new();

/// Sets the locale for this process. Only the first call counts, so a frontend sets it at
/// start-up; a later call is ignored.
pub fn set_output_locale(locale: Locale) {
    let _ = OUTPUT_LOCALE.set(locale);
}

/// The locale results are worded in: the one set at start-up, or else the one the environment
/// names (`LC_ALL`, `LC_MESSAGES`, `LANG`), or else the default.
pub fn output_locale() -> Locale {
    *OUTPUT_LOCALE.get_or_init(|| Locale::from_posix_environment(|name| std::env::var(name).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_locale_is_fixed_once_chosen() {
        // The environment of the test process decides the first answer; whatever it is, it
        // stays, and a later set does not change it.
        let first = output_locale();
        set_output_locale(Locale::Pseudo);
        assert_eq!(output_locale(), first);
    }
}
