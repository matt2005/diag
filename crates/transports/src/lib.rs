// SPDX-License-Identifier: GPL-3.0-only
//! Adapter transports (architecture AD-2, AD-7, AD-8).
//!
//! Each transport implements `opencardev_core::Transport` and declares its
//! capabilities. [`j2534`] is the first one: a J2534-1 05.00 pass-thru driver
//! loaded at runtime. [`elm327`] is an ELM327 over any byte stream, with a desktop
//! serial backend. [`opendiag_fw`] opens the J2534 transport through an identity
//! gate: only a driver that reports OpenDIAG firmware at the pinned protobuf wire
//! revision gets the OpenDIAG profile (Phase 10 steps 1 and 2). It goes through the
//! J2534 driver, so BLE is not covered. Android
//! BLE, USB, and Bluetooth transports live in the Kotlin app and reach the core
//! through `opencardev-ffi`.
//!
//! Features: `driver` (J2534 driver loader, `libloading`) and `serial` (ELM327 serial backend,
//! `serialport`) are on by default with `enumeration`, for the desktop and the CLI. `wire` adds
//! `j2534::WireApi`, the J2534 `Api` over the firmware's binary link, and needs neither of them,
//! so Android builds with `default-features = false, features = ["wire"]`.

pub mod elm327;
pub mod j2534;
pub mod opendiag_fw;
pub mod vin_read;
