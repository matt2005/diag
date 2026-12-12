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
//!
//! [`WireApi`] (feature `wire`) is the same `Api` over the firmware's binary link, for a host
//! with the adapter's byte stream and no driver library.

mod api;
// The IOCTL ids, `DATA_MAX` and a few status codes are used only by the driver loader.
#[cfg_attr(not(feature = "driver"), allow(dead_code))]
mod constants;
#[cfg(feature = "driver")]
mod library;
mod profile;
mod transport;
#[cfg(feature = "wire")]
mod wire;

// Crate-visible so the `opendiag_fw` tests drive the same fake.
#[cfg(test)]
pub(crate) mod testing;

pub use api::{Api, ConnectRequest, Iso15765Descriptor, RawMessage, Version};
pub use constants::{Status, status_name};
#[cfg(feature = "driver")]
pub use library::Library;
pub use profile::{opendiag_capabilities, supports_echo};
pub use transport::J2534Transport;
#[cfg(feature = "wire")]
pub use wire::WireApi;
