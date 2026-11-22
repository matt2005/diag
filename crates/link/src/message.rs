//! The port that services use: complete messages to and from one ECU (AD-6).
//!
//! A service depends on this trait, never on a transport. Each framing (ISO-TP over
//! raw CAN, ISO 14230 and ISO 9141 over K-Line, J1850) implements it, so a service
//! behaves the same over every bus it runs on.

use std::time::Duration;

use opencardev_core::{CoreError, Transport};

use crate::{FunctionalReply, FunctionalResponder, IsoTpLink};

pub trait MessageLink {
    /// Sends one complete application message.
    fn send(&mut self, payload: &[u8]) -> Result<(), CoreError>;

    /// Waits up to `timeout` for one complete message from the ECU. `Ok(None)` means
    /// nothing arrived in time.
    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError>;
}

/// A link that can send one request to a functional (broadcast) address and collect
/// the reply of every ECU that answers.
///
/// It is separate from `MessageLink` because only a bus with a functional address
/// (ISO-TP over CAN) can offer it. A service that needs it depends on this trait.
pub trait FunctionalMessageLink {
    /// Sends `payload` to `functional_id` and waits up to `timeout` for replies from
    /// the `responders`. Returns one entry per ECU that answered, each carrying its own
    /// result. A silent ECU has no entry. Only a failure of the call itself is `Err`.
    fn request_functional(
        &mut self,
        functional_id: u32,
        payload: &[u8],
        responders: &[FunctionalResponder],
        timeout: Duration,
    ) -> Result<Vec<FunctionalReply>, CoreError>;
}

impl<T: Transport> FunctionalMessageLink for IsoTpLink<'_, T> {
    fn request_functional(
        &mut self,
        functional_id: u32,
        payload: &[u8],
        responders: &[FunctionalResponder],
        timeout: Duration,
    ) -> Result<Vec<FunctionalReply>, CoreError> {
        IsoTpLink::request_functional(self, functional_id, payload, responders, timeout)
    }
}

impl<T: Transport> MessageLink for IsoTpLink<'_, T> {
    fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
        IsoTpLink::send(self, payload)
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        IsoTpLink::receive(self, timeout)
    }
}
