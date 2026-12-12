// SPDX-License-Identifier: GPL-3.0-only
//! Link-layer framing (architecture AD-6).
//!
//! Turns complete messages into bus frames and back. Services above this
//! layer never see how a message was framed.

mod adapter_isotp;
pub mod isotp;
pub mod j1850;
pub mod kline;
mod link;
mod message;

pub use adapter_isotp::AdapterIsoTpLink;
pub use link::{FunctionalReply, FunctionalResponder, IsoTpLink, LinkSettings};
pub use message::{FunctionalMessageLink, MessageLink};
