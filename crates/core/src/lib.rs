// SPDX-License-Identifier: GPL-3.0-only
//! Platform-free diagnostic core.
//!
//! The core owns sessions, the transport port, and write authorization. It
//! never touches a serial port, radio, USB device, or UI toolkit; those reach it
//! only through [`Transport`] implementations supplied by adapter crates
//! (architecture AD-1, AD-2).

mod authorize;
mod error;
mod identity;
mod interaction;
mod preflight;
mod session;
mod transport;
mod version;
mod vin;

pub use authorize::{
    ActionClass, Authorized, EcuAddress, VehicleSelection, WriteAction, WriteAuthorisation,
};
pub use error::{CoreError, RefusalReason, TransportReason};
pub use identity::{EcuModel, EcuVariant, ReadIdentity, assess_compatibility};
pub use interaction::{
    AutoConfirm, ConfirmPrompt, Decision, Decline, Interaction, ScriptedInteraction,
};
pub use preflight::{Compatibility, WriteRequest, authorize_write};
pub use session::{Session, SessionId};
pub use transport::{
    BitRates, Bus, BusCapability, BusKind, CanIdWidth, Capabilities, ExtendedAddress, Frame,
    Framing, IsoTpAddressing, KLines, KwpInit, Transport,
};
pub use version::VERSION;
pub use vin::{ProjectLookup, VinRule, is_valid_vin, project_code, vin_from_reply};
