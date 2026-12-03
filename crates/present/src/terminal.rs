// SPDX-License-Identifier: GPL-3.0-only
//! The terminal's fixed text, shared by every frontend that has a terminal.

/// The notice under the terminal: what it sends and what it refuses.
pub const TERMINAL_NOTICE: &str = "Sends read-only requests only, after you confirm each one: ATI, AT@1, ATRV, ATDP, ATDPN, OBD modes 01, 02, 03, 07, 09 and 0A, UDS read by identifier (22), DTC read (19) and tester present (3E 00). Other AT commands, mode 04 (clear DTCs), mode 08, session changes (10) and every write or reset service are refused. Bench only: a request still transmits on the bus, so do not connect the adapter to a vehicle without authorization.";

/// What the terminal shows when the adapter answered with nothing.
pub const NO_TERMINAL_REPLY: &str = "(no reply)";

/// Why the read-only allow-list refuses `command`, or `None` when it lets it through. Pure: it
/// writes nothing, so a screen can show the sentence while the user types.
pub fn terminal_refusal(command: &str) -> Option<String> {
    opencardev_elm327::check_terminal_command(command).err()
}

/// The command as the terminal confirms it: trimmed, upper case, each run of spaces collapsed to
/// one. Display only: what is checked and written is decided by the allow-list.
pub fn normalise_terminal_command(command: &str) -> String {
    command
        .trim()
        .to_uppercase()
        .split(' ')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The sentence the terminal's confirmation shows before a command is sent.
pub fn describe_terminal_send(command: &str) -> String {
    format!("Sends \"{command}\" to the adapter.")
}

/// The reply lines of one terminal command, or the "(no reply)" line when there are none.
pub fn terminal_reply_lines(lines: &[String]) -> Vec<String> {
    if lines.is_empty() {
        vec![NO_TERMINAL_REPLY.to_owned()]
    } else {
        lines.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_confirmed_trimmed_upper_case_with_single_spaces() {
        assert_eq!(normalise_terminal_command("  at   rv "), "AT RV");
        assert_eq!(normalise_terminal_command("22 f1 90"), "22 F1 90");
        assert_eq!(normalise_terminal_command("   "), "");
    }

    #[test]
    fn the_allow_list_refuses_a_clear_and_lets_a_query_through() {
        assert_eq!(terminal_refusal("ATRV"), None);
        assert!(terminal_refusal("04").is_some());
        assert_eq!(
            terminal_refusal("").as_deref(),
            Some("Type a command first.")
        );
    }

    #[test]
    fn the_confirmation_names_the_command() {
        assert_eq!(
            describe_terminal_send("ATI"),
            "Sends \"ATI\" to the adapter."
        );
    }

    #[test]
    fn an_empty_reply_says_so() {
        assert_eq!(terminal_reply_lines(&[]), ["(no reply)"]);
        assert_eq!(terminal_reply_lines(&["OK".to_owned()]), ["OK"]);
    }

    #[test]
    fn the_notice_names_what_is_refused() {
        assert!(TERMINAL_NOTICE.contains("mode 04 (clear DTCs)"));
        assert!(TERMINAL_NOTICE.starts_with("Sends read-only requests only"));
    }
}
