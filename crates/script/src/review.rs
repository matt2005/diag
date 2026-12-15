// SPDX-License-Identifier: GPL-3.0-only
//! The lines a person reads: the review before a run, the trace after it, and the run record.
//! Every line is a catalogue message (`opencardev-present`), so a script shows the same words as
//! the rest of the program in each locale, and the logs keep the id and the raw parameters.

use opencardev_present::{Locale, Message, format_number};

use crate::model::{ALLOWED_SERVICES, Node, Script, ScriptError, Step};
use crate::run::{Addressing, End, Event, Trace};

/// The review of a script: its header, every request it can send with the condition that selects
/// it, and its worst case against the cap. Sends nothing.
pub fn check_lines(script: &Script, locale: Locale) -> Vec<String> {
    let mut lines = vec![
        Message::ScriptHeader {
            name: &script.name,
            origin: &script.origin,
            licence: &script.licence,
        }
        .render(locale),
    ];
    let mut reachable = Vec::new();
    collect(&script.flow, &mut Vec::new(), &mut reachable);
    for (step, when) in reachable {
        let request = hex(&step.request);
        let status = status(step);
        lines.push(
            Message::ScriptReviewStep {
                step: &step.id,
                request_id: step.request_id,
                reply_id: step.reply_id,
                request: &request,
                status: &status,
                evidence: &step.evidence,
                when: &when,
            }
            .render(locale),
        );
    }
    lines.push(
        Message::ScriptWorstCase {
            worst: script.worst_case,
            cap: script.max_requests,
        }
        .render(locale),
    );
    lines
}

/// The distinct request and reply identifiers the flow uses, in the order the review lists them.
pub fn addresses(script: &Script) -> Vec<Addressing> {
    let mut reachable = Vec::new();
    collect(&script.flow, &mut Vec::new(), &mut reachable);
    let mut found: Vec<Addressing> = Vec::new();
    for (step, _) in reachable {
        let address = Addressing {
            request_id: step.request_id,
            reply_id: step.reply_id,
        };
        if !found.contains(&address) {
            found.push(address);
        }
    }
    found
}

/// The line that starts the confirmation for a run.
pub fn plan_action(script: &Script, locale: Locale) -> String {
    Message::ScriptPlanAction {
        name: &script.name,
        worst: script.worst_case,
        cap: script.max_requests,
    }
    .render(locale)
}

/// The record a run keeps: which script, which device, which evidence, and the file's fingerprint.
pub fn record_line(
    script: &Script,
    device: &str,
    evidence: &str,
    file_hash: &str,
    locale: Locale,
) -> String {
    Message::ScriptRunRecord {
        name: &script.name,
        device,
        evidence,
        file_hash,
    }
    .render(locale)
}

/// The line that says why a script file was refused. `line` is 0 when the parser has none.
pub fn refusal_line(source: &str, error: &ScriptError, locale: Locale) -> String {
    Message::ScriptRefused {
        source,
        line: error.line,
        problem: &error.problem,
    }
    .render(locale)
}

/// One line per event of a run, then the line that says how it ended.
pub fn trace_lines(trace: &Trace, locale: Locale) -> Vec<String> {
    let mut lines: Vec<String> = trace
        .events
        .iter()
        .map(|event| event_line(event, locale))
        .collect();
    lines.push(end_line(trace, locale));
    lines
}

fn event_line(event: &Event, locale: Locale) -> String {
    match event {
        Event::Reply { step, reply } => {
            let reply = hex(reply);
            Message::ScriptReply {
                step,
                reply: &reply,
            }
            .render(locale)
        }
        Event::Negative {
            step,
            service,
            code,
        } => Message::ScriptNegative {
            step,
            service: *service,
            code: *code,
        }
        .render(locale),
        Event::NoReply { step } => Message::ScriptNoReply { step }.render(locale),
        Event::Decoded {
            step,
            name,
            value,
            unit,
            equation,
            status,
        } => {
            let value = format_number(*value);
            Message::ScriptDecoded {
                step,
                name,
                value: &value,
                unit,
                equation,
                status,
            }
            .render(locale)
        }
        Event::Saved { step, var, value } => {
            let value = format_number(*value);
            Message::ScriptSaved {
                step,
                var,
                value: &value,
            }
            .render(locale)
        }
        Event::Branch { condition, taken } => Message::ScriptBranch {
            condition,
            taken: *taken,
        }
        .render(locale),
        Event::Repeat {
            name,
            passes,
            until_met,
        } => Message::ScriptRepeat {
            name,
            passes: *passes,
            until_met: *until_met,
        }
        .render(locale),
        Event::Set { var, value } => {
            let value = format_number(*value);
            Message::ScriptSet { var, value: &value }.render(locale)
        }
    }
}

fn end_line(trace: &Trace, locale: Locale) -> String {
    match &trace.end {
        End::Finished => Message::ScriptFinished {
            requests: trace.requests,
        }
        .render(locale),
        End::CapReached { cap } => Message::ScriptCapReached { cap: *cap }.render(locale),
        End::Stopped { reason } => Message::ScriptStopped { reason }.render(locale),
        End::NoReplyStop { step } => Message::ScriptTimeoutStop { step }.render(locale),
        End::WriteClassReply { step, service } => Message::ScriptWriteClassReply {
            step,
            service: *service,
        }
        .render(locale),
        End::Eval { at, problem } => Message::ScriptEvalError { at, problem }.render(locale),
        End::LinkFailed { detail } => Message::ScriptLinkFailed { detail }.render(locale),
    }
}

/// Every request a step can send, with the conditions that select it. A branch adds its condition
/// for the then side and its negation for the else side. A repeat does not select anything: its
/// body is sent on each pass.
fn collect<'s>(nodes: &'s [Node], when: &mut Vec<String>, out: &mut Vec<(&'s Step, String)>) {
    for node in nodes {
        match node {
            Node::Step(step) => out.push((step, when.join(" and "))),
            Node::If {
                condition,
                then,
                otherwise,
            } => {
                when.push(format!("({})", condition.text));
                collect(then, when, out);
                when.pop();
                if !otherwise.is_empty() {
                    when.push(format!("not ({})", condition.text));
                    collect(otherwise, when, out);
                    when.pop();
                }
            }
            Node::Repeat { body, .. } => collect(body, when, out),
            Node::Set { .. } | Node::Stop { .. } => {}
        }
    }
}

/// The step's status as the review shows it. The GM enhanced read is always shown as not verified.
fn status(step: &Step) -> String {
    if step.request.first() == Some(&ALLOWED_SERVICES[2]) {
        format!("{}, GM enhanced, not verified", step.status)
    } else {
        step.status.clone()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse;

    const SCRIPT: &str = r#"schema: opendiag-script/1
name: zafira-test
licence: GPL-3.0-only
source: unit test
bus: can-500000
vars:
  n: 0
flow:
  - step: mode22
    request_id: 0x7E0
    reply_id: 0x7E8
    request: [0x22, 0x32, 0x75]
    evidence: community list
  - if: "last.negative"
    then:
      - step: gm
        request_id: 0x7E0
        reply_id: 0x5E8
        request: [0xAA, 0x01, 0x29]
        evidence: community list
    else:
      - stop: "mode 22 answered"
"#;

    #[test]
    fn the_review_lists_each_request_with_its_condition_and_the_worst_case() {
        let script = parse(SCRIPT).expect("parses");
        let lines = check_lines(&script, Locale::EnglishUs);
        assert_eq!(
            lines,
            vec![
                "script zafira-test (GPL-3.0-only), from unit test".to_owned(),
                "mode22: request 22 32 75 to 0x7E0, reply on 0x7E8, status unverified; evidence: community list".to_owned(),
                "gm: request AA 01 29 to 0x7E0, reply on 0x5E8, status unverified, GM enhanced, not verified, when (last.negative); evidence: community list".to_owned(),
                "at most 2 request(s) in one run; the run stops at 20".to_owned(),
            ]
        );
    }

    #[test]
    fn the_trace_says_what_each_event_was_and_how_the_run_ended() {
        let trace = Trace {
            events: vec![
                Event::Negative {
                    step: "mode22".to_owned(),
                    service: 0x22,
                    code: 0x31,
                },
                Event::Branch {
                    condition: "last.negative".to_owned(),
                    taken: true,
                },
            ],
            end: End::Finished,
            requests: 2,
        };
        assert_eq!(
            trace_lines(&trace, Locale::EnglishUs),
            vec![
                "mode22: negative response to service 0x22, code 0x31".to_owned(),
                "condition last.negative is true; the then branch is taken".to_owned(),
                "finished: 2 request(s) sent".to_owned(),
            ]
        );
    }

    #[test]
    fn a_refusal_names_the_file_and_the_line() {
        let error = ScriptError {
            line: 7,
            problem: opencardev_present::ScriptProblem::UnknownSchema {
                found: "x".to_owned(),
            },
        };
        assert_eq!(
            refusal_line("route.yaml", &error, Locale::EnglishUs),
            "route.yaml line 7: schema x is not opendiag-script/1"
        );
    }

    #[test]
    fn the_pseudo_locale_keeps_the_script_text_untouched() {
        let script = parse(SCRIPT).expect("parses");
        let lines = check_lines(&script, Locale::Pseudo);
        assert!(lines[1].contains("mode22"), "{}", lines[1]);
        assert!(lines[1].contains("0x7E0"), "{}", lines[1]);
    }

    #[test]
    fn a_decoded_value_is_shown_with_its_equation_and_status() {
        let trace = Trace {
            events: vec![Event::Decoded {
                step: "fill".to_owned(),
                name: "fill".to_owned(),
                value: 100.0,
                unit: "%".to_owned(),
                equation: "b[3] * 200 / 255".to_owned(),
                status: "unverified".to_owned(),
            }],
            end: End::Finished,
            requests: 1,
        };
        assert_eq!(
            trace_lines(&trace, Locale::EnglishUs)[0],
            "fill: fill = 100 % by b[3] * 200 / 255, status unverified"
        );
    }
}
