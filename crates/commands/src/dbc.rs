// SPDX-License-Identifier: GPL-3.0-only
//! The DBC summary the Utilities page shows: what a file holds and what the reader did not read.
//! The file is parsed by `opendiag-dbc`, and every line is worded in the catalogue. Opens no adapter.

use opencardev_dbc::Database;

use crate::error::Failure;
use crate::locale::output_locale;

/// Parses a DBC file's text. A file the reader refuses is a failure that names the file and, for a
/// refused line, its number. Monitor decodes with the database this returns.
pub fn parse_text(source: &str, text: &str) -> Result<Database, Failure> {
    opencardev_dbc::parse(source, text)
        .map_err(|error| Failure::Operation(error.message(source).render(output_locale())))
}

/// Parses a DBC file's text and returns its summary: the file's message and signal counts, then the
/// count of statements that were not read, when there are any. A file the reader refuses is a
/// failure that names the file and, for a refused line, its number.
pub fn summary_lines(source: &str, text: &str) -> Result<Vec<String>, Failure> {
    let locale = output_locale();
    opencardev_dbc::summary_lines(source, text, locale)
        .map_err(|error| Failure::Operation(error.message(source).render(locale)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BMS: &str = "VERSION \"\"\n\nBO_ 1024 BMS_STATUS: 8 BMS\n SG_ Voltage : 0|16@1+ (0.01,0) [0|655] \"V\" Gateway\n SG_ Current : 16|16@1- (0.1,0) [0|0] \"A\" Gateway\n\nBO_ 1025 BMS_TEMP: 8 BMS\n SG_ Cell : 0|8@1+ (1,0) [0|255] \"C\" Gateway\n";

    #[test]
    fn the_summary_counts_the_messages_and_signals_of_a_file() {
        let lines = summary_lines("bms.dbc", BMS).expect("summarised");
        assert_eq!(lines[0], "bms.dbc loaded: 2 message(s), 3 signal(s)");
    }

    #[test]
    fn a_refused_file_is_a_failure_that_names_the_file() {
        let Err(Failure::Operation(text)) = summary_lines("bad.dbc", "BO_ x") else {
            panic!("refused");
        };
        assert!(text.contains("bad.dbc"), "{text}");
    }
}
