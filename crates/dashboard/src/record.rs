// SPDX-License-Identifier: GPL-3.0-only
//! The CSV file a recording writes (D5): a few `#` lines that name the run, then one row per cycle.
//! The cells are numbers, tile names and state ids, never words, so the file reads the same in
//! every language.
//!
//! `opencardev-vehicle-data`'s `csv.rs` only reads CSV, so this module writes its own small format.

use opencardev_present::format_number;

use crate::run::{Recording, Sample};

/// One cycle's row: its number, its first sample's time, and each tile's (value, state) cells.
type CycleRow = (u64, u64, Vec<(String, String)>);

/// What the `#` lines of a recording name. The caller fills these in; this module only writes them.
pub struct RecordHeader<'a> {
    pub file: &'a str,
    pub fingerprint: &'a str,
    pub device: &'a str,
    pub transport: &'a str,
    pub evidence: &'a str,
}

/// The lines of a recording: the header, the column names, then one row per cycle with each tile's
/// value and state, in file order. A tile with no sample in a cycle has empty cells. `names` lists
/// the tiles in the order the file gives them.
pub fn recording_lines(
    header: &RecordHeader<'_>,
    names: &[&str],
    recording: &Recording,
) -> Vec<String> {
    let mut lines = vec![
        format!("# file,{}", cell(header.file)),
        format!("# fingerprint,{}", cell(header.fingerprint)),
        format!("# device,{}", cell(header.device)),
        format!("# transport,{}", cell(header.transport)),
        format!("# evidence,{}", cell(header.evidence)),
    ];
    let mut columns = vec!["elapsed_ms".to_owned(), "cycle".to_owned()];
    for name in names {
        columns.push(cell(name));
        columns.push(cell(&format!("{name} state")));
    }
    lines.push(columns.join(","));

    let mut cycles: Vec<CycleRow> = Vec::new();
    for sample in &recording.samples {
        if cycles.last().map(|(cycle, ..)| *cycle) != Some(sample.cycle) {
            let empty = vec![(String::new(), String::new()); names.len()];
            cycles.push((sample.cycle, sample.elapsed_ms, empty));
        }
        if let Some((_, _, cells)) = cycles.last_mut() {
            cells[sample.index] = (value_text(sample), sample.state.id().to_owned());
        }
    }
    for (cycle, elapsed_ms, cells) in cycles {
        let mut row = vec![elapsed_ms.to_string(), cycle.to_string()];
        for (value, state) in cells {
            row.push(value);
            row.push(state);
        }
        lines.push(row.join(","));
    }
    lines
}

fn value_text(sample: &Sample) -> String {
    sample.value.map(format_number).unwrap_or_default()
}

/// A cell as CSV writes it: quoted only when it holds a comma, a quote or a line break.
fn cell(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}
