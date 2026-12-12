// SPDX-License-Identifier: GPL-3.0-only
//! VIN to project code mapping (Phase 7, plan A2).
//!
//! The rule table is supplied by the caller (plan D1). No built-in vehicle data
//! exists in this crate, and nothing here infers a manufacturer's project-code
//! position from public standards. The VIN is checked for shape only: 17
//! characters, each `0-9` or `A-Z` except `I`, `O` and `Q` (ISO 3779). What a
//! character means is decided by the caller's rules, never by this module.

use crate::CoreError;

/// Length of a VIN in characters. Rule positions are offsets into it.
const VIN_LENGTH: usize = 17;

/// One row of the caller's VIN table.
///
/// A rule matches when every `(offset, expected)` pair in `positions` holds: the
/// byte at `offset` in the VIN equals `expected`. Offsets are 0-based byte
/// offsets into the 17-character VIN, so the first character is offset 0 and the
/// last is offset 16. An offset past the end never matches.
///
/// `licence` and `source` are caller-supplied and required by construction: the
/// fields are not optional, so a row cannot be built without them. This crate
/// does not check their content. An empty `positions` list matches every valid
/// VIN, so the caller must give at least one position per row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VinRule<'a> {
    pub licence: &'a str,
    pub source: &'a str,
    pub project: &'a str,
    pub positions: &'a [(usize, u8)],
}

/// Outcome of looking a VIN up in a rule table.
///
/// `Found` borrows the project code from the rule that matched, so no allocation
/// happens and the lifetime is that of the caller's table. Only `Found` carries a
/// project code. The other three outcomes must not be read as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectLookup<'a> {
    Found(&'a str),
    NoRule,
    Ambiguous,
    InvalidVin,
}

/// Checks the shape of a VIN as read. Nothing is trimmed or case-folded.
///
/// Accepts exactly 17 characters, each `0-9` or `A-Z` except `I`, `O` and `Q`.
/// Lowercase is refused rather than folded, so a value is never matched in a form
/// other than the one that was read.
pub fn is_valid_vin(vin: &str) -> bool {
    let valid_char =
        |byte: u8| matches!(byte, b'0'..=b'9' | b'A'..=b'Z') && !matches!(byte, b'I' | b'O' | b'Q');
    vin.len() == VIN_LENGTH && vin.bytes().all(valid_char)
}

/// Reads a VIN from the data of a reply that has already been checked for its DID or mode echo.
/// Trailing NUL padding is removed. The rest must pass `is_valid_vin`, exactly. Anything else
/// is a protocol error, never a string with replacement or control characters.
pub fn vin_from_reply(data: &[u8]) -> Result<String, CoreError> {
    let end = data
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(0, |last| last + 1);
    // `is_valid_vin` takes text, and a byte that is not UTF-8 is not a VIN character.
    match std::str::from_utf8(&data[..end]) {
        Ok(vin) if is_valid_vin(vin) => Ok(vin.to_owned()),
        _ => Err(CoreError::Protocol {
            what: "VIN is not 17 characters of ISO 3779",
        }),
    }
}

/// Finds the project code for a VIN from a caller-supplied rule table.
///
/// The VIN is checked first, so a malformed VIN is `InvalidVin` even when the
/// table is empty. Then every rule is tested. Exactly one match gives `Found`,
/// and two or more give `Ambiguous`, even when they all name the same project.
/// The table has no precedence, so picking the first match would be arbitrary.
pub fn project_code<'a>(vin: &str, rules: &[VinRule<'a>]) -> ProjectLookup<'a> {
    if !is_valid_vin(vin) {
        return ProjectLookup::InvalidVin;
    }
    let mut matching = rules
        .iter()
        .filter(|rule| rule_matches(vin.as_bytes(), rule));
    let Some(first) = matching.next() else {
        return ProjectLookup::NoRule;
    };
    if matching.next().is_some() {
        ProjectLookup::Ambiguous
    } else {
        ProjectLookup::Found(first.project)
    }
}

fn rule_matches(vin: &[u8], rule: &VinRule<'_>) -> bool {
    rule.positions
        .iter()
        .all(|&(offset, expected)| vin.get(offset) == Some(&expected))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every VIN and rule in this module is synthetic. None is a real vehicle and
    // none carries a real manufacturer's project-code position.
    const VIN: &str = "AB1CD2EF3GH4JK5LM";

    const PROJECT_A: VinRule<'static> = VinRule {
        licence: "synthetic-fixture",
        source: "synthetic-fixture",
        project: "TEST-A",
        positions: &[(0, b'A'), (3, b'C')],
    };
    const PROJECT_A_AGAIN: VinRule<'static> = VinRule {
        licence: "synthetic-fixture",
        source: "synthetic-fixture",
        project: "TEST-A",
        positions: &[(2, b'1')],
    };
    const PROJECT_B: VinRule<'static> = VinRule {
        licence: "synthetic-fixture",
        source: "synthetic-fixture",
        project: "TEST-B",
        positions: &[(9, b'G')],
    };

    #[test]
    fn a_vin_with_one_matching_rule_is_found() {
        assert_eq!(
            project_code(VIN, &[PROJECT_B]),
            ProjectLookup::Found("TEST-B")
        );
    }

    #[test]
    fn a_vin_with_no_matching_rule_is_no_rule() {
        let wrong_first_character = VinRule {
            positions: &[(0, b'Z')],
            ..PROJECT_A
        };
        assert_eq!(
            project_code(VIN, &[wrong_first_character]),
            ProjectLookup::NoRule
        );
    }

    #[test]
    fn two_rules_matching_the_same_project_are_ambiguous() {
        assert_eq!(
            project_code(VIN, &[PROJECT_A, PROJECT_A_AGAIN]),
            ProjectLookup::Ambiguous
        );
    }

    #[test]
    fn two_rules_matching_different_projects_are_ambiguous_in_either_order() {
        assert_eq!(
            project_code(VIN, &[PROJECT_A, PROJECT_B]),
            ProjectLookup::Ambiguous
        );
        assert_eq!(
            project_code(VIN, &[PROJECT_B, PROJECT_A]),
            ProjectLookup::Ambiguous
        );
    }

    #[test]
    fn a_rule_matching_only_some_of_its_positions_does_not_match() {
        let one_position_wrong = VinRule {
            positions: &[(0, b'A'), (9, b'X')],
            ..PROJECT_A
        };
        assert_eq!(
            project_code(VIN, &[one_position_wrong]),
            ProjectLookup::NoRule
        );
    }

    #[test]
    fn a_position_past_the_end_of_the_vin_never_matches() {
        let past_the_end = VinRule {
            positions: &[(17, b'A')],
            ..PROJECT_A
        };
        assert_eq!(project_code(VIN, &[past_the_end]), ProjectLookup::NoRule);
    }

    #[test]
    fn a_vin_of_the_wrong_length_is_invalid() {
        const SHORT: &str = "AB1CD2EF3GH4JK5L";
        const LONG: &str = "AB1CD2EF3GH4JK5LMZ";
        assert_eq!(project_code(SHORT, &[PROJECT_B]), ProjectLookup::InvalidVin);
        assert_eq!(project_code(LONG, &[PROJECT_B]), ProjectLookup::InvalidVin);
    }

    #[test]
    fn a_vin_with_lowercase_letters_is_invalid() {
        const LOWER: &str = "ab1CD2EF3GH4JK5LM";
        assert_eq!(project_code(LOWER, &[PROJECT_B]), ProjectLookup::InvalidVin);
    }

    #[test]
    fn i_o_and_q_are_invalid_vin_characters() {
        for letter in ['I', 'O', 'Q'] {
            let vin = format!("AB1CD2EF{letter}GH4JK5LM");
            assert_eq!(
                project_code(&vin, &[PROJECT_B]),
                ProjectLookup::InvalidVin,
                "character {letter}"
            );
        }
    }

    #[test]
    fn a_reply_with_17_valid_characters_is_a_vin() {
        assert_eq!(vin_from_reply(VIN.as_bytes()), Ok(VIN.to_string()));
    }

    #[test]
    fn trailing_nul_padding_is_removed_from_a_reply() {
        let mut data = VIN.as_bytes().to_vec();
        data.extend_from_slice(&[0x00, 0x00, 0x00]);
        assert_eq!(vin_from_reply(&data), Ok(VIN.to_string()));
    }

    #[test]
    fn a_reply_that_is_not_a_vin_is_a_protocol_error() {
        let refused = Err(CoreError::Protocol {
            what: "VIN is not 17 characters of ISO 3779",
        });
        assert_eq!(vin_from_reply(&VIN.as_bytes()[..16]), refused);
        assert_eq!(vin_from_reply(format!("{VIN}Z").as_bytes()), refused);
        assert_eq!(vin_from_reply(&[]), refused);
        assert_eq!(vin_from_reply(&[0x00; 17]), refused);
        assert_eq!(vin_from_reply(b"ab1CD2EF3GH4JK5LM"), refused);
        for letter in ['I', 'O', 'Q'] {
            let vin = format!("AB1CD2EF{letter}GH4JK5LM");
            assert_eq!(vin_from_reply(vin.as_bytes()), refused, "{letter}");
        }
        for bad in [b'\t', b' ', 0x7F, 0xE9] {
            let mut data = VIN.as_bytes().to_vec();
            data[5] = bad;
            assert_eq!(vin_from_reply(&data), refused, "byte {bad:#04x}");
        }
    }

    #[test]
    fn a_nul_inside_a_reply_is_refused_even_with_padding() {
        let mut data = VIN.as_bytes().to_vec();
        data[5] = 0x00;
        data.push(0x00);
        assert!(vin_from_reply(&data).is_err());
    }

    #[test]
    fn an_empty_rule_table_is_no_rule() {
        assert_eq!(project_code(VIN, &[]), ProjectLookup::NoRule);
    }
}
