// SPDX-License-Identifier: GPL-3.0-only
//! Scripted runs. A simulated exchange answers each request from a closure, and a fake clock moves
//! only when a request or a wait moves it. Nothing here opens a transport or reads a real clock.
//! Every reply is simulated.

use std::cell::Cell;
use std::rc::Rc;

use opencardev_core::CoreError;
use opencardev_present::{DashboardStop, TileState};
use opencardev_script::{Addressing, Exchange};
use opencardev_services::exchange::Timing;

use crate::run::{Control, Event, Pacer, Sample, Trace, run};
use crate::{Dashboard, RecordHeader, parse, recording_lines};

type Reply = Box<dyn FnMut(&[u8]) -> Result<Vec<u8>, CoreError>>;

/// The simulated bus: each request takes `cost_ms` of the fake clock and is answered by `reply`.
struct SimBus {
    clock: Rc<Cell<u64>>,
    sent: Rc<Cell<u64>>,
    cost_ms: u64,
    reply: Reply,
}

impl Exchange for SimBus {
    fn exchange(
        &mut self,
        _addressing: Addressing,
        request: &[u8],
        _timing: Timing,
    ) -> Result<Vec<u8>, CoreError> {
        self.sent.set(self.sent.get() + 1);
        self.clock.set(self.clock.get() + self.cost_ms);
        (self.reply)(request)
    }
}

/// The fake clock. A wait moves it to the wait's end, unless a stop has been asked.
struct SimClock {
    clock: Rc<Cell<u64>>,
}

impl Pacer for SimClock {
    fn elapsed_ms(&mut self) -> u64 {
        self.clock.get()
    }

    fn wait(&mut self, until_ms: u64, stop: &mut dyn FnMut() -> bool) {
        if !stop() {
            self.clock.set(self.clock.get().max(until_ms));
        }
    }
}

/// The user's presses: a stop once `stop_at` requests have gone, and one Record press up front.
struct Presses {
    sent: Rc<Cell<u64>>,
    stop_at: u64,
    record_once: bool,
}

impl Control for Presses {
    fn stop_requested(&mut self) -> bool {
        self.sent.get() >= self.stop_at
    }

    fn record_requested(&mut self) -> bool {
        std::mem::take(&mut self.record_once)
    }
}

fn demo() -> Dashboard {
    parse(include_str!("../../../examples/demo-dashboard.yaml")).expect("the demo parses")
}

/// Runs `dashboard` over a simulated bus and returns the trace and every event in order.
fn go(
    dashboard: &Dashboard,
    cost_ms: u64,
    stop_at: u64,
    record: bool,
    reply: Reply,
) -> (Trace, Vec<Event>) {
    let clock = Rc::new(Cell::new(0));
    let sent = Rc::new(Cell::new(0));
    let mut bus = SimBus {
        clock: clock.clone(),
        sent: sent.clone(),
        cost_ms,
        reply,
    };
    let mut pacer = SimClock {
        clock: clock.clone(),
    };
    let mut control = Presses {
        sent,
        stop_at,
        record_once: record,
    };
    let mut events = Vec::new();
    let trace = run(
        dashboard,
        &mut bus,
        &mut pacer,
        &mut control,
        &mut |event| events.push(event.clone()),
    );
    (trace, events)
}

fn samples(events: &[Event]) -> Vec<Sample> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Sample(sample) => Some(sample.clone()),
            _ => None,
        })
        .collect()
}

/// Answers the three demo tiles with a positive reply each.
fn healthy(request: &[u8]) -> Result<Vec<u8>, CoreError> {
    match request {
        [0x01, 0x0C] => Ok(vec![0x41, 0x0C, 0x1A, 0xF8]),
        [0x01, 0x0D] => Ok(vec![0x41, 0x0D, 0x32]),
        [0x01, 0x05] => Ok(vec![0x41, 0x05, 0x7B]),
        _ => Err(CoreError::Timeout),
    }
}

#[test]
fn each_tile_is_asked_once_per_cycle_and_the_run_stops_when_asked() {
    let (trace, events) = go(&demo(), 50, 9, false, Box::new(healthy));
    assert_eq!(trace.end, DashboardStop::User);
    assert_eq!(trace.link_error, None);
    assert_eq!((trace.cycles, trace.requests, trace.overruns), (3, 9, 0));
    let samples = samples(&events);
    assert_eq!(samples.len(), 9);
    assert!(
        samples
            .iter()
            .all(|sample| sample.state == TileState::Value)
    );
    assert_eq!(samples[0].value, Some(1726.0));
    // Each cycle starts on the 500 ms grid, and each request takes 50 ms.
    assert_eq!((samples[0].cycle, samples[0].elapsed_ms), (0, 50));
    assert_eq!((samples[3].cycle, samples[3].elapsed_ms), (1, 550));
    assert_eq!((samples[6].cycle, samples[6].elapsed_ms), (2, 1050));
}

#[test]
fn a_cycle_longer_than_its_time_is_reported_and_the_next_starts_at_once() {
    // 200 ms a request makes a 600 ms cycle against a 500 ms one.
    let (trace, events) = go(&demo(), 200, 6, false, Box::new(healthy));
    assert_eq!((trace.cycles, trace.overruns), (2, 2));
    assert!(events.contains(&Event::Overrun {
        cycle: 0,
        took_ms: 600
    }));
    // Cycle 1 starts when cycle 0 ended, not on the grid at 500 ms.
    assert_eq!(samples(&events)[3].elapsed_ms, 800);
}

#[test]
fn a_late_reply_after_a_value_is_stale_and_a_first_timeout_is_a_timeout() {
    let mut rpm_asked = 0;
    let reply: Reply = Box::new(move |request: &[u8]| match request {
        [0x01, 0x0C] => {
            rpm_asked += 1;
            if rpm_asked == 1 {
                Ok(vec![0x41, 0x0C, 0x1A, 0xF8])
            } else {
                Err(CoreError::Timeout)
            }
        }
        [0x01, 0x0D] => Err(CoreError::Timeout),
        _ => healthy(request),
    });
    let (_, events) = go(&demo(), 50, 6, false, reply);
    let samples = samples(&events);
    // Engine speed: a value, then stale with that value.
    assert_eq!(samples[0].state, TileState::Value);
    assert_eq!(
        (samples[3].state, samples[3].value),
        (TileState::Stale, Some(1726.0))
    );
    // Vehicle speed never answered: no value to keep, so the timeout is shown.
    assert_eq!(
        (samples[1].state, samples[1].value),
        (TileState::Timeout, None)
    );
    assert_eq!(samples[4].state, TileState::Timeout);
}

#[test]
fn a_negative_response_is_shown_on_its_tile_and_the_run_goes_on() {
    let reply: Reply = Box::new(|request: &[u8]| match request {
        [0x01, 0x0D] => Err(CoreError::NegativeResponse {
            service: 0x01,
            code: 0x12,
        }),
        _ => healthy(request),
    });
    let (trace, events) = go(&demo(), 50, 6, false, reply);
    assert_eq!((trace.cycles, trace.requests), (2, 6));
    assert_eq!(trace.end, DashboardStop::User);
    let speed = samples(&events)[1].clone();
    assert_eq!((speed.state, speed.value), (TileState::Negative, None));
}

#[test]
fn a_link_error_ends_the_run_before_the_next_request() {
    let mut asked = 0;
    let reply: Reply = Box::new(move |request: &[u8]| {
        asked += 1;
        if asked == 2 {
            Err(CoreError::SessionClosed)
        } else {
            healthy(request)
        }
    });
    let (trace, events) = go(&demo(), 50, 100, false, reply);
    assert_eq!(trace.end, DashboardStop::LinkFailed);
    assert_eq!(trace.link_error, Some(CoreError::SessionClosed));
    assert_eq!((trace.cycles, trace.requests), (0, 2));
    assert_eq!(samples(&events).len(), 1);
}

#[test]
fn a_stop_takes_effect_before_the_next_request() {
    let (trace, events) = go(&demo(), 50, 1, false, Box::new(healthy));
    assert_eq!((trace.end, trace.requests), (DashboardStop::User, 1));
    assert_eq!(samples(&events).len(), 1);
}

#[test]
fn a_recording_covers_ten_seconds_and_the_run_goes_on() {
    // 100 ms a request: a 500 ms cycle with three tiles. The recording starts on the first sample
    // at 100 ms and closes on the first sample past 10 100 ms, which is cycle 20's first sample.
    let (trace, events) = go(&demo(), 100, 90, true, Box::new(healthy));
    assert_eq!(trace.cycles, 30);
    assert_eq!(trace.recordings.len(), 1);
    let recording = &trace.recordings[0];
    assert_eq!(recording.started_ms, 100);
    assert_eq!(recording.samples.len(), 60);
    assert_eq!(
        events
            .iter()
            .filter(|event| **event == Event::RecordStarted)
            .count(),
        1
    );
    assert!(events.contains(&Event::RecordEnded { values: 60 }));
    // The run kept going after the recording closed.
    assert_eq!(samples(&events).len(), 90);
}

#[test]
fn a_stop_during_a_recording_keeps_the_values_taken_so_far() {
    let (trace, events) = go(&demo(), 100, 6, true, Box::new(healthy));
    assert_eq!(trace.recordings.len(), 1);
    assert_eq!(trace.recordings[0].samples.len(), 6);
    assert!(events.contains(&Event::RecordEnded { values: 6 }));
}

#[test]
fn the_recording_file_has_one_row_per_cycle_with_each_tile() {
    let (trace, _) = go(&demo(), 100, 6, true, Box::new(healthy));
    let names = ["engine-speed", "vehicle-speed", "coolant"];
    let header = RecordHeader {
        file: "demo-dashboard.yaml",
        fingerprint: "SAMPLE",
        device: "bench",
        transport: "j2534",
        evidence: "bench",
    };
    let lines = recording_lines(&header, &names, &trace.recordings[0]);
    assert_eq!(lines.len(), 8, "five header lines, the columns, two cycles");
    assert_eq!(lines[0], "# file,demo-dashboard.yaml");
    assert_eq!(
        lines[5],
        "elapsed_ms,cycle,engine-speed,engine-speed state,vehicle-speed,vehicle-speed state,coolant,coolant state"
    );
    assert_eq!(lines[6], "100,0,1726,value,50,value,83,value");
    assert_eq!(lines[7], "600,1,1726,value,50,value,83,value");
}
