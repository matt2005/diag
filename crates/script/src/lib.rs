// SPDX-License-Identifier: GPL-3.0-only
//! Diagnostic scripts: a reviewed, bounded flow of read requests.
//!
//! A script is a YAML file (`opendiag-script/1`) with steps, branches, bounded repeats, value
//! assignments and stops. [`parse`] checks a file against the format's rules and works out the
//! most requests a run can send. [`run`] walks a checked flow over an [`Exchange`]. Nothing in
//! this crate opens a transport: the commands layer supplies the exchange once the review has
//! been confirmed. Write-class services are refused when a file is read, so they are never sent.

pub mod expr;
mod frontend;
mod model;
mod parse;
mod review;
mod run;

pub use frontend::{load, parse_evidence, plan_of, report};
pub use model::{
    ALLOWED_SERVICES, DEFAULT_MAX_NESTING, DEFAULT_MAX_REQUESTS, Decode, Formula, HARD_CAP_NESTING,
    HARD_CAP_REQUESTS, Node, SCHEMA, Script, ScriptError, Step, file_hash,
};
pub use parse::{Number, parse};
pub use review::{addresses, check_lines, plan_action, record_line, refusal_line, trace_lines};
pub use run::{Addressing, End, Event, Exchange, Trace, run};
