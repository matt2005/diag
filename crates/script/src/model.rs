// SPDX-License-Identifier: GPL-3.0-only
//! The checked form of a script. Only [`crate::parse`] builds one, so a `Script` that exists has
//! passed every rule of the file format.

use std::collections::BTreeMap;

use opencardev_present::ScriptProblem;
use opencardev_services::exchange::Timing;

use crate::expr::Expr;

/// The schema a script file must name.
pub const SCHEMA: &str = "opendiag-script/1";
/// The most requests a run may send, when `limits.max_requests` is not given.
pub const DEFAULT_MAX_REQUESTS: u64 = 20;
/// The largest `limits.max_requests`, and the largest worst case a script may have.
pub const HARD_CAP_REQUESTS: u64 = 50;
/// How deeply repeats may nest, when `limits.max_repeat_nesting` is not given.
pub const DEFAULT_MAX_NESTING: u64 = 1;
/// The deepest repeat nesting a script may ask for.
pub const HARD_CAP_NESTING: u64 = 2;
/// The services a script may send: ReadDataByIdentifier, TesterPresent and the GM enhanced read.
/// Write-class services are refused before this list is looked at.
pub const ALLOWED_SERVICES: [u8; 3] = [0x22, 0x3E, 0xAA];
/// The statuses a step may carry. A step is `unverified` until a capture confirms it.
pub const STATUSES: [&str; 2] = ["unverified", "confirmed"];

/// A checked script.
#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    pub name: String,
    /// Where the script came from, as the file says. Shown, never trusted.
    pub origin: String,
    pub licence: String,
    /// The bus bit rate, from `bus: can-<bit/s>`. Every identifier is 11-bit.
    pub bus_bps: u32,
    pub max_requests: u64,
    pub timing: Timing,
    /// Declared variables and their starting values. `None` is declared but not yet set.
    pub vars: BTreeMap<String, Option<f64>>,
    pub flow: Vec<Node>,
    /// The most requests any run of this script can send.
    pub worst_case: u64,
}

/// One node of a flow.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Step(Step),
    If {
        condition: Formula,
        then: Vec<Node>,
        otherwise: Vec<Node>,
    },
    /// The body runs at least once and at most `max` times, stopping early when `until` holds.
    Repeat {
        name: String,
        body: Vec<Node>,
        until: Formula,
        max: u64,
    },
    Set {
        var: String,
        to: Formula,
    },
    Stop {
        reason: String,
    },
}

/// One request and what is done with its reply.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub id: String,
    pub request_id: u32,
    pub reply_id: u32,
    /// The UDS payload. The ISO-TP length byte is added by the link, not written here.
    pub request: Vec<u8>,
    pub status: String,
    pub decode: Vec<Decode>,
    /// Variables set from this reply, in name order.
    pub save: Vec<(String, Formula)>,
    pub evidence: String,
    /// Whether a timeout on this step ends the run, instead of moving on.
    pub stop_on_timeout: bool,
}

/// A named value read from a reply, shown with its equation and unit.
#[derive(Debug, Clone, PartialEq)]
pub struct Decode {
    pub name: String,
    pub formula: Formula,
    pub unit: String,
}

/// An expression with the text the file wrote, which is what a review shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Formula {
    pub text: String,
    pub expr: Expr,
}

/// A refused script: the line the problem was found on (0 when the parser has none) and the rule
/// that failed.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptError {
    pub line: usize,
    pub problem: ScriptProblem,
}

/// A short fingerprint of a script file, recorded with each run so a result can be tied to the
/// file that produced it. FNV-1a, 64 bits: it identifies a version, it is not a signature.
pub fn file_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}
