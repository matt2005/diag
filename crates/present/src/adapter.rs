// SPDX-License-Identifier: GPL-3.0-only
use opencardev_elm327::{AdapterInfo, parse_battery_volts};

const NO_ANSWER: &str = "no answer";

/// The adapter test's result lines, the same on every surface.
///
/// `ATRV` is what the adapter measures at its own supply pin, and a bench read of `0.3V` is
/// not a battery reading, so the voltage line names no battery and gives no verdict: the
/// raw reply comes first, exactly as received, then only that text converted to volts.
pub fn adapter_info_lines(info: &AdapterInfo) -> Vec<String> {
    let answer = |text: &Option<String>| text.as_deref().unwrap_or(NO_ANSWER).to_owned();
    let voltage = match info.battery_volts.as_deref() {
        None => NO_ANSWER.to_owned(),
        Some(raw) => match parse_battery_volts(raw) {
            Some(volts) => format!("{raw:?}, read as {volts} V"),
            None => format!("{raw:?}, not a voltage in volts"),
        },
    };
    vec![
        format!("Version: {}", info.version),
        format!("Device: {}", answer(&info.device_description)),
        format!("Protocol (mode): {}", answer(&info.protocol)),
        format!("Protocol number: {}", answer(&info.protocol_number)),
        format!("Adapter voltage (ATRV): {voltage}"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(volts: Option<&str>) -> AdapterInfo {
        AdapterInfo {
            version: "ELM327 v2.3".to_owned(),
            device_description: Some("OpenDIAG".to_owned()),
            protocol: Some("AUTO".to_owned()),
            protocol_number: Some("0".to_owned()),
            battery_volts: volts.map(str::to_owned),
        }
    }

    #[test]
    fn the_lines_show_the_raw_reply_then_its_conversion() {
        assert_eq!(
            adapter_info_lines(&info(Some("12.6V"))),
            [
                "Version: ELM327 v2.3",
                "Device: OpenDIAG",
                "Protocol (mode): AUTO",
                "Protocol number: 0",
                "Adapter voltage (ATRV): \"12.6V\", read as 12.6 V",
            ]
        );
    }

    #[test]
    fn a_missing_answer_and_a_non_voltage_are_said_plainly() {
        let mut bare = info(None);
        bare.device_description = None;
        let lines = adapter_info_lines(&bare);
        assert_eq!(lines[1], "Device: no answer");
        assert_eq!(lines[4], "Adapter voltage (ATRV): no answer");
        assert_eq!(
            adapter_info_lines(&info(Some("NO DATA")))[4],
            "Adapter voltage (ATRV): \"NO DATA\", not a voltage in volts"
        );
    }

    #[test]
    fn a_bench_voltage_gets_no_verdict() {
        let text = adapter_info_lines(&info(Some("0.3V"))).join("\n");
        let lower = text.to_lowercase();
        assert!(text.contains("\"0.3V\", read as 0.3 V"), "{text}");
        for verdict in ["battery", "ok", "good", "low", "fine", "healthy"] {
            assert!(!lower.contains(verdict), "{verdict} in {text}");
        }
    }
}
