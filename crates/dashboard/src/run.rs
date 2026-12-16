// SPDX-License-Identifier: GPL-3.0-only
//! Runs a checked dashboard over an exchange: each tile's request once per cycle, in file order,
//! paced to the cycle time.
//!
//! Every request goes through `Exchange::exchange`, and each one is the tile's own read-only request
//! that [`crate::parse`] has already checked. A negative response and a timeout do not end a run;
//! they are the tile's state. Any other error ends it, because the next request would go out on a
//! link that has failed. Stop is checked before each request, so it takes effect after the current
//! request and never leaves one half sent.
//!
//! The caller opens the session and sets the adapter's mode before it calls [`run`]. This module
//! sends nothing it has not been given.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use opencardev_core::CoreError;
use opencardev_present::{DashboardStop, TileState};
use opencardev_script::Exchange;
use opencardev_services::exchange::Timing;

use crate::model::Dashboard;
use crate::read::{Answer, Reading, read};

/// How long a tile's reply may take. Every cycle asks every tile again, so one slow ECU must not
/// hold up the others: a late reply is shown as stale, and the next cycle asks again.
pub const TILE_TIMING: Timing = Timing {
    p2: Duration::from_millis(200),
    p2_star: Duration::from_millis(1000),
    max_pending: 2,
};

/// The length of one recording, in milliseconds (D5).
pub const RECORD_MS: u64 = 10_000;

/// The longest a real wait sleeps before it looks at the clock and the stop request again.
const WAIT_SLICE_MS: u64 = 50;

/// The run's clock and its waits. The screen uses [`SystemPacer`]; a test moves a clock by hand.
pub trait Pacer {
    /// Milliseconds since the run began.
    fn elapsed_ms(&mut self) -> u64;
    /// Waits until the run is `until_ms` old, or until `stop` returns true.
    fn wait(&mut self, until_ms: u64, stop: &mut dyn FnMut() -> bool);
}

/// What the user asks of a run while it goes on.
pub trait Control {
    fn stop_requested(&mut self) -> bool;
    /// Returns true once for each press of Record since the last call.
    fn record_requested(&mut self) -> bool;
}

/// The user's requests to a run that is on another thread: Stop stays set until the next run
/// clears it, and each Record press is taken once. A frontend sets them from its UI thread; the
/// run reads them through [`Control`].
#[derive(Debug, Default)]
pub struct Requests {
    stop: AtomicBool,
    record: AtomicBool,
}

impl Requests {
    /// Clears both requests, at the start of a run.
    pub fn reset(&self) {
        self.stop.store(false, Ordering::SeqCst);
        self.record.store(false, Ordering::SeqCst);
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Asks for one recording. A press while one is already open is taken at the next run's start.
    pub fn request_record(&self) {
        self.record.store(true, Ordering::SeqCst);
    }
}

/// The run borrows the requests, because the frontend keeps them while the run goes on.
impl Control for &Requests {
    fn stop_requested(&mut self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn record_requested(&mut self) -> bool {
        self.record.swap(false, Ordering::SeqCst)
    }
}

/// The real clock. A wait sleeps in short slices, so a stop takes effect within one slice.
pub struct SystemPacer {
    started: Instant,
}

impl SystemPacer {
    pub fn started() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl Pacer for SystemPacer {
    fn elapsed_ms(&mut self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn wait(&mut self, until_ms: u64, stop: &mut dyn FnMut() -> bool) {
        loop {
            let now = self.elapsed_ms();
            if now >= until_ms || stop() {
                return;
            }
            std::thread::sleep(Duration::from_millis((until_ms - now).min(WAIT_SLICE_MS)));
        }
    }
}

/// One tile's reading in one cycle, as the screen and a recording see it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub cycle: u64,
    /// The tile's place in the file, from 0.
    pub index: usize,
    pub elapsed_ms: u64,
    /// The tile's name in the file, which a recording writes.
    pub name: String,
    /// The tile's label, which the screen shows.
    pub label: String,
    pub unit: String,
    pub value: Option<f64>,
    pub state: TileState,
}

/// What a run tells its frontend, in the order it happens.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Sample(Sample),
    /// A cycle took longer than the cycle time. The next cycle started at once.
    Overrun {
        cycle: u64,
        took_ms: u64,
    },
    RecordStarted,
    RecordEnded {
        values: usize,
    },
}

/// The samples of one 10-second recording, in the order they were taken.
#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub started_ms: u64,
    pub samples: Vec<Sample>,
}

/// A finished run: its counts, why it ended, and its recordings. `link_error` is set only when the
/// run ended on a link error; the frontend words it with `describe`.
#[derive(Debug)]
pub struct Trace {
    pub cycles: u64,
    pub requests: u64,
    pub overruns: u64,
    pub end: DashboardStop,
    pub link_error: Option<CoreError>,
    pub recordings: Vec<Recording>,
}

/// Runs `dashboard` until `control` asks it to stop or a link error ends it. `on_event` hears each
/// sample and each overrun as it happens.
pub fn run(
    dashboard: &Dashboard,
    exchange: &mut dyn Exchange,
    pacer: &mut dyn Pacer,
    control: &mut dyn Control,
    on_event: &mut dyn FnMut(&Event),
) -> Trace {
    let mut runner = Runner {
        dashboard,
        exchange,
        pacer,
        control,
        on_event,
        last: vec![None; dashboard.tiles.len()],
        recording: None,
        trace: Trace {
            cycles: 0,
            requests: 0,
            overruns: 0,
            end: DashboardStop::User,
            link_error: None,
            recordings: Vec::new(),
        },
    };
    runner.cycles();
    runner.trace
}

struct Runner<'a> {
    dashboard: &'a Dashboard,
    exchange: &'a mut dyn Exchange,
    pacer: &'a mut dyn Pacer,
    control: &'a mut dyn Control,
    on_event: &'a mut dyn FnMut(&Event),
    /// The last value each tile decoded. A late reply shows it, marked stale.
    last: Vec<Option<f64>>,
    recording: Option<Recording>,
    trace: Trace,
}

impl Runner<'_> {
    /// Runs cycles until a request ends the run. Cycles start on a grid `cycle_ms` apart. A cycle
    /// that takes longer than that re-bases the grid on the moment it ends, so the next cycle starts
    /// at once and the missed cycles are not run to catch up.
    fn cycles(&mut self) {
        let cycle_ms = self.dashboard.cycle_ms;
        let mut start = 0;
        loop {
            for index in 0..self.dashboard.tiles.len() {
                if !self.request(index) {
                    return;
                }
            }
            self.trace.cycles += 1;
            let now = self.pacer.elapsed_ms();
            if now.saturating_sub(start) > cycle_ms {
                self.trace.overruns += 1;
                self.emit(&Event::Overrun {
                    cycle: self.trace.cycles - 1,
                    took_ms: now - start,
                });
                start = now;
            } else {
                start += cycle_ms;
                let control = &mut *self.control;
                self.pacer.wait(start, &mut || control.stop_requested());
            }
        }
    }

    /// Sends one tile's request and records its reading. Returns false when the run has ended.
    fn request(&mut self, index: usize) -> bool {
        if self.control.stop_requested() {
            self.end(DashboardStop::User, None);
            return false;
        }
        let dashboard = self.dashboard;
        let tile = &dashboard.tiles[index];
        self.trace.requests += 1;
        let reading = match self
            .exchange
            .exchange(tile.addressing, &tile.request, TILE_TIMING)
        {
            Ok(reply) => read(tile, Answer::Positive(reply.as_slice())),
            Err(CoreError::NegativeResponse { .. }) => read(tile, Answer::Negative),
            Err(CoreError::Timeout) => self.timed_out(index),
            Err(error) => {
                self.end(DashboardStop::LinkFailed, Some(error));
                return false;
            }
        };
        if reading.value.is_some() {
            self.last[index] = reading.value;
        }
        let sample = Sample {
            cycle: self.trace.cycles,
            index,
            elapsed_ms: self.pacer.elapsed_ms(),
            name: tile.name.clone(),
            label: tile.label.clone(),
            unit: tile.unit.clone(),
            value: reading.value,
            state: reading.state,
        };
        self.record(&sample);
        self.emit(&Event::Sample(sample));
        true
    }

    /// A late reply after an earlier value keeps that value, marked stale. Before any value, a
    /// timeout is the tile's state.
    fn timed_out(&self, index: usize) -> Reading {
        match self.last[index] {
            Some(value) => Reading {
                state: TileState::Stale,
                value: Some(value),
            },
            None => read(&self.dashboard.tiles[index], Answer::Timeout),
        }
    }

    /// Starts a recording when Record was pressed, keeps each sample inside its window, and closes
    /// the recording at the first sample past it. The run goes on either way.
    fn record(&mut self, sample: &Sample) {
        if self.control.record_requested() && self.recording.is_none() {
            self.recording = Some(Recording {
                started_ms: sample.elapsed_ms,
                samples: Vec::new(),
            });
            self.emit(&Event::RecordStarted);
        }
        let Some(recording) = self.recording.as_mut() else {
            return;
        };
        if sample.elapsed_ms < recording.started_ms + RECORD_MS {
            recording.samples.push(sample.clone());
        } else {
            self.close_recording();
        }
    }

    fn close_recording(&mut self) {
        if let Some(done) = self.recording.take() {
            self.emit(&Event::RecordEnded {
                values: done.samples.len(),
            });
            self.trace.recordings.push(done);
        }
    }

    fn end(&mut self, stop: DashboardStop, link_error: Option<CoreError>) {
        self.close_recording();
        self.trace.end = stop;
        self.trace.link_error = link_error;
    }

    fn emit(&mut self, event: &Event) {
        (self.on_event)(event);
    }
}
