// SPDX-License-Identifier: GPL-3.0-only
//! Parsing of what the user types. Each function names the field in its error, so the
//! CLI flag or the form field shows the same sentence.

use opencardev_core::CanIdWidth;

/// The most ECU pairs one Find ECUs request may list.
pub const MAX_ECU_PAIRS: usize = opencardev_elm327::MAX_FIND_ECUS;

/// The longest read timeout the J2534 listen accepts, in milliseconds.
pub const MAX_TIMEOUT_MS: u32 = 30_000;

/// One ECU to probe: the CAN ID the tester sends on and the CAN ID the ECU replies on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcuIdPair {
    pub request_id: u32,
    pub response_id: u32,
}

/// Parses one hex number of any length, with an optional `0x` prefix.
pub fn parse_hex(text: &str, name: &str) -> Result<u32, String> {
    let trimmed = text.trim();
    let digits = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if digits.is_empty() {
        return Err(format!("{name} needs a hex value"));
    }
    u32::from_str_radix(digits, 16).map_err(|_| format!("{name} takes hex, not `{trimmed}`"))
}

/// Parses a CAN ID and checks it fits `width`, the limit of the transport in use. The
/// ELM327 path is 11-bit only; the J2534 path also takes 29-bit IDs.
pub fn parse_id(text: &str, name: &str, width: CanIdWidth) -> Result<u32, String> {
    let id = parse_hex(text, name)?;
    let (largest, bits) = match width {
        CanIdWidth::Bits11 => (0x7FF, 11),
        CanIdWidth::Bits29 => (0x1FFF_FFFF, 29),
    };
    if id > largest {
        return Err(format!(
            "{name} 0x{id:X} does not fit in {bits} bits (largest 0x{largest:X})"
        ));
    }
    Ok(id)
}

/// Parses a data identifier: hex that fits 16 bits.
pub fn parse_did(text: &str, name: &str) -> Result<u16, String> {
    let did = parse_hex(text, name)?;
    u16::try_from(did).map_err(|_| format!("{name} takes one 16-bit identifier, such as F190"))
}

/// The three fields of a DID read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadDidFields {
    pub request_id: u32,
    pub response_id: u32,
    pub did: u16,
}

/// Parses a DID read's form, 11-bit IDs, with the field names the Android form uses ("request
/// ID", "reply ID", "DID"). The first rejected field's text is returned.
pub fn parse_read_did_fields(
    request: &str,
    response: &str,
    did: &str,
) -> Result<ReadDidFields, String> {
    Ok(ReadDidFields {
        request_id: parse_id(request, "request ID", CanIdWidth::Bits11)?,
        response_id: parse_id(response, "reply ID", CanIdWidth::Bits11)?,
        did: parse_did(did, "DID")?,
    })
}

/// Parses a timeout as a decimal number of milliseconds, 1 to [`MAX_TIMEOUT_MS`].
pub fn parse_timeout_ms(text: &str, name: &str) -> Result<u32, String> {
    let trimmed = text.trim();
    trimmed
        .parse::<u32>()
        .ok()
        .filter(|ms| {
            trimmed.bytes().all(|b| b.is_ascii_digit()) && (1..=MAX_TIMEOUT_MS).contains(ms)
        })
        .ok_or_else(|| format!("{name} takes whole milliseconds, 1 to {MAX_TIMEOUT_MS}"))
}

/// Parses `REQUEST:REPLY` pairs, for example `7E0:7E8`, separated by commas or new lines.
/// Blank entries from doubled or trailing separators are skipped. One to
/// [`MAX_ECU_PAIRS`] pairs; each ID must fit `width`.
pub fn parse_ecu_pairs(
    text: &str,
    name: &str,
    width: CanIdWidth,
) -> Result<Vec<EcuIdPair>, String> {
    let entries: Vec<&str> = text
        .split([',', '\r', '\n'])
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .collect();
    if entries.is_empty() {
        return Err(format!("{name} needs at least one REQUEST:REPLY pair"));
    }
    if entries.len() > MAX_ECU_PAIRS {
        return Err(format!(
            "{name} lists {} pairs; the most allowed is {MAX_ECU_PAIRS}",
            entries.len()
        ));
    }
    entries
        .into_iter()
        .map(|entry| {
            let (request, response) = entry
                .split_once(':')
                .filter(|(_, response)| !response.contains(':'))
                .ok_or_else(|| format!("{name} entry `{entry}` is not REQUEST:REPLY"))?;
            Ok(EcuIdPair {
                request_id: parse_id(request, name, width)?,
                response_id: parse_id(response, name, width)?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const W11: CanIdWidth = CanIdWidth::Bits11;

    #[test]
    fn hex_takes_any_length_with_or_without_a_prefix() {
        assert_eq!(parse_hex("7E0", "--ecu"), Ok(0x7E0));
        assert_eq!(parse_hex(" 0x7e0 ", "--ecu"), Ok(0x7E0));
        assert_eq!(parse_hex("0X7E", "--ecu"), Ok(0x7E));
        assert_eq!(parse_hex("1FFFFFFF", "--ecu"), Ok(0x1FFF_FFFF));
    }

    #[test]
    fn hex_errors_name_the_field_in_the_words_the_cli_used() {
        assert_eq!(
            parse_hex("", "--ecu"),
            Err("--ecu needs a hex value".to_owned())
        );
        assert_eq!(
            parse_hex("0x", "--ecu"),
            Err("--ecu needs a hex value".to_owned())
        );
        assert_eq!(
            parse_hex("zz", "--ecu"),
            Err("--ecu takes hex, not `zz`".to_owned())
        );
        assert_eq!(
            parse_hex("100000000", "--ecu"),
            Err("--ecu takes hex, not `100000000`".to_owned())
        );
    }

    #[test]
    fn an_id_must_fit_the_transports_width() {
        assert_eq!(parse_id("7FF", "request ID", W11), Ok(0x7FF));
        assert_eq!(
            parse_id("800", "request ID", W11),
            Err("request ID 0x800 does not fit in 11 bits (largest 0x7FF)".to_owned())
        );
        assert_eq!(
            parse_id("1FFFFFFF", "request ID", CanIdWidth::Bits29),
            Ok(0x1FFF_FFFF)
        );
        assert!(parse_id("20000000", "request ID", CanIdWidth::Bits29).is_err());
        assert!(parse_id("7EG", "request ID", W11).is_err());
    }

    #[test]
    fn a_did_is_one_to_four_hex_digits() {
        assert_eq!(parse_did("F190", "--did"), Ok(0xF190));
        assert_eq!(parse_did("0xf190", "--did"), Ok(0xF190));
        assert_eq!(parse_did("1", "--did"), Ok(1));
        assert_eq!(
            parse_did("10000", "--did"),
            Err("--did takes one 16-bit identifier, such as F190".to_owned())
        );
        assert!(parse_did("xyz", "--did").is_err());
    }

    #[test]
    fn a_timeout_is_whole_milliseconds_in_range() {
        assert_eq!(parse_timeout_ms("2000", "timeout"), Ok(2000));
        assert_eq!(parse_timeout_ms(" 1 ", "timeout"), Ok(1));
        assert_eq!(parse_timeout_ms("30000", "timeout"), Ok(30_000));
        for bad in ["", "0", "30001", "-5", "+5", "1.5", "1e3", "abc"] {
            assert_eq!(
                parse_timeout_ms(bad, "timeout"),
                Err("timeout takes whole milliseconds, 1 to 30000".to_owned()),
                "{bad}"
            );
        }
    }

    #[test]
    fn pairs_split_on_commas_and_new_lines() {
        let one = vec![EcuIdPair {
            request_id: 0x7E0,
            response_id: 0x7E8,
        }];
        assert_eq!(parse_ecu_pairs("7E0:7E8", "pairs", W11), Ok(one.clone()));
        assert_eq!(parse_ecu_pairs("0x7e0:0X7E8", "pairs", W11), Ok(one));
        let three = parse_ecu_pairs("7E0:7E8, 7E1:7E9,7E2:7EA", "pairs", W11).unwrap();
        assert_eq!(three.len(), 3);
        assert_eq!(
            parse_ecu_pairs("7E0:7E8\n7E1:7E9\r\n7E2:7EA\n", "pairs", W11),
            Ok(three.clone())
        );
        assert_eq!(
            parse_ecu_pairs("7E0:7E8,\n7E1:7E9\n7E2:7EA", "pairs", W11),
            Ok(three)
        );
    }

    #[test]
    fn malformed_pairs_are_refused_with_the_field_named() {
        for bad in [
            "",
            " , \n",
            "7E0",
            "7E07E8",
            "7E0:",
            ":7E8",
            "7E0:7E8:7E9",
            "7E0:7E8,7E1",
            "7E0:XYZ",
            "7E0 7E8",
        ] {
            let error = parse_ecu_pairs(bad, "pairs", W11).unwrap_err();
            assert!(error.starts_with("pairs "), "{bad}: {error}");
        }
        assert!(parse_ecu_pairs("800:7E8", "pairs", W11).is_err());
        assert!(parse_ecu_pairs("7E0:7E8,1FFFFFFF:7E9", "pairs", W11).is_err());
        assert!(parse_ecu_pairs("1FFFFFFF:7E9", "pairs", CanIdWidth::Bits29).is_ok());
    }

    #[test]
    fn at_most_32_pairs() {
        let pairs = |n: usize| vec!["7E0:7E8"; n].join(",");
        assert_eq!(parse_ecu_pairs(&pairs(32), "pairs", W11).unwrap().len(), 32);
        assert!(parse_ecu_pairs(&pairs(33), "pairs", W11).is_err());
    }
}
