// SPDX-License-Identifier: GPL-3.0-only
//! The words every frontend shows for the same result.
//!
//! The CLI, the Android app and the desktop GUI call these functions instead of keeping
//! their own wording, so one input gives one text on every surface. The core has no
//! `Display` (it would put wording in the protocol layer), so the text lives here.
//! A frontend renders what these return and words nothing itself.

mod adapter;
mod dtc;
mod failure;
mod input;
mod message;
mod pids;
mod plan;
mod requests;
mod results;
mod terminal;
mod vin;

pub use adapter::adapter_info_lines;
pub use dtc::{
    DtcList, EcuCodes, describe_dtc_read, dtc_list_label, dtc_reply_lines, dtc_result_lines,
    dtc_result_title,
};
pub use failure::{ErrorView, describe, describe_for_log, describe_view, failure_message};
pub use input::{
    EcuIdPair, MAX_ECU_PAIRS, MAX_TIMEOUT_MS, ReadDidFields, parse_did, parse_ecu_pairs, parse_hex,
    parse_id, parse_read_did_fields, parse_timeout_ms,
};
pub use message::{
    AdapterLine, DbcProblem, FailureMessage, Locale, Message, VinOutcome, VinRequestKind,
};
pub use message::{
    DashboardProblem, DashboardStop, EvalProblem, ExpressionProblem, ScriptProblem, TileState,
    format_number,
};
pub use pids::{
    EcuCard, PidFailureView, PidReading, PidValueView, decode_pid, decoded_pid_numbers,
    describe_usb_scan, ecu_cards, scan_card_lines, supported_pid_numbers,
};
pub use plan::{
    ASSUME_YES_LINE, CONFIRM_PROMPT, Plan, describe_bus, is_yes, plan_lines, read_did_action,
    scan_action,
};
pub use requests::{
    AUTO_SEARCH_NOTICE, EcuCheck, PROTOCOL_PROBE_NOTICE, describe_ecu_check, describe_find_ecus,
    describe_j2534_read, describe_read_did, describe_scan_summary, describe_tester_present,
    describe_tester_present_failure, describe_tester_present_malformed, ecu_id, ecu_pair_line,
    find_ecus_lines,
};
pub use results::{
    describe_did_line, describe_j2534_message, did_result_lines, did_title, ecu_title, hex_bytes,
    pid_failure_line, pid_hex, pid_value_line, printable_ascii, supported_pids_line,
};
pub use terminal::{
    NO_TERMINAL_REPLY, TERMINAL_NOTICE, describe_terminal_send, normalise_terminal_command,
    terminal_refusal, terminal_reply_lines,
};
pub use vin::{
    VIN_DID, VinMethod, adapter_bus_line, checked_vin, describe_read_vin, describe_read_vin_j2534,
    functional_ecu_line, functional_vin_flag_line, functional_vin_lines, read_vin_action,
    read_vin_title, unknown_vin_method_line, vin_from_obd_reply,
};
