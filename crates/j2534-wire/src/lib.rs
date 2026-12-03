// SPDX-License-Identifier: GPL-3.0-only
//! Host side of the firmware J2534 binary link.
//!
//! The layout follows `opendiag-firmware/main/j2534_wire.c` and
//! `protocol/j2534.proto`: a 16-byte header, up to 1024 payload bytes and a
//! CRC-32, with requests and responses split into fragments, and protobuf
//! messages as the payload. Multibyte fields are little-endian.
//!
//! This version covers a read-only session only: open the device, open a
//! protocol channel, add a pass filter and read messages (`operation`,
//! `protobuf::Request`, `session`). No request that transmits on a bus, writes
//! an ECU, or changes a pin or the programming voltage can be built or decoded
//! here; see `operation` for the list.
//!
//! This crate does no I/O and never panics on input bytes. Every refusal is an
//! error value. It is checked by host tests against bytes worked out from the C
//! source. It has not been verified against a device, and no adapter, serial
//! port or vehicle was used.

pub mod crc;
pub mod fragment;
pub mod frame;
pub mod operation;
pub mod protobuf;
pub mod session;
