// SPDX-License-Identifier: GPL-3.0-only
//! ELM327 transport over a byte stream (Phase 9, steps 2 and 3).
//!
//! [`Elm327Transport`] implements the core `Transport` port and
//! `FunctionalMessageLink` over any [`ByteStream`], using the platform-free framing
//! in `opencardev-elm327`. [`elm327_capabilities`] declares ISO-TP over 11-bit CAN at
//! 500 kbit/s only, `AdapterFramed`. Every byte written comes from the typed
//! allow-list in [`Command`]; nothing outside it can be sent.
//!
//! [`SerialStream`] is the desktop `ByteStream` over a serial port, with OpenDIAG port
//! selection ([`select_port`]) and the `ATI` identity probe ([`open_elm327_port`]).
//! Listing ports (`list_elm327_ports`) needs the default `enumeration` feature.
//!
//! Evidence for this module is simulated only (a scripted stream and a recording serial
//! port; no test opens a port); it says nothing about real adapter timing, real COM
//! port behaviour, or any ECU.

mod command;
mod profile;
mod reply;
#[cfg(feature = "serial")]
mod serial;
mod transport;

#[cfg(test)]
mod testing;

pub use command::{BusRequest, Command, Header, MAX_REQUEST_BYTES};
pub use opencardev_elm327::{AdapterInfo, ByteStream, parse_battery_volts};
pub use profile::elm327_capabilities;
pub use reply::NO_ECU_REPLY;
#[cfg(feature = "serial")]
pub use serial::{
    CONSOLE_INTERFACE, DEFAULT_SETTLE, Elm327Port, IdentifiedPort, OPENDIAG_USB_PID,
    OPENDIAG_USB_VID, PROTOCOL_INTERFACE, PortDescription, PortRole, PortSelection, SelectionKind,
    SerialError, SerialLine, SerialSettings, SerialStream, UsbIds, check_elm327_identity,
    open_elm327_port, opendiag_ports, select_console_port, select_port,
};
pub use transport::{Elm327Timing, Elm327Transport};

#[cfg(feature = "enumeration")]
pub use serial::list_elm327_ports;
