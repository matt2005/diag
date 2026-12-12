// SPDX-License-Identifier: GPL-3.0-only
//! The port that services use: complete messages to and from one ECU (AD-6).
//!
//! A service depends on this trait, never on a transport. Each framing (ISO-TP over
//! raw CAN, ISO 14230 and ISO 9141 over K-Line, J1850) implements it, so a service
//! behaves the same over every bus it runs on.

use std::time::{Duration, Instant};

use opencardev_core::{Bus, CoreError, Frame, Framing, Transport, TransportReason};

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

/// The checks every adapter-framed message link (K-Line, J1850) makes when it is built:
/// tester and ECU addresses differ, the transport declares `bus` at this rate, and it
/// frames that bus as `AdapterFramed`. `what` names the framing in the refusal.
pub(crate) fn require_adapter_framed<T: Transport>(
    transport: &T,
    bus: &Bus,
    tester: u8,
    ecu: u8,
    what: &'static str,
) -> Result<(), CoreError> {
    if tester == ecu {
        return Err(CoreError::InvalidArgument {
            what: "tester and ECU addresses must differ",
        });
    }
    require_framing(transport, bus, what)
}

/// The transport declares `bus` at its rate and frames it as `AdapterFramed`.
pub(crate) fn require_framing<T: Transport>(
    transport: &T,
    bus: &Bus,
    what: &'static str,
) -> Result<(), CoreError> {
    let capabilities = transport.capabilities();
    capabilities.check(bus)?;
    let framing = capabilities
        .buses
        .iter()
        .find(|capability| capability.kind == bus.kind())
        .map(|capability| capability.framing);
    if framing != Some(Framing::AdapterFramed) {
        return Err(CoreError::Unsupported { capability: what });
    }
    Ok(())
}

/// What `receive_reply` needs from an adapter-framed link: its transport, and how it
/// tells a reply to this tester from any other frame on the wire.
pub(crate) trait AdapterFramedLink {
    type Bus: Transport;

    fn transport(&mut self) -> &mut Self::Bus;

    /// The data field of a reply from the ECU, or `None` for a frame that is not one.
    fn accept(&self, frame: &Frame) -> Result<Option<Vec<u8>>, CoreError>;
}

/// Waits up to `timeout` for one reply on an adapter-framed link. A bus error or an
/// overflow is a transport error, an echo of our own frame is skipped, and every other
/// frame goes to the link's `accept`. `Ok(None)` means nothing arrived in time.
pub(crate) fn receive_reply<L: AdapterFramedLink>(
    link: &mut L,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, CoreError> {
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        let Some(frame) = link.transport().receive(deadline - now)? else {
            return Ok(None);
        };
        if frame.error_indication || frame.buffer_overflow {
            return Err(CoreError::Transport {
                reason: TransportReason::Other,
            });
        }
        if frame.echo {
            continue;
        }
        if let Some(data) = link.accept(&frame)? {
            return Ok(Some(data));
        }
    }
}
