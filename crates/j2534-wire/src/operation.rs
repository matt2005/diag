// SPDX-License-Identifier: GPL-3.0-only
//! The operation byte of a request frame, for the RPC subset this crate sends.
//!
//! The firmware does not keep a table. `j2534_core_request(op, ...)` in
//! `opendiag-firmware/main/j2534.c` decodes the payload as a `Request` and
//! refuses it with status `MSG` unless `request.which_command == op + 1`, so
//! the operation byte is the `Request.command` field number minus one, and the
//! payload must carry that same field. The field numbers come from
//! `protocol/j2534.proto` and agree with the `opendiag_Request_*_tag` values in
//! `main/j2534.pb.h`.
//!
//! | op | RPC        | field | request message | response fields used            |
//! |----|------------|-------|-----------------|---------------------------------|
//! | 0  | Capabilities | 1   | `Empty`         | `capabilities`                  |
//! | 1  | Open       | 2     | `Empty`         | `id` (the device id)            |
//! | 2  | Close      | 3     | `Target`        | `status`                        |
//! | 3  | Connect    | 4     | `Connect`       | `id` (the channel id)           |
//! | 4  | Disconnect | 5     | `Target`        | `status`                        |
//! | 5  | Read       | 6     | `Read`          | `message`, `count`, `status`    |
//! | 9  | StartFilter | 10   | `Filter`        | `id` (the filter id)            |
//! | 12 | Version    | 13    | `Target`        | `text`                          |
//! | 15 | Queue      | 16    | `Queue`         | `status`                        |
//! | 18 | LogicalConnect | 19 | `LogicalConnect` | `id` (the channel id)         |
//! | 19 | LogicalDisconnect | 20 | `Target`    | `status`                        |
//!
//! Open and Close are in the table because `Connect` is refused with
//! `NOT_OPEN` until a device is open. Every response also carries `status`; a
//! non-zero status is an answer, not a transport error.
//!
//! A `Read` with a non-zero `timeout_ms` that finds nothing is held on the
//! device (at most 30 s) and answered later; a quiet bus therefore answers with
//! status `EMPTY` only after that wait.
//!
//! The last four rows are the ones a J2534 VIN read needs. `Ioctl` is not listed: the
//! VIN read sets no channel parameter, so no `Ioctl` request can be built and a decoded
//! one is refused. `Queue` is sent only for a message that passes `allow`. That is
//! enforced where the request is encoded and decoded, not by this table.
//! `Version` is read with the device id and answers in `text`.
//!
//! Not in the table, so `lookup` fails and no request for them can be built or
//! decoded by this crate version: StartPeriodic (op 7), StopPeriodic (8),
//! Voltage (11), FastInit (21), StartRepeat (22) and the rest. Those transmit
//! periodically or on a trigger, change a pin or the programming voltage, or
//! write adapter configuration. LastError, Select, StopFilter and the repeat
//! queries are left out only because this subset does not need them.
//!
//! "Read-only" here means that this crate never builds a request that queues a
//! message other than a read request from the allow-list. `Connect` and
//! `LogicalConnect` still open the bus controller on the adapter; whether that
//! controller acknowledges frames on a real CAN bus was not examined, and no
//! adapter was used.

/// One RPC of the subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rpc {
    Capabilities,
    Open,
    Close,
    Connect,
    Disconnect,
    Read,
    StartFilter,
    Version,
    Queue,
    LogicalConnect,
    LogicalDisconnect,
}

/// One row of [`TABLE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub operation: u8,
    pub rpc: Rpc,
    pub name: &'static str,
    /// The `Request` message the command field carries.
    pub request: &'static str,
    /// What the caller reads from the `Response`.
    pub response: &'static str,
}

pub const TABLE: [Entry; 11] = [
    Entry {
        operation: 0,
        rpc: Rpc::Capabilities,
        name: "capabilities",
        request: "Empty",
        response: "Response.capabilities",
    },
    Entry {
        operation: 1,
        rpc: Rpc::Open,
        name: "open",
        request: "Empty",
        response: "Response.id",
    },
    Entry {
        operation: 2,
        rpc: Rpc::Close,
        name: "close",
        request: "Target",
        response: "Response.status",
    },
    Entry {
        operation: 3,
        rpc: Rpc::Connect,
        name: "connect",
        request: "Connect",
        response: "Response.id",
    },
    Entry {
        operation: 4,
        rpc: Rpc::Disconnect,
        name: "disconnect",
        request: "Target",
        response: "Response.status",
    },
    Entry {
        operation: 5,
        rpc: Rpc::Read,
        name: "read",
        request: "Read",
        response: "Response.message, Response.count",
    },
    Entry {
        operation: 9,
        rpc: Rpc::StartFilter,
        name: "start_filter",
        request: "Filter",
        response: "Response.id",
    },
    Entry {
        operation: 12,
        rpc: Rpc::Version,
        name: "version",
        request: "Target",
        response: "Response.text",
    },
    Entry {
        operation: 15,
        rpc: Rpc::Queue,
        name: "queue",
        request: "Queue",
        response: "Response.status",
    },
    Entry {
        operation: 18,
        rpc: Rpc::LogicalConnect,
        name: "logical_connect",
        request: "LogicalConnect",
        response: "Response.id",
    },
    Entry {
        operation: 19,
        rpc: Rpc::LogicalDisconnect,
        name: "logical_disconnect",
        request: "Target",
        response: "Response.status",
    },
];

/// The table row for an operation byte, or `None` for anything not in the
/// subset, which includes every RPC that writes other than the allow-listed
/// ones.
pub fn lookup(operation: u8) -> Option<&'static Entry> {
    TABLE.iter().find(|entry| entry.operation == operation)
}

impl Rpc {
    /// The row for this RPC.
    pub fn entry(self) -> &'static Entry {
        TABLE
            .iter()
            .find(|entry| entry.rpc == self)
            .expect("every Rpc has a table row")
    }

    pub fn operation(self) -> u8 {
        self.entry().operation
    }

    /// The `Request.command` field number: the operation byte plus one.
    pub fn command_field(self) -> u32 {
        u32::from(self.operation()) + 1
    }
}

/// `Response.status` codes (`main/j2534.h`). Zero is success.
pub mod status {
    pub const OK: u32 = 0;
    pub const NOT_SUPPORTED: u32 = 1;
    pub const CHANNEL: u32 = 2;
    pub const PROTOCOL: u32 = 3;
    pub const VALUE: u32 = 5;
    pub const FLAGS: u32 = 6;
    pub const FAILED: u32 = 7;
    pub const TIMEOUT: u32 = 9;
    pub const MSG: u32 = 10;
    pub const INTERVAL: u32 = 11;
    pub const LIMIT: u32 = 12;
    pub const MSG_ID: u32 = 13;
    pub const IN_USE: u32 = 14;
    pub const IOCTL: u32 = 15;
    /// A `Read` found no message.
    pub const EMPTY: u32 = 16;
    pub const FULL: u32 = 17;
    /// The receive queue overflowed since the last read.
    pub const OVERFLOW: u32 = 18;
    pub const PIN: u32 = 19;
    pub const CONFLICT: u32 = 20;
    pub const MSG_PROTOCOL: u32 = 21;
    pub const FILTER_ID: u32 = 22;
    pub const MSG_NOT_ALLOWED: u32 = 23;
    pub const NOT_UNIQUE: u32 = 24;
    pub const BAUD: u32 = 25;
    pub const DEVICE: u32 = 26;
    pub const NOT_OPEN: u32 = 27;
    pub const FILTER_TYPE: u32 = 29;
    pub const PARAM: u32 = 30;
    pub const VOLTAGE_IN_USE: u32 = 31;
    pub const PIN_IN_USE: u32 = 32;
    pub const INIT: u32 = 33;
    pub const SMALL: u32 = 35;
    pub const LOGICAL: u32 = 36;
    pub const SELECT: u32 = 37;
    pub const DESCRIPTOR: u32 = 39;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_matches_firmware_tags() {
        // opendiag_Request_*_tag in j2534.pb.h, minus one.
        let expected = [
            (Rpc::Capabilities, 1),
            (Rpc::Open, 2),
            (Rpc::Close, 3),
            (Rpc::Connect, 4),
            (Rpc::Disconnect, 5),
            (Rpc::Read, 6),
            (Rpc::StartFilter, 10),
            (Rpc::Version, 13),
            (Rpc::Queue, 16),
            (Rpc::LogicalConnect, 19),
            (Rpc::LogicalDisconnect, 20),
        ];
        for (rpc, field) in expected {
            assert_eq!(rpc.command_field(), field);
            assert_eq!(rpc.operation(), field as u8 - 1);
        }
        assert_eq!(expected.len(), TABLE.len());
    }

    #[test]
    fn operations_are_unique_and_look_up() {
        for entry in &TABLE {
            assert_eq!(lookup(entry.operation), Some(entry));
            assert_eq!(
                TABLE
                    .iter()
                    .filter(|e| e.operation == entry.operation)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn unlisted_rpcs_have_no_operation() {
        // field number - 1 for StartPeriodic 8, StopPeriodic 9, StopFilter 11,
        // Voltage 12, LastError 14, Ioctl 15, Select 21, FastInit 22, StartRepeat 23,
        // QueryRepeat 24 and StopRepeat 25.
        for operation in [7u8, 8, 10, 11, 13, 14, 20, 21, 22, 23, 24] {
            assert_eq!(lookup(operation), None, "operation {operation}");
        }
    }

    #[test]
    fn only_the_subset_is_listed() {
        let listed: Vec<u8> = (0..=255u8).filter(|&op| lookup(op).is_some()).collect();
        assert_eq!(listed, [0, 1, 2, 3, 4, 5, 9, 12, 15, 18, 19]);
    }
}
