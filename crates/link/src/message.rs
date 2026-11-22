//! The port that services use: complete messages to and from one ECU (AD-6).
//!
//! A service depends on this trait, never on a transport. Each framing (ISO-TP over
//! raw CAN, ISO 14230 and ISO 9141 over K-Line, J1850) implements it, so a service
//! behaves the same over every bus it runs on.

use std::time::Duration;

use opencardev_core::{CoreError, Transport};

use crate::IsoTpLink;

pub trait MessageLink {
    /// Sends one complete application message.
    fn send(&mut self, payload: &[u8]) -> Result<(), CoreError>;

    /// Waits up to `timeout` for one complete message from the ECU. `Ok(None)` means
    /// nothing arrived in time.
    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError>;
}

impl<T: Transport> MessageLink for IsoTpLink<'_, T> {
    fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
        IsoTpLink::send(self, payload)
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        IsoTpLink::receive(self, timeout)
    }
}
