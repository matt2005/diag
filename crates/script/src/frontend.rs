// SPDX-License-Identifier: GPL-3.0-only
//! The steps every frontend runs on a script: check its bytes, read the evidence label, make the
//! plan and write the report of a run. Each returns the catalogue's words in the locale it is given,
//! so the CLI, the desktop window and the phone show the same text for the same script. The wire
//! exchange is not here: a raw CAN session and an adapter-framed J2534 session build their links
//! differently, so each frontend supplies its own [`Exchange`].

use opencardev_present::{Locale, Message, Plan, describe_bus, ecu_pair_line};

use crate::model::{Script, file_hash};
use crate::parse::parse;
use crate::review::{addresses, plan_action, record_line, refusal_line, trace_lines};
use crate::run::Trace;

/// Checks a script's bytes against the format's rules. Returns the script and the fingerprint of
/// the bytes. A script that breaks a rule is the refusal line, which names `source` and the line.
pub fn load(source: &str, bytes: &[u8], locale: Locale) -> Result<(Script, String), String> {
    let text = String::from_utf8_lossy(bytes);
    let script = parse(&text).map_err(|error| refusal_line(source, &error, locale))?;
    Ok((script, file_hash(bytes)))
}

/// The evidence label as typed. Only `bench` or `vehicle` are accepted, so a run is never recorded
/// with a guessed label. The error is the catalogue's words for the rejected value.
pub fn parse_evidence(text: &str, locale: Locale) -> Result<&'static str, String> {
    match text {
        "bench" => Ok("bench"),
        "vehicle" => Ok("vehicle"),
        other => Err(Message::ScriptEvidence { value: other }.render(locale)),
    }
}

/// The plan of a script run: the device, the bus the script names (11-bit identifiers at its bit
/// rate), every ECU its flow addresses, and the action with the worst case. Connects nothing.
pub fn plan_of(script: &Script, device: &str, locale: Locale) -> Plan {
    Plan {
        device: device.to_owned(),
        bus: describe_bus(11, script.bus_bps),
        ecus: addresses(script)
            .into_iter()
            .map(|address| ecu_pair_line(address.request_id, address.reply_id))
            .collect(),
        action: plan_action(script, locale),
    }
}

/// The report of a run: the record line, which names the device, the evidence label and the file's
/// fingerprint, then one line per trace event.
pub fn report(
    script: &Script,
    device: &str,
    evidence: &str,
    file_hash: &str,
    trace: &Trace,
    locale: Locale,
) -> Vec<String> {
    let mut lines = vec![record_line(script, device, evidence, file_hash, locale)];
    lines.extend(trace_lines(trace, locale));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_takes_only_bench_or_vehicle() {
        assert_eq!(parse_evidence("bench", Locale::EnglishUs), Ok("bench"));
        assert_eq!(parse_evidence("vehicle", Locale::EnglishUs), Ok("vehicle"));
        assert_eq!(
            parse_evidence("car", Locale::EnglishUs).expect_err("refused"),
            "takes bench or vehicle, not `car`"
        );
    }

    #[test]
    fn the_demo_script_in_examples_passes_the_checks_and_has_one_ecu() {
        let bytes = include_bytes!("../../../examples/demo-identifier-read.yaml");
        let (script, _hash) = load("demo-identifier-read.yaml", bytes, Locale::EnglishUs)
            .expect("the demo script passes the checks");
        let review = crate::check_lines(&script, Locale::EnglishUs);
        assert_eq!(
            review.first().map(String::as_str),
            Some(
                "script demo-identifier-read (GPL-3.0-only), from demo file for testing the review, the plan and the record; it describes no vehicle"
            )
        );
        assert_eq!(
            review.last().map(String::as_str),
            Some("at most 4 request(s) in one run; the run stops at 6")
        );
        assert_eq!(plan_of(&script, "Pixel", Locale::EnglishUs).ecus.len(), 1);
    }
}
