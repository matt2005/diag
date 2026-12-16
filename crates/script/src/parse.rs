// SPDX-License-Identifier: GPL-3.0-only
//! Reads a script file and checks it against the format's rules. Nothing here sends a request.
//!
//! The checks run in the order a reader meets the file: the top-level keys, then each node, then
//! the flow as a whole (reachability and the worst-case request count). A refusal names the first
//! rule that fails. Every rule is enforced here, at parse time, so a run never meets a script
//! that broke one.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use opencardev_present::{ExpressionProblem, ScriptProblem};
use opencardev_services::exchange::Timing;
use opencardev_services::uds::WRITE_CLASS_SERVICES;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_yaml_ng::Value;

use crate::expr::{self, Expr, parse_integer};
use crate::model::{
    ALLOWED_SERVICES, DEFAULT_MAX_NESTING, DEFAULT_MAX_REQUESTS, Decode, Formula, HARD_CAP_NESTING,
    HARD_CAP_REQUESTS, Node, SCHEMA, STATUSES, Script, ScriptError, Step,
};

/// The node kinds a flow may contain. A node has exactly one of these keys.
const KINDS: [&str; 5] = ["step", "if", "repeat", "set", "stop"];
/// Names that cannot be variables or repeats: the expression keywords and `b`, which is `b[n]`.
const RESERVED: [&str; 4] = ["b", "and", "or", "not"];
/// A classic CAN data frame carries 8 bytes; one of them is the ISO-TP length byte.
const MAX_REQUEST_BYTES: usize = 7;
/// Largest 11-bit CAN identifier.
const MAX_IDENTIFIER: u64 = 0x7FF;

/// Reads and checks a script. `text` is the whole file.
pub fn parse(text: &str) -> Result<Script, ScriptError> {
    let raw: RawScript = serde_yaml_ng::from_str(text).map_err(|error| ScriptError {
        line: error.location().map_or(0, |location| location.line()),
        problem: ScriptProblem::Yaml {
            detail: error.to_string(),
        },
    })?;
    if raw.schema != SCHEMA {
        return Err(refused(ScriptProblem::UnknownSchema { found: raw.schema }));
    }
    for (what, value) in [
        ("name", &raw.name),
        ("source", &raw.source),
        ("licence", &raw.licence),
    ] {
        if value.trim().is_empty() {
            return Err(refused(ScriptProblem::Missing {
                what: what.to_owned(),
            }));
        }
    }
    let bus_bps = bus(&raw.bus)?;
    let max_requests = range(
        "limits.max_requests",
        raw.limits.max_requests.unwrap_or(DEFAULT_MAX_REQUESTS),
        1,
        HARD_CAP_REQUESTS,
    )?;
    let max_nesting = range(
        "limits.max_repeat_nesting",
        raw.limits.max_repeat_nesting.unwrap_or(DEFAULT_MAX_NESTING),
        0,
        HARD_CAP_NESTING,
    )?;
    let timing = timing(&raw.timing)?;
    for name in raw.vars.keys() {
        plain_name(name)?;
    }
    if raw.flow.is_empty() {
        return Err(refused(ScriptProblem::EmptyList {
            what: "flow".to_owned(),
        }));
    }
    let flow = {
        let mut context = Context {
            vars: &raw.vars,
            names: BTreeSet::new(),
            max_nesting,
        };
        nodes(&raw.flow, &mut context, 0)?
    };
    let worst_case = analyse(&flow)?.requests;
    if worst_case > HARD_CAP_REQUESTS {
        return Err(refused(ScriptProblem::RequestsAboveCap {
            worst: worst_case,
            cap: HARD_CAP_REQUESTS,
        }));
    }
    Ok(Script {
        name: raw.name,
        origin: raw.source,
        licence: raw.licence,
        bus_bps,
        max_requests,
        timing,
        vars: raw.vars,
        flow,
        worst_case,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScript {
    schema: String,
    name: String,
    licence: String,
    source: String,
    bus: String,
    #[serde(default)]
    limits: RawLimits,
    #[serde(default)]
    timing: RawTiming,
    #[serde(default)]
    vars: BTreeMap<String, Option<f64>>,
    flow: Vec<Value>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawLimits {
    max_requests: Option<u64>,
    max_repeat_nesting: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawTiming {
    p2_ms: Option<u64>,
    p2_star_ms: Option<u64>,
    max_pending: Option<u64>,
}

/// A number as written: a YAML number, or text such as `"0x7E0"`.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum Number {
    Int(u64),
    Text(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    step: String,
    request_id: Number,
    reply_id: Number,
    request: Vec<Number>,
    status: Option<String>,
    #[serde(default)]
    decode: Vec<RawDecode>,
    #[serde(default)]
    save: BTreeMap<String, String>,
    evidence: Option<String>,
    #[serde(default)]
    stop_on_timeout: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDecode {
    name: String,
    equation: String,
    unit: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIf {
    #[serde(rename = "if")]
    condition: String,
    then: Vec<Value>,
    #[serde(rename = "else")]
    otherwise: Option<Vec<Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRepeat {
    repeat: String,
    body: Vec<Value>,
    until: String,
    max: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSet {
    set: String,
    to: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStop {
    stop: String,
}

/// What a node may refer to while it is read: the declared variables, the names already used by
/// steps and repeats, and the deepest repeat nesting the script allows.
struct Context<'a> {
    vars: &'a BTreeMap<String, Option<f64>>,
    names: BTreeSet<String>,
    max_nesting: u64,
}

fn refused(problem: ScriptProblem) -> ScriptError {
    ScriptError { line: 0, problem }
}

fn yaml(detail: impl ToString) -> ScriptError {
    refused(ScriptProblem::Yaml {
        detail: detail.to_string(),
    })
}

fn bus(text: &str) -> Result<u32, ScriptError> {
    text.strip_prefix("can-")
        .and_then(|rate| rate.parse::<u32>().ok())
        .filter(|rate| (10_000..=1_000_000).contains(rate))
        .ok_or_else(|| {
            refused(ScriptProblem::BadBus {
                text: text.to_owned(),
            })
        })
}

fn range(what: &str, value: u64, min: u64, cap: u64) -> Result<u64, ScriptError> {
    if (min..=cap).contains(&value) {
        Ok(value)
    } else {
        Err(refused(ScriptProblem::OutOfRange {
            what: what.to_owned(),
            value,
            min,
            cap,
        }))
    }
}

fn timing(raw: &RawTiming) -> Result<Timing, ScriptError> {
    let p2 = range("timing.p2_ms", raw.p2_ms.unwrap_or(1000), 1, 5000)?;
    let p2_star = range(
        "timing.p2_star_ms",
        raw.p2_star_ms.unwrap_or(5000),
        1,
        30_000,
    )?;
    let max_pending = range("timing.max_pending", raw.max_pending.unwrap_or(10), 0, 20)?;
    Ok(Timing {
        p2: Duration::from_millis(p2),
        p2_star: Duration::from_millis(p2_star),
        max_pending: u32::try_from(max_pending).unwrap_or(u32::MAX),
    })
}

/// A variable or repeat name: a letter or `_`, then letters, digits and `_`.
fn plain_name(name: &str) -> Result<(), ScriptError> {
    let mut chars = name.chars();
    let starts_well = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let rest_well = chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if starts_well && rest_well && !RESERVED.contains(&name) {
        Ok(())
    } else {
        Err(refused(ScriptProblem::BadName {
            name: name.to_owned(),
        }))
    }
}

/// A step name may also contain `-`, as in `dpf-fill-22`.
fn step_name(name: &str) -> Result<(), ScriptError> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if valid {
        Ok(())
    } else {
        Err(refused(ScriptProblem::BadName {
            name: name.to_owned(),
        }))
    }
}

/// Takes a name for a step or repeat. Those names share one namespace, so a name used twice is
/// refused.
fn claim(name: &str, context: &mut Context<'_>) -> Result<(), ScriptError> {
    if context.names.insert(name.to_owned()) {
        Ok(())
    } else {
        Err(refused(ScriptProblem::DuplicateName {
            name: name.to_owned(),
        }))
    }
}

fn declared(name: &str, context: &Context<'_>) -> Result<(), ScriptError> {
    if context.vars.contains_key(name) {
        Ok(())
    } else {
        Err(refused(ScriptProblem::UndeclaredVariable {
            name: name.to_owned(),
        }))
    }
}

fn expression_refused(text: &str, problem: ExpressionProblem) -> ScriptError {
    refused(ScriptProblem::Expression {
        text: text.to_owned(),
        problem,
    })
}

fn declared_in(expr: &Expr, context: &Context<'_>) -> Result<(), ScriptError> {
    expr::variables(expr)
        .iter()
        .try_for_each(|name| declared(name, context))
}

/// An equation: a value, with no comparison. Every variable it reads must be declared.
fn equation(text: &str, context: &Context<'_>) -> Result<Formula, ScriptError> {
    let expr = expr::parse(text).map_err(|problem| expression_refused(text, problem))?;
    expr::check_equation(&expr).map_err(|problem| expression_refused(text, problem))?;
    declared_in(&expr, context)?;
    Ok(Formula {
        text: text.to_owned(),
        expr,
    })
}

/// A condition: an equation that may also compare and combine.
fn condition(text: &str, context: &Context<'_>) -> Result<Formula, ScriptError> {
    let expr = expr::parse(text).map_err(|problem| expression_refused(text, problem))?;
    declared_in(&expr, context)?;
    Ok(Formula {
        text: text.to_owned(),
        expr,
    })
}

fn nodes(
    values: &[Value],
    context: &mut Context<'_>,
    depth: u64,
) -> Result<Vec<Node>, ScriptError> {
    values
        .iter()
        .map(|value| node(value, context, depth))
        .collect()
}

/// A non-empty list of nodes, such as the body of a repeat or a branch.
fn body(
    what: &str,
    values: &[Value],
    context: &mut Context<'_>,
    depth: u64,
) -> Result<Vec<Node>, ScriptError> {
    if values.is_empty() {
        return Err(refused(ScriptProblem::EmptyList {
            what: what.to_owned(),
        }));
    }
    nodes(values, context, depth)
}

fn node(value: &Value, context: &mut Context<'_>, depth: u64) -> Result<Node, ScriptError> {
    match node_kind(value)? {
        "step" => step(from_node(value)?, context).map(Node::Step),
        "if" => branch(from_node(value)?, context, depth),
        "repeat" => repeat(from_node(value)?, context, depth),
        "set" => set(from_node(value)?, context),
        _ => {
            let raw: RawStop = from_node(value)?;
            if raw.stop.trim().is_empty() {
                return Err(refused(ScriptProblem::Missing {
                    what: "stop reason".to_owned(),
                }));
            }
            Ok(Node::Stop { reason: raw.stop })
        }
    }
}

/// The one kind key a node has. A node with none, or with two, is refused.
fn node_kind(value: &Value) -> Result<&'static str, ScriptError> {
    let keys: Vec<&str> = value
        .as_mapping()
        .map(|map| map.keys().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let found: Vec<&'static str> = KINDS
        .into_iter()
        .filter(|kind| keys.contains(kind))
        .collect();
    match found.as_slice() {
        [kind] => Ok(*kind),
        _ => Err(yaml(
            "a node needs exactly one of step, if, repeat, set or stop",
        )),
    }
}

fn from_node<T: DeserializeOwned>(value: &Value) -> Result<T, ScriptError> {
    serde_yaml_ng::from_value(value.clone()).map_err(yaml)
}

fn number(value: &Number) -> Result<u64, ScriptError> {
    match value {
        Number::Int(value) => Ok(*value),
        Number::Text(text) => {
            parse_integer(text).ok_or_else(|| yaml(format!("{text} is not a number")))
        }
    }
}

fn identifier(value: &Number) -> Result<u32, ScriptError> {
    let id = number(value)?;
    if id > MAX_IDENTIFIER {
        return Err(refused(ScriptProblem::BadIdentifier {
            id: u32::try_from(id).unwrap_or(u32::MAX),
        }));
    }
    Ok(id as u32)
}

fn request_bytes(values: &[Number]) -> Result<Vec<u8>, ScriptError> {
    if values.is_empty() || values.len() > MAX_REQUEST_BYTES {
        return Err(refused(ScriptProblem::RequestLength {
            length: values.len(),
        }));
    }
    values
        .iter()
        .map(|value| -> Result<u8, ScriptError> {
            let byte = number(value)?;
            u8::try_from(byte).map_err(|_| yaml(format!("byte {byte} is not 0 to 255")))
        })
        .collect()
}

fn step(raw: RawStep, context: &mut Context<'_>) -> Result<Step, ScriptError> {
    step_name(&raw.step)?;
    claim(&raw.step, context)?;
    let request_id = identifier(&raw.request_id)?;
    let reply_id = identifier(&raw.reply_id)?;
    if request_id == reply_id {
        return Err(refused(ScriptProblem::SameIdentifiers { id: request_id }));
    }
    let request = request_bytes(&raw.request)?;
    let service = request[0];
    if WRITE_CLASS_SERVICES.contains(&service) {
        return Err(refused(ScriptProblem::WriteClassService { service }));
    }
    if !ALLOWED_SERVICES.contains(&service) {
        return Err(refused(ScriptProblem::ServiceNotAllowed { service }));
    }
    let status = raw.status.unwrap_or_else(|| "unverified".to_owned());
    if !STATUSES.contains(&status.as_str()) {
        return Err(refused(ScriptProblem::BadStatus { status }));
    }
    let evidence = raw.evidence.unwrap_or_default();
    if evidence.trim().is_empty() {
        return Err(refused(ScriptProblem::MissingEvidence {
            name: raw.step.clone(),
        }));
    }
    let mut decode = Vec::new();
    for item in raw.decode {
        plain_name(&item.name)?;
        decode.push(Decode {
            formula: equation(&item.equation, context)?,
            unit: item.unit.unwrap_or_default(),
            name: item.name,
        });
    }
    let mut save = Vec::new();
    for (var, text) in raw.save {
        declared(&var, context)?;
        let formula = equation(&text, context)?;
        save.push((var, formula));
    }
    Ok(Step {
        id: raw.step,
        request_id,
        reply_id,
        request,
        status,
        decode,
        save,
        evidence,
        stop_on_timeout: raw.stop_on_timeout,
    })
}

fn branch(raw: RawIf, context: &mut Context<'_>, depth: u64) -> Result<Node, ScriptError> {
    let condition = condition(&raw.condition, context)?;
    let then = body("then", &raw.then, context, depth)?;
    let otherwise = match &raw.otherwise {
        Some(values) => body("else", values, context, depth)?,
        None => Vec::new(),
    };
    Ok(Node::If {
        condition,
        then,
        otherwise,
    })
}

fn repeat(raw: RawRepeat, context: &mut Context<'_>, depth: u64) -> Result<Node, ScriptError> {
    plain_name(&raw.repeat)?;
    claim(&raw.repeat, context)?;
    let max = raw.max.ok_or_else(|| {
        refused(ScriptProblem::RepeatWithoutMax {
            name: raw.repeat.clone(),
        })
    })?;
    if !(1..=HARD_CAP_REQUESTS).contains(&max) {
        return Err(refused(ScriptProblem::OutOfRange {
            what: format!("repeat {} max", raw.repeat),
            value: max,
            min: 1,
            cap: HARD_CAP_REQUESTS,
        }));
    }
    let depth = depth + 1;
    if depth > context.max_nesting {
        return Err(refused(ScriptProblem::NestingAboveCap {
            depth,
            cap: context.max_nesting,
        }));
    }
    let body = body("repeat body", &raw.body, context, depth)?;
    let until = condition(&raw.until, context)?;
    Ok(Node::Repeat {
        name: raw.repeat,
        body,
        until,
        max,
    })
}

fn set(raw: RawSet, context: &mut Context<'_>) -> Result<Node, ScriptError> {
    plain_name(&raw.set)?;
    declared(&raw.set, context)?;
    let to = equation(&raw.to, context)?;
    Ok(Node::Set { var: raw.set, to })
}

/// What the flow as a whole can do: how many requests a run can send at most, and whether every
/// path through it ends in a stop.
struct Count {
    requests: u64,
    ends: bool,
}

/// Counts the worst case and refuses a node that follows an unconditional stop. A branch counts
/// the larger of its two sides. A repeat counts its body `max` times.
fn analyse(nodes: &[Node]) -> Result<Count, ScriptError> {
    let mut count = Count {
        requests: 0,
        ends: false,
    };
    for node in nodes {
        if count.ends {
            return Err(refused(ScriptProblem::Unreachable { name: label(node) }));
        }
        match node {
            Node::Step(_) => count.requests = count.requests.saturating_add(1),
            Node::Set { .. } => {}
            Node::Stop { .. } => count.ends = true,
            Node::If {
                then, otherwise, ..
            } => {
                let taken = analyse(then)?;
                let not_taken = analyse(otherwise)?;
                count.requests = count
                    .requests
                    .saturating_add(taken.requests.max(not_taken.requests));
                count.ends = taken.ends && !otherwise.is_empty() && not_taken.ends;
            }
            Node::Repeat { body, max, .. } => {
                let inner = analyse(body)?;
                count.requests = count
                    .requests
                    .saturating_add(inner.requests.saturating_mul(*max));
                count.ends = inner.ends;
            }
        }
    }
    Ok(count)
}

/// The name a refusal shows for a node.
fn label(node: &Node) -> String {
    match node {
        Node::Step(step) => step.id.clone(),
        Node::If { condition, .. } => format!("if {}", condition.text),
        Node::Repeat { name, .. } => format!("repeat {name}"),
        Node::Set { var, .. } => format!("set {var}"),
        Node::Stop { .. } => "stop".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A script with the header every test needs and the flow appended to it.
    fn script(flow: &str) -> String {
        format!(
            "schema: opendiag-script/1\nname: test\nlicence: GPL-3.0-only\nsource: unit test\nbus: can-500000\nvars:\n  fill: null\n  n: 0\nflow:\n{flow}"
        )
    }

    /// One step that reads DID 0x3275 on 0x7E0 and is answered on 0x7E8, written at `indent`.
    fn step_at(id: &str, indent: usize) -> String {
        let dash = " ".repeat(indent);
        let keys = " ".repeat(indent + 2);
        format!(
            "{dash}- step: {id}\n{keys}request_id: 0x7E0\n{keys}reply_id: 0x7E8\n{keys}request: [0x22, 0x32, 0x75]\n{keys}evidence: unit test\n"
        )
    }

    fn read_step(id: &str) -> String {
        step_at(id, 2)
    }

    fn refusal(flow: &str) -> ScriptProblem {
        parse(&script(flow)).expect_err("refused").problem
    }

    #[test]
    fn a_script_in_the_format_parses_with_its_defaults() {
        let script = parse(&script(&read_step("fill-22"))).expect("parses");
        assert_eq!(script.name, "test");
        assert_eq!(script.bus_bps, 500_000);
        assert_eq!(script.max_requests, DEFAULT_MAX_REQUESTS);
        assert_eq!(script.worst_case, 1);
        assert_eq!(script.timing, Timing::default());
        assert_eq!(script.vars.get("fill"), Some(&None));
        let Node::Step(step) = &script.flow[0] else {
            panic!("a step");
        };
        assert_eq!(step.request_id, 0x7E0);
        assert_eq!(step.request, vec![0x22, 0x32, 0x75]);
        assert_eq!(step.status, "unverified");
    }

    #[test]
    fn identifiers_may_be_written_as_numbers_or_as_text() {
        let flow = "  - step: a\n    request_id: \"0x7E0\"\n    reply_id: 2024\n    request: [\"0x22\", 0x32, 0x75]\n    evidence: unit test\n";
        let script = parse(&script(flow)).expect("parses");
        let Node::Step(step) = &script.flow[0] else {
            panic!("a step");
        };
        assert_eq!(step.request_id, 0x7E0);
        assert_eq!(step.reply_id, 2024);
        assert_eq!(step.request, vec![0x22, 0x32, 0x75]);
    }

    #[test]
    fn every_write_class_service_is_refused_before_anything_is_sent() {
        for service in WRITE_CLASS_SERVICES {
            let flow = format!(
                "  - step: w\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [{service}, 0x00]\n    evidence: unit test\n"
            );
            assert_eq!(
                refusal(&flow),
                ScriptProblem::WriteClassService { service },
                "service {service:#04x}"
            );
        }
    }

    #[test]
    fn a_service_outside_the_three_allowed_is_refused() {
        let flow = "  - step: s\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x10, 0x03]\n    evidence: unit test\n";
        assert_eq!(
            refusal(flow),
            ScriptProblem::ServiceNotAllowed { service: 0x10 }
        );
    }

    #[test]
    fn a_frame_length_byte_written_as_the_service_is_refused() {
        let flow = "  - step: s\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x03, 0x22, 0x32, 0x75]\n    evidence: unit test\n";
        assert_eq!(
            refusal(flow),
            ScriptProblem::ServiceNotAllowed { service: 0x03 }
        );
    }

    #[test]
    fn the_gm_enhanced_read_and_tester_present_are_allowed() {
        let flow = "  - step: gm\n    request_id: 0x7E0\n    reply_id: 0x5E8\n    request: [0xAA, 0x01, 0x29]\n    evidence: unit test\n  - step: tp\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x3E, 0x00]\n    evidence: unit test\n";
        assert!(parse(&script(flow)).is_ok());
    }

    #[test]
    fn an_identifier_above_eleven_bits_or_equal_on_both_sides_is_refused() {
        let wide = "  - step: s\n    request_id: 0x800\n    reply_id: 0x7E8\n    request: [0x22, 0x32, 0x75]\n    evidence: unit test\n";
        assert_eq!(refusal(wide), ScriptProblem::BadIdentifier { id: 0x800 });
        let same = "  - step: s\n    request_id: 0x7E8\n    reply_id: 0x7E8\n    request: [0x22, 0x32, 0x75]\n    evidence: unit test\n";
        assert_eq!(refusal(same), ScriptProblem::SameIdentifiers { id: 0x7E8 });
    }

    #[test]
    fn a_request_must_fit_one_single_frame() {
        let long = "  - step: s\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x22, 1, 2, 3, 4, 5, 6, 7]\n    evidence: unit test\n";
        assert_eq!(refusal(long), ScriptProblem::RequestLength { length: 8 });
        let empty = "  - step: s\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: []\n    evidence: unit test\n";
        assert_eq!(refusal(empty), ScriptProblem::RequestLength { length: 0 });
    }

    #[test]
    fn a_step_needs_evidence_and_a_known_status() {
        let no_evidence = "  - step: s\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x22, 0x32, 0x75]\n";
        assert_eq!(
            refusal(no_evidence),
            ScriptProblem::MissingEvidence {
                name: "s".to_owned()
            }
        );
        let status = "  - step: s\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x22, 0x32, 0x75]\n    evidence: x\n    status: maybe\n";
        assert_eq!(
            refusal(status),
            ScriptProblem::BadStatus {
                status: "maybe".to_owned()
            }
        );
    }

    #[test]
    fn an_unknown_key_is_refused_by_the_parser() {
        let flow = "  - step: s\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x22, 0x32, 0x75]\n    evidence: x\n    colour: red\n";
        assert!(matches!(refusal(flow), ScriptProblem::Yaml { .. }));
    }

    #[test]
    fn a_node_has_exactly_one_kind() {
        let flow = "  - step: s\n    stop: here\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x22, 0x32, 0x75]\n    evidence: x\n";
        assert!(matches!(refusal(flow), ScriptProblem::Yaml { .. }));
    }

    #[test]
    fn a_repeat_needs_a_max_from_one_to_fifty() {
        let no_max = "  - repeat: again\n    body:\n      - stop: done\n    until: n == 1\n";
        assert_eq!(
            refusal(no_max),
            ScriptProblem::RepeatWithoutMax {
                name: "again".to_owned()
            }
        );
        let zero =
            "  - repeat: again\n    max: 0\n    body:\n      - stop: done\n    until: n == 1\n";
        assert!(matches!(
            refusal(zero),
            ScriptProblem::OutOfRange { value: 0, .. }
        ));
    }

    #[test]
    fn repeats_nest_only_as_deep_as_the_limit() {
        let nested = "  - repeat: outer\n    max: 2\n    body:\n      - repeat: inner\n        max: 2\n        body:\n          - stop: done\n        until: n == 1\n    until: n == 1\n";
        assert_eq!(
            refusal(nested),
            ScriptProblem::NestingAboveCap { depth: 2, cap: 1 }
        );
        let allowed = format!(
            "schema: opendiag-script/1\nname: test\nlicence: GPL-3.0-only\nsource: unit test\nbus: can-500000\nlimits:\n  max_repeat_nesting: 2\nvars:\n  n: 0\nflow:\n{nested}"
        );
        assert!(parse(&allowed).is_ok());
    }

    #[test]
    fn a_variable_must_be_declared_before_it_is_set_or_read() {
        let set = "  - set: missing\n    to: \"1\"\n";
        assert_eq!(
            refusal(set),
            ScriptProblem::UndeclaredVariable {
                name: "missing".to_owned()
            }
        );
        let read = "  - set: n\n    to: \"ghost + 1\"\n";
        assert_eq!(
            refusal(read),
            ScriptProblem::UndeclaredVariable {
                name: "ghost".to_owned()
            }
        );
    }

    #[test]
    fn an_equation_may_not_compare_but_a_condition_may() {
        let compare = "  - set: n\n    to: \"n > 1\"\n";
        assert_eq!(
            refusal(compare),
            ScriptProblem::Expression {
                text: "n > 1".to_owned(),
                problem: ExpressionProblem::NotAnEquation
            }
        );
        let branch = format!(
            "  - if: \"n > 1 and last.negative\"\n    then:\n{}",
            step_at("a", 6)
        );
        assert!(parse(&script(&branch)).is_ok());
    }

    #[test]
    fn nodes_after_an_unconditional_stop_are_refused() {
        let flow = format!("  - stop: done\n{}", read_step("late"));
        assert_eq!(
            refusal(&flow),
            ScriptProblem::Unreachable {
                name: "late".to_owned()
            }
        );
    }

    #[test]
    fn a_branch_counts_its_larger_side_and_a_repeat_counts_its_passes() {
        let flow = format!(
            "  - if: \"n == 0\"\n    then:\n{}{}      - set: n\n        to: \"1\"\n    else:\n{}\n{}",
            step_at("t1", 6),
            step_at("t2", 6),
            step_at("e1", 6),
            read_step("after"),
        );
        let checked = parse(&script(&flow)).expect("parses");
        assert_eq!(checked.worst_case, 3);

        let repeated = format!(
            "  - repeat: again\n    max: 5\n    body:\n{}{}    until: n == 1\n",
            step_at("r1", 6),
            step_at("r2", 6),
        );
        assert_eq!(parse(&script(&repeated)).expect("parses").worst_case, 10);
    }

    #[test]
    fn a_worst_case_above_the_hard_cap_is_refused() {
        let flow = format!(
            "  - repeat: big\n    max: 50\n    body:\n{}{}    until: n == 1\n",
            step_at("b1", 6),
            step_at("b2", 6),
        );
        assert_eq!(
            refusal(&flow),
            ScriptProblem::RequestsAboveCap {
                worst: 100,
                cap: HARD_CAP_REQUESTS
            }
        );
    }

    #[test]
    fn limits_and_the_bus_are_checked() {
        let limit = format!(
            "schema: opendiag-script/1\nname: test\nlicence: GPL-3.0-only\nsource: unit test\nbus: can-500000\nlimits:\n  max_requests: 51\nvars:\n  n: 0\nflow:\n{}",
            read_step("s")
        );
        assert!(matches!(
            parse(&limit).expect_err("refused").problem,
            ScriptProblem::OutOfRange { value: 51, .. }
        ));
        let bus = script(&read_step("s")).replace("can-500000", "can-5");
        assert_eq!(
            parse(&bus).expect_err("refused").problem,
            ScriptProblem::BadBus {
                text: "can-5".to_owned()
            }
        );
    }

    #[test]
    fn a_name_used_twice_or_not_plain_is_refused() {
        let twice = format!("{}{}", read_step("same"), read_step("same"));
        assert_eq!(
            refusal(&twice),
            ScriptProblem::DuplicateName {
                name: "same".to_owned()
            }
        );
        let reserved = "  - set: b\n    to: \"1\"\n";
        assert_eq!(
            refusal(reserved),
            ScriptProblem::BadName {
                name: "b".to_owned()
            }
        );
    }

    #[test]
    fn an_empty_flow_or_branch_is_refused() {
        let empty_flow = "flow: []\n";
        let text = format!(
            "schema: opendiag-script/1\nname: test\nlicence: GPL-3.0-only\nsource: unit test\nbus: can-500000\n{empty_flow}"
        );
        assert_eq!(
            parse(&text).expect_err("refused").problem,
            ScriptProblem::EmptyList {
                what: "flow".to_owned()
            }
        );
        let flow = "  - if: \"n == 0\"\n    then: []\n";
        assert_eq!(
            refusal(flow),
            ScriptProblem::EmptyList {
                what: "then".to_owned()
            }
        );
    }

    #[test]
    fn the_default_timing_is_the_services_default() {
        let script = parse(&script(&read_step("s"))).expect("parses");
        assert_eq!(script.timing, Timing::default());
    }
}
