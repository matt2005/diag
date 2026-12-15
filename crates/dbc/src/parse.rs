// SPDX-License-Identifier: GPL-3.0-only
//! The DBC reader. A file is split into statements, which may span lines when a quoted text
//! does; each statement that the reader understands is checked, and the first one it refuses
//! ends the read with its line number. Statements it does not decode are counted.

use std::collections::BTreeMap;

use opencardev_present::{DbcProblem, Message};

use crate::{Database, Message as DbcMessage, Mux, Signal, bit_positions};

/// The line that refused a file and why. [`ParseError::message`] words it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseError {
    /// The 1-based line where the refused statement starts.
    pub line: usize,
    pub problem: DbcProblem,
}

impl ParseError {
    pub fn message<'a>(&self, source: &'a str) -> Message<'a> {
        Message::DbcRefused {
            source,
            line: self.line,
            problem: self.problem,
        }
    }
}

/// Reads a DBC file. `source` is the file's name, kept with the result for every output.
pub fn parse(source: &str, text: &str) -> Result<Database, ParseError> {
    let mut messages: BTreeMap<(bool, u32), DbcMessage> = BTreeMap::new();
    let mut current: Option<(bool, u32)> = None;
    let mut skipped = 0;
    for statement in statements(text)? {
        let line = statement.line;
        let fail = |problem| ParseError { line, problem };
        let body = statement.text.as_str();
        let keyword = body
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches(':');
        // Lines indented under a block (the `NS_` name list, for example) belong to that block.
        if statement.indented && keyword != "SG_" {
            continue;
        }
        match keyword {
            "BO_" => {
                let (key, message) = parse_message(body).map_err(fail)?;
                if messages.contains_key(&key) {
                    return Err(fail(DbcProblem::BadMessage));
                }
                messages.insert(key, message);
                current = Some(key);
            }
            "SG_" => {
                let key = current.ok_or_else(|| fail(DbcProblem::SignalWithoutMessage))?;
                let message = messages
                    .get_mut(&key)
                    .ok_or_else(|| fail(DbcProblem::SignalWithoutMessage))?;
                let signal = parse_signal(body).map_err(fail)?;
                if !fits(&signal, message.dlc)
                    || message
                        .signals
                        .iter()
                        .any(|known| known.name == signal.name)
                {
                    return Err(fail(DbcProblem::BadSignal));
                }
                message.signals.push(signal);
            }
            "VAL_" => {
                let (key, signal, values) = parse_value_table(body).map_err(fail)?;
                let target = messages
                    .get_mut(&key)
                    .and_then(|message| message.signals.iter_mut().find(|s| s.name == signal))
                    .ok_or_else(|| fail(DbcProblem::BadValue))?;
                target.values.extend(values);
            }
            // Structure the decoder does not need. Not counted: they carry no signal meaning.
            "VERSION" | "NS_" | "BS_" | "BU_" | "" => {}
            _ => skipped += 1,
        }
    }
    Ok(Database {
        source: source.to_owned(),
        messages,
        skipped,
    })
}

/// One logical statement: the line it starts on, whether that line was indented, and its text.
struct Statement {
    line: usize,
    indented: bool,
    text: String,
}

/// Splits the file into statements. A quoted text may run over several lines, so a statement
/// continues until its quotes are closed. A file that ends inside a quote is refused.
fn statements(text: &str) -> Result<Vec<Statement>, ParseError> {
    let mut out = Vec::new();
    let mut open: Option<Statement> = None;
    for (index, raw) in text.lines().enumerate() {
        match open.as_mut() {
            Some(statement) => {
                statement.text.push('\n');
                statement.text.push_str(raw);
            }
            None => {
                if raw.trim().is_empty() || raw.trim_start().starts_with("//") {
                    continue;
                }
                open = Some(Statement {
                    line: index + 1,
                    indented: raw.starts_with(char::is_whitespace),
                    text: raw.trim().to_owned(),
                });
            }
        }
        if let Some(statement) = open.take_if(|s| s.text.matches('"').count() % 2 == 0) {
            out.push(statement);
        }
    }
    if let Some(statement) = open {
        return Err(ParseError {
            line: statement.line,
            problem: DbcProblem::UnterminatedText,
        });
    }
    Ok(out)
}

/// A message identifier, with the extended-frame flag stored in bit 31 as DBC files write it.
fn message_key(raw: u32) -> Result<(bool, u32), DbcProblem> {
    if raw & 0x8000_0000 != 0 {
        return Ok((true, raw & 0x1FFF_FFFF));
    }
    if raw > 0x7FF {
        return Err(DbcProblem::BadMessage);
    }
    Ok((false, raw))
}

/// `BO_ <id> <name>: <dlc> <transmitter>`.
fn parse_message(body: &str) -> Result<((bool, u32), DbcMessage), DbcProblem> {
    let rest = body
        .strip_prefix("BO_")
        .ok_or(DbcProblem::BadMessage)?
        .trim_start();
    let (raw_id, after_id) = rest
        .split_once(char::is_whitespace)
        .ok_or(DbcProblem::BadMessage)?;
    let raw_id: u32 = raw_id.parse().map_err(|_| DbcProblem::BadMessage)?;
    let (name, layout) = after_id.split_once(':').ok_or(DbcProblem::BadMessage)?;
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err(DbcProblem::BadMessage);
    }
    let mut parts = layout.split_whitespace();
    let dlc: u8 = parts
        .next()
        .and_then(|token| token.parse().ok())
        .filter(|dlc| *dlc <= 64)
        .ok_or(DbcProblem::BadMessage)?;
    let transmitter = parts.next().unwrap_or("").to_owned();
    let key = message_key(raw_id)?;
    Ok((
        key,
        DbcMessage {
            id: key.1,
            extended: key.0,
            name: name.to_owned(),
            dlc,
            transmitter,
            signals: Vec::new(),
        },
    ))
}

/// `SG_ <name> [M|m<n>]: <start>|<length>@<1|0><+|-> (<factor>,<offset>) [<min>|<max>] "<unit>" <receivers>`.
fn parse_signal(body: &str) -> Result<Signal, DbcProblem> {
    let rest = body.strip_prefix("SG_").ok_or(DbcProblem::BadSignal)?;
    let (head, layout) = rest.split_once(':').ok_or(DbcProblem::BadSignal)?;
    let mut head_parts = head.split_whitespace();
    let name = head_parts.next().ok_or(DbcProblem::BadSignal)?.to_owned();
    let mux = match head_parts.next() {
        None => Mux::None,
        Some("M") => Mux::Switch,
        Some(token) => parse_multiplexed(token)?,
    };
    if head_parts.next().is_some() {
        return Err(DbcProblem::BadSignal);
    }

    let layout = layout.trim_start();
    let (bits, after_bits) = layout
        .split_once(char::is_whitespace)
        .ok_or(DbcProblem::BadSignal)?;
    let (start, rest) = bits.split_once('|').ok_or(DbcProblem::BadSignal)?;
    let (length, endian_and_sign) = rest.split_once('@').ok_or(DbcProblem::BadSignal)?;
    let start_bit: u32 = start.parse().map_err(|_| DbcProblem::BadSignal)?;
    let length: u32 = length.parse().map_err(|_| DbcProblem::BadSignal)?;
    if !(1..=64).contains(&length) {
        return Err(DbcProblem::BadSignal);
    }
    let mut flags = endian_and_sign.chars();
    let big_endian = match flags.next() {
        Some('1') => false,
        Some('0') => true,
        _ => return Err(DbcProblem::BadSignal),
    };
    let signed = match flags.next() {
        Some('+') => false,
        Some('-') => true,
        _ => return Err(DbcProblem::BadSignal),
    };
    if flags.next().is_some() {
        return Err(DbcProblem::BadSignal);
    }

    let (factor_text, after_factor) = between(after_bits, '(', ')').ok_or(DbcProblem::BadSignal)?;
    let (factor, offset) = factor_text.split_once(',').ok_or(DbcProblem::BadSignal)?;
    let (range_text, after_range) = between(after_factor, '[', ']').ok_or(DbcProblem::BadSignal)?;
    let (minimum, maximum) = range_text.split_once('|').ok_or(DbcProblem::BadSignal)?;

    let after_range = after_range.trim_start();
    let quoted = after_range.strip_prefix('"').ok_or(DbcProblem::BadSignal)?;
    let (unit, receivers) = quoted.split_once('"').ok_or(DbcProblem::BadSignal)?;
    let receivers = receivers
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|receiver| !receiver.is_empty())
        .map(str::to_owned)
        .collect();

    Ok(Signal {
        name,
        mux,
        start_bit,
        length,
        big_endian,
        signed,
        factor: number(factor)?,
        offset: number(offset)?,
        minimum: number(minimum)?,
        maximum: number(maximum)?,
        unit: unit.to_owned(),
        receivers,
        values: BTreeMap::new(),
    })
}

/// `m<n>`. The combined `m<n>M` form (a signal that is itself a switch) is refused.
fn parse_multiplexed(token: &str) -> Result<Mux, DbcProblem> {
    let digits = token.strip_prefix('m').ok_or(DbcProblem::BadSignal)?;
    let value: u32 = digits.parse().map_err(|_| DbcProblem::BadSignal)?;
    Ok(Mux::Multiplexed(value))
}

/// `VAL_ <id> <signal> <value> "<text>" ... ;`.
/// One `VAL_` statement: its message, its signal, and the (value, name) pairs.
type ValueTable = ((bool, u32), String, Vec<(i128, String)>);

fn parse_value_table(body: &str) -> Result<ValueTable, DbcProblem> {
    let rest = body
        .strip_prefix("VAL_")
        .ok_or(DbcProblem::BadValue)?
        .trim_start();
    let (raw_id, rest) = rest
        .split_once(char::is_whitespace)
        .ok_or(DbcProblem::BadValue)?;
    let key = message_key(raw_id.parse().map_err(|_| DbcProblem::BadValue)?)?;
    let rest = rest.trim_start();
    let name_end = rest
        .find(|c: char| c.is_whitespace() || c == ';')
        .unwrap_or(rest.len());
    let signal = &rest[..name_end];
    if signal.is_empty() {
        return Err(DbcProblem::BadValue);
    }

    let mut values = Vec::new();
    let mut cursor = rest[name_end..].trim_start();
    while !cursor.is_empty() && !cursor.starts_with(';') {
        let end = cursor
            .find(char::is_whitespace)
            .ok_or(DbcProblem::BadValue)?;
        let number: i128 = cursor[..end].parse().map_err(|_| DbcProblem::BadValue)?;
        let text = cursor[end..]
            .trim_start()
            .strip_prefix('"')
            .ok_or(DbcProblem::BadValue)?;
        let (label, after) = text.split_once('"').ok_or(DbcProblem::BadValue)?;
        values.push((number, label.to_owned()));
        cursor = after.trim_start();
    }
    Ok((key, signal.to_owned(), values))
}

/// The text inside `open` and `close`, and what follows `close`.
fn between(text: &str, open: char, close: char) -> Option<(&str, &str)> {
    let start = text.find(open)?;
    let end = start + text[start..].find(close)?;
    Some((&text[start + 1..end], &text[end + 1..]))
}

fn number(text: &str) -> Result<f64, DbcProblem> {
    text.trim().parse().map_err(|_| DbcProblem::BadSignal)
}

/// Every bit of the signal lies inside a message of `dlc` bytes.
fn fits(signal: &Signal, dlc: u8) -> bool {
    let limit = u32::from(dlc) * 8;
    bit_positions(signal.start_bit, signal.length, signal.big_endian)
        .iter()
        .all(|position| *position < limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Result<Database, ParseError> {
        parse("test.dbc", text)
    }

    fn refused(text: &str) -> ParseError {
        lines(text).expect_err("the file should be refused")
    }

    const ONE_MESSAGE: &str = "\
VERSION \"\"

BU_: ECU

BO_ 256 STATUS: 8 ECU
 SG_ Voltage : 0|16@1+ (0.01,0) [0|655.35] \"V\" Vector__XXX
 SG_ Flag : 16|1@1+ (1,0) [0|1] \"\" Vector__XXX

VAL_ 256 Flag 0 \"off\" 1 \"on\" ;
";

    #[test]
    fn a_message_with_its_signals_and_value_names_reads() {
        let database = lines(ONE_MESSAGE).expect("valid file");
        assert_eq!(database.source(), "test.dbc");
        assert_eq!(database.skipped(), 0);
        let message = database.message(256, false).expect("message");
        assert_eq!(message.name, "STATUS");
        assert_eq!(message.dlc, 8);
        assert_eq!(message.transmitter, "ECU");
        let voltage = &message.signals[0];
        assert_eq!(voltage.name, "Voltage");
        assert_eq!(voltage.length, 16);
        assert!(!voltage.big_endian);
        assert!((voltage.factor - 0.01).abs() < 1e-12);
        assert_eq!(voltage.unit, "V");
        assert_eq!(voltage.receivers, vec!["Vector__XXX"]);
        assert_eq!(
            message.signals[1].values.get(&1).map(String::as_str),
            Some("on")
        );
    }

    #[test]
    fn decoding_gives_the_scaled_value_and_its_value_name() {
        let database = lines(ONE_MESSAGE).expect("valid file");
        // Voltage is bytes 0-1 little-endian: 0x1F4 = 500, so 5.00 V. Flag is bit 16.
        let decoded = database.decode(256, false, &[0xF4, 0x01, 0x01]);
        assert_eq!(decoded[0].signal, "Voltage");
        assert_eq!(decoded[0].value_text(), "5");
        assert_eq!(decoded[1].signal, "Flag");
        assert_eq!(decoded[1].text, Some("on"));
    }

    #[test]
    fn an_extended_identifier_is_kept_apart_from_a_standard_one() {
        let text = "BO_ 2147483904 EXT: 8 ECU\nBO_ 256 STD: 8 ECU\n";
        let database = lines(text).expect("valid file");
        // Both identifiers are 0x100; only the extended-frame flag tells them apart.
        assert_eq!(
            database.message(0x100, false).map(|m| m.name.as_str()),
            Some("STD")
        );
        let ext = database.message(0x100, true).expect("extended message");
        assert_eq!(ext.name, "EXT");
        assert!(ext.extended);
    }

    #[test]
    fn multiplexed_signals_decode_only_for_their_switch_value() {
        let text = "\
BO_ 300 MUX: 8 ECU
 SG_ Selector M : 0|8@1+ (1,0) [0|255] \"\" ECU
 SG_ Speed m1 : 8|8@1+ (2,0) [0|510] \"km/h\" ECU
 SG_ Temp m2 : 8|8@1+ (1,-40) [-40|215] \"C\" ECU
";
        let database = lines(text).expect("valid file");
        let one = database.decode(300, false, &[0x01, 0x10]);
        let names: Vec<_> = one.iter().map(|d| d.signal).collect();
        assert_eq!(names, vec!["Selector", "Speed"]);
        assert_eq!(one[1].value, 32.0);
        let two = database.decode(300, false, &[0x02, 0x50]);
        assert_eq!(two[1].signal, "Temp");
        assert_eq!(two[1].value, 40.0);
    }

    #[test]
    fn a_motorola_signal_reads_from_its_start_bit() {
        let text = "BO_ 400 BE: 2 ECU\n SG_ Value : 7|12@0+ (1,0) [0|4095] \"\" ECU\n";
        let database = lines(text).expect("valid file");
        let decoded = database.decode(400, false, &[0xAB, 0xCD]);
        assert_eq!(decoded[0].raw, 0xABC);
    }

    #[test]
    fn unknown_statements_are_counted_and_not_decoded() {
        let text = "\
BO_ 1 A: 8 ECU
BA_DEF_ BO_ \"GenMsgCycleTime\" INT 0 65535;
BA_ \"GenMsgCycleTime\" BO_ 1 100;
CM_ BO_ 1 \"first
second\";
BO_TX_BU_ 1 ;
";
        let database = lines(text).expect("valid file");
        assert_eq!(database.skipped(), 4);
    }

    #[test]
    fn a_signal_before_any_message_is_refused_with_its_line() {
        let error = refused("VERSION \"\"\n SG_ Lost : 0|8@1+ (1,0) [0|0] \"\" ECU\n");
        assert_eq!(error.line, 2);
        assert_eq!(error.problem, DbcProblem::SignalWithoutMessage);
    }

    #[test]
    fn a_malformed_signal_line_is_refused_with_its_line_number() {
        let error = refused("BO_ 1 A: 8 ECU\n SG_ Bad : 0|8@1+ 1,0 [0|0] \"\" ECU\n");
        assert_eq!(error.line, 2);
        assert_eq!(error.problem, DbcProblem::BadSignal);
    }

    #[test]
    fn a_signal_outside_its_message_is_refused() {
        let error = refused("BO_ 1 A: 1 ECU\n SG_ Wide : 0|16@1+ (1,0) [0|0] \"\" ECU\n");
        assert_eq!(error.problem, DbcProblem::BadSignal);
    }

    #[test]
    fn a_repeated_message_identifier_is_refused() {
        let error = refused("BO_ 1 A: 8 ECU\nBO_ 1 B: 8 ECU\n");
        assert_eq!(error.line, 2);
        assert_eq!(error.problem, DbcProblem::BadMessage);
    }

    #[test]
    fn a_value_table_for_an_unknown_signal_is_refused() {
        let error = refused("BO_ 1 A: 8 ECU\nVAL_ 1 Missing 0 \"off\" ;\n");
        assert_eq!(error.problem, DbcProblem::BadValue);
    }

    #[test]
    fn a_quoted_text_left_open_is_refused_at_its_start() {
        let error = refused("BO_ 1 A: 8 ECU\nCM_ \"never closed\n");
        assert_eq!(error.line, 2);
        assert_eq!(error.problem, DbcProblem::UnterminatedText);
    }

    #[test]
    fn the_refusal_words_its_line_with_the_file_name() {
        let error = ParseError {
            line: 7,
            problem: DbcProblem::BadValue,
        };
        assert_eq!(
            error.message("bms.dbc"),
            Message::DbcRefused {
                source: "bms.dbc",
                line: 7,
                problem: DbcProblem::BadValue,
            }
        );
    }

    #[test]
    fn the_example_files_in_the_workspace_read() {
        // Read the example files the repository ships, so the reader is checked against real
        // DBC output as well as the synthetic cases above. The files sit beside this repository
        // in the workspace, so a test run that cannot see them (the container mounts only this
        // repository) checks nothing here and says so.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..");
        if !root.join("CAN-RE-Tool").is_dir() {
            eprintln!("example DBC files not found beside the repository; not checked");
            return;
        }
        for relative in [
            "SavvyCAN-Windows_x64/examples/bms.dbc",
            "SavvyCAN-Windows_x64/examples/LeafPowertrainBus.dbc",
            "SavvyCAN-Windows_x64/examples/ThinkCity.dbc",
        ] {
            let text = std::fs::read_to_string(root.join(relative))
                .unwrap_or_else(|error| panic!("{relative}: {error}"));
            let database = parse(relative, &text)
                .unwrap_or_else(|error| panic!("{relative}: refused at line {}", error.line));
            assert!(database.messages().count() > 0, "{relative}: no messages");
        }

        // The Tesla file is refused on purpose. Its SG_ lines at 151 and 152 sit under message
        // ESP_135h, which is 5 bytes long, and their bits lie past its end. The reader names the
        // line rather than guessing which message the signals belong to.
        let relative = "CAN-RE-Tool/notes/teslamodels/commaai.dbc";
        let text = std::fs::read_to_string(root.join(relative))
            .unwrap_or_else(|error| panic!("{relative}: {error}"));
        assert_eq!(
            parse(relative, &text),
            Err(ParseError {
                line: 152,
                problem: DbcProblem::BadSignal,
            })
        );
    }
}
