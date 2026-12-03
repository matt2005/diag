// SPDX-License-Identifier: GPL-3.0-only
//! The one read-only allow-list for ELM327 requests (plan G3).
//!
//! The desktop transport (`BusRequest`) and the Android terminal (`TerminalCommand`)
//! both decide what may be sent with the functions here, so there is no second list to
//! drift. Nothing in this module writes to a stream.
//!
//! | Class | Accepted |
//! |---|---|
//! | AT queries | `ATI`, `AT@1`, `ATRV`, `ATDP`, `ATDPN` |
//! | OBD 0x01, 0x09 | with at least one PID |
//! | OBD 0x02 | PID and frame number |
//! | OBD 0x03, 0x07, 0x0A | the service byte alone |
//! | UDS 0x22 | one or more 2-byte DIDs |
//! | UDS 0x19 | 0x01 or 0x02 with a status mask, or 0x0A |
//! | UDS 0x3E | sub-function 0x00 only |
//!
//! Everything else is refused: OBD 0x04 (clear DTCs), 0x06 and 0x08, every UDS
//! write or reset service, the session change 0x10 (it changes ECU state, so neither
//! `10 01` nor `10 03` is on the list), and every other AT command.

/// The longest request one ISO-TP single frame carries on classic CAN. A longer one
/// would need `ATAL` and a multi-frame send, neither of which is allowed.
pub const MAX_REQUEST_BYTES: usize = 7;

/// ELM327 command lines are short; the limit stops a paste becoming a flood of writes.
pub const MAX_COMMAND_LENGTH: usize = 64;

/// The AT commands that only read adapter state, in their squashed form (no spaces,
/// upper case). Every other AT command is refused: settings (`ATE`, `ATH`, `ATS`,
/// `ATSP`, `ATSH`, `ATCRA` and the rest) would change what a later scan sends or
/// accepts, `ATZ` and `ATD` reset the adapter, and the OpenDIAG extensions `PROGV`
/// and `VIF` drive an OBD pin or switch the adapter frontend.
const AT_QUERIES: [&str; 5] = ["ATI", "AT@1", "ATRV", "ATDP", "ATDPN"];

/// True when `bytes` is a request of a read-only class in the table above. It checks
/// the shape of the request, not its length: the caller applies [`MAX_REQUEST_BYTES`].
pub fn is_read_only(bytes: &[u8]) -> bool {
    match bytes {
        // Current data and vehicle information, with at least one PID.
        [0x01 | 0x09, _, ..] => true,
        // Freeze frame data: PID and frame number.
        [0x02, _, _] => true,
        // Stored, pending and permanent DTCs. Never 0x04, which clears them.
        [0x03 | 0x07 | 0x0A] => true,
        [0x3E, 0x00] => true,
        [0x22, dids @ ..] => !dids.is_empty() && dids.len().is_multiple_of(2),
        [0x19, 0x01 | 0x02, _mask] => true,
        [0x19, 0x0A] => true,
        _ => false,
    }
}

/// True when `command` is one of the read-only AT queries. The ELM327 ignores spaces
/// and case, so the comparison is on that squashed form and is exact: `ATDPN0` and
/// `ATIB96` are not queries.
pub fn is_read_only_at_query(command: &str) -> bool {
    AT_QUERIES.contains(&squash(command).as_str())
}

/// Removes whitespace and upper-cases, as the ELM327 itself reads a command.
pub fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// A terminal command that passed [`check_terminal_command`]. The fields are private,
/// so a value of this type is always on the list, and `Elm327Link::terminal_command`
/// takes nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalCommand {
    /// What is written: an AT query in its squashed form, or the request as hex.
    text: String,
    is_request: bool,
}

impl TerminalCommand {
    /// The command as it will be written, without the CR.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// True for a bus request, false for an AT query.
    pub(crate) fn is_request(&self) -> bool {
        self.is_request
    }
}

/// How much care a caller owes the user before sending a command that is already on
/// the allow-list. It ranks accepted commands only; it never decides what is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Caution {
    /// No effect on the ECU: the command only reads adapter state or standard data.
    None,
    /// May change ECU state or session, or reads data whose meaning is not known to us.
    /// The caller should confirm before sending.
    Warn,
    /// Do not send without explicit user confirmation. No accepted command is at this
    /// level today; it is reserved so a later list entry cannot be sent silently.
    Alert,
}

/// The [`Caution`] of a command that [`check_terminal_command`] accepted.
///
/// Taking a [`TerminalCommand`] means a refused command has no tier: such a value
/// cannot be built, so nothing refused can be made to look allowed.
///
/// | Command | Caution |
/// |---|---|
/// | AT queries, OBD 0x01, 0x02, 0x03, 0x07, 0x09, 0x0A, UDS 0x19 | `None` |
/// | UDS 0x22 (manufacturer DIDs of unknown meaning), tester present 0x3E 00 (keeps a non-default session alive) | `Warn` |
pub fn caution_of(command: &TerminalCommand) -> Caution {
    if !command.is_request() {
        return Caution::None;
    }
    // `text` is the request as upper-case hex, so the service byte is its first pair.
    match command.text().get(..2) {
        Some("22" | "3E") => Caution::Warn,
        _ => Caution::None,
    }
}

/// Checks what a user typed against the allow-list. `Err` is the sentence to show, and
/// means nothing may be written.
pub fn check_terminal_command(command: &str) -> Result<TerminalCommand, String> {
    let text = command.trim();
    if text.is_empty() {
        return Err("Type a command first.".to_owned());
    }
    if text.chars().count() > MAX_COMMAND_LENGTH {
        return Err(format!(
            "Commands are limited to {MAX_COMMAND_LENGTH} characters."
        ));
    }
    if text.chars().any(|c| !(' '..='~').contains(&c)) {
        return Err("Use plain printable characters only.".to_owned());
    }
    let normalised = text.to_ascii_uppercase();
    let tokens: Vec<&str> = normalised.split(' ').filter(|t| !t.is_empty()).collect();

    // The adapter removes spaces before it dispatches, so "AT PROGV 6 ..." reaches
    // PROGV. The check is therefore an exact match on the whole command, never a prefix
    // test: "AT" plus one query token, or the query as one token. Anything after the
    // query is refused.
    if tokens[0].starts_with("AT") {
        let query = match tokens.as_slice() {
            [one] => Some((*one).to_owned()),
            ["AT", query] => Some(format!("AT{query}")),
            _ => None,
        };
        return match query {
            Some(query) if is_read_only_at_query(&query) => Ok(TerminalCommand {
                text: query,
                is_request: false,
            }),
            _ => Err(
                "Refused: the terminal sends only the AT queries ATI, AT@1, ATRV, ATDP and ATDPN."
                    .to_owned(),
            ),
        };
    }

    // A request: whole hex bytes only, each space-separated group an even number of digits.
    let whole_bytes =
        |t: &&str| !t.is_empty() && t.len().is_multiple_of(2) && t.bytes().all(is_upper_hex);
    if !tokens.iter().all(whole_bytes) {
        return Err(
            "Refused: type an AT query or an OBD request as whole hex bytes, for example 0100."
                .to_owned(),
        );
    }
    let hex = tokens.concat();
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect();
    if !is_read_only(&bytes) {
        return Err(format!(
            "Refused: {} is not on the read-only list. Only OBD modes 01, 02, 03, 07, 09 and 0A, \
             UDS 22 and 19, and tester present 3E 00 are sent.",
            &hex[..2]
        ));
    }
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(format!(
            "Requests are limited to {MAX_REQUEST_BYTES} bytes."
        ));
    }
    Ok(TerminalCommand {
        text: hex,
        is_request: true,
    })
}

fn is_upper_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SIMULATED: pure functions, no stream. One accepted request per class.
    #[test]
    fn every_class_on_the_list_is_read_only() {
        let accepted: &[&[u8]] = &[
            &[0x01, 0x00],
            &[0x01, 0x0C, 0x0D],
            &[0x09, 0x02],
            &[0x02, 0x0C, 0x00],
            &[0x03],
            &[0x07],
            &[0x0A],
            &[0x22, 0xF1, 0x90],
            &[0x22, 0xF1, 0x90, 0xF1, 0x91],
            &[0x19, 0x01, 0xFF],
            &[0x19, 0x02, 0xFF],
            &[0x19, 0x0A],
            &[0x3E, 0x00],
        ];
        for bytes in accepted {
            assert!(is_read_only(bytes), "{bytes:02X?}");
        }
    }

    /// SIMULATED: pure functions, no stream. One refusal per refused class, and the
    /// malformed shapes of the accepted ones.
    #[test]
    fn every_refused_class_is_not_read_only() {
        let refused: &[(&str, &[u8])] = &[
            ("mode 04 clear DTCs", &[0x04]),
            ("mode 06", &[0x06, 0x00]),
            ("mode 08 test control", &[0x08, 0x01]),
            ("session change default", &[0x10, 0x01]),
            ("session change extended", &[0x10, 0x03]),
            ("session change programming", &[0x10, 0x02]),
            ("ECU reset", &[0x11, 0x01]),
            ("clear DTC information", &[0x14, 0xFF, 0xFF, 0xFF]),
            ("security access", &[0x27, 0x01]),
            ("communication control", &[0x28, 0x03, 0x01]),
            ("write by identifier", &[0x2E, 0xF1, 0x90, 0x00]),
            ("input output control", &[0x2F, 0x01, 0x00, 0x03]),
            ("routine control", &[0x31, 0x01, 0xFF, 0x00]),
            ("request download", &[0x34, 0x00, 0x44, 0, 0, 0, 0]),
            ("transfer data", &[0x36, 0x01]),
            ("transfer exit", &[0x37]),
            ("control DTC setting", &[0x85, 0x02]),
            ("tester present, other sub-function", &[0x3E, 0x01]),
            ("tester present, suppress reply", &[0x3E, 0x80]),
            ("DTC read, unlisted sub-function", &[0x19, 0x04, 0x01]),
            ("DTC read, mask missing", &[0x19, 0x02]),
            ("read by identifier, no DID", &[0x22]),
            ("read by identifier, half a DID", &[0x22, 0xF1]),
            ("mode 01 without a PID", &[0x01]),
            ("mode 03 with data", &[0x03, 0x00]),
            ("freeze frame without a frame number", &[0x02, 0x00]),
            ("empty", &[]),
            ("unknown service", &[0xFF]),
        ];
        for (class, bytes) in refused {
            assert!(!is_read_only(bytes), "{class}: {bytes:02X?}");
        }
    }

    /// SIMULATED: pure functions, no stream.
    #[test]
    fn the_at_queries_are_the_only_at_commands() {
        for text in [
            "ATI",
            "AT@1",
            "ATRV",
            "ATDP",
            "ATDPN",
            "at i",
            " A T D P N ",
            "AT @1",
        ] {
            assert!(is_read_only_at_query(text), "{text}");
        }
        for text in [
            "ATZ",
            "ATD",
            "ATE0",
            "ATH1",
            "ATS0",
            "ATSP6",
            "ATSH7E0",
            "ATCRA7E8",
            "ATAR",
            "ATWS",
            "ATPROGV31",
            "ATVIFPASSTHRU",
            "ATI1",
            "ATDPN0",
            "ATRVX",
            "ATDPNX",
            "ATIB96",
            "AT@2",
            "AT",
            "",
        ] {
            assert!(!is_read_only_at_query(text), "{text}");
        }
    }

    fn accepted(command: &str) -> TerminalCommand {
        check_terminal_command(command).unwrap_or_else(|why| panic!("{command:?} refused: {why}"))
    }

    /// SIMULATED: pure functions, no stream.
    #[test]
    fn a_terminal_command_is_written_in_one_canonical_form() {
        assert_eq!(accepted("  at  rv  ").text(), "ATRV");
        assert_eq!(accepted("AT @1").text(), "AT@1");
        assert!(!accepted("ATDPN").is_request());
        assert_eq!(accepted("  01   0c  ").text(), "010C");
        assert_eq!(accepted("22 F1 90").text(), "22F190");
        assert_eq!(accepted("3e00").text(), "3E00");
        assert_eq!(accepted("0a").text(), "0A");
        assert!(accepted("0100").is_request());
        assert_eq!(accepted(&format!("01{}00", " ".repeat(60))).text(), "0100");
    }

    /// SIMULATED: pure functions, no stream.
    #[test]
    fn a_terminal_command_of_every_accepted_class_passes_and_every_refused_one_fails() {
        for ok in [
            "ATI", "AT@1", "ATRV", "ATDP", "ATDPN", "0100", "020C00", "03", "07", "0902", "0A",
            "22F190", "1901FF", "190A", "3E00",
        ] {
            assert!(check_terminal_command(ok).is_ok(), "{ok}");
        }
        for refused in [
            "04",
            "08",
            "1001",
            "1003",
            "10 02",
            "1101",
            "2EF19001",
            "31010203",
            "2701",
            "3400",
            "3500",
            "3600",
            "3700",
            "14FFFFFF",
            "85",
            "00",
            "0B",
            "FF",
            "3E01",
            "ATZ",
            "ATSH7E0",
            "AT PROGV 6 00002EE0",
            "AT VIF PASSTHRU",
            "A T PROGV 3 1",
            "PROGV 3 1",
            "010",
            "01G0",
            "ATI 1",
            "",
        ] {
            assert!(check_terminal_command(refused).is_err(), "{refused}");
        }
    }

    /// SIMULATED: pure functions, no stream.
    #[test]
    fn caution_none_for_reads_with_no_effect_on_the_ecu() {
        for text in [
            "ATI", "AT@1", "ATRV", "ATDP", "ATDPN", "0100", "020C00", "03", "07", "0902", "0A",
            "1901FF", "1902FF", "190A",
        ] {
            assert_eq!(caution_of(&accepted(text)), Caution::None, "{text}");
        }
    }

    /// SIMULATED: pure functions, no stream.
    #[test]
    fn caution_warn_for_read_by_identifier() {
        for text in ["22F190", "22 F1 90 F1 91"] {
            assert_eq!(caution_of(&accepted(text)), Caution::Warn, "{text}");
        }
    }

    /// SIMULATED: pure functions, no stream.
    #[test]
    fn caution_warn_for_tester_present() {
        assert_eq!(caution_of(&accepted("3E00")), Caution::Warn);
        assert_eq!(caution_of(&accepted("3e 00")), Caution::Warn);
    }

    /// SIMULATED: pure functions, no stream. Nothing accepted today is at Alert.
    #[test]
    fn caution_alert_is_not_assigned_to_any_accepted_command() {
        for text in [
            "ATI", "AT@1", "ATRV", "ATDP", "ATDPN", "0100", "020C00", "03", "07", "0902", "0A",
            "22F190", "1901FF", "190A", "3E00",
        ] {
            assert_ne!(caution_of(&accepted(text)), Caution::Alert, "{text}");
        }
    }

    /// SIMULATED: pure functions, no stream. Classifying must not change what is
    /// accepted: the same inputs give the same results as the tests above expect.
    #[test]
    fn caution_of_does_not_change_what_is_accepted() {
        for ok in ["ATI", "AT@1", "0100", "22F190", "1901FF", "3E00"] {
            let first = check_terminal_command(ok);
            if let Ok(command) = &first {
                let _ = caution_of(command);
            }
            assert!(first.is_ok(), "{ok}");
            assert_eq!(check_terminal_command(ok), first, "{ok}");
        }
        for refused in ["04", "1001", "3E01", "ATZ", "AT PROGV 6 00002EE0", "22", ""] {
            assert!(check_terminal_command(refused).is_err(), "{refused}");
        }
        assert!(is_read_only(&[0x22, 0xF1, 0x90]));
        assert!(is_read_only(&[0x3E, 0x00]));
        assert!(!is_read_only(&[0x3E, 0x01]));
        assert!(!is_read_only(&[0x10, 0x03]));
        assert!(is_read_only_at_query("ATDPN"));
        assert!(!is_read_only_at_query("ATZ"));
    }

    /// SIMULATED: pure functions, no stream.
    #[test]
    fn equivalent_spellings_have_the_same_caution() {
        for (a, b, tier) in [
            ("at @1", "AT@1", Caution::None),
            ("  at   dpn ", "ATDPN", Caution::None),
            ("22 f1 90", "22F190", Caution::Warn),
            ("3e 00", "3E00", Caution::Warn),
            ("01 0c", "010C", Caution::None),
        ] {
            assert_eq!(caution_of(&accepted(a)), tier, "{a}");
            assert_eq!(caution_of(&accepted(b)), tier, "{b}");
        }
    }

    /// SIMULATED: pure functions, no stream.
    #[test]
    fn length_and_character_limits_refuse_before_the_list_is_read() {
        assert_eq!(
            check_terminal_command("   "),
            Err("Type a command first.".to_owned())
        );
        assert!(check_terminal_command(&"0".repeat(65)).is_err());
        assert!(check_terminal_command("ATI\tX").is_err());
        assert!(check_terminal_command("AT\u{1}I").is_err());
        assert!(check_terminal_command("0100\r0400").is_err());
        assert_eq!(
            check_terminal_command("01 00 00 00 00 00 00 00"),
            Err("Requests are limited to 7 bytes.".to_owned())
        );
    }
}
