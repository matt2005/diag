//! ELM327 transport over a byte stream (Phase 9, step 2).
//!
//! [`Elm327Transport`] implements the core `Transport` port and
//! `FunctionalMessageLink` over any [`ByteStream`], using the platform-free framing
//! in `opencardev-elm327`. [`elm327_capabilities`] declares ISO-TP over 11-bit CAN at
//! 500 kbit/s only, `AdapterFramed`. Every byte written comes from the typed
//! allow-list in [`Command`]; nothing outside it can be sent.
//!
//! No serial port is opened here: the serial `ByteStream` is step 3. Evidence for this
//! module is simulated only (a scripted stream); it says nothing about real adapter
//! timing or about any ECU.

mod command;
mod profile;
mod reply;
mod transport;

#[cfg(test)]
mod testing;

pub use command::{BusRequest, Command, Header, MAX_REQUEST_BYTES};
pub use opencardev_elm327::{AdapterInfo, ByteStream};
pub use profile::elm327_capabilities;
pub use transport::{Elm327Timing, Elm327Transport};
