// SPDX-License-Identifier: GPL-3.0-only
//! The version every program of this project reports.

/// The version of this build. Release and CI builds set `OPENCARDEV_VERSION` to the version
/// GitVersion computed from the git history, so the command line, the Android app and the desktop
/// window all report the same one. A local build without it reports the crate's own version.
pub const VERSION: &str = match option_env!("OPENCARDEV_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => env!("CARGO_PKG_VERSION"),
};

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn the_version_is_never_empty() {
        assert!(!VERSION.is_empty());
    }
}
