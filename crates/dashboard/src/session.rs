// SPDX-License-Identifier: GPL-3.0-only
//! What every frontend shares around a run: the plan text, the lines of each recording, and the
//! lines a run ends with. A frontend keeps the adapter and writes the recording files; this module
//! words and shapes what goes into them.

use opencardev_present::{
    Locale, Message, Plan, describe, describe_bus, ecu_pair_line, plan_lines as plan_text_lines,
};

use crate::model::{Dashboard, Transport};
use crate::record::{RecordHeader, recording_lines};
use crate::run::{Event, Recording, Sample, Trace};
use crate::text::{check_ecus, plan_lines as cycle_lines};

/// The bus a dashboard runs on: raw 11-bit identifiers at 500 kbit/s.
pub const BIT_RATE_BPS: u32 = 500_000;

/// Refuses a run on an adapter path other than the one the file names. A file runs on the path it
/// names, so the other path is refused before the adapter is touched.
pub fn check_transport(
    dashboard: &Dashboard,
    chosen: Transport,
    locale: Locale,
) -> Result<(), String> {
    if dashboard.transport == chosen {
        return Ok(());
    }
    Err(Message::DashboardModeMismatch {
        file: dashboard.transport.id(),
        chosen: chosen.id(),
    }
    .render(locale))
}

/// The confirmation a run shows before anything is sent: the device, the bus, every ECU the file
/// addresses and the cycle plan. A file that the multi-ECU gate refuses, or that names the other
/// adapter path than `chosen`, is the refusal line. `evidence` is `bench` or `vehicle`, already
/// checked by the caller.
pub fn plan_lines_for(
    dashboard: &Dashboard,
    device: &str,
    evidence: &str,
    chosen: Transport,
    multi_ecu_gate: bool,
    locale: Locale,
) -> Result<Vec<String>, String> {
    check_transport(dashboard, chosen, locale)?;
    check_ecus(dashboard, multi_ecu_gate, locale)?;
    let plan = Plan {
        device: device.to_owned(),
        bus: match chosen {
            Transport::J2534 => describe_bus(11, BIT_RATE_BPS),
            Transport::Elm327 => Message::DashboardElmBus.render(locale),
        },
        ecus: dashboard
            .addresses()
            .iter()
            .map(|address| ecu_pair_line(address.request_id, address.reply_id))
            .collect(),
        action: String::new(),
    };
    let mut lines = plan_text_lines(&plan);
    lines.push(
        Message::DashboardEvidence {
            unverified: false,
            evidence,
        }
        .render(locale),
    );
    lines.extend(cycle_lines(dashboard, locale));
    Ok(lines)
}

/// Collects the samples of each recording between its start and its end, and returns the lines of
/// a recording when it ends. The file's header names come from the caller.
#[derive(Debug, Clone)]
pub struct Recordings {
    names: Vec<String>,
    file: String,
    fingerprint: String,
    device: String,
    transport: &'static str,
    evidence: String,
    open: Option<Vec<Sample>>,
}

impl Recordings {
    pub fn new(
        dashboard: &Dashboard,
        file: &str,
        fingerprint: &str,
        device: &str,
        evidence: &str,
    ) -> Self {
        Self {
            names: dashboard
                .tiles
                .iter()
                .map(|tile| tile.name.clone())
                .collect(),
            file: file.to_owned(),
            fingerprint: fingerprint.to_owned(),
            device: device.to_owned(),
            transport: dashboard.transport.id(),
            evidence: evidence.to_owned(),
            open: None,
        }
    }

    /// Takes one event from the run. When a recording ends, returns its lines: the header, the
    /// column names and one row per cycle. Otherwise returns nothing.
    pub fn offer(&mut self, event: &Event) -> Option<Vec<String>> {
        match event {
            Event::RecordStarted => self.open = Some(Vec::new()),
            Event::Sample(sample) => {
                if let Some(samples) = self.open.as_mut() {
                    samples.push(sample.clone());
                }
            }
            Event::RecordEnded { .. } => {
                let samples = self.open.take()?;
                return Some(self.lines(samples));
            }
            Event::Overrun { .. } => {}
        }
        None
    }

    fn lines(&self, samples: Vec<Sample>) -> Vec<String> {
        let names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        let header = RecordHeader {
            file: &self.file,
            fingerprint: &self.fingerprint,
            device: &self.device,
            transport: self.transport,
            evidence: &self.evidence,
        };
        let recording = Recording {
            started_ms: samples.first().map_or(0, |sample| sample.elapsed_ms),
            samples,
        };
        recording_lines(&header, &names, &recording)
    }
}

/// The lines a run ends with: the counts, how it ended, any link error in the core's words, and
/// what the frontend saved (`saved` holds its recording lines).
pub fn result_lines(trace: &Trace, saved: Vec<String>, locale: Locale) -> Vec<String> {
    let mut lines = vec![
        Message::DashboardSummary {
            cycles: trace.cycles,
            requests: trace.requests,
            overruns: trace.overruns,
        }
        .render(locale),
        Message::DashboardStopped { stop: trace.end }.render(locale),
    ];
    if let Some(error) = &trace.link_error {
        lines.push(describe(error, locale));
    }
    lines.extend(saved);
    lines
}
