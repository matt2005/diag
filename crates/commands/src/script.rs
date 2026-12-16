// SPDX-License-Identifier: GPL-3.0-only
//! Diagnostic scripts from the command line and the desktop window. `check` reads a script and
//! writes its review: it connects to nothing and sends nothing. `run` writes the same review and
//! the plan, asks, and then walks the flow over an identified J2534 session, one request at a time.
//!
//! Each entry point takes the script's bytes as well as a path, so the window can check the text it
//! shows and run exactly that text after the user confirms the plan. The ELM327 serial port is not a
//! script transport yet. Every line a script produces comes from the catalogue, and the run's record
//! names the file's fingerprint and the evidence label, so a result can be tied to the file and to
//! the bench or car it was run on.

use std::io::Write;
use std::time::SystemTime;

use opencardev_core::{CanIdWidth, CoreError, IsoTpAddressing, Transport};
use opencardev_link::IsoTpLink;
use opencardev_monitor::console::console_stamp;
use opencardev_present::{Message, plan_lines};
use opencardev_script::{Addressing, Exchange, Script, Trace, check_lines, plan_of, report};
use opencardev_services::exchange::{Timing, exchange as send_request};
use opencardev_transports::opendiag_fw::IdentifiedTransport;

use crate::confirm::{Confirm, Plan, output_failure};
use crate::error::Failure;
use crate::locale::output_locale;
use crate::ops::{confirm_plan, open_session, preflight};
use crate::request::{BusArgs, DriverArgs};

/// What a script run was given: the driver and device it runs on, the evidence label the run
/// records (`bench` or `vehicle`, always stated), and whether the question is skipped. The bus is
/// not here: a script names its own, and [`bus_of`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRunArgs {
    pub driver: DriverArgs,
    pub bus: BusArgs,
    pub evidence: &'static str,
    pub yes: bool,
}

pub use opencardev_script::parse_evidence;

/// The bus a script runs on: 11-bit identifiers at the bit rate the script names.
pub fn bus_of(script: &Script) -> BusArgs {
    BusArgs {
        id_width: CanIdWidth::Bits11,
        bitrate_bps: script.bus_bps,
    }
}

/// The run arguments for a script whose bus the script names: the window never asks for a bus.
/// The window's plan is the confirmation, so `yes` is set.
pub fn run_args_for(
    source: &str,
    bytes: &[u8],
    driver: DriverArgs,
    evidence: &'static str,
) -> Result<ScriptRunArgs, Failure> {
    let (script, _hash) = load_bytes(source, bytes)?;
    Ok(ScriptRunArgs {
        driver,
        bus: bus_of(&script),
        evidence,
        yes: true,
    })
}

/// Reads a script file. A file that cannot be read is a failure with its path and the reason.
fn read_source(path: &str) -> Result<Vec<u8>, Failure> {
    std::fs::read(path).map_err(|error| {
        Failure::Operation(
            Message::ScriptFileError {
                path,
                detail: &error.to_string(),
            }
            .render(output_locale()),
        )
    })
}

/// Checks a script's bytes against the format's rules. Returns the script and the fingerprint of
/// the bytes. A script that breaks a rule is a failure that names `source` and the line.
pub fn load_bytes(source: &str, bytes: &[u8]) -> Result<(Script, String), Failure> {
    opencardev_script::load(source, bytes, output_locale()).map_err(Failure::Operation)
}

/// Reads and checks a script file. Returns the script and the fingerprint of the file's bytes.
pub fn load(path: &str) -> Result<(Script, String), Failure> {
    let bytes = read_source(path)?;
    load_bytes(path, &bytes)
}

/// The review of a script's bytes: the lines `check` prints. Sends nothing.
pub fn review_lines(source: &str, bytes: &[u8]) -> Result<Vec<String>, Failure> {
    let (script, _hash) = load_bytes(source, bytes)?;
    Ok(check_lines(&script, output_locale()))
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

/// The lines the confirmation shows for a script run: the device, the bus, every ECU the flow
/// addresses and the action line. Checks the adapter first, as a run does, and sends nothing.
pub fn plan_text_lines<T: Transport>(
    transport: &IdentifiedTransport<T>,
    source: &str,
    bytes: &[u8],
    args: &ScriptRunArgs,
) -> Result<Vec<String>, Failure> {
    let (script, _hash) = load_bytes(source, bytes)?;
    let bus = script_bus(&script, args.bus)?;
    Ok(plan_lines(&plan(transport, &script, args, bus)?))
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
    let bytes = read_source(path)?;
    let (script, hash) = load_bytes(path, &bytes)?;
    let bus = script_bus(&script, args.bus)?;
    for line in check_lines(&script, output_locale()) {
        writeln!(out, "{line}").map_err(output_failure)?;
    }
    confirm_plan(
        &plan(&transport, &script, args, bus)?,
        args.yes,
        confirm,
        out,
    )?;
    let (lines, trace) = execute(transport, &script, &hash, args, bus)?;
    for line in lines {
        writeln!(out, "{line}").map_err(output_failure)?;
    }
    Ok(trace)
}

/// Runs a script whose plan the user has already confirmed. The bytes are the ones the plan was
/// made from. Returns the record line and every trace line. Nothing is asked here: the window asks
/// through its own plan.
pub fn run_confirmed<T: Transport>(
    transport: IdentifiedTransport<T>,
    source: &str,
    bytes: &[u8],
    args: &ScriptRunArgs,
) -> Result<Vec<String>, Failure> {
    let (script, hash) = load_bytes(source, bytes)?;
    let bus = script_bus(&script, args.bus)?;
    Ok(execute(transport, &script, &hash, args, bus)?.0)
}

/// Opens the session and runs the flow over it. Returns the record line, then the trace lines,
/// and the trace itself. The record is returned only when a session opened: a run that never
/// reached the adapter has no record.
fn execute<T: Transport>(
    transport: IdentifiedTransport<T>,
    script: &Script,
    hash: &str,
    args: &ScriptRunArgs,
    bus: BusArgs,
) -> Result<(Vec<String>, Trace), Failure> {
    let locale = output_locale();
    let mut session = open_session(transport, &bus)?;
    let transport = session.transport_mut()?;
    let trace = opencardev_script::run(script, &mut SessionExchange { transport });
    let lines = report(
        script,
        &args.driver.device,
        args.evidence,
        hash,
        &trace,
        locale,
    );
    Ok((lines, trace))
}

/// The bus on the command line must be the one the script was written for: its bit rate, with
/// 11-bit identifiers, since every identifier a script names fits in 11 bits.
fn script_bus(script: &Script, given: BusArgs) -> Result<BusArgs, Failure> {
    let expected = bus_of(script);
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
    Ok(plan_of(script, &args.driver.device, output_locale()))
}

/// The exchange a script runs over, and a dashboard too. Each request gets its own ISO-TP link,
/// addressed to its own identifiers, on the session that is already open.
pub(crate) struct SessionExchange<'a, T: Transport> {
    pub(crate) transport: &'a mut T,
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

/// Writes the run record to `folder`, as `script-run-<stamp>.txt` with the time the run ended, and
/// returns its path. A file that cannot be written is a failure with its path and the reason, so a
/// run is never recorded as saved when it was not. The caller reports the path with
/// `ScriptRecordSaved`.
pub fn write_record(folder: &str, lines: &[String]) -> Result<String, Failure> {
    let stamp = console_stamp(SystemTime::now());
    write_record_at(folder, &stamp, lines)
}

fn write_record_at(folder: &str, stamp: &str, lines: &[String]) -> Result<String, Failure> {
    let path = std::path::Path::new(folder)
        .join(format!("script-run-{stamp}.txt"))
        .to_string_lossy()
        .into_owned();
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(&path, text).map_err(|error| {
        Failure::Operation(
            Message::ScriptRecordError {
                path: &path,
                detail: &error.to_string(),
            }
            .render(output_locale()),
        )
    })?;
    Ok(path)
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
    fn the_window_review_of_bytes_matches_the_file_review() {
        let path = temp_script("same", VALID);
        let mut from_file = Vec::new();
        check(&path, &mut from_file).expect("checks the file");
        let from_bytes = review_lines(&path, VALID.as_bytes()).expect("checks the bytes");
        let from_file = String::from_utf8(from_file).expect("utf-8");
        assert_eq!(from_bytes.join("\n") + "\n", from_file);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_bus_with_another_bit_rate_is_refused_before_anything_is_planned() {
        let script = opencardev_script::parse(VALID).expect("parses");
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
        let script = opencardev_script::parse(VALID).expect("parses");
        let given = BusArgs {
            id_width: CanIdWidth::Bits11,
            bitrate_bps: 500_000,
        };
        assert_eq!(script_bus(&script, given).expect("accepted"), given);
        assert_eq!(bus_of(&script), given);
    }

    #[test]
    fn a_record_is_written_under_its_stamped_name_and_its_lines_are_kept() {
        let folder = std::env::temp_dir().join(format!("opendiag-record-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("folder");
        let lines = vec!["first".to_owned(), "second".to_owned()];
        let path =
            write_record_at(&folder.to_string_lossy(), "20261215-120000", &lines).expect("written");
        assert!(path.ends_with("script-run-20261215-120000.txt"), "{path}");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "first\nsecond\n"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_record_that_cannot_be_written_is_a_failure_with_its_path() {
        let missing = std::env::temp_dir().join("opendiag-no-such-folder-for-record");
        let Err(Failure::Operation(text)) =
            write_record_at(&missing.to_string_lossy(), "20261215-120000", &[])
        else {
            panic!("refused");
        };
        assert!(text.contains("cannot write the run record"), "{text}");
    }
}
