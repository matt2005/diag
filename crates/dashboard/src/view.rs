// SPDX-License-Identifier: GPL-3.0-only
//! The state of a run that a frontend shows while it goes on: each tile's line and state, the counts
//! and the recording line. Every word is worded here through the catalogue; a frontend draws the
//! state and forwards the user's actions. Pure: nothing here opens a transport or keeps a clock.

use opencardev_present::{Locale, Message, format_number};
use serde::Serialize;

use crate::model::Dashboard;
use crate::run::{Event, RECORD_MS, Sample};

/// One tile as a frontend shows it: its name, its line of words, the state id that picks its look,
/// and its evidence line.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct TileView {
    pub name: String,
    pub line: String,
    pub state: String,
    pub evidence: String,
}

/// The state of a run, in the file's tile order.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct DashboardView {
    pub running: bool,
    pub cycles: u64,
    pub requests: u64,
    pub overruns: u64,
    /// The counts worded in Rust, for the line above the tiles.
    pub summary: String,
    pub tiles: Vec<TileView>,
    /// The recording's line while one is open.
    pub recording: Option<String>,
}

/// The run's state, updated from each event the run produces.
#[derive(Debug, Clone, Default)]
pub struct Board {
    view: DashboardView,
}

impl Board {
    /// The state a run of `dashboard` starts from: every tile waits for its first reply.
    pub fn start(&mut self, dashboard: &Dashboard, locale: Locale) {
        let tiles = dashboard
            .tiles
            .iter()
            .map(|tile| TileView {
                name: tile.name.clone(),
                line: Message::DashboardWaiting { name: &tile.label }.render(locale),
                state: "waiting".to_owned(),
                evidence: Message::DashboardEvidence {
                    unverified: tile.unverified,
                    evidence: &tile.evidence,
                }
                .render(locale),
            })
            .collect();
        self.view = DashboardView {
            running: true,
            tiles,
            ..DashboardView::default()
        };
        self.view.summary = summary(&self.view, locale);
    }

    /// Ends the run. The last values stay, as the run left them.
    pub fn finish(&mut self) {
        self.view.running = false;
    }

    /// Folds one event from the run into the state.
    pub fn apply(&mut self, event: &Event, locale: Locale) {
        let view = &mut self.view;
        match event {
            Event::Sample(sample) => {
                view.requests += 1;
                view.cycles = view.cycles.max(sample.cycle + 1);
                if let Some(tile) = view.tiles.get_mut(sample.index) {
                    tile.line = tile_line(sample, locale);
                    tile.state = sample.state.id().to_owned();
                }
            }
            Event::Overrun { .. } => view.overruns += 1,
            Event::RecordStarted => {
                view.recording = Some(
                    Message::DashboardRecordStarted {
                        seconds: RECORD_MS / 1000,
                    }
                    .render(locale),
                );
            }
            Event::RecordEnded { .. } => view.recording = None,
        }
        self.view.summary = summary(&self.view, locale);
    }

    /// The state the frontend shows now.
    pub fn view(&self) -> DashboardView {
        self.view.clone()
    }
}

fn summary(view: &DashboardView, locale: Locale) -> String {
    Message::DashboardSummary {
        cycles: view.cycles,
        requests: view.requests,
        overruns: view.overruns,
    }
    .render(locale)
}

fn tile_line(sample: &Sample, locale: Locale) -> String {
    let value = sample.value.map(format_number).unwrap_or_default();
    Message::DashboardTile {
        name: &sample.label,
        value: &value,
        unit: &sample.unit,
        state: sample.state,
    }
    .render(locale)
}
