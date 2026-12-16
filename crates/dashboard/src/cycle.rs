// SPDX-License-Identifier: GPL-3.0-only
//! The request rate a dashboard plans: one request per tile in each cycle, and the cycle time from
//! the file. The plan is shown before a run and checked against the cap when the file is read.

use crate::model::Dashboard;

/// The requests one cycle sends: one per tile, in the order the file lists them.
pub fn requests_per_cycle(dashboard: &Dashboard) -> usize {
    dashboard.tiles.len()
}

/// The most requests a second the plan can send. A cycle that runs long sends fewer, so this is the
/// worst case, not a promise.
pub fn requests_per_second(dashboard: &Dashboard) -> u64 {
    requests_per_cycle(dashboard) as u64 * 1000 / dashboard.cycle_ms
}
