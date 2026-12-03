// SPDX-License-Identifier: GPL-3.0-only
use crate::requests::{ecu_id, ecu_pair_line};

/// Bytes as two-digit hex separated by spaces, for example `41 42 00`.
pub fn hex_bytes(data: &[u8]) -> String {
    data.iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The bytes as text if every byte is printable ASCII (0x20 to 0x7E), otherwise `None`.
pub fn printable_ascii(data: &[u8]) -> Option<String> {
    data.iter()
        .all(|byte| (0x20..=0x7E).contains(byte))
        .then(|| data.iter().map(|&byte| char::from(byte)).collect())
}

/// The CLI's one-line result of a DID read.
pub fn describe_did_line(did: u16, request_id: u32, response_id: u32, data: &[u8]) -> String {
    format!(
        "DID {did:04X} at {}: {} bytes: {}",
        ecu_pair_line(request_id, response_id),
        data.len(),
        hex_bytes(data)
    )
}

/// The heading of a DID result card.
pub fn did_title(did: u16, request_id: u32) -> String {
    format!("DID {did:04X} from ECU {}", ecu_id(request_id))
}

/// The body of a DID result card: the size, the bytes, and the bytes as text if they are.
pub fn did_result_lines(data: &[u8]) -> Vec<String> {
    vec![
        format!("{} bytes", data.len()),
        format!("Hex: {}", hex_bytes(data)),
        format!(
            "ASCII: {}",
            printable_ascii(data).unwrap_or_else(|| "not printable".to_owned())
        ),
    ]
}

/// One CAN message from a J2534 read.
pub fn describe_j2534_message(id: u32, data: &[u8]) -> String {
    format!("{}: {}", ecu_id(id), hex_bytes(data))
}

/// The heading of one ECU's scan card.
pub fn ecu_title(id: u32) -> String {
    format!("ECU {}", ecu_id(id))
}

/// A PID number as every surface shows it, for example `0C`.
pub fn pid_hex(pid: u8) -> String {
    format!("{pid:02X}")
}

/// The scan card's list of supported PIDs, or `None` when the ECU listed none.
pub fn supported_pids_line(pids: &[u8]) -> Option<String> {
    (!pids.is_empty()).then(|| {
        let listed: Vec<String> = pids.iter().map(|&pid| pid_hex(pid)).collect();
        format!("Supported PIDs: {}", listed.join(" "))
    })
}

/// One decoded value on the scan card.
pub fn pid_value_line(pid: u8, label: &str, text: &str) -> String {
    format!("PID {} {label}: {text}", pid_hex(pid))
}

/// One PID the ECU did not deliver, with the failure already worded.
pub fn pid_failure_line(pid: u8, failure: &str) -> String {
    format!("PID {} - {failure}", pid_hex(pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_show_as_spaced_hex_and_printable_text() {
        assert_eq!(hex_bytes(&[0x41, 0x42, 0x00]), "41 42 00");
        assert_eq!(hex_bytes(&[]), "");
        assert_eq!(printable_ascii(b"AB").as_deref(), Some("AB"));
        assert_eq!(printable_ascii(&[0x41, 0x0A]), None);
        assert_eq!(printable_ascii(&[0x80]), None);
    }

    #[test]
    fn a_did_result_has_a_line_and_a_card() {
        assert_eq!(
            describe_did_line(0xF190, 0x7E0, 0x7E8, b"AB"),
            "DID F190 at request 0x7E0, reply 0x7E8: 2 bytes: 41 42"
        );
        assert_eq!(did_title(0xF190, 0x7E0), "DID F190 from ECU 0x7E0");
        assert_eq!(
            did_result_lines(&[0x41, 0x00]),
            ["2 bytes", "Hex: 41 00", "ASCII: not printable"]
        );
        assert_eq!(did_result_lines(b"AB")[2], "ASCII: AB");
    }

    #[test]
    fn scan_cards_and_j2534_lines_use_the_shared_words() {
        assert_eq!(ecu_title(0x7E8), "ECU 0x7E8");
        assert_eq!(describe_j2534_message(0x7E8, &[0x41, 0x0C]), "0x7E8: 41 0C");
        assert_eq!(supported_pids_line(&[]), None);
        assert_eq!(
            supported_pids_line(&[0x05, 0x0C]).as_deref(),
            Some("Supported PIDs: 05 0C")
        );
        assert_eq!(
            pid_value_line(0x0C, "Engine speed", "1726 rpm"),
            "PID 0C Engine speed: 1726 rpm"
        );
        assert_eq!(pid_failure_line(0x0D, "timed out"), "PID 0D - timed out");
    }
}
