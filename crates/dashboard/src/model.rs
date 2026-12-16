// SPDX-License-Identifier: GPL-3.0-only
//! The checked form of a dashboard. Only [`crate::parse`] builds one, so a `Dashboard` that exists
//! has passed every rule of the file format.

use opencardev_script::{Addressing, Formula};

/// The schema a dashboard file must name.
pub const SCHEMA: &str = "opendiag-dashboard/1";
/// The adapter path a dashboard file runs over. A file names one; a run on the other path is
/// refused before anything is sent. A file that runs on both is a later step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// ELM327 text commands. The adapter finds the bus itself and is pointed at each request ID.
    Elm327,
    /// SAE J2534 ISO 15765 channels, one per ECU.
    J2534,
}

impl Transport {
    /// The name the file uses and the recording header writes.
    pub fn id(self) -> &'static str {
        match self {
            Transport::Elm327 => "elm327",
            Transport::J2534 => "j2534",
        }
    }

    /// The transport a file's `transport` key names, or `None` when it names none this version runs.
    pub fn from_id(text: &str) -> Option<Self> {
        match text {
            "elm327" => Some(Transport::Elm327),
            "j2534" => Some(Transport::J2534),
            _ => None,
        }
    }
}
/// The cycle time when `poll.cycle_ms` is not given, and its range.
pub const DEFAULT_CYCLE_MS: u64 = 500;
pub const MIN_CYCLE_MS: u64 = 200;
pub const MAX_CYCLE_MS: u64 = 5000;
/// The requests one cycle may send when `poll.max_requests_per_cycle` is not given, and the most
/// it may ask for.
pub const DEFAULT_MAX_REQUESTS_PER_CYCLE: u64 = 8;
pub const HARD_CAP_REQUESTS_PER_CYCLE: u64 = 20;
/// The OBD functional request identifier, and the engine ECU's reply identifier. A PID tile that
/// names no ECU is read this way.
pub const OBD_FUNCTIONAL_REQUEST_ID: u32 = 0x7DF;
pub const OBD_ENGINE_REPLY_ID: u32 = 0x7E8;

/// A checked dashboard.
#[derive(Debug, Clone, PartialEq)]
pub struct Dashboard {
    pub name: String,
    /// Where the dashboard came from, as the file says. Shown, never trusted.
    pub origin: String,
    pub licence: String,
    pub transport: Transport,
    pub cycle_ms: u64,
    pub max_requests_per_cycle: u64,
    pub tiles: Vec<Tile>,
}

impl Dashboard {
    /// The distinct request and reply pairs the tiles use, in the order they first appear. A
    /// file with more than one is a multi-ECU run.
    pub fn addresses(&self) -> Vec<Addressing> {
        let mut found: Vec<Addressing> = Vec::new();
        for tile in &self.tiles {
            if !found.contains(&tile.addressing) {
                found.push(tile.addressing);
            }
        }
        found
    }

    /// How many tiles read an identifier marked unverified.
    pub fn unverified_count(&self) -> usize {
        self.tiles.iter().filter(|tile| tile.unverified).count()
    }
}

/// One value on the dashboard: what is read, how it is decoded and how it is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    /// The plain name, unique in the file.
    pub name: String,
    /// The text the screen shows. Defaults to the name.
    pub label: String,
    pub source: Source,
    pub addressing: Addressing,
    /// The request payload: `01 <pid>` or `22 <did high> <did low>`. The link adds the ISO-TP
    /// length byte.
    pub request: Vec<u8>,
    pub formula: Formula,
    pub unit: String,
    /// The value range. A value outside it is shown as out of range, not clipped.
    pub range: [f64; 2],
    pub warn_above: Option<f64>,
    pub warn_below: Option<f64>,
    /// True unless the file says `status: confirmed`.
    pub unverified: bool,
    pub evidence: String,
}

/// What a tile reads: a mode 01 PID, or a `0x22` data identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Pid(u8),
    Did(u16),
}

/// A refused dashboard: the line the problem was found on (0 when the parser has none) and the
/// rule that failed.
#[derive(Debug, Clone, PartialEq)]
pub struct DashboardError {
    pub line: usize,
    pub problem: opencardev_present::DashboardProblem,
}
