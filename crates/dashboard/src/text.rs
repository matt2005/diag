// SPDX-License-Identifier: GPL-3.0-only
//! The words a dashboard shows: the refusal, the plan, the tile lines and the multi-ECU gate. Each
//! is a catalogue message rendered in the locale it is given, so the desktop, the phone and the
//! command line agree.

use opencardev_present::{Locale, Message, format_number};

use crate::cycle::{requests_per_cycle, requests_per_second};
use crate::model::{Dashboard, DashboardError, Tile};
use crate::read::Reading;

/// The line that says why a file is refused, with its line when the parser has one.
pub fn refusal_line(source: &str, error: &DashboardError, locale: Locale) -> String {
    Message::DashboardRefused {
        source,
        line: error.line,
        problem: &error.problem,
    }
    .render(locale)
}

/// The plan's lines: the cycle, and how many tiles read unverified identifiers when there are any.
pub fn plan_lines(dashboard: &Dashboard, locale: Locale) -> Vec<String> {
    let mut lines = vec![
        Message::DashboardCycle {
            cycle_ms: dashboard.cycle_ms,
            requests: requests_per_cycle(dashboard),
            per_second: requests_per_second(dashboard),
        }
        .render(locale),
    ];
    let unverified = dashboard.unverified_count();
    if unverified > 0 {
        lines.push(Message::DashboardPlanUnverified { count: unverified }.render(locale));
    }
    lines
}

/// Refuses a run that addresses more than one request and reply pair while the multi-ECU gate is
/// off. The gate is temporary (plan D4); a file that needs several channels is not run until it is
/// on.
pub fn check_ecus(
    dashboard: &Dashboard,
    multi_ecu_gate: bool,
    locale: Locale,
) -> Result<(), String> {
    let count = dashboard.addresses().len();
    if count > 1 && !multi_ecu_gate {
        return Err(Message::DashboardMultiEcuGated { count }.render(locale));
    }
    Ok(())
}

/// One tile as the screen shows it: its label, its value with the unit when it decoded, and its
/// state when it is not a plain value.
pub fn tile_line(tile: &Tile, reading: &Reading, locale: Locale) -> String {
    let value = reading.value.map(format_number).unwrap_or_default();
    Message::DashboardTile {
        name: &tile.label,
        value: &value,
        unit: &tile.unit,
        state: reading.state,
    }
    .render(locale)
}
