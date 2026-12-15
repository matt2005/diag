// SPDX-License-Identifier: GPL-3.0-only
//! Walks a checked flow over an [`Exchange`] and records what happened at each node.
//!
//! The runner sends a request only through `Exchange::exchange`, which is the one place a request
//! leaves. Before each send it checks the request cap. A run stops at the first failure that the
//! flow does not handle: a link failure, a write-class reply, an evaluation error, the cap, a
//! `stop` node, or a timeout on a step that asks to stop. A negative response and a plain timeout
//! are results the flow can branch on, so they do not stop a run by themselves.

use std::collections::BTreeMap;

use opencardev_core::CoreError;
use opencardev_present::EvalProblem;
use opencardev_services::exchange::Timing;
use opencardev_services::uds::WRITE_CLASS_SERVICES;

use crate::expr::{self, Env, Outcome};
use crate::model::{Formula, Node, Script, Step};

/// The two identifiers of one exchange: the ID the tester sends to, and the ID the ECU answers on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Addressing {
    pub request_id: u32,
    pub reply_id: u32,
}

/// Sends one request and waits for its positive reply. The commands layer implements it over a
/// transport. A test implements it with a script of replies.
pub trait Exchange {
    fn exchange(
        &mut self,
        addressing: Addressing,
        request: &[u8],
        timing: Timing,
    ) -> Result<Vec<u8>, CoreError>;
}

/// One thing a run did, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A positive reply, with every byte of it, service byte included.
    Reply {
        step: String,
        reply: Vec<u8>,
    },
    Negative {
        step: String,
        service: u8,
        code: u8,
    },
    NoReply {
        step: String,
    },
    Decoded {
        step: String,
        name: String,
        value: f64,
        unit: String,
        equation: String,
        status: String,
    },
    Saved {
        step: String,
        var: String,
        value: f64,
    },
    Branch {
        condition: String,
        taken: bool,
    },
    Repeat {
        name: String,
        passes: u64,
        until_met: bool,
    },
    Set {
        var: String,
        value: f64,
    },
}

/// Why a run ended.
#[derive(Debug, Clone, PartialEq)]
pub enum End {
    /// Every node was taken.
    Finished,
    /// The next request would go over the script's request cap.
    CapReached { cap: u64 },
    /// A `stop` node was reached.
    Stopped { reason: String },
    /// A step with `stop_on_timeout` got no reply.
    NoReplyStop { step: String },
    /// A reply came from a write-class service. Nothing more is sent.
    WriteClassReply { step: String, service: u8 },
    /// An equation or condition could not be evaluated.
    Eval { at: String, problem: EvalProblem },
    /// The link failed (not a timeout or a negative response). `detail` is the core's words.
    LinkFailed { detail: String },
}

/// A finished run: its events, how it ended, and how many requests it sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Trace {
    pub events: Vec<Event>,
    pub end: End,
    pub requests: u64,
}

/// Runs a checked script over `exchange`. A run that never reaches an end node finishes.
pub fn run(script: &Script, exchange: &mut dyn Exchange) -> Trace {
    let mut runner = Runner {
        script,
        exchange,
        vars: script.vars.clone(),
        reply: None,
        outcome: Outcome::default(),
        requests: 0,
        events: Vec::new(),
    };
    let end = runner.nodes(&script.flow).unwrap_or(End::Finished);
    Trace {
        events: runner.events,
        end,
        requests: runner.requests,
    }
}

/// Whether a service is one a script may never send or accept back.
fn write_class(service: u8) -> bool {
    WRITE_CLASS_SERVICES.contains(&service)
}

struct Runner<'a> {
    script: &'a Script,
    exchange: &'a mut dyn Exchange,
    vars: BTreeMap<String, Option<f64>>,
    /// The last step's positive reply, if it had one.
    reply: Option<Vec<u8>>,
    /// What the last step did.
    outcome: Outcome,
    requests: u64,
    events: Vec<Event>,
}

impl Runner<'_> {
    fn env(&self) -> Env<'_> {
        Env {
            vars: &self.vars,
            reply: self.reply.as_deref(),
            outcome: self.outcome,
        }
    }

    fn value(&self, formula: &Formula) -> Result<f64, EvalProblem> {
        expr::eval(&formula.expr, &self.env())
    }

    fn holds(&self, formula: &Formula) -> Result<bool, EvalProblem> {
        expr::holds(&formula.expr, &self.env())
    }

    /// Runs nodes in order. Returns the end that stopped the run, or `None` if they all ran.
    fn nodes(&mut self, nodes: &[Node]) -> Option<End> {
        nodes.iter().find_map(|node| self.node(node))
    }

    fn node(&mut self, node: &Node) -> Option<End> {
        match node {
            Node::Step(step) => self.step(step),
            Node::If {
                condition,
                then,
                otherwise,
            } => {
                let taken = match self.holds(condition) {
                    Ok(taken) => taken,
                    Err(problem) => {
                        return Some(End::Eval {
                            at: format!("if {}", condition.text),
                            problem,
                        });
                    }
                };
                self.events.push(Event::Branch {
                    condition: condition.text.clone(),
                    taken,
                });
                if taken {
                    self.nodes(then)
                } else {
                    self.nodes(otherwise)
                }
            }
            Node::Repeat {
                name,
                body,
                until,
                max,
            } => {
                // The body runs first, then `until` is tested, so a repeat always runs at least once.
                let mut passes: u64 = 0;
                let mut until_met = false;
                while passes < *max && !until_met {
                    passes += 1;
                    if let Some(end) = self.nodes(body) {
                        return Some(end);
                    }
                    match self.holds(until) {
                        Ok(met) => until_met = met,
                        Err(problem) => {
                            return Some(End::Eval {
                                at: name.clone(),
                                problem,
                            });
                        }
                    }
                }
                self.events.push(Event::Repeat {
                    name: name.clone(),
                    passes,
                    until_met,
                });
                None
            }
            Node::Set { var, to } => match self.value(to) {
                Ok(value) => {
                    self.vars.insert(var.clone(), Some(value));
                    self.events.push(Event::Set {
                        var: var.clone(),
                        value,
                    });
                    None
                }
                Err(problem) => Some(End::Eval {
                    at: format!("set {var}"),
                    problem,
                }),
            },
            Node::Stop { reason } => Some(End::Stopped {
                reason: reason.clone(),
            }),
        }
    }

    fn step(&mut self, step: &Step) -> Option<End> {
        if self.requests >= self.script.max_requests {
            return Some(End::CapReached {
                cap: self.script.max_requests,
            });
        }
        self.requests += 1;
        self.reply = None;
        self.outcome = Outcome::default();
        let addressing = Addressing {
            request_id: step.request_id,
            reply_id: step.reply_id,
        };
        match self
            .exchange
            .exchange(addressing, &step.request, self.script.timing)
        {
            Ok(reply) => self.positive(step, reply),
            Err(CoreError::NegativeResponse { service, code }) => {
                self.outcome.negative = true;
                self.events.push(Event::Negative {
                    step: step.id.clone(),
                    service,
                    code,
                });
                write_class(service).then(|| End::WriteClassReply {
                    step: step.id.clone(),
                    service,
                })
            }
            Err(CoreError::Timeout) => {
                self.outcome.timeout = true;
                self.events.push(Event::NoReply {
                    step: step.id.clone(),
                });
                step.stop_on_timeout.then(|| End::NoReplyStop {
                    step: step.id.clone(),
                })
            }
            Err(error) => Some(End::LinkFailed {
                detail: format!("{error:?}"),
            }),
        }
    }

    /// A positive reply: keep it, check it is not from a write-class service, then decode and save.
    fn positive(&mut self, step: &Step, reply: Vec<u8>) -> Option<End> {
        self.outcome.reply = true;
        self.events.push(Event::Reply {
            step: step.id.clone(),
            reply: reply.clone(),
        });
        // A positive reply echoes the request's service with 0x40 added.
        let echoed = reply.first().and_then(|first| first.checked_sub(0x40));
        self.reply = Some(reply);
        if let Some(service) = echoed.filter(|service| write_class(*service)) {
            return Some(End::WriteClassReply {
                step: step.id.clone(),
                service,
            });
        }
        for decode in &step.decode {
            let value = match self.value(&decode.formula) {
                Ok(value) => value,
                Err(problem) => {
                    return Some(End::Eval {
                        at: step.id.clone(),
                        problem,
                    });
                }
            };
            self.events.push(Event::Decoded {
                step: step.id.clone(),
                name: decode.name.clone(),
                value,
                unit: decode.unit.clone(),
                equation: decode.formula.text.clone(),
                status: step.status.clone(),
            });
        }
        for (var, formula) in &step.save {
            let value = match self.value(formula) {
                Ok(value) => value,
                Err(problem) => {
                    return Some(End::Eval {
                        at: step.id.clone(),
                        problem,
                    });
                }
            };
            self.vars.insert(var.clone(), Some(value));
            self.events.push(Event::Saved {
                step: step.id.clone(),
                var: var.clone(),
                value,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::parse::parse;

    /// Answers from a queue and records every request it was asked to send.
    struct Queue {
        replies: VecDeque<Result<Vec<u8>, CoreError>>,
        sent: Vec<(Addressing, Vec<u8>)>,
    }

    impl Queue {
        fn new(replies: Vec<Result<Vec<u8>, CoreError>>) -> Self {
            Self {
                replies: replies.into(),
                sent: Vec::new(),
            }
        }
    }

    impl Exchange for Queue {
        fn exchange(
            &mut self,
            addressing: Addressing,
            request: &[u8],
            _timing: Timing,
        ) -> Result<Vec<u8>, CoreError> {
            self.sent.push((addressing, request.to_vec()));
            self.replies.pop_front().unwrap_or(Err(CoreError::Timeout))
        }
    }

    fn script(flow: &str) -> Script {
        let text = format!(
            "schema: opendiag-script/1\nname: test\nlicence: GPL-3.0-only\nsource: unit test\nbus: can-500000\nlimits:\n  max_requests: 5\nvars:\n  fill: null\n  n: 0\nflow:\n{flow}"
        );
        parse(&text).expect("the test script is valid")
    }

    const NEGATIVE_THEN_GM: &str = r#"  - step: mode22
    request_id: 0x7E0
    reply_id: 0x7E8
    request: [0x22, 0x32, 0x75]
    evidence: unit test
  - if: "last.negative"
    then:
      - step: gm
        request_id: 0x7E0
        reply_id: 0x5E8
        request: [0xAA, 0x01, 0x29]
        evidence: unit test
    else:
      - stop: "mode 22 answered"
"#;

    #[test]
    fn a_negative_response_takes_the_branch_the_script_names() {
        let script = script(NEGATIVE_THEN_GM);
        let mut queue = Queue::new(vec![
            Err(CoreError::NegativeResponse {
                service: 0x22,
                code: 0x31,
            }),
            Ok(vec![0x6A, 0x01, 0x29, 0x10]),
        ]);
        let trace = run(&script, &mut queue);
        assert_eq!(trace.end, End::Finished);
        assert_eq!(trace.requests, 2);
        assert_eq!(
            queue.sent,
            vec![
                (
                    Addressing {
                        request_id: 0x7E0,
                        reply_id: 0x7E8
                    },
                    vec![0x22, 0x32, 0x75]
                ),
                (
                    Addressing {
                        request_id: 0x7E0,
                        reply_id: 0x5E8
                    },
                    vec![0xAA, 0x01, 0x29]
                ),
            ]
        );
        assert!(trace.events.contains(&Event::Branch {
            condition: "last.negative".to_owned(),
            taken: true,
        }));
    }

    #[test]
    fn a_positive_reply_takes_the_else_branch_and_stops() {
        let script = script(NEGATIVE_THEN_GM);
        let mut queue = Queue::new(vec![Ok(vec![0x62, 0x32, 0x75, 0x40])]);
        let trace = run(&script, &mut queue);
        assert_eq!(
            trace.end,
            End::Stopped {
                reason: "mode 22 answered".to_owned()
            }
        );
        assert_eq!(trace.requests, 1);
    }

    const DECODE: &str = r#"  - step: fill
    request_id: 0x7E0
    reply_id: 0x7E8
    request: [0x22, 0x32, 0x75]
    decode:
      - name: fill
        equation: "b[3] * 200 / 255"
        unit: "%"
    save: { fill: "b[3]" }
    evidence: unit test
"#;

    #[test]
    fn a_reply_is_decoded_and_saved_with_its_equation_and_status() {
        let script = script(DECODE);
        let mut queue = Queue::new(vec![Ok(vec![0x62, 0x32, 0x75, 0x64])]);
        let trace = run(&script, &mut queue);
        assert_eq!(trace.end, End::Finished);
        assert_eq!(
            trace.events,
            vec![
                Event::Reply {
                    step: "fill".to_owned(),
                    reply: vec![0x62, 0x32, 0x75, 0x64],
                },
                Event::Decoded {
                    step: "fill".to_owned(),
                    name: "fill".to_owned(),
                    value: 0x64 as f64 * 200.0 / 255.0,
                    unit: "%".to_owned(),
                    equation: "b[3] * 200 / 255".to_owned(),
                    status: "unverified".to_owned(),
                },
                Event::Saved {
                    step: "fill".to_owned(),
                    var: "fill".to_owned(),
                    value: 0x64 as f64,
                },
            ]
        );
    }

    const LOOP: &str = r#"  - repeat: poll
    max: 10
    body:
      - step: ping
        request_id: 0x7E0
        reply_id: 0x7E8
        request: [0x3E, 0x00]
        evidence: unit test
    until: n == 1
"#;

    #[test]
    fn the_request_cap_stops_a_loop_before_the_next_send() {
        let script = script(LOOP);
        let mut queue = Queue::new(Vec::new());
        let trace = run(&script, &mut queue);
        assert_eq!(trace.end, End::CapReached { cap: 5 });
        assert_eq!(trace.requests, 5);
        assert_eq!(queue.sent.len(), 5);
    }

    #[test]
    fn a_timeout_moves_on_unless_the_step_stops_on_timeout() {
        let moves_on = "  - step: a\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x3E, 0x00]\n    evidence: unit test\n  - step: b\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x3E, 0x00]\n    evidence: unit test\n";
        let mut queue = Queue::new(vec![Err(CoreError::Timeout), Ok(vec![0x7E, 0x00])]);
        let trace = run(&script(moves_on), &mut queue);
        assert_eq!(trace.end, End::Finished);
        assert_eq!(trace.requests, 2);

        let stops = "  - step: a\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x3E, 0x00]\n    stop_on_timeout: true\n    evidence: unit test\n  - step: b\n    request_id: 0x7E0\n    reply_id: 0x7E8\n    request: [0x3E, 0x00]\n    evidence: unit test\n";
        let mut queue = Queue::new(vec![Err(CoreError::Timeout)]);
        let trace = run(&script(stops), &mut queue);
        assert_eq!(
            trace.end,
            End::NoReplyStop {
                step: "a".to_owned()
            }
        );
        assert_eq!(trace.requests, 1);
    }

    #[test]
    fn an_index_past_the_reply_stops_the_run_with_an_error() {
        let flow = DECODE.replace("b[3] * 200 / 255", "b[9]");
        let script = script(&flow);
        let mut queue = Queue::new(vec![Ok(vec![0x62, 0x32, 0x75, 0x64])]);
        let trace = run(&script, &mut queue);
        assert_eq!(
            trace.end,
            End::Eval {
                at: "fill".to_owned(),
                problem: EvalProblem::IndexPastReply {
                    index: 9,
                    length: 4
                },
            }
        );
    }

    #[test]
    fn a_positive_reply_from_a_write_class_service_stops_the_run() {
        let script = script(DECODE);
        let mut queue = Queue::new(vec![Ok(vec![0x67, 0x01, 0x00, 0x00])]);
        let trace = run(&script, &mut queue);
        assert_eq!(
            trace.end,
            End::WriteClassReply {
                step: "fill".to_owned(),
                service: 0x27,
            }
        );
    }

    #[test]
    fn a_link_failure_stops_the_run() {
        let script = script(DECODE);
        let mut queue = Queue::new(vec![Err(CoreError::Protocol { what: "lost link" })]);
        let trace = run(&script, &mut queue);
        assert!(matches!(trace.end, End::LinkFailed { .. }));
    }

    #[test]
    fn an_unset_variable_read_by_a_condition_stops_the_run() {
        let flow = "  - if: \"fill > 10\"\n    then:\n      - stop: never\n";
        let script = script(flow);
        let mut queue = Queue::new(Vec::new());
        let trace = run(&script, &mut queue);
        assert_eq!(
            trace.end,
            End::Eval {
                at: "if fill > 10".to_owned(),
                problem: EvalProblem::UnsetVariable {
                    name: "fill".to_owned()
                },
            }
        );
    }

    #[test]
    fn a_repeat_stops_when_until_holds_and_counts_its_passes() {
        let flow = r#"  - set: n
    to: "0"
  - repeat: count
    max: 4
    body:
      - set: n
        to: "n + 1"
    until: n == 2
"#;
        let script = script(flow);
        let mut queue = Queue::new(Vec::new());
        let trace = run(&script, &mut queue);
        assert_eq!(trace.end, End::Finished);
        assert!(trace.events.contains(&Event::Repeat {
            name: "count".to_owned(),
            passes: 2,
            until_met: true,
        }));
        assert!(queue.sent.is_empty());
    }
}
