// SPDX-License-Identifier: GPL-3.0-only
//! Diagnostic services (architecture AD-6).
//!
//! Services take complete messages on a bus. They never import a transport,
//! so UDS behaves the same over J2534 and ELM327.

pub mod exchange;
pub mod kwp2000;
pub mod obd;
pub mod uds;
