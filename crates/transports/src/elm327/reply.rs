// SPDX-License-Identifier: GPL-3.0-only
//! Reading what the ELM327 sends back for a bus request: adapter status lines, header
//! lines, ISO-TP reassembly, and the `ATDPN` protocol check.
//!
//! With headers on (`ATH1`), spaces on (`ATS1`) and CAN auto formatting on (the
//! default), each CAN frame arrives as one line, `7E8 06 41 00 BE 3E A8 13`: a 3-digit
//! ID, then the PCI byte, then the data. The adapter answers flow control itself, so a
//! multi-frame reply arrives as its first and consecutive frames, which are put back
//! together here per CAN ID. That is what makes the bus `AdapterFramed` for the core:
//! the transport hands out whole messages.

use opencardev_core::CoreError;
use opencardev_elm327::{adapter_error, is_bus_init, is_searching};

use super::command::is_hex;

/// The highest 11-bit CAN ID.
const MAX_STANDARD_ID: u32 = 0x7FF;

/// The `CoreError::Protocol` text for a bus request whose whole reply was
/// `SEARCHING...` and then `?`. It states what was seen and nothing more: what the
/// adapter means by `?` after a search is not established, so this does not say that
/// no ECU is connected. A `?` without a search before it stays an `Adapter` error.
pub const NO_ECU_REPLY: &str = "the adapter searched and sent ? with no ECU reply";

fn not_a_header_line() -> CoreError {
    CoreError::Protocol {
        what: "ELM327 reply is not an 11-bit header line",
    }
}

/// One line as a CAN ID and its bytes. Strict: the ID is exactly 3 hex digits within
/// 11 bits, and every byte exactly 2 hex digits, so a cut or garbled line is a protocol
/// error and never a shorter message.
fn parse_header_line(line: &str) -> Result<(u32, Vec<u8>), CoreError> {
    let mut tokens = line.split_whitespace();
    let id = tokens
        .next()
        .filter(|token| token.len() == 3 && is_hex(token))
        .ok_or_else(not_a_header_line)?;
    let id = u32::from_str_radix(id, 16).map_err(|_| not_a_header_line())?;
    if id > MAX_STANDARD_ID {
        return Err(not_a_header_line());
    }
    let bytes = tokens
        .map(|token| {
            if token.len() == 2 && is_hex(token) {
                u8::from_str_radix(token, 16).map_err(|_| not_a_header_line())
            } else {
                Err(not_a_header_line())
            }
        })
        .collect::<Result<Vec<u8>, _>>()?;
    if bytes.is_empty() {
        return Err(not_a_header_line());
    }
    Ok((id, bytes))
}

fn short() -> CoreError {
    CoreError::Protocol {
        what: "ELM327 reply frame is shorter than its length",
    }
}

/// A first frame in progress for one CAN ID.
struct Partial {
    id: u32,
    total: usize,
    buffer: Vec<u8>,
    next: u8,
}

/// The complete messages of one reply, as (CAN ID, message), in the order they
/// completed. `NO DATA` and informational lines are skipped; an adapter status line
/// is that error. A reply that ends inside a multi-frame message is a protocol error,
/// not a short message.
pub(crate) fn assemble(lines: &[String]) -> Result<Vec<(u32, Vec<u8>)>, CoreError> {
    let mut partials: Vec<Partial> = Vec::new();
    let mut messages = Vec::new();
    for line in lines {
        if line == "NO DATA" || (is_bus_init(line) && adapter_error(line).is_none()) {
            continue;
        }
        if let Some(error) = adapter_error(line) {
            return Err(error);
        }
        let (id, bytes) = parse_header_line(line)?;
        let (&pci, rest) = bytes.split_first().ok_or_else(short)?;
        let in_progress = partials.iter().position(|partial| partial.id == id);
        match pci >> 4 {
            0 => {
                if in_progress.is_some() {
                    return Err(CoreError::Protocol {
                        what: "ELM327 single frame inside a multi-frame message",
                    });
                }
                let length = usize::from(pci & 0x0F);
                if length == 0 || rest.len() < length {
                    return Err(short());
                }
                messages.push((id, rest[..length].to_vec()));
            }
            1 => {
                if in_progress.is_some() {
                    return Err(CoreError::Protocol {
                        what: "ELM327 first frame inside a multi-frame message",
                    });
                }
                let (&low, data) = rest.split_first().ok_or_else(short)?;
                let total = (usize::from(pci & 0x0F) << 8) | usize::from(low);
                // A first frame is only used for messages that do not fit one frame.
                if total < 8 {
                    return Err(CoreError::Protocol {
                        what: "ELM327 first frame has an impossible length",
                    });
                }
                partials.push(Partial {
                    id,
                    total,
                    buffer: data[..data.len().min(total)].to_vec(),
                    next: 1,
                });
            }
            2 => {
                let Some(index) = in_progress else {
                    return Err(CoreError::Protocol {
                        what: "ELM327 consecutive frame without a first frame",
                    });
                };
                let partial = &mut partials[index];
                if pci & 0x0F != partial.next {
                    return Err(CoreError::Protocol {
                        what: "ELM327 consecutive frame out of sequence",
                    });
                }
                // The sequence number wraps from 15 to 0.
                partial.next = (partial.next + 1) & 0x0F;
                let room = partial.total - partial.buffer.len();
                partial
                    .buffer
                    .extend_from_slice(&rest[..rest.len().min(room)]);
                if partial.buffer.len() == partial.total {
                    let done = partials.remove(index);
                    messages.push((done.id, done.buffer));
                }
            }
            _ => {
                return Err(CoreError::Protocol {
                    what: "ELM327 reply has an unexpected frame type",
                });
            }
        }
    }
    if !partials.is_empty() {
        return Err(CoreError::Protocol {
            what: "ELM327 reply ended inside a multi-frame message",
        });
    }
    Ok(messages)
}

/// The messages of a bus request's reply, whose lines still include `SEARCHING...`.
/// Exactly one or more `SEARCHING...` lines and then `?`, with nothing else, is
/// `NO_ECU_REPLY`. Any other reply has its `SEARCHING...` lines removed and goes to
/// `assemble`, so a bare `?` is still the adapter's refusal.
pub(crate) fn request_messages(lines: &[String]) -> Result<Vec<(u32, Vec<u8>)>, CoreError> {
    if let Some((last, before)) = lines.split_last()
        && last == "?"
        && !before.is_empty()
        && before.iter().all(|line| is_searching(line))
    {
        return Err(CoreError::Protocol { what: NO_ECU_REPLY });
    }
    let rest: Vec<String> = lines
        .iter()
        .filter(|line| !is_searching(line))
        .cloned()
        .collect();
    assemble(&rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|line| (*line).to_owned()).collect()
    }

    /// SIMULATED: hand-written reply lines.
    #[test]
    fn act_alert_and_lv_reset_are_adapter_errors_and_bus_init_ok_is_not() {
        assert!(adapter_error("ACT ALERT").is_some());
        assert!(adapter_error("LV RESET").is_some());
        assert!(adapter_error("BUS INIT: ...OK").is_none());
        assert!(adapter_error("BUS INIT: ...ERROR").is_some());
        assert!(adapter_error("SEARCHING...").is_none());
    }

    /// SIMULATED: hand-written reply lines.
    #[test]
    fn frames_from_several_ids_are_assembled_independently() {
        let reply = lines(&[
            "7E8 10 0A 62 F1 90 01 02 03",
            "7E9 03 62 F1 90",
            "7E8 21 04 05 06 07 AA AA AA",
        ]);
        assert_eq!(
            assemble(&reply),
            Ok(vec![
                (0x7E9, vec![0x62, 0xF1, 0x90]),
                (0x7E8, vec![0x62, 0xF1, 0x90, 1, 2, 3, 4, 5, 6, 7]),
            ])
        );
    }

    /// SIMULATED: hand-written reply lines.
    #[test]
    fn broken_iso_tp_sequences_are_protocol_errors() {
        for reply in [
            &["7E8 21 01 02 03"][..],
            &["7E8 10 14 62 F1 90 01 02 03"][..],
            &["7E8 10 14 62 F1 90 01 02 03", "7E8 22 04 05 06 07 08 09 0A"][..],
            &["7E8 10 07 62 F1 90 01 02 03"][..],
            &["7E8 10 14 62 F1 90 01 02 03", "7E8 03 62 F1 90"][..],
            &["7E8 00"][..],
            &["7E8 30 00 00"][..],
        ] {
            assert!(
                matches!(assemble(&lines(reply)), Err(CoreError::Protocol { .. })),
                "{reply:?}"
            );
        }
    }

    /// SIMULATED: hand-written reply lines.
    #[test]
    fn searching_then_question_mark_alone_is_the_no_ecu_reply() {
        for reply in [
            &["SEARCHING...", "?"][..],
            &["SEARCHING...", "SEARCHING...", "?"][..],
        ] {
            assert_eq!(
                request_messages(&lines(reply)),
                Err(CoreError::Protocol { what: NO_ECU_REPLY }),
                "{reply:?}"
            );
        }
    }

    /// SIMULATED: hand-written reply lines. Without a search first, or with anything
    /// else in the reply, `?` is the adapter's refusal as before.
    #[test]
    fn a_question_mark_without_a_search_or_with_other_lines_is_an_adapter_error() {
        let refused = Err(CoreError::Adapter {
            code: 0,
            description: "?".to_owned(),
        });
        for reply in [
            &["?"][..],
            &["?", "SEARCHING..."][..],
            &["SEARCHING...", "BUS INIT: ...OK", "?"][..],
            &["SEARCHING...", "?", "?"][..],
        ] {
            assert_eq!(request_messages(&lines(reply)), refused, "{reply:?}");
        }
    }

    /// SIMULATED: hand-written reply lines.
    #[test]
    fn searching_then_no_data_or_frames_is_read_as_before() {
        assert_eq!(
            request_messages(&lines(&["SEARCHING...", "NO DATA"])),
            Ok(Vec::new())
        );
        assert_eq!(
            request_messages(&lines(&["SEARCHING...", "7E8 06 41 00 BE 3E A8 13"])),
            Ok(vec![(0x7E8, vec![0x41, 0x00, 0xBE, 0x3E, 0xA8, 0x13])])
        );
    }

    /// SIMULATED: hand-written reply lines.
    #[test]
    fn no_data_and_bus_init_lines_carry_no_message() {
        assert_eq!(
            assemble(&lines(&["BUS INIT: ...OK", "NO DATA"])),
            Ok(Vec::new())
        );
    }
}
