// SPDX-License-Identifier: GPL-3.0-only
//! Diagnostic scripts from the command line. `check` reads a script file and writes its review:
//! it connects to nothing and sends nothing. `run` writes the same review and the plan, asks, and
//! then walks the flow over an identified J2534 session, one request at a time.
//!
//! The ELM327 serial port is not a script transport yet. Every line a script produces comes from
//! the catalogue, and the run's record names the file's fingerprint and the evidence label, so a
//! result can be tied to the file and to the bench or car it was run on.

use std::io::Write;

use opencardev_core::{CanIdWidth, CoreError, IsoTpAddressing, Transport};
use opencardev_link::IsoTpLink;
use opencardev_present::Message;
use opencardev_script::{
    Addressing, Exchange, Script, Trace, addresses, check_lines, file_hash, parse, plan_action,
    record_line, refusal_line, trace_lines,
};
use opencardev_services::exchange::{Timing, exchange as send_request};
use opencardev_transports::opendiag_fw::IdentifiedTransport;

use crate::confirm::{Confirm, Plan, output_failure};
use crate::error::Failure;
use crate::locale::output_locale;
use crate::ops::{confirm_plan, open_session, preflight};
use crate::request::{BusArgs, DriverArgs, Target};

/// What `script run` was given: the driver and bus the script runs on, the evidence label the run
/// records (`bench` or `vehicle`, always stated), and whether the question is skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRunArgs {
    pub driver: DriverArgs,
    pub bus: BusArgs,
    pub evidence: &'static str,
    pub yes: bool,
}

/// Reads and checks a script file. Returns the script and the fingerprint of the file's bytes.
/// A file that cannot be read, or a script that breaks a rule, is a failure with its words.
pub fn load(path: &str) -> Result<(Script, String), Failure> {
    let locale = output_locale();
    let bytes = std::fs::read(path).map_err(|error| {
        Failure::Operation(
            Message::ScriptFileError {
                path,
                detail: &error.to_string(),
            }
            .render(locale),
        )
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let script =
        parse(&text).map_err(|error| Failure::Operation(refusal_line(path, &error, locale)))?;
    Ok((script, file_hash(&bytes)))
}

/// `script check`: reads the file, checks it against the format's rules, and writes its review.
/// Connects to nothing and sends nothing.
pub fn check(path: &str, out: &mut dyn Write) -> Result<(), Failure> {
    let (script, _hash) = load(path)?;
    for line in check_lines(&script, output_locale()) {
        writeln!(out, "{line}").map_err(output_failure)?;
    }
    Ok(())
}

/// `script run`: checks the file, writes the review, then the plan, and asks (`--yes` only prints).
/// A declined plan connects nothing and sends nothing. Otherwise the flow runs over the open
/// session, and each event is written as it is recorded in the trace.
pub fn run<T: Transport>(
    transport: IdentifiedTransport<T>,
    path: &str,
    args: &ScriptRunArgs,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<Trace, Failure> {
    let locale = output_locale();
    let (script, hash) = load(path)?;
    let bus = script_bus(&script, args.bus)?;
    for line in check_lines(&script, locale) {
        writeln!(out, "{line}").map_err(output_failure)?;
    }
    confirm_plan(
        &plan(&transport, &script, args, bus)?,
        args.yes,
        confirm,
        out,
    )?;
    writeln!(
        out,
        "{}",
        record_line(&script, &args.driver.device, args.evidence, &hash, locale)
    )
    .map_err(output_failure)?;
    let mut session = open_session(transport, &bus)?;
    let transport = session.transport_mut()?;
    let trace = opencardev_script::run(&script, &mut SessionExchange { transport });
    for line in trace_lines(&trace, locale) {
        writeln!(out, "{line}").map_err(output_failure)?;
    }
    Ok(trace)
}

/// The bus on the command line must be the one the script was written for: its bit rate, with
/// 11-bit identifiers, since every identifier a script names fits in 11 bits.
fn script_bus(script: &Script, given: BusArgs) -> Result<BusArgs, Failure> {
    let expected = BusArgs {
        id_width: CanIdWidth::Bits11,
        bitrate_bps: script.bus_bps,
    };
    if given == expected {
        return Ok(given);
    }
    Err(Failure::Operation(
        Message::ScriptBusMismatch {
            script: &expected.describe(),
            given: &given.describe(),
        }
        .render(output_locale()),
    ))
}

/// The plan of a script run: the pre-flight checks, then the device, the bus, every ECU the flow
/// addresses, and the action line with the worst case. Connects nothing and sends nothing.
fn plan<T: Transport>(
    transport: &IdentifiedTransport<T>,
    script: &Script,
    args: &ScriptRunArgs,
    bus: BusArgs,
) -> Result<Plan, Failure> {
    preflight(&transport.transport, &bus)?;
    Ok(Plan {
        device: args.driver.device.clone(),
        bus: bus.describe(),
        ecus: addresses(script)
            .into_iter()
            .map(|address| {
                Target {
                    request_id: address.request_id,
                    response_id: address.reply_id,
                }
                .describe()
            })
            .collect(),
        action: plan_action(script, output_locale()),
    })
}

/// The exchange a script runs over. Each request gets its own ISO-TP link, addressed to its own
/// identifiers, on the session that is already open.
struct SessionExchange<'a, T: Transport> {
    transport: &'a mut T,
}

impl<T: Transport> Exchange for SessionExchange<'_, T> {
    fn exchange(
        &mut self,
        addressing: Addressing,
        request: &[u8],
        timing: Timing,
    ) -> Result<Vec<u8>, CoreError> {
        let mut link = IsoTpLink::new(
            &mut *self.transport,
            IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id: addressing.reply_id,
                transmit_id: addressing.request_id,
                extended: None,
            },
        )?;
        send_request(&mut link, request, timing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"schema: opendiag-script/1
name: zafira-test
licence: GPL-3.0-only
source: unit test
bus: can-500000
flow:
  - step: mode22
    request_id: 0x7E0
    reply_id: 0x7E8
    request: [0x22, 0x32, 0x75]
    evidence: community list
"#;

    fn temp_script(name: &str, text: &str) -> String {
        let path = std::env::temp_dir().join(format!(
            "opendiag-script-{}-{name}.yaml",
            std::process::id()
        ));
        std::fs::write(&path, text).expect("write the test script");
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn check_writes_the_review_of_a_valid_script_and_sends_nothing() {
        let path = temp_script("valid", VALID);
        let mut out = Vec::new();
        check(&path, &mut out).expect("checks");
        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.starts_with("script zafira-test (GPL-3.0-only), from unit test"),
            "{text}"
        );
        assert!(text.contains("mode22: request 22 32 75 to 0x7E0"), "{text}");
        assert!(text.contains("at most 1 request(s) in one run"), "{text}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn check_refuses_a_write_class_script_and_names_the_file() {
        let path = temp_script(
            "write",
            &VALID.replace("[0x22, 0x32, 0x75]", "[0x2E, 0x32, 0x75]"),
        );
        let mut out = Vec::new();
        let Err(Failure::Operation(text)) = check(&path, &mut out) else {
            panic!("refused");
        };
        assert!(text.contains(&path), "{text}");
        assert!(text.contains("0x2E"), "{text}");
        assert!(out.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_missing_file_is_a_failure_with_its_path() {
        let Err(Failure::Operation(text)) = load("no-such-script-file.yaml") else {
            panic!("refused");
        };
        assert!(text.contains("no-such-script-file.yaml"), "{text}");
    }

    #[test]
    fn a_bus_with_another_bit_rate_is_refused_before_anything_is_planned() {
        let script = parse(VALID).expect("parses");
        let given = BusArgs {
            id_width: CanIdWidth::Bits11,
            bitrate_bps: 250_000,
        };
        let Err(Failure::Operation(text)) = script_bus(&script, given) else {
            panic!("refused");
        };
        assert!(text.contains("the command line gives"), "{text}");
    }

    #[test]
    fn the_script_bus_is_accepted_with_its_bit_rate_and_eleven_bit_identifiers() {
        let script = parse(VALID).expect("parses");
        let given = BusArgs {
            id_width: CanIdWidth::Bits11,
            bitrate_bps: 500_000,
        };
        assert_eq!(script_bus(&script, given).expect("accepted"), given);
    }
}
