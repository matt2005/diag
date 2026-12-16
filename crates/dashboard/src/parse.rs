// SPDX-License-Identifier: GPL-3.0-only
//! Reads a dashboard file and checks it against the format's rules. Nothing here sends a request.
//!
//! A tile names a PID or a DID; the request bytes are built here, so a file cannot write a raw
//! request. Each request is still checked against the read-only list, the same list the terminal
//! and the scripts use.

use std::collections::BTreeSet;

use opencardev_elm327::is_read_only;
use opencardev_present::{DashboardProblem, ExpressionProblem};
use opencardev_script::{Addressing, Formula, Number, expr};
use serde::Deserialize;

use crate::model::{
    DEFAULT_CYCLE_MS, DEFAULT_MAX_REQUESTS_PER_CYCLE, Dashboard, DashboardError,
    HARD_CAP_REQUESTS_PER_CYCLE, MAX_CYCLE_MS, MIN_CYCLE_MS, OBD_ENGINE_REPLY_ID,
    OBD_FUNCTIONAL_REQUEST_ID, SCHEMA, Source, Tile, Transport,
};

/// Largest 11-bit CAN identifier.
const MAX_IDENTIFIER: u64 = 0x7FF;
/// The statuses a tile may carry. A tile is unverified unless the file says it is confirmed.
const STATUSES: [&str; 2] = ["unverified", "confirmed"];

/// Reads and checks a dashboard. `text` is the whole file.
pub fn parse(text: &str) -> Result<Dashboard, DashboardError> {
    let raw: RawDashboard = serde_yaml_ng::from_str(text).map_err(|error| DashboardError {
        line: error.location().map_or(0, |location| location.line()),
        problem: DashboardProblem::Yaml {
            detail: error.to_string(),
        },
    })?;
    if raw.schema != SCHEMA {
        return Err(refused(DashboardProblem::UnknownSchema {
            found: raw.schema,
        }));
    }
    for (what, value) in [
        ("name", &raw.name),
        ("source", &raw.source),
        ("licence", &raw.licence),
    ] {
        if value.trim().is_empty() {
            return Err(refused(DashboardProblem::Missing {
                what: what.to_owned(),
            }));
        }
    }
    let Some(transport) = Transport::from_id(&raw.transport) else {
        return Err(refused(DashboardProblem::BadTransport {
            text: raw.transport,
        }));
    };
    let cycle_ms = range(
        "poll.cycle_ms",
        raw.poll.cycle_ms.unwrap_or(DEFAULT_CYCLE_MS),
        MIN_CYCLE_MS,
        MAX_CYCLE_MS,
    )?;
    let max_requests_per_cycle = range(
        "poll.max_requests_per_cycle",
        raw.poll
            .max_requests_per_cycle
            .unwrap_or(DEFAULT_MAX_REQUESTS_PER_CYCLE),
        1,
        HARD_CAP_REQUESTS_PER_CYCLE,
    )?;
    if raw.tiles.is_empty() {
        return Err(refused(DashboardProblem::NoTiles));
    }
    let mut names = BTreeSet::new();
    let mut tiles = Vec::new();
    for raw_tile in raw.tiles {
        tiles.push(tile(raw_tile, &mut names)?);
    }
    if tiles.len() as u64 > max_requests_per_cycle {
        return Err(refused(DashboardProblem::TooManyRequests {
            requests: tiles.len(),
            cap: max_requests_per_cycle as usize,
        }));
    }
    Ok(Dashboard {
        name: raw.name,
        origin: raw.source,
        licence: raw.licence,
        transport,
        cycle_ms,
        max_requests_per_cycle,
        tiles,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDashboard {
    schema: String,
    name: String,
    licence: String,
    source: String,
    transport: String,
    #[serde(default)]
    poll: RawPoll,
    tiles: Vec<RawTile>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawPoll {
    cycle_ms: Option<u64>,
    max_requests_per_cycle: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTile {
    name: String,
    label: Option<String>,
    source: RawSource,
    equation: String,
    unit: Option<String>,
    range: [f64; 2],
    warn_above: Option<f64>,
    warn_below: Option<f64>,
    status: Option<String>,
    evidence: Option<String>,
}

/// Where a tile reads: a PID or a DID, and optionally the ECU's request and reply identifiers.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSource {
    pid: Option<Number>,
    did: Option<Number>,
    ecu: Option<Number>,
    reply: Option<Number>,
}

fn tile(raw: RawTile, names: &mut BTreeSet<String>) -> Result<Tile, DashboardError> {
    tile_name(&raw.name)?;
    if !names.insert(raw.name.clone()) {
        return Err(refused(DashboardProblem::DuplicateName { name: raw.name }));
    }
    let (source, addressing) = source(&raw.name, raw.source)?;
    let request = match source {
        Source::Pid(pid) => vec![0x01, pid],
        Source::Did(did) => vec![0x22, (did >> 8) as u8, did as u8],
    };
    // The file cannot choose a service: a PID is mode 01 and a DID is 0x22. The check is kept so
    // that a future source cannot widen the list without this line noticing.
    if !is_read_only(&request) {
        return Err(refused(DashboardProblem::ServiceNotAllowed {
            service: request[0],
        }));
    }
    let status = raw.status.unwrap_or_else(|| "unverified".to_owned());
    if !STATUSES.contains(&status.as_str()) {
        return Err(refused(DashboardProblem::BadStatus { status }));
    }
    let evidence = raw.evidence.unwrap_or_default();
    if evidence.trim().is_empty() {
        return Err(refused(DashboardProblem::MissingEvidence {
            name: raw.name,
        }));
    }
    if raw.range[0] > raw.range[1] {
        return Err(refused(DashboardProblem::BadRange { name: raw.name }));
    }
    Ok(Tile {
        label: raw.label.unwrap_or_else(|| raw.name.clone()),
        name: raw.name,
        source,
        addressing,
        request,
        formula: equation(&raw.equation)?,
        unit: raw.unit.unwrap_or_default(),
        range: raw.range,
        warn_above: raw.warn_above,
        warn_below: raw.warn_below,
        unverified: status == "unverified",
        evidence,
    })
}

/// The source of a tile and the identifiers it is sent on. A PID with no ECU is read through the
/// OBD functional request; every other source names its ECU.
fn source(name: &str, raw: RawSource) -> Result<(Source, Addressing), DashboardError> {
    let ecu = match (raw.ecu, raw.reply) {
        (None, None) => None,
        (Some(request), Some(reply)) => Some(addressing(
            number(name, "ecu", &request)?,
            number(name, "reply", &reply)?,
        )?),
        _ => {
            return Err(refused(DashboardProblem::SourceIncomplete {
                name: name.to_owned(),
            }));
        }
    };
    match (raw.pid, raw.did) {
        (Some(_), Some(_)) => Err(refused(DashboardProblem::SourceAmbiguous {
            name: name.to_owned(),
        })),
        (None, None) => Err(refused(DashboardProblem::SourceIncomplete {
            name: name.to_owned(),
        })),
        (Some(pid), None) => {
            let pid = bounded(name, "pid", &pid, 0xFF)?;
            let addressing = ecu.unwrap_or(Addressing {
                request_id: OBD_FUNCTIONAL_REQUEST_ID,
                reply_id: OBD_ENGINE_REPLY_ID,
            });
            Ok((Source::Pid(pid as u8), addressing))
        }
        (None, Some(did)) => {
            let did = bounded(name, "did", &did, 0xFFFF)?;
            let addressing = ecu.ok_or_else(|| {
                refused(DashboardProblem::SourceIncomplete {
                    name: name.to_owned(),
                })
            })?;
            Ok((Source::Did(did as u16), addressing))
        }
    }
}

fn addressing(request_id: u64, reply_id: u64) -> Result<Addressing, DashboardError> {
    for id in [request_id, reply_id] {
        if id > MAX_IDENTIFIER {
            return Err(refused(DashboardProblem::BadIdentifier { id: id as u32 }));
        }
    }
    if request_id == reply_id {
        return Err(refused(DashboardProblem::SameIdentifiers {
            id: request_id as u32,
        }));
    }
    Ok(Addressing {
        request_id: request_id as u32,
        reply_id: reply_id as u32,
    })
}

/// Reads a number as written: a YAML number, or text such as `"0x7E0"`.
fn number(name: &str, key: &str, value: &Number) -> Result<u64, DashboardError> {
    let parsed = match value {
        Number::Int(value) => Some(*value),
        Number::Text(text) => expr::parse_integer(text),
    };
    parsed.ok_or_else(|| {
        refused(DashboardProblem::Yaml {
            detail: format!("tile {name}: {key} is not a number"),
        })
    })
}

fn bounded(name: &str, key: &str, value: &Number, cap: u64) -> Result<u64, DashboardError> {
    let value = number(name, key, value)?;
    if value > cap {
        return Err(refused(DashboardProblem::OutOfRange {
            what: format!("tile {name} {key}"),
            value: value as i64,
            min: 0,
            cap: cap as i64,
        }));
    }
    Ok(value)
}

/// An equation a tile may use: numbers and `b[n]`. A variable, a comparison or a `last.*` test is
/// refused, because a dashboard has no variables and no branches.
fn equation(text: &str) -> Result<Formula, DashboardError> {
    let parsed = expr::parse(text).map_err(|problem| expression(text, problem))?;
    expr::check_equation(&parsed).map_err(|problem| expression(text, problem))?;
    if let Some(name) = expr::variables(&parsed).into_iter().next() {
        return Err(refused(DashboardProblem::UndeclaredVariable { name }));
    }
    Ok(Formula {
        text: text.to_owned(),
        expr: parsed,
    })
}

fn expression(text: &str, problem: ExpressionProblem) -> DashboardError {
    refused(DashboardProblem::Expression {
        text: text.to_owned(),
        problem,
    })
}

fn range(what: &str, value: u64, min: u64, cap: u64) -> Result<u64, DashboardError> {
    if value < min || value > cap {
        return Err(refused(DashboardProblem::OutOfRange {
            what: what.to_owned(),
            value: value as i64,
            min: min as i64,
            cap: cap as i64,
        }));
    }
    Ok(value)
}

/// A tile name: letters, digits, hyphens and underscores, starting with a letter. The name is a
/// label for the file and the trace; nothing in the file refers to it.
fn tile_name(name: &str) -> Result<(), DashboardError> {
    let mut chars = name.chars();
    let starts_well = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic());
    if starts_well && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        Ok(())
    } else {
        Err(refused(DashboardProblem::BadName {
            name: name.to_owned(),
        }))
    }
}

/// A refusal with no line: the rules that are checked on the file as a whole, or on a value the
/// parser has already read.
fn refused(problem: DashboardProblem) -> DashboardError {
    DashboardError { line: 0, problem }
}
