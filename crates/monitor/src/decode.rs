// SPDX-License-Identifier: GPL-3.0-only
//! Decoding captured frames with a DBC database. The decoder only reads frames: it never opens a
//! transport and never writes to a bus.

use opencardev_dbc::Database;
use opencardev_present::{Locale, Message};

use crate::format::MonitorFrame;

/// A signal database and the locale its decoded lines are worded in. A frontend passes its own
/// locale; the monitor does not read the environment.
#[derive(Debug, Clone, Copy)]
pub struct Decoder<'a> {
    pub database: &'a Database,
    pub locale: Locale,
}

/// One screen line per signal the frame carries. Each line names the file it came from, so a
/// decoded value is never shown as a fact about the car on its own.
pub fn decoded_lines(frame: &MonitorFrame, decoder: Decoder<'_>) -> Vec<String> {
    let source = decoder.database.source();
    decoder
        .database
        .decode(frame.id, frame.extended, &frame.data)
        .iter()
        .map(|decoded| {
            let value = decoded.value_text();
            Message::DbcSignal {
                source,
                message: decoded.message,
                signal: decoded.signal,
                value: &value,
                unit: decoded.unit,
                text: decoded.text.unwrap_or(""),
            }
            .render(decoder.locale)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use opencardev_dbc::parse;

    use super::*;
    use crate::format::{LogFormat, read_log};

    const FILE: &str = "\
BO_ 256 STATUS: 8 ECU
 SG_ Voltage : 0|16@1+ (0.01,0) [0|655.35] \"V\" Vector__XXX
 SG_ Mode : 16|2@1+ (1,0) [0|3] \"\" Vector__XXX

VAL_ 256 Mode 0 \"off\" 1 \"on\" ;
";

    fn frame(id: u32, data: &[u8]) -> MonitorFrame {
        MonitorFrame {
            elapsed_us: 0,
            id,
            extended: false,
            data: data.to_vec(),
            lost_before: false,
        }
    }

    #[test]
    fn each_signal_of_a_frame_is_one_line_that_names_its_file() {
        let database = parse("bms.dbc", FILE).expect("valid file");
        let decoder = Decoder {
            database: &database,
            locale: Locale::EnglishUs,
        };
        // Voltage 0x1F4 = 500 -> 5 V; Mode 1 = "on".
        let lines = decoded_lines(&frame(256, &[0xF4, 0x01, 0x01]), decoder);
        assert_eq!(
            lines,
            vec![
                "STATUS.Voltage = 5 V, from bms.dbc".to_owned(),
                "STATUS.Mode = 1 (on), from bms.dbc".to_owned(),
            ]
        );
    }

    #[test]
    fn a_frame_no_message_describes_gives_no_lines() {
        let database = parse("bms.dbc", FILE).expect("valid file");
        let decoder = Decoder {
            database: &database,
            locale: Locale::EnglishUs,
        };
        assert!(decoded_lines(&frame(999, &[0; 8]), decoder).is_empty());
    }

    #[test]
    fn the_pseudo_locale_reads_the_same_lines_with_their_parameters_untouched() {
        let database = parse("bms.dbc", FILE).expect("valid file");
        let decoder = Decoder {
            database: &database,
            locale: Locale::Pseudo,
        };
        let lines = decoded_lines(&frame(256, &[0xF4, 0x01, 0x01]), decoder);
        // The file's words and numbers survive the pseudo-locale; the sentence around them
        // is the part that changes.
        assert!(lines[0].contains("Voltage"), "{}", lines[0]);
        assert!(lines[0].contains("bms.dbc"), "{}", lines[0]);
    }

    /// END TO END, on a recorded vehicle capture. Reads a monitor log saved on the bench from
    /// `logs/`, decodes every frame with the ThinkCity example file, and checks that the
    /// frames it names decode and that each decoded line names its file. Needs the workspace
    /// root beside the repository, so it is run on purpose, not in the container: set
    /// `OPENDIAG_WORKSPACE_ROOT` to that folder and pass `--ignored`.
    #[test]
    #[ignore = "reads a recorded capture and an example DBC from the workspace root"]
    fn a_recorded_capture_decodes_with_an_example_dbc() {
        let root = std::env::var_os("OPENDIAG_WORKSPACE_ROOT")
            .map(std::path::PathBuf::from)
            .expect("set OPENDIAG_WORKSPACE_ROOT to the folder that holds OpenCarDev-Diag");
        let capture = root.join("OpenCarDev-Diag/logs/monitor-20261209-124920.log");
        let dbc = root.join("SavvyCAN-Windows_x64/examples/ThinkCity.dbc");
        let capture_text = std::fs::read_to_string(&capture).expect("the capture");
        let dbc_text = std::fs::read_to_string(&dbc).expect("the example file");
        let source = dbc.to_string_lossy().into_owned();

        let frames = read_log(&capture_text, LogFormat::Candump).expect("a whole capture");
        let database = parse(&source, &dbc_text).expect("the example file");
        let decoder = Decoder {
            database: &database,
            locale: Locale::EnglishUs,
        };
        let lines: Vec<String> = frames
            .iter()
            .flat_map(|frame| decoded_lines(frame, decoder))
            .collect();

        eprintln!(
            "capture: {} frames; {} messages in the file, {} statements not read; {} decoded lines",
            frames.len(),
            database.messages().count(),
            database.skipped(),
            lines.len()
        );
        assert!(!frames.is_empty(), "the capture has no frames");
        assert!(
            !lines.is_empty(),
            "no frame of the capture matches the file"
        );
        assert!(
            lines
                .iter()
                .all(|line| line.contains(&format!("from {source}"))),
            "a decoded line does not name its file"
        );
    }
}
