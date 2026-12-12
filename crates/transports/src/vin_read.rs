// SPDX-License-Identifier: GPL-3.0-only
//! The VIN read, once, over any message link.
//!
//! Each method is one call into the services (`uds::read_data_by_identifier`, `obd::vin`,
//! `obd::functional_vin`), so the raw-frame path (`IsoTpLink`, desktop and CLI) and the
//! adapter-framed path (`AdapterIsoTpLink`, Android) read the VIN with the same code. The
//! identity gate (`opendiag_fw::IdentifiedTransport`), the pre-flight checks and the failure
//! wording stay with the caller: nothing here connects a transport or words an error.

use opencardev_core::{Bus, CanIdWidth, CoreError, Transport, vin_from_reply};
use opencardev_link::{AdapterIsoTpLink, FunctionalMessageLink, MessageLink};
use opencardev_services::exchange::Timing;
use opencardev_services::obd::{self, EcuVin};
use opencardev_services::uds;

/// The data identifier of the VIN (ISO 14229, DID 0xF190). The same value as
/// `opencardev_present::VIN_DID`; `present` sits above this crate, so it cannot be imported.
pub const VIN_DID: u16 = 0xF190;

/// What a functional VIN read needs and the adapter-framed channel cannot give.
const FUNCTIONAL_LIMIT: &str =
    "functional VIN read over an adapter-framed channel (one logical channel carries one reply ID)";

/// ReadDataByIdentifier on `VIN_DID`: the data after the DID echo, unchecked. The caller words a
/// reply that is not a VIN with its bytes, so it needs them.
pub fn read_vin_did_data(link: &mut dyn MessageLink, timing: Timing) -> Result<Vec<u8>, CoreError> {
    uds::read_data_by_identifier(link, timing, VIN_DID)
}

/// The VIN from ReadDataByIdentifier on `VIN_DID`, checked (`vin_from_reply`).
pub fn read_vin_did(link: &mut dyn MessageLink, timing: Timing) -> Result<String, CoreError> {
    vin_from_reply(&read_vin_did_data(link, timing)?)
}

/// The VIN from OBD mode 09 PID 02 (`obd::vin`).
pub fn read_vin_obd(link: &mut dyn MessageLink, timing: Timing) -> Result<String, CoreError> {
    obd::vin(link, timing)
}

/// The VIN from every ECU that answers the functional ID of `id_width` (`obd::functional_vin`).
pub fn read_vin_functional(
    link: &mut dyn FunctionalMessageLink,
    id_width: CanIdWidth,
    timing: Timing,
) -> Result<Vec<EcuVin>, CoreError> {
    obd::functional_vin(link, timing, id_width)
}

/// `read_vin_did_data` over a transport that is connected on `bus` (`Bus::IsoTp`) and frames
/// ISO 15765 itself. The link refuses any other bus or transport before it sends.
pub fn read_vin_did_data_adapter_framed<T: Transport>(
    transport: &mut T,
    bus: &Bus,
    timing: Timing,
) -> Result<Vec<u8>, CoreError> {
    read_vin_did_data(&mut AdapterIsoTpLink::new(transport, bus)?, timing)
}

/// `read_vin_obd` over a transport that is connected on `bus` (`Bus::IsoTp`) and frames ISO 15765
/// itself.
pub fn read_vin_obd_adapter_framed<T: Transport>(
    transport: &mut T,
    bus: &Bus,
    timing: Timing,
) -> Result<String, CoreError> {
    read_vin_obd(&mut AdapterIsoTpLink::new(transport, bus)?, timing)
}

/// The functional VIN read over an adapter-framed channel is not supported: a logical channel
/// accepts one receive ID, so it cannot collect the replies of several ECUs. Nothing is sent.
pub fn read_vin_functional_adapter_framed() -> Result<Vec<EcuVin>, CoreError> {
    Err(CoreError::Unsupported {
        capability: FUNCTIONAL_LIMIT,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Duration;

    use opencardev_core::{
        BitRates, BusCapability, BusKind, Capabilities, Frame, Framing, IsoTpAddressing,
    };
    use opencardev_link::{FunctionalReply, FunctionalResponder};

    use super::*;

    const VIN: &str = "1HGCM82633A004352";

    /// A link that records what it is sent and replays scripted messages.
    #[derive(Default)]
    struct ScriptedLink {
        sent: Vec<Vec<u8>>,
        replies: VecDeque<Vec<u8>>,
        functional: Vec<FunctionalReply>,
    }

    impl MessageLink for ScriptedLink {
        fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
            self.sent.push(payload.to_vec());
            Ok(())
        }

        fn receive(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
            Ok(self.replies.pop_front())
        }
    }

    impl FunctionalMessageLink for ScriptedLink {
        fn request_functional(
            &mut self,
            _functional_id: u32,
            payload: &[u8],
            _responders: &[FunctionalResponder],
            _timeout: Duration,
        ) -> Result<Vec<FunctionalReply>, CoreError> {
            self.sent.push(payload.to_vec());
            Ok(std::mem::take(&mut self.functional))
        }
    }

    fn did_reply(data: &[u8]) -> Vec<u8> {
        let mut reply = vec![0x62, 0xF1, 0x90];
        reply.extend_from_slice(data);
        reply
    }

    fn obd_reply() -> Vec<u8> {
        let mut reply = vec![0x49, 0x02, 0x01];
        reply.extend_from_slice(VIN.as_bytes());
        reply
    }

    fn link_with(reply: Vec<u8>) -> ScriptedLink {
        ScriptedLink {
            replies: VecDeque::from([reply]),
            ..ScriptedLink::default()
        }
    }

    #[test]
    fn the_did_read_returns_the_vin_and_sends_the_vin_did() {
        let mut link = link_with(did_reply(VIN.as_bytes()));
        assert_eq!(read_vin_did(&mut link, Timing::default()).unwrap(), VIN);
        assert_eq!(link.sent, vec![vec![0x22, 0xF1, 0x90]]);
    }

    #[test]
    fn the_did_read_refuses_a_reply_that_is_not_a_vin() {
        let mut link = link_with(did_reply(b"NOT A VIN"));
        assert!(matches!(
            read_vin_did(&mut link, Timing::default()),
            Err(CoreError::Protocol { .. })
        ));
        // The unchecked form hands the bytes to the caller, which words the refusal.
        let mut link = link_with(did_reply(b"NOT A VIN"));
        assert_eq!(
            read_vin_did_data(&mut link, Timing::default()).unwrap(),
            b"NOT A VIN"
        );
    }

    #[test]
    fn the_obd_read_returns_the_vin_and_sends_mode_09_pid_02() {
        let mut link = link_with(obd_reply());
        assert_eq!(read_vin_obd(&mut link, Timing::default()).unwrap(), VIN);
        assert_eq!(link.sent, vec![vec![0x09, 0x02]]);
    }

    #[test]
    fn the_obd_read_refuses_a_reply_that_is_not_a_vin() {
        let mut reply = vec![0x49, 0x02, 0x01];
        reply.extend_from_slice(b"1HGCM82633A00435!");
        let mut link = link_with(reply);
        assert!(matches!(
            read_vin_obd(&mut link, Timing::default()),
            Err(CoreError::Protocol { .. })
        ));
    }

    #[test]
    fn the_functional_read_returns_the_vin_of_each_ecu() {
        let mut link = ScriptedLink {
            functional: vec![FunctionalReply {
                id: 0x7E8,
                payload: Ok(obd_reply()),
            }],
            ..ScriptedLink::default()
        };
        let results = read_vin_functional(&mut link, CanIdWidth::Bits11, Timing::default())
            .expect("functional");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, 0x7E8);
        assert_eq!(results[0].vin.as_deref().unwrap(), VIN);
        assert_eq!(link.sent, vec![vec![0x09, 0x02]]);
    }

    #[test]
    fn the_functional_read_refuses_a_reply_that_is_not_a_vin() {
        let mut link = ScriptedLink {
            functional: vec![FunctionalReply {
                id: 0x7E8,
                payload: Ok(vec![0x49, 0x02, 0x01, b'X']),
            }],
            ..ScriptedLink::default()
        };
        let results = read_vin_functional(&mut link, CanIdWidth::Bits11, Timing::default())
            .expect("functional");
        assert!(matches!(results[0].vin, Err(CoreError::Protocol { .. })));
    }

    /// An adapter-framed ISO 15765 transport that records what it is sent.
    struct FramedTransport {
        capabilities: Capabilities,
        sent: Vec<Vec<u8>>,
        inbox: VecDeque<Frame>,
    }

    impl FramedTransport {
        fn new(reply: &[u8]) -> Self {
            let mut message = 0x7E8_u32.to_be_bytes().to_vec();
            message.extend_from_slice(reply);
            Self {
                capabilities: Capabilities {
                    buses: vec![BusCapability {
                        kind: BusKind::IsoTp,
                        framing: Framing::AdapterFramed,
                        bitrates: BitRates::Fixed(&[500_000]),
                    }],
                    ..Capabilities::default()
                },
                sent: Vec::new(),
                inbox: VecDeque::from([Frame {
                    timestamp_ms: 0,
                    bytes: message,
                    echo: false,
                    error_indication: false,
                    buffer_overflow: false,
                    padding_error: false,
                }]),
            }
        }
    }

    impl Transport for FramedTransport {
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

    fn bus() -> Bus {
        Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id: 0x7E8,
                transmit_id: 0x7E0,
                extended: None,
            },
        }
    }

    #[test]
    fn the_adapter_framed_did_read_sends_the_id_in_front() {
        let mut transport = FramedTransport::new(&did_reply(VIN.as_bytes()));
        let data = read_vin_did_data_adapter_framed(&mut transport, &bus(), Timing::default())
            .expect("read");
        assert_eq!(vin_from_reply(&data).unwrap(), VIN);
        assert_eq!(
            transport.sent,
            vec![vec![0x00, 0x00, 0x07, 0xE0, 0x22, 0xF1, 0x90]]
        );
    }

    #[test]
    fn the_adapter_framed_obd_read_sends_the_id_in_front() {
        let mut transport = FramedTransport::new(&obd_reply());
        let vin =
            read_vin_obd_adapter_framed(&mut transport, &bus(), Timing::default()).expect("read");
        assert_eq!(vin, VIN);
        assert_eq!(
            transport.sent,
            vec![vec![0x00, 0x00, 0x07, 0xE0, 0x09, 0x02]]
        );
    }

    #[test]
    fn the_adapter_framed_reads_refuse_a_transport_that_leaves_the_framing_to_the_host() {
        let mut transport = FramedTransport::new(&obd_reply());
        transport.capabilities.buses[0].framing = Framing::RawFrames;
        assert!(matches!(
            read_vin_obd_adapter_framed(&mut transport, &bus(), Timing::default()),
            Err(CoreError::Unsupported { .. })
        ));
        assert!(transport.sent.is_empty());
    }

    #[test]
    fn the_adapter_framed_functional_read_is_unsupported_and_names_the_limit() {
        match read_vin_functional_adapter_framed() {
            Err(CoreError::Unsupported { capability }) => {
                assert!(capability.contains("one logical channel carries one reply ID"));
            }
            other => panic!("expected Unsupported, got {other:?}"),
        }
    }
}
