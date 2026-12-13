// SPDX-License-Identifier: GPL-3.0-only
/// What a command is about to send, in words the user can check against the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub device: String,
    pub bus: String,
    /// One line per ECU, as `request 0x7E0, reply 0x7E8` (`ecu_pair_line`).
    pub ecus: Vec<String>,
    pub action: String,
}

/// The plan as printed before anything is sent, one entry per line. A device, bus or ECU field
/// that is empty is left out, so a plan that is only its action (a J2534 Read VIN, whose action
/// already names the IDs) prints one line.
pub fn plan_lines(plan: &Plan) -> Vec<String> {
    let mut lines = Vec::new();
    if !plan.device.is_empty() {
        lines.push(format!("Device: {}", plan.device));
    }
    if !plan.bus.is_empty() {
        lines.push(format!("Bus:    {}", plan.bus));
    }
    if !plan.ecus.is_empty() {
        lines.push("ECUs:".to_owned());
        lines.extend(plan.ecus.iter().map(|ecu| format!("  {ecu}")));
    }
    lines.push(format!("Action: {}", plan.action));
    lines
}

/// Printed instead of the question when the user passed `--yes`.
pub const ASSUME_YES_LINE: &str = "--yes given: not asking for confirmation.";

/// The question put to the user on a terminal.
pub const CONFIRM_PROMPT: &str = "Proceed? [y/N] ";

/// Whether an answer to [`CONFIRM_PROMPT`] is a yes. Anything other than `y` or `yes`
/// (any case, surrounding space ignored) is a no.
pub fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// The raw CAN bus a command opens, as the plan shows it.
pub fn describe_bus(id_bits: u8, bitrate_bps: u32) -> String {
    format!("raw CAN, {id_bits}-bit IDs, {bitrate_bps} bit/s")
}

/// The plan's action for a TesterPresent scan.
pub fn scan_action() -> String {
    "send TesterPresent (0x3E 0x00) to each ECU and wait for its reply. No other service is sent."
        .to_owned()
}

/// The plan's action for a DID read.
pub fn read_did_action(did: u16) -> String {
    format!(
        "send ReadDataByIdentifier (0x22 {did:04X}) to this ECU and wait for its reply. Read-only."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SIMULATED. A plan that is only its action prints that one line, with no device, bus or
    /// ECU lines before it.
    #[test]
    fn an_action_only_plan_prints_one_line() {
        let plan = Plan {
            device: String::new(),
            bus: String::new(),
            ecus: Vec::new(),
            action: "Action sentence.".to_owned(),
        };

        assert_eq!(
            plan_lines(&plan),
            vec!["Action: Action sentence.".to_owned()]
        );
    }

    #[test]
    fn the_plan_prints_device_bus_ecus_and_action() {
        let plan = Plan {
            device: "OpenDIAG".to_owned(),
            bus: describe_bus(11, 500_000),
            ecus: vec!["request 0x7E0, reply 0x7E8".to_owned()],
            action: scan_action(),
        };
        assert_eq!(
            plan_lines(&plan),
            [
                "Device: OpenDIAG",
                "Bus:    raw CAN, 11-bit IDs, 500000 bit/s",
                "ECUs:",
                "  request 0x7E0, reply 0x7E8",
                "Action: send TesterPresent (0x3E 0x00) to each ECU and wait for its reply. \
No other service is sent."
            ]
        );
    }

    #[test]
    fn the_did_action_names_the_did() {
        assert_eq!(
            read_did_action(0xF190),
            "send ReadDataByIdentifier (0x22 F190) to this ECU and wait for its reply. Read-only."
        );
    }

    #[test]
    fn only_y_and_yes_confirm() {
        for yes in ["y", "Y", "yes", " YES \n"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "n", "no", "yep", "ye", "\n"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }
}
