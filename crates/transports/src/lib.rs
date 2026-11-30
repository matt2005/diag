//! Adapter transports (architecture AD-2, AD-7, AD-8).
//!
//! Each transport implements `opencardev_core::Transport` and declares its
//! capabilities. [`j2534`] is the first one: a J2534-1 05.00 pass-thru driver
//! loaded at runtime. [`elm327`] is an ELM327 over any byte stream, with a desktop
//! serial backend. Planned: `opendiag_fw` (USB CDC and BLE). Android
//! BLE, USB, and Bluetooth transports live in the Kotlin app and reach the core
//! through `opencardev-ffi`.

pub mod elm327;
pub mod j2534;
pub mod opendiag_fw;
