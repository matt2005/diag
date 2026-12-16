// SPDX-License-Identifier: GPL-3.0-only
//! Live dashboards: a YAML file (`opendiag-dashboard/1`) of tiles, each one a read of a PID or a
//! DID that is repeated on a timer, over ELM327 text commands or over J2534. A file names its
//! transport, and a run on the other one is refused.
//!
//! [`parse`] checks a file and builds the request each tile sends. [`requests_per_cycle`] and
//! [`requests_per_second`] give the plan. [`read`] turns one answer into a tile's state and value,
//! and [`tile_line`] words it. [`run`] repeats the requests on the cycle time, through the script's
//! `Exchange`, and [`recording_lines`] writes a 10-second recording. A file is refused before any
//! request is sent; a run sends only what it was given.

mod cycle;
mod elm;
mod model;
mod parse;
mod read;
mod record;
mod run;
mod session;
mod text;
mod view;

pub use cycle::{requests_per_cycle, requests_per_second};
pub use elm::ElmExchange;
pub use model::{
    DEFAULT_CYCLE_MS, DEFAULT_MAX_REQUESTS_PER_CYCLE, Dashboard, DashboardError,
    HARD_CAP_REQUESTS_PER_CYCLE, MAX_CYCLE_MS, MIN_CYCLE_MS, SCHEMA, Source, Tile, Transport,
};
pub use parse::parse;
pub use read::{Answer, Reading, read};
pub use record::{RecordHeader, recording_lines};
pub use run::{
    Control, Event, Pacer, RECORD_MS, Recording, Requests, Sample, SystemPacer, TILE_TIMING, Trace,
    run,
};
pub use session::{BIT_RATE_BPS, Recordings, check_transport, plan_lines_for, result_lines};
pub use text::{check_ecus, plan_lines, refusal_line, tile_line};
pub use view::{Board, DashboardView, TileView};

#[cfg(test)]
mod run_tests;
#[cfg(test)]
mod tests;
