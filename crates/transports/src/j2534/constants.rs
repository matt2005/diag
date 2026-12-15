// SPDX-License-Identifier: GPL-3.0-only
//! SAE J2534-1 05.00 identifiers, flags, and status codes.
//!
//! Values come from the SAE text (Tables 72, 73, 77, 78, 82, 84, 87) and match
//! the OpenDIAG driver header. See `docs/j2534-review-notes.md` for the places
//! where the firmware is less strict than the standard.

use opencardev_j2534_wire::protocol::Protocol;

/// A J2534 status code, as returned by the API functions.
pub type Status = u32;

pub const STATUS_NOERROR: Status = 0x00;
pub const ERR_NOT_SUPPORTED: Status = 0x01;
pub const ERR_INVALID_CHANNEL_ID: Status = 0x02;
pub const ERR_PROTOCOL_ID_NOT_SUPPORTED: Status = 0x03;
pub const ERR_NULL_PARAMETER: Status = 0x04;
pub const ERR_IOCTL_VALUE_NOT_SUPPORTED: Status = 0x05;
pub const ERR_FLAG_NOT_SUPPORTED: Status = 0x06;
pub const ERR_FAILED: Status = 0x07;
pub const ERR_DEVICE_NOT_CONNECTED: Status = 0x08;
pub const ERR_TIMEOUT: Status = 0x09;
pub const ERR_INVALID_MSG: Status = 0x0A;
pub const ERR_TIME_INTERVAL_NOT_SUPPORTED: Status = 0x0B;
pub const ERR_EXCEEDED_LIMIT: Status = 0x0C;
pub const ERR_INVALID_MSG_ID: Status = 0x0D;
pub const ERR_DEVICE_IN_USE: Status = 0x0E;
pub const ERR_IOCTL_ID_NOT_SUPPORTED: Status = 0x0F;
pub const ERR_BUFFER_EMPTY: Status = 0x10;
pub const ERR_BUFFER_FULL: Status = 0x11;
pub const ERR_BUFFER_OVERFLOW: Status = 0x12;
pub const ERR_PIN_NOT_SUPPORTED: Status = 0x13;
pub const ERR_RESOURCE_CONFLICT: Status = 0x14;
pub const ERR_MSG_PROTOCOL_ID: Status = 0x15;
pub const ERR_INVALID_FILTER_ID: Status = 0x16;
pub const ERR_MSG_NOT_ALLOWED: Status = 0x17;
pub const ERR_NOT_UNIQUE: Status = 0x18;
pub const ERR_BAUDRATE_NOT_SUPPORTED: Status = 0x19;
pub const ERR_INVALID_DEVICE_ID: Status = 0x1A;
pub const ERR_DEVICE_NOT_OPEN: Status = 0x1B;
pub const ERR_NULL_REQUIRED: Status = 0x1C;
pub const ERR_FILTER_TYPE_NOT_SUPPORTED: Status = 0x1D;
pub const ERR_IOCTL_PARAM_ID_NOT_SUPPORTED: Status = 0x1E;
pub const ERR_VOLTAGE_IN_USE: Status = 0x1F;
pub const ERR_PIN_IN_USE: Status = 0x20;
pub const ERR_INIT_FAILED: Status = 0x21;
pub const ERR_OPEN_FAILED: Status = 0x22;
pub const ERR_BUFFER_TOO_SMALL: Status = 0x23;
pub const ERR_LOG_CHAN_NOT_ALLOWED: Status = 0x24;
pub const ERR_SELECT_TYPE_NOT_SUPPORTED: Status = 0x25;
pub const ERR_CONCURRENT_API_CALL: Status = 0x26;
pub const ERR_INVALID_CHANNEL_DESCRIPTOR: Status = 0x27;

/// The SAE name for a status code, or `"unknown"` for reserved values.
pub fn status_name(code: Status) -> &'static str {
    match code {
        STATUS_NOERROR => "STATUS_NOERROR",
        ERR_NOT_SUPPORTED => "ERR_NOT_SUPPORTED",
        ERR_INVALID_CHANNEL_ID => "ERR_INVALID_CHANNEL_ID",
        ERR_PROTOCOL_ID_NOT_SUPPORTED => "ERR_PROTOCOL_ID_NOT_SUPPORTED",
        ERR_NULL_PARAMETER => "ERR_NULL_PARAMETER",
        ERR_IOCTL_VALUE_NOT_SUPPORTED => "ERR_IOCTL_VALUE_NOT_SUPPORTED",
        ERR_FLAG_NOT_SUPPORTED => "ERR_FLAG_NOT_SUPPORTED",
        ERR_FAILED => "ERR_FAILED",
        ERR_DEVICE_NOT_CONNECTED => "ERR_DEVICE_NOT_CONNECTED",
        ERR_TIMEOUT => "ERR_TIMEOUT",
        ERR_INVALID_MSG => "ERR_INVALID_MSG",
        ERR_TIME_INTERVAL_NOT_SUPPORTED => "ERR_TIME_INTERVAL_NOT_SUPPORTED",
        ERR_EXCEEDED_LIMIT => "ERR_EXCEEDED_LIMIT",
        ERR_INVALID_MSG_ID => "ERR_INVALID_MSG_ID",
        ERR_DEVICE_IN_USE => "ERR_DEVICE_IN_USE",
        ERR_IOCTL_ID_NOT_SUPPORTED => "ERR_IOCTL_ID_NOT_SUPPORTED",
        ERR_BUFFER_EMPTY => "ERR_BUFFER_EMPTY",
        ERR_BUFFER_FULL => "ERR_BUFFER_FULL",
        ERR_BUFFER_OVERFLOW => "ERR_BUFFER_OVERFLOW",
        ERR_PIN_NOT_SUPPORTED => "ERR_PIN_NOT_SUPPORTED",
        ERR_RESOURCE_CONFLICT => "ERR_RESOURCE_CONFLICT",
        ERR_MSG_PROTOCOL_ID => "ERR_MSG_PROTOCOL_ID",
        ERR_INVALID_FILTER_ID => "ERR_INVALID_FILTER_ID",
        ERR_MSG_NOT_ALLOWED => "ERR_MSG_NOT_ALLOWED",
        ERR_NOT_UNIQUE => "ERR_NOT_UNIQUE",
        ERR_BAUDRATE_NOT_SUPPORTED => "ERR_BAUDRATE_NOT_SUPPORTED",
        ERR_INVALID_DEVICE_ID => "ERR_INVALID_DEVICE_ID",
        ERR_DEVICE_NOT_OPEN => "ERR_DEVICE_NOT_OPEN",
        ERR_NULL_REQUIRED => "ERR_NULL_REQUIRED",
        ERR_FILTER_TYPE_NOT_SUPPORTED => "ERR_FILTER_TYPE_NOT_SUPPORTED",
        ERR_IOCTL_PARAM_ID_NOT_SUPPORTED => "ERR_IOCTL_PARAM_ID_NOT_SUPPORTED",
        ERR_VOLTAGE_IN_USE => "ERR_VOLTAGE_IN_USE",
        ERR_PIN_IN_USE => "ERR_PIN_IN_USE",
        ERR_INIT_FAILED => "ERR_INIT_FAILED",
        ERR_OPEN_FAILED => "ERR_OPEN_FAILED",
        ERR_BUFFER_TOO_SMALL => "ERR_BUFFER_TOO_SMALL",
        ERR_LOG_CHAN_NOT_ALLOWED => "ERR_LOG_CHAN_NOT_ALLOWED",
        ERR_SELECT_TYPE_NOT_SUPPORTED => "ERR_SELECT_TYPE_NOT_SUPPORTED",
        ERR_CONCURRENT_API_CALL => "ERR_CONCURRENT_API_CALL",
        ERR_INVALID_CHANNEL_DESCRIPTOR => "ERR_INVALID_CHANNEL_DESCRIPTOR",
        _ => "unknown",
    }
}

/// Protocol IDs (Table 77). The values are the wire crate's `Protocol`, so the transports and
/// the wire share one definition.
pub const PROTOCOL_J1850VPW: u32 = Protocol::J1850Vpw.j2534_id();
pub const PROTOCOL_J1850PWM: u32 = Protocol::J1850Pwm.j2534_id();
pub const PROTOCOL_ISO9141: u32 = Protocol::Iso9141.j2534_id();
pub const PROTOCOL_ISO14230: u32 = Protocol::Iso14230.j2534_id();
pub const PROTOCOL_CAN: u32 = Protocol::Can.j2534_id();
pub const PROTOCOL_ISO15765_LOGICAL: u32 = Protocol::Iso15765.j2534_id();

/// Connect flags (Table 78). The 29-bit CAN flag is also the TxFlags bit for
/// a 29-bit identifier, since both use 0x100.
pub const FLAG_CHECKSUM_DISABLED: u32 = 0x0000_0200;
pub const FLAG_CAN_29BIT_ID: u32 = 0x0000_0100;
pub const FLAG_K_LINE_ONLY: u32 = 0x0000_1000;

/// TxFlags (Table 73) and RxStatus (Table 72) bits. The RxStatus padding-error bit
/// is reported on `Frame`.
pub const TX_FLAG_ISO15765_ADDR_TYPE: u32 = 0x0000_0080;
/// ISO 15765 frame padding: the adapter pads each frame it sends to 8 bytes. Only
/// the remote side of a logical channel may set it (the firmware refuses it locally).
pub const TX_FLAG_ISO15765_FRAME_PAD: u32 = 0x0000_0040;
pub const RX_STATUS_TX_MSG_TYPE: u32 = 0x0000_0001;
pub const RX_STATUS_START_OF_MESSAGE: u32 = 0x0000_0002;
pub const RX_STATUS_BREAK: u32 = 0x0000_0004;
pub const RX_STATUS_ISO15765_PADDING_ERROR: u32 = 0x0000_0010;
pub const RX_STATUS_ERROR_INDICATION: u32 = 0x0000_0020;
pub const RX_STATUS_BUFFER_OVERFLOW: u32 = 0x0000_0040;

/// Filter types (Table 82).
pub const FILTER_PASS: u32 = 0x01;

/// Connectors (Table 79).
pub const CONNECTOR_J1962: u32 = 0x01;

/// J1962 pins (Table 28).
pub const PIN_CAN_HIGH: u32 = 6;
pub const PIN_CAN_LOW: u32 = 14;
pub const PIN_J1850_BUS_POSITIVE: u32 = 2;
pub const PIN_J1850_BUS_NEGATIVE: u32 = 10;
pub const PIN_K_LINE: u32 = 7;
pub const PIN_L_LINE: u32 = 15;
pub const PIN_VBATT: u32 = 16;

/// IOCTL IDs (Table 84). Only the ones this transport uses.
/// SET_CONFIG takes an SCONFIG_LIST (opendiag-firmware j2534_driver/include/j2534.h:71).
pub const IOCTL_SET_CONFIG: u32 = 0x02;
pub const IOCTL_READ_PIN_VOLTAGE: u32 = 0x03;
pub const IOCTL_FIVE_BAUD_INIT: u32 = 0x04;
pub const IOCTL_FAST_INIT: u32 = 0x05;

/// ECHO_PHYSICAL_CHANNEL_TX (SAE J2534-1 05.00, Table 57; the local copy of the spec
/// draft is not in this repo, and the firmware's j2534_driver/docs/ is gone; see
/// include/j2534.h:127). The firmware calls it BUS_P_LOOPBACK, 0x31 (main/bus.h:132),
/// and accepts 0 or 1 only (main/j2534.c:1259-1280). The default is disabled, and
/// the SAE table lists it for CAN physical channels only.
pub const CONFIG_ECHO_PHYSICAL_CHANNEL_TX: u32 = 0x31;
/// ENABLE_ECHO (j2534.h:141). DISABLE_ECHO is 0 and is the default, so it is never
/// sent. The firmware refuses any other value with J2534_VALUE (main/j2534.c:1265).
pub const ENABLE_ECHO: u32 = 1;

/// Largest data field the API carries (§7.2.3, Table 12). It includes the
/// 4 CAN ID bytes of an ISO 15765 message.
pub const DATA_MAX: usize = 4128;

/// ReadMsgs timeouts above this value are split into several reads (§7.3.10.2).
pub const READ_TIMEOUT_MAX_MS: u32 = 30_000;

/// The API's error description buffer is 80 bytes (§7.3.18).
pub const DESCRIPTION_MAX: usize = 80;
