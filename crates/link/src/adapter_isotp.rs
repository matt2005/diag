// SPDX-License-Identifier: GPL-3.0-only
//! ISO 15765-2 messages over an adapter that does the framing itself.
//!
//! The transport is connected on `Bus::IsoTp` and declares it `AdapterFramed`: the
//! adapter segments, reassembles and answers flow control on a logical channel
//! (`main/j2534.c`, `logical_connect`, `poll_tx`, `logical_receive`). The host sends and
//! receives whole messages. Each one has the 4-byte CAN ID in front (AD-13), and with
//! extended addressing the address byte after it. This link adds that prefix on send, and
//! checks and strips it on receive.
//!
//! There is no functional link here. A logical channel accepts one receive ID only (its
//! `rx_mask` is all ones in `main/isotp.c`, `isotp_config_default`), so one channel cannot
//! carry the replies of several responders.

use std::time::Duration;

use opencardev_core::{Bus, CoreError, Frame, IsoTpAddressing, Transport};

use crate::MessageLink;
use crate::link::{check_send_length, refuse_padding_error};
use crate::message::{AdapterFramedLink, receive_reply, require_framing};

/// ISO 15765-2 over one transport that frames it. The transport must already be
/// connected on the same `Bus::IsoTp`.
pub struct AdapterIsoTpLink<'t, T: Transport> {
    transport: &'t mut T,
    addressing: IsoTpAddressing,
}

impl<'t, T: Transport> AdapterIsoTpLink<'t, T> {
    /// Checks the bus and the transport, then returns a link.
    ///
    /// Refuses a bus that is not ISO 15765, a transport that does not declare it, and a
    /// transport that leaves the framing to the host.
    pub fn new(transport: &'t mut T, bus: &Bus) -> Result<Self, CoreError> {
        let Bus::IsoTp { addressing, .. } = bus else {
            return Err(CoreError::InvalidArgument {
                what: "bus is not an ISO 15765 bus",
            });
        };
        require_framing(transport, bus, "adapter-framed ISO 15765 messages")?;
        Ok(Self {
            transport,
            addressing: *addressing,
        })
    }

    /// The identifier and, with extended addressing, the address byte: the bytes in front
    /// of a message to or from the ECU.
    fn prefix(&self, id: u32, address: Option<u8>) -> Vec<u8> {
        let mut prefix = id.to_be_bytes().to_vec();
        prefix.extend(address);
        prefix
    }

    /// Sends one complete message. The adapter segments it.
    pub fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
        check_send_length(payload.len())?;
        let mut message = self.prefix(
            self.addressing.transmit_id,
            self.addressing.extended.map(|extended| extended.transmit),
        );
        message.extend_from_slice(payload);
        self.transport.send(&message)
    }

    /// Waits up to `timeout` for one complete message from the ECU.
    ///
    /// Returns `Ok(None)` when nothing arrives in time. A bus error or an overflow
    /// returns a transport error. Echoes of our own messages and messages from other IDs
    /// are skipped.
    pub fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        receive_reply(self, timeout)
    }

    /// The data of a message from the ECU, or `None` for one that is not. A message with
    /// no room for its prefix is an error, because its ID cannot be told.
    fn accept(&self, frame: &Frame) -> Result<Option<Vec<u8>>, CoreError> {
        let expected = self.prefix(
            self.addressing.receive_id,
            self.addressing.extended.map(|extended| extended.receive),
        );
        // A message that is only a prefix has no data: ISO 15765-2 has no empty message.
        let Some(data) = frame.bytes.get(expected.len()..).filter(|d| !d.is_empty()) else {
            return Err(CoreError::Protocol {
                what: "ISO 15765 message too short for its CAN ID and data",
            });
        };
        if frame.bytes[..expected.len()] != expected[..] {
            return Ok(None);
        }
        refuse_padding_error(frame)?;
        Ok(Some(data.to_vec()))
    }
}

impl<T: Transport> AdapterFramedLink for AdapterIsoTpLink<'_, T> {
    type Bus = T;

    fn transport(&mut self) -> &mut T {
        self.transport
    }

    fn accept(&self, frame: &Frame) -> Result<Option<Vec<u8>>, CoreError> {
        AdapterIsoTpLink::accept(self, frame)
    }
}

impl<T: Transport> MessageLink for AdapterIsoTpLink<'_, T> {
    fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
        AdapterIsoTpLink::send(self, payload)
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        AdapterIsoTpLink::receive(self, timeout)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use opencardev_core::{
        BitRates, BusCapability, BusKind, CanIdWidth, Capabilities, ExtendedAddress, Framing,
        TransportReason,
    };

    use super::*;

    const TX: u32 = 0x7E0;
    const RX: u32 = 0x7E8;
    const VIN: &[u8; 17] = b"1HGCM82633A004352";

    /// A transport that returns scripted messages and records what was sent.
    struct ScriptedIsoTp {
        capabilities: Capabilities,
        sent: Vec<Vec<u8>>,
        inbox: VecDeque<Frame>,
    }

    impl ScriptedIsoTp {
        fn new(framing: Framing) -> Self {
            Self {
                capabilities: Capabilities {
                    buses: vec![BusCapability {
                        kind: BusKind::IsoTp,
                        framing,
                        bitrates: BitRates::Fixed(&[500_000]),
                    }],
                    ..Capabilities::default()
                },
                sent: Vec::new(),
                inbox: VecDeque::new(),
            }
        }

        fn push(&mut self, bytes: &[u8]) {
            self.inbox.push_back(frame(bytes));
        }
    }

    impl Transport for ScriptedIsoTp {
        fn capabilities(&self) -> &Capabilities {
            &self.capabilities
        }

        fn connect(&mut self, _bus: &Bus) -> Result<(), CoreError> {
            Ok(())
        }

        fn disconnect(&mut self) {}

        fn send(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
            self.sent.push(bytes.to_vec());
            Ok(())
        }

        fn receive(&mut self, _timeout: Duration) -> Result<Option<Frame>, CoreError> {
            Ok(self.inbox.pop_front())
        }
    }

    fn frame(bytes: &[u8]) -> Frame {
        Frame {
            timestamp_ms: 0,
            bytes: bytes.to_vec(),
            echo: false,
            error_indication: false,
            buffer_overflow: false,
            padding_error: false,
        }
    }

    /// `id` and `data` as one message from the adapter.
    fn message(id: u32, data: &[u8]) -> Vec<u8> {
        let mut bytes = id.to_be_bytes().to_vec();
        bytes.extend_from_slice(data);
        bytes
    }

    fn bus() -> Bus {
        Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id: RX,
                transmit_id: TX,
                extended: None,
            },
        }
    }

    fn link<'t>(
        transport: &'t mut ScriptedIsoTp,
        bus: &Bus,
    ) -> AdapterIsoTpLink<'t, ScriptedIsoTp> {
        AdapterIsoTpLink::new(transport, bus).expect("link")
    }

    #[test]
    fn link_refuses_a_transport_that_leaves_the_framing_to_the_host() {
        let mut transport = ScriptedIsoTp::new(Framing::RawFrames);
        assert!(matches!(
            AdapterIsoTpLink::new(&mut transport, &bus()),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn link_refuses_a_bus_that_is_not_iso_15765_and_a_transport_without_it() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        assert!(matches!(
            AdapterIsoTpLink::new(&mut transport, &Bus::J1850Vpw),
            Err(CoreError::InvalidArgument { .. })
        ));
        let mut bare = ScriptedIsoTp::new(Framing::AdapterFramed);
        bare.capabilities = Capabilities::default();
        assert!(matches!(
            AdapterIsoTpLink::new(&mut bare, &bus()),
            Err(CoreError::Unsupported { .. })
        ));
    }

    #[test]
    fn link_refuses_identifiers_wider_than_the_id_width() {
        let wide = Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id: RX,
                transmit_id: 0x800,
                extended: None,
            },
        };
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        assert!(matches!(
            AdapterIsoTpLink::new(&mut transport, &wide),
            Err(CoreError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn a_request_goes_out_as_one_message_with_the_transmit_id_in_front() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        let bus = bus();
        link(&mut transport, &bus)
            .send(&[0x09, 0x02])
            .expect("send");
        assert_eq!(
            transport.sent,
            vec![vec![0x00, 0x00, 0x07, 0xE0, 0x09, 0x02]]
        );
    }

    #[test]
    fn a_long_request_is_still_one_message() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        let bus = bus();
        link(&mut transport, &bus).send(&[0xAB; 300]).expect("send");
        assert_eq!(transport.sent.len(), 1);
        assert_eq!(transport.sent[0].len(), 4 + 300);
    }

    #[test]
    fn send_rejects_an_empty_message() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        let bus = bus();
        assert!(matches!(
            link(&mut transport, &bus).send(&[]),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(transport.sent.is_empty());
    }

    #[test]
    fn a_reply_with_the_expected_id_is_returned_without_it() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        transport.push(&message(RX, &[0x62, 0xF1, 0x90, 0x01]));
        let bus = bus();
        assert_eq!(
            link(&mut transport, &bus)
                .receive(Duration::from_millis(50))
                .expect("receive"),
            Some(vec![0x62, 0xF1, 0x90, 0x01])
        );
    }

    #[test]
    fn a_whole_vin_reply_arrives_as_one_message() {
        let mut data = vec![0x49, 0x02, 0x01];
        data.extend_from_slice(VIN);
        assert_eq!(data.len(), 20);
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        transport.push(&message(RX, &data));
        let bus = bus();
        assert_eq!(
            link(&mut transport, &bus)
                .receive(Duration::from_millis(50))
                .expect("receive"),
            Some(data)
        );
    }

    #[test]
    fn a_reply_with_another_id_is_skipped() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        transport.push(&message(0x7E9, &[0x7F, 0x09, 0x11]));
        transport.push(&message(RX, &[0x49, 0x02]));
        let bus = bus();
        assert_eq!(
            link(&mut transport, &bus)
                .receive(Duration::from_millis(50))
                .expect("receive"),
            Some(vec![0x49, 0x02])
        );
    }

    #[test]
    fn an_echo_of_our_own_message_is_skipped() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        let mut echo = frame(&message(RX, &[0x09, 0x02]));
        echo.echo = true;
        transport.inbox.push_back(echo);
        transport.push(&message(RX, &[0x49, 0x02]));
        let bus = bus();
        assert_eq!(
            link(&mut transport, &bus)
                .receive(Duration::from_millis(50))
                .expect("receive"),
            Some(vec![0x49, 0x02])
        );
    }

    #[test]
    fn nothing_arriving_in_time_is_none() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        let bus = bus();
        assert_eq!(
            link(&mut transport, &bus)
                .receive(Duration::from_millis(20))
                .expect("receive"),
            None
        );
    }

    #[test]
    fn only_other_ids_until_the_timeout_is_none() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        transport.push(&message(0x7E9, &[0x49, 0x02]));
        let bus = bus();
        assert_eq!(
            link(&mut transport, &bus)
                .receive(Duration::from_millis(20))
                .expect("receive"),
            None
        );
    }

    #[test]
    fn a_message_too_short_for_an_id_is_a_protocol_error() {
        for bytes in [&[][..], &[0x00, 0x00, 0x07][..]] {
            let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
            transport.push(bytes);
            let bus = bus();
            assert!(matches!(
                link(&mut transport, &bus).receive(Duration::from_millis(50)),
                Err(CoreError::Protocol { .. })
            ));
        }
    }

    #[test]
    fn a_message_that_is_only_an_id_is_a_protocol_error() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        transport.push(&message(RX, &[]));
        let bus = bus();
        assert!(matches!(
            link(&mut transport, &bus).receive(Duration::from_millis(50)),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn a_bus_error_or_an_overflow_is_a_transport_error() {
        for flag in 0..2 {
            let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
            let mut failed = frame(&message(RX, &[0x49]));
            failed.error_indication = flag == 0;
            failed.buffer_overflow = flag == 1;
            transport.inbox.push_back(failed);
            let bus = bus();
            assert!(matches!(
                link(&mut transport, &bus).receive(Duration::from_millis(50)),
                Err(CoreError::Transport {
                    reason: TransportReason::Other
                })
            ));
        }
    }

    #[test]
    fn a_padding_error_from_the_ecu_is_refused() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        let mut padded = frame(&message(RX, &[0x49, 0x02]));
        padded.padding_error = true;
        transport.inbox.push_back(padded);
        let bus = bus();
        assert!(matches!(
            link(&mut transport, &bus).receive(Duration::from_millis(50)),
            Err(CoreError::Protocol { .. })
        ));
    }

    fn extended_bus() -> Bus {
        Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits29,
                receive_id: 0x18DA_F110,
                transmit_id: 0x18DA_10F1,
                extended: Some(ExtendedAddress {
                    receive: 0xF1,
                    transmit: 0x10,
                }),
            },
        }
    }

    #[test]
    fn extended_addressing_puts_the_address_byte_after_the_id_and_checks_it() {
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        // Right ID, wrong address byte: another conversation on the same ID.
        transport.push(&message(0x18DA_F110, &[0xF2, 0x7F]));
        transport.push(&message(0x18DA_F110, &[0xF1, 0x49, 0x02]));
        let bus = extended_bus();
        let mut link = link(&mut transport, &bus);
        link.send(&[0x09, 0x02]).expect("send");
        assert_eq!(
            link.receive(Duration::from_millis(50)).expect("receive"),
            Some(vec![0x49, 0x02])
        );
        assert_eq!(
            transport.sent,
            vec![vec![0x18, 0xDA, 0x10, 0xF1, 0x10, 0x09, 0x02]]
        );
    }

    #[test]
    fn the_link_serves_a_service_through_the_message_link_trait() {
        fn exchange(link: &mut impl MessageLink) -> Option<Vec<u8>> {
            link.send(&[0x09, 0x02]).expect("send");
            link.receive(Duration::from_millis(50)).expect("receive")
        }
        let mut transport = ScriptedIsoTp::new(Framing::AdapterFramed);
        transport.push(&message(RX, &[0x49, 0x02, 0x01]));
        let bus = bus();
        assert_eq!(
            exchange(&mut link(&mut transport, &bus)),
            Some(vec![0x49, 0x02, 0x01])
        );
    }
}
