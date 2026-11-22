//! The confirmation before any traffic reaches an ECU.
//!
//! The plan (device, bus, ECU IDs, action) is printed every time. `--yes` skips
//! the question and nothing else: it never changes which IDs are targeted.

use std::io::Write;

use crate::error::Failure;

/// Asks the user whether to go ahead. Main answers from stdin. Tests script the answer.
pub trait Confirm {
    fn confirm(&mut self) -> bool;
}

/// What a command is about to send, in words the user can check against the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub device: String,
    pub bus: String,
    /// One line per ECU, as `request 0x7E0, reply 0x7E8`.
    pub ecus: Vec<String>,
    pub action: String,
}

impl Plan {
    fn render(&self, out: &mut dyn Write) -> std::io::Result<()> {
        writeln!(out, "Device: {}", self.device)?;
        writeln!(out, "Bus:    {}", self.bus)?;
        writeln!(out, "ECUs:")?;
        for ecu in &self.ecus {
            writeln!(out, "  {ecu}")?;
        }
        writeln!(out, "Action: {}", self.action)
    }
}

/// Prints the plan, then returns whether the command may send it. With `assume_yes`
/// the question is skipped and the plan is still printed.
pub fn authorize(
    plan: &Plan,
    assume_yes: bool,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Result<bool, Failure> {
    plan.render(out).map_err(output_failure)?;
    if assume_yes {
        writeln!(out, "--yes given: not asking for confirmation.").map_err(output_failure)?;
        return Ok(true);
    }
    Ok(confirm.confirm())
}

pub fn output_failure(error: std::io::Error) -> Failure {
    Failure::Operation(format!("cannot write output: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers with a fixed value and counts how often it was asked.
    struct Answer {
        yes: bool,
        asked: u32,
    }

    impl Confirm for Answer {
        fn confirm(&mut self) -> bool {
            self.asked += 1;
            self.yes
        }
    }

    fn plan() -> Plan {
        Plan {
            device: "OpenDIAG".to_owned(),
            bus: "raw CAN, 11-bit IDs, 500000 bit/s".to_owned(),
            ecus: vec!["request 0x7E0, reply 0x7E8".to_owned()],
            action: "TesterPresent".to_owned(),
        }
    }

    #[test]
    fn the_question_decides_when_yes_is_not_given() {
        let mut answer = Answer {
            yes: false,
            asked: 0,
        };
        let mut out: Vec<u8> = Vec::new();
        assert_eq!(authorize(&plan(), false, &mut answer, &mut out), Ok(false));
        assert_eq!(answer.asked, 1);

        let mut answer = Answer {
            yes: true,
            asked: 0,
        };
        assert_eq!(authorize(&plan(), false, &mut answer, &mut out), Ok(true));
        assert_eq!(answer.asked, 1);
    }

    #[test]
    fn yes_skips_the_question_but_still_prints_the_plan() {
        let mut answer = Answer {
            yes: false,
            asked: 0,
        };
        let mut out: Vec<u8> = Vec::new();
        assert_eq!(authorize(&plan(), true, &mut answer, &mut out), Ok(true));
        assert_eq!(answer.asked, 0);

        let text = String::from_utf8(out).expect("utf-8");
        assert!(
            text.contains("Bus:    raw CAN, 11-bit IDs, 500000 bit/s"),
            "{text}"
        );
        assert!(text.contains("request 0x7E0, reply 0x7E8"), "{text}");
        assert!(text.contains("Action: TesterPresent"), "{text}");
    }
}
