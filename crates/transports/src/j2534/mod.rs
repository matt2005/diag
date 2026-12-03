// SPDX-License-Identifier: GPL-3.0-only
//! SAE J2534-1 05.00 pass-thru transport.
//!
//! [`J2534Transport`] drives any 05.00 library through the [`Api`] trait.
//! [`Library`] loads a DLL or shared object. [`opendiag_capabilities`] is the
//! bus list the OpenDIAG adapter's firmware accepts.
//!
//! Only the bus modes the adapter supports are declared. Each one comes from
//! the firmware's connect rules (`main/j2534.c`). The SAE text would allow more
//! for some buses, and the review notes list the differences.

mod api;
mod constants;
mod library;
mod profile;
mod transport;

// Crate-visible so the `opendiag_fw` tests drive the same fake.
#[cfg(test)]
pub(crate) mod testing;

pub use api::{Api, ConnectRequest, Iso15765Descriptor, RawMessage, Version};
pub use constants::{Status, status_name};
pub use library::Library;
pub use profile::{opendiag_capabilities, supports_echo};
pub use transport::J2534Transport;
