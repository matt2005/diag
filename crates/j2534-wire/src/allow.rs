// SPDX-License-Identifier: GPL-3.0-only
//! The allow-list for a transmitted message, checked before anything is encoded.
//!
//! The adapter is not trusted to refuse for us. [`check_transmit`] accepts one
//! shape only: a read-only diagnostic request on an ISO 15765 channel. Service
//! `0x22` goes to a physical request ID only, so a DID read is never broadcast.
//! OBD modes 01 and 09 go to a physical request ID or the functional OBD ID.
//! Everything else, which includes every write, clear, reset, session and security
//! service, is refused with a
//! [`TransmitRefusal`]. [`crate::protobuf::Request::encode`] and
//! [`crate::protobuf::Request::decode`] both call it for a `Queue`, so a request
//! outside the list can be neither built nor accepted by a scripted peer.
//!
//! `Message.data` of an ISO 15765 message is the 4-byte big-endian CAN ID, then
//! the diagnostic payload (J2534-1 05.00, ISO 15765 message structure).
//!
//! | service | payload                    | meaning                                 |
//! |---------|----------------------------|-----------------------------------------|
//! | `0x22`  | 3 bytes: service, DID (2)  | ReadDataByIdentifier, physical only     |
//! | `0x01`  | 2 bytes: service, PID (1)  | OBD mode 01, current data, physical or functional |
//! | `0x09`  | 2 bytes: service, PID (1)  | OBD mode 09, physical or functional     |
//!
//! | IDs     | 11-bit                     | 29-bit (`CAN_29BIT_ID` set)          |
//! |---------|----------------------------|--------------------------------------|
//! | physical | `0x7E0` to `0x7E7`        | `0x18DA??F1`                         |
//! | functional | `0x7DF`                 | `0x18DB33F1`                         |
//!
//! The 11-bit and 29-bit sets are told apart by the `CAN_29BIT_ID` transmit flag,
//! so an ID of the wrong width for its flag is refused. `ISO15765_ADDR_TYPE` is
//! refused because extended addressing puts a target address ahead of the
//! service byte, which would let the service check be read the wrong way.

use crate::protobuf::Message;
use crate::protocol::Protocol;

/// `Message.protocol` and `LogicalConnect.protocol` of an ISO 15765 channel. The firmware
/// refuses any other value (`logical_connect` and `submit_tx`).
pub const PROTOCOL_ISO15765: u32 = Protocol::Iso15765.j2534_id();
/// Transmit flag `ISO15765_FRAME_PAD` (`J2534_PAD` in `main/j2534.h`).
pub const TX_FRAME_PAD: u32 = 0x40;
/// Transmit flag `CAN_29BIT_ID` (`J2534_29BIT` in `main/j2534.h`).
pub const TX_CAN_29BIT_ID: u32 = 0x100;

/// ReadDataByIdentifier (ISO 14229-1).
pub const SERVICE_READ_DATA_BY_IDENTIFIER: u8 = 0x22;
/// OBD mode 01, request current powertrain data (SAE J1979).
pub const SERVICE_OBD_CURRENT_DATA: u8 = 0x01;
/// OBD mode 09, request vehicle information (SAE J1979).
pub const SERVICE_OBD_VEHICLE_INFO: u8 = 0x09;

/// The functional OBD request ID on 11 bits.
pub const FUNCTIONAL_ID_11: u32 = 0x7DF;
/// The functional OBD request ID on 29 bits.
pub const FUNCTIONAL_ID_29: u32 = 0x18DB_33F1;

/// Why a message was refused. The wording is in [`TransmitRefusal::message`] and
/// nowhere else, so the message catalogue can move it in one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransmitRefusal {
    /// The message is not on an ISO 15765 channel.
    Protocol,
    /// A transmit flag other than `ISO15765_FRAME_PAD` and `CAN_29BIT_ID`.
    Flags,
    /// Fewer than the 4 bytes of the CAN ID.
    NoId,
    /// The CAN ID is not a physical request ID or the functional OBD ID, or is
    /// of the wrong width for the `CAN_29BIT_ID` flag.
    Id,
    /// The first payload byte is not `0x22`, `0x01` or `0x09`, or there is no payload.
    Service,
    /// Service `0x22` to a functional ID. A DID read must be physical.
    ReadNotPhysical,
    /// The payload length does not fit its service.
    Length,
}

impl TransmitRefusal {
    /// The sentence a caller shows. English only, until the catalogue takes it.
    pub fn message(self) -> &'static str {
        match self {
            TransmitRefusal::Protocol => "Only ISO 15765 messages may be sent.",
            TransmitRefusal::Flags => "The message has transmit flags that are not allowed.",
            TransmitRefusal::NoId => "The message has no CAN ID.",
            TransmitRefusal::Id => {
                "The CAN ID is not a physical request ID or the functional OBD ID."
            }
            TransmitRefusal::Service => {
                "Only read requests (service 0x22, or OBD mode 0x01 or 0x09) may be sent."
            }
            TransmitRefusal::ReadNotPhysical => {
                "A data identifier read (service 0x22) must be sent to a physical request ID, not the functional OBD ID."
            }
            TransmitRefusal::Length => "The request has the wrong length for its service.",
        }
    }
}

impl std::fmt::Display for TransmitRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// How an allowed request ID addresses the bus.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Addressing {
    Physical,
    Functional,
}

/// The kind of `id` if it is an allowed request ID, on 29 bits when `extended` is set.
fn classify_id(id: u32, extended: bool) -> Option<Addressing> {
    if extended {
        // 0x18DA, any target, tester address F1; or the functional request.
        if id >> 16 == 0x18DA && id & 0xFF == 0xF1 {
            Some(Addressing::Physical)
        } else if id == FUNCTIONAL_ID_29 {
            Some(Addressing::Functional)
        } else {
            None
        }
    } else if (0x7E0..=0x7E7).contains(&id) {
        Some(Addressing::Physical)
    } else if id == FUNCTIONAL_ID_11 {
        Some(Addressing::Functional)
    } else {
        None
    }
}

/// Accepts `message` only if it is one of the read-only requests, to an allowed ID.
/// Nothing is encoded or sent by this call.
pub fn check_transmit(message: &Message) -> Result<(), TransmitRefusal> {
    if message.protocol != PROTOCOL_ISO15765 {
        return Err(TransmitRefusal::Protocol);
    }
    if message.tx_flags & !(TX_FRAME_PAD | TX_CAN_29BIT_ID) != 0 {
        return Err(TransmitRefusal::Flags);
    }
    let (id, payload) = match message.data.split_first_chunk::<4>() {
        Some((id, payload)) => (u32::from_be_bytes(*id), payload),
        None => return Err(TransmitRefusal::NoId),
    };
    let Some(addressing) = classify_id(id, message.tx_flags & TX_CAN_29BIT_ID != 0) else {
        return Err(TransmitRefusal::Id);
    };
    let expected = match payload.first() {
        // A DID read is never broadcast.
        Some(&SERVICE_READ_DATA_BY_IDENTIFIER) if addressing == Addressing::Functional => {
            return Err(TransmitRefusal::ReadNotPhysical);
        }
        Some(&SERVICE_READ_DATA_BY_IDENTIFIER) => 3,
        Some(&SERVICE_OBD_CURRENT_DATA | &SERVICE_OBD_VEHICLE_INFO) => 2,
        _ => return Err(TransmitRefusal::Service),
    };
    if payload.len() != expected {
        return Err(TransmitRefusal::Length);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(flags: u32, id: u32, payload: &[u8]) -> Message {
        let mut data = id.to_be_bytes().to_vec();
        data.extend_from_slice(payload);
        Message {
            protocol: PROTOCOL_ISO15765,
            tx_flags: flags,
            data,
            ..Message::default()
        }
    }

    #[test]
    fn the_read_requests_pass_to_their_allowed_ids() {
        for id in 0x7E0..=0x7E7u32 {
            for flags in [0, TX_FRAME_PAD] {
                assert_eq!(
                    check_transmit(&message(flags, id, &[0x22, 0xF1, 0x90])),
                    Ok(())
                );
                assert_eq!(check_transmit(&message(flags, id, &[0x09, 0x02])), Ok(()));
                assert_eq!(check_transmit(&message(flags, id, &[0x01, 0x0C])), Ok(()));
            }
        }
        for flags in [0, TX_FRAME_PAD] {
            for payload in [&[0x09, 0x02][..], &[0x01, 0x0C]] {
                assert_eq!(
                    check_transmit(&message(flags, FUNCTIONAL_ID_11, payload)),
                    Ok(())
                );
            }
        }
        for target in [0x00u32, 0x10, 0x7E, 0xFF] {
            let id = 0x18DA_0000 | target << 8 | 0xF1;
            let flags = TX_CAN_29BIT_ID | TX_FRAME_PAD;
            assert_eq!(
                check_transmit(&message(flags, id, &[0x22, 0xF1, 0x90])),
                Ok(())
            );
            assert_eq!(check_transmit(&message(flags, id, &[0x09, 0x02])), Ok(()));
            assert_eq!(check_transmit(&message(flags, id, &[0x01, 0x0C])), Ok(()));
        }
        let flags = TX_CAN_29BIT_ID;
        for payload in [&[0x09, 0x02][..], &[0x01, 0x0C]] {
            assert_eq!(
                check_transmit(&message(flags, FUNCTIONAL_ID_29, payload)),
                Ok(())
            );
        }
    }

    #[test]
    fn a_did_read_to_a_functional_id_is_refused() {
        // Whatever the DID, the flags or the length: it must be physical.
        for (flags, id) in [
            (0, FUNCTIONAL_ID_11),
            (TX_FRAME_PAD, FUNCTIONAL_ID_11),
            (TX_CAN_29BIT_ID, FUNCTIONAL_ID_29),
            (TX_CAN_29BIT_ID | TX_FRAME_PAD, FUNCTIONAL_ID_29),
        ] {
            for payload in [
                &[0x22, 0xF1, 0x90][..],
                &[0x22, 0x00, 0x00],
                &[0x22],
                &[0x22; 5],
            ] {
                assert_eq!(
                    check_transmit(&message(flags, id, payload)),
                    Err(TransmitRefusal::ReadNotPhysical),
                    "{id:#x} {payload:02x?}"
                );
            }
        }
        // A functional ID of the wrong width is still an ID refusal.
        assert_eq!(
            check_transmit(&message(
                TX_CAN_29BIT_ID,
                FUNCTIONAL_ID_11,
                &[0x22, 0xF1, 0x90]
            )),
            Err(TransmitRefusal::Id)
        );
    }

    #[test]
    fn any_other_id_is_refused() {
        let read = [0x22, 0xF1, 0x90];
        for id in [0u32, 0x7DE, 0x7E8, 0x7EF, 0x7FF, 0x700] {
            assert_eq!(
                check_transmit(&message(0, id, &read)),
                Err(TransmitRefusal::Id)
            );
        }
        // 29-bit: wrong prefix, wrong tester address, and the functional ID's
        // neighbours.
        for id in [
            0x18DA_10F2u32,
            0x18DA_1000,
            0x18DB_10F1,
            0x18DB_33F2,
            0x18DB_32F1,
            0x19DA_10F1,
            0x00DA_10F1,
            0x1CDA_10F1,
        ] {
            assert_eq!(
                check_transmit(&message(TX_CAN_29BIT_ID, id, &read)),
                Err(TransmitRefusal::Id),
                "{id:#x}"
            );
        }
        // An ID of the wrong width for its flag, in both directions.
        assert_eq!(
            check_transmit(&message(0, 0x18DA_10F1, &read)),
            Err(TransmitRefusal::Id)
        );
        assert_eq!(
            check_transmit(&message(0, FUNCTIONAL_ID_29, &read)),
            Err(TransmitRefusal::Id)
        );
        assert_eq!(
            check_transmit(&message(TX_CAN_29BIT_ID, 0x7E0, &read)),
            Err(TransmitRefusal::Id)
        );
        assert_eq!(
            check_transmit(&message(TX_CAN_29BIT_ID, FUNCTIONAL_ID_11, &read)),
            Err(TransmitRefusal::Id)
        );
    }

    #[test]
    fn every_other_service_is_refused() {
        // Every first byte but the two read services, on an allowed ID, with a
        // payload of each length from 1 to 8.
        for service in 0..=255u8 {
            if matches!(service, 0x22 | 0x01 | 0x09) {
                continue;
            }
            for len in 1..=8usize {
                let mut payload = vec![0u8; len];
                payload[0] = service;
                assert_eq!(
                    check_transmit(&message(0, 0x7E0, &payload)),
                    Err(TransmitRefusal::Service),
                    "service {service:#04x} length {len}"
                );
            }
        }
        // The services a write path would use, named for the reader.
        for service in [
            0x10u8, 0x11, 0x14, 0x27, 0x2E, 0x2F, 0x31, 0x34, 0x36, 0x37, 0x3E, 0x04,
        ] {
            assert_eq!(
                check_transmit(&message(0, 0x7E0, &[service, 0x01, 0x02])),
                Err(TransmitRefusal::Service)
            );
        }
        // No payload at all.
        assert_eq!(
            check_transmit(&message(0, 0x7E0, &[])),
            Err(TransmitRefusal::Service)
        );
    }

    #[test]
    fn the_wrong_length_for_a_service_is_refused() {
        for len in 1..=10usize {
            let mut uds = vec![0u8; len];
            uds[0] = 0x22;
            let uds_result = check_transmit(&message(0, 0x7E0, &uds));
            assert_eq!(uds_result.is_ok(), len == 3, "0x22 length {len}");
            if len != 3 {
                assert_eq!(uds_result, Err(TransmitRefusal::Length));
            }
            for service in [0x01u8, 0x09] {
                let mut obd = vec![0u8; len];
                obd[0] = service;
                let obd_result = check_transmit(&message(0, 0x7E0, &obd));
                assert_eq!(obd_result.is_ok(), len == 2, "{service:#04x} length {len}");
                if len != 2 {
                    assert_eq!(obd_result, Err(TransmitRefusal::Length));
                }
            }
        }
    }

    #[test]
    fn protocol_flags_and_missing_id_are_refused() {
        let mut raw_can = message(0, 0x7E0, &[0x22, 0xF1, 0x90]);
        raw_can.protocol = 5;
        assert_eq!(check_transmit(&raw_can), Err(TransmitRefusal::Protocol));
        raw_can.protocol = 0;
        assert_eq!(check_transmit(&raw_can), Err(TransmitRefusal::Protocol));
        // ISO15765_ADDR_TYPE (0x80) and every other undefined flag bit.
        for bit in (0..32).map(|b| 1u32 << b) {
            if bit == TX_FRAME_PAD || bit == TX_CAN_29BIT_ID {
                continue;
            }
            assert_eq!(
                check_transmit(&message(bit, 0x7E0, &[0x22, 0xF1, 0x90])),
                Err(TransmitRefusal::Flags),
                "flag {bit:#x}"
            );
        }
        for len in 0..4 {
            let short = Message {
                protocol: PROTOCOL_ISO15765,
                data: vec![0x07; len],
                ..Message::default()
            };
            assert_eq!(check_transmit(&short), Err(TransmitRefusal::NoId));
        }
    }

    #[test]
    fn the_wording_is_in_one_place() {
        let all = [
            TransmitRefusal::Protocol,
            TransmitRefusal::Flags,
            TransmitRefusal::NoId,
            TransmitRefusal::Id,
            TransmitRefusal::Service,
            TransmitRefusal::ReadNotPhysical,
            TransmitRefusal::Length,
        ];
        for refusal in all {
            assert!(!refusal.message().is_empty());
            assert_eq!(refusal.to_string(), refusal.message());
        }
        let mut sentences: Vec<&str> = all.iter().map(|r| r.message()).collect();
        sentences.sort_unstable();
        sentences.dedup();
        assert_eq!(sentences.len(), all.len());
        assert_eq!(
            TransmitRefusal::Service.message(),
            "Only read requests (service 0x22, or OBD mode 0x01 or 0x09) may be sent."
        );
        assert_eq!(
            TransmitRefusal::ReadNotPhysical.message(),
            "A data identifier read (service 0x22) must be sent to a physical request ID, not the functional OBD ID."
        );
    }
}
