// SPDX-License-Identifier: GPL-3.0-only
//! The OpenDIAG adapter through its own J2534 driver (Phase 10, D2).
//!
//! The USB CDC link lives inside the driver, so this module adds no transport of
//! its own. It wraps [`J2534Transport`] and decides which capabilities that
//! transport declares. The OpenDIAG profile ([`opendiag_capabilities`]) is
//! declared only when the driver's version strings identify OpenDIAG firmware at
//! the pinned wire revision ([`identify`], [`PROFILE_WIRE_REVISIONS`]). Any other
//! driver keeps the empty set, so every bus is refused before connect (AD-7, D3).
//! That fails closed: a third-party driver, or an OpenDIAG build this crate has
//! not been checked against, gets refusals rather than a profile it may not honour.

mod identity;

pub use identity::{
    API_VERSION, OpenDiagIdentity, PROFILE_WIRE_REVISIONS, Unidentified, identify,
    profile_wire_text,
};

use opencardev_core::{Capabilities, CoreError};

use crate::j2534::{Api, J2534Transport, Version, opendiag_capabilities};

/// What the version read found, kept so a frontend can report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identification {
    /// The three strings as the driver returned them.
    pub version: Version,
    /// The parsed identity, or why the strings did not identify OpenDIAG firmware.
    pub identity: Result<OpenDiagIdentity, Unidentified>,
}

impl Identification {
    /// True when the OpenDIAG profile was declared.
    pub fn is_identified(&self) -> bool {
        self.identity.is_ok()
    }
}

/// The capabilities an identity earns: the OpenDIAG profile when identified, the
/// empty set otherwise (AD-7). There is no partial profile for a near match.
pub fn capabilities_for(identity: &Result<OpenDiagIdentity, Unidentified>) -> Capabilities {
    match identity {
        Ok(_) => opendiag_capabilities(),
        Err(_) => Capabilities::most_restrictive(),
    }
}

/// Opens the device named `device_name`, reads its version, and declares the
/// capabilities the version earns.
///
/// The device is opened with the empty set, so no bus can be connected before the
/// identity is decided. A failed version read is returned as an error, and the
/// transport is dropped, which closes the device.
pub fn open<A: Api>(
    api: A,
    device_name: &str,
) -> Result<(J2534Transport<A>, Identification), CoreError> {
    // `J2534Transport::open` always starts with the empty set.
    let mut transport = J2534Transport::open(api, device_name)?;
    let identification = identify_and_declare(&mut transport)?;
    Ok((transport, identification))
}

/// Reads the version of an open transport and declares the capabilities it earns.
///
/// With no bus connected, the call always leaves the set the read earns: the
/// profile for an identified firmware, the empty set for anything else. A read that
/// fails is inconclusive, so it also leaves the empty set, and the read's error is
/// returned. A second call therefore never leaves an earlier profile in place.
///
/// While a bus is connected the call is refused before the version is read, and
/// the set is not changed: the open channel was checked against the current set
/// (see `J2534Transport::declare`). Disconnect, then identify again. The version
/// read itself touches no bus.
pub fn identify_and_declare<A: Api>(
    transport: &mut J2534Transport<A>,
) -> Result<Identification, CoreError> {
    transport.refuse_declare_while_connected()?;
    let version = match transport.read_version() {
        Ok(version) => version,
        Err(error) => {
            // Fail closed. No bus is connected (checked above, and a version read
            // opens none), so this declare is not refused.
            transport.declare(Capabilities::most_restrictive())?;
            return Err(error);
        }
    };
    let identity = identify(&version);
    transport.declare(capabilities_for(&identity))?;
    Ok(Identification { version, identity })
}

#[cfg(test)]
mod tests {
    use opencardev_core::{Bus, CanIdWidth, Transport, TransportReason};

    use super::*;
    use crate::j2534::testing::{Call, FakeApi};

    fn api_reporting(firmware: &str, dll: &str) -> FakeApi {
        let mut api = FakeApi::default();
        api.version = Some(Version {
            firmware: firmware.to_string(),
            dll: dll.to_string(),
            api: "05.00".to_string(),
        });
        api
    }

    fn raw_can() -> Bus {
        Bus::RawCan {
            id_width: CanIdWidth::Bits11,
            bitrate_bps: 500_000,
        }
    }

    /// SIMULATED: in-memory fake API serving the firmware-peer text. The full
    /// profile is declared and a raw CAN connect reaches the fake.
    #[test]
    fn an_identified_firmware_gets_the_opendiag_profile() {
        let api = api_reporting(
            "OpenDIAG host-test; protobuf wire 3; J2534 05.00 subset",
            "OpenDIAG v1.0.5",
        );
        let (mut transport, identification) = open(api, "").expect("open");

        assert!(identification.is_identified());
        assert_eq!(transport.capabilities(), &opendiag_capabilities());
        transport.connect(&raw_can()).expect("connect");
    }

    /// SIMULATED: in-memory fake API serving the mock-peer text. The empty set is
    /// declared, and a raw CAN connect is refused with nothing sent to the fake.
    #[test]
    fn an_unidentified_driver_gets_the_empty_set_and_reaches_no_bus() {
        let api = api_reporting("OpenDIAG deterministic test peer", "OpenDIAG v1.0.5");
        let (mut transport, identification) = open(api, "").expect("open");

        assert_eq!(identification.identity, Err(Unidentified::NoWireRevision));
        assert_eq!(transport.capabilities(), &Capabilities::most_restrictive());
        assert!(matches!(
            transport.connect(&raw_can()),
            Err(CoreError::Unsupported { .. })
        ));
        assert!(transport.api().hardware_calls().is_empty());
    }

    /// SIMULATED: the fake's default strings name no adapter, as a third-party
    /// driver would, so they earn the empty set. The strings are reported as read.
    #[test]
    fn the_default_fake_strings_are_unidentified() {
        let (transport, identification) = open(FakeApi::default(), "").expect("open");

        assert_eq!(
            identification.identity,
            Err(Unidentified::DriverNotOpenDiag)
        );
        assert_eq!(identification.version.firmware, "fw");
        assert_eq!(transport.capabilities(), &Capabilities::most_restrictive());
    }

    /// SIMULATED: in-memory fake API. Re-identifying while a bus is connected is
    /// refused, and the connected bus keeps the profile it was checked against.
    #[test]
    fn identify_and_declare_is_refused_while_connected() {
        let api = api_reporting(
            "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset",
            "OpenDIAG v1.0.5",
        );
        let (mut transport, _) = open(api, "").expect("open");
        transport.connect(&raw_can()).expect("connect");

        assert_eq!(
            identify_and_declare(&mut transport),
            Err(CoreError::Unsupported {
                capability: "a capability change while a bus is connected",
            })
        );
        assert_eq!(transport.capabilities(), &opendiag_capabilities());
    }

    /// SIMULATED: in-memory fake API. While connected, a second read that would no
    /// longer identify the firmware is refused before the version is read, and the
    /// connected bus keeps its profile. The failing read hook proves the read is
    /// not reached: a read would return the adapter error instead.
    #[test]
    fn identify_and_declare_while_connected_refuses_before_reading() {
        let api = api_reporting(
            "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset",
            "OpenDIAG v1.0.5",
        );
        let (mut transport, _) = open(api, "").expect("open");
        transport.connect(&raw_can()).expect("connect");
        let refused = Err(CoreError::Unsupported {
            capability: "a capability change while a bus is connected",
        });

        transport.api_mut().version = Some(Version {
            firmware: "OpenDIAG v1.1.0; protobuf wire 5; J2534 05.00 subset".to_string(),
            dll: "OpenDIAG v1.1.0".to_string(),
            api: "05.00".to_string(),
        });
        assert_eq!(identify_and_declare(&mut transport), refused);
        assert_eq!(transport.capabilities(), &opendiag_capabilities());

        transport.api_mut().fail_read_version = Some(0x07); // ERR_FAILED
        assert_eq!(identify_and_declare(&mut transport), refused);
        assert_eq!(transport.capabilities(), &opendiag_capabilities());
    }

    /// SIMULATED: in-memory fake API with a failing version read. A profile
    /// declared by an earlier good read is withdrawn when a later read fails, and
    /// the read's error is returned. Checked for a plain driver failure and for a
    /// lost device.
    #[test]
    fn a_later_failed_read_withdraws_the_profile() {
        // ERR_FAILED (0x07) and ERR_DEVICE_NOT_CONNECTED (0x08), SAE J2534-1 §7.3.
        for status in [0x07, 0x08] {
            let api = api_reporting(
                "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset",
                "OpenDIAG v1.0.5",
            );
            let (mut transport, _) = open(api, "").expect("open");
            assert_eq!(transport.capabilities(), &opendiag_capabilities());

            transport.api_mut().fail_read_version = Some(status);
            let result = identify_and_declare(&mut transport);

            let returned = match status {
                0x08 => matches!(
                    result,
                    Err(CoreError::Transport {
                        reason: TransportReason::Disconnected
                    })
                ),
                _ => matches!(result, Err(CoreError::Adapter { code: 0x07, .. })),
            };
            assert!(returned, "status {status:#04x}: {result:?}");
            assert_eq!(transport.capabilities(), &Capabilities::most_restrictive());
            assert!(matches!(
                transport.connect(&raw_can()),
                Err(CoreError::Unsupported { .. })
            ));
            assert!(transport.api().hardware_calls().is_empty());
        }
    }

    /// SIMULATED: the profile is not sticky. A second read that no longer
    /// identifies the firmware withdraws it.
    #[test]
    fn a_later_unidentified_read_withdraws_the_profile() {
        let api = api_reporting(
            "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset",
            "OpenDIAG v1.0.5",
        );
        let (mut transport, _) = open(api, "").expect("open");
        assert_eq!(transport.capabilities(), &opendiag_capabilities());

        transport.api_mut().version = Some(Version {
            firmware: "OpenDIAG v1.1.0; protobuf wire 5; J2534 05.00 subset".to_string(),
            dll: "OpenDIAG v1.1.0".to_string(),
            api: "05.00".to_string(),
        });
        let identification = identify_and_declare(&mut transport).expect("identify");

        assert_eq!(
            identification.identity,
            Err(Unidentified::WireRevision { found: 5 })
        );
        assert_eq!(transport.capabilities(), &Capabilities::most_restrictive());
    }

    /// SIMULATED: a revision 4 firmware (the batched read) gets the same profile as revision 3,
    /// because it changes no bus, pin or voltage behaviour.
    #[test]
    fn a_wire_4_firmware_gets_the_opendiag_profile() {
        let api = api_reporting(
            "OpenDIAG v1.1.0; protobuf wire 4; J2534 05.00 subset",
            "OpenDIAG v1.1.0",
        );
        let (transport, identification) = open(api, "").expect("open");
        assert_eq!(identification.identity.expect("identified").wire, 4);
        assert_eq!(transport.capabilities(), &opendiag_capabilities());
    }

    /// SIMULATED: the device is opened once, with the `J2534-1:` designation, and
    /// the identity path makes no other recorded call: no connect, filter, message
    /// or pin read. The fake does not record version reads.
    #[test]
    fn open_makes_no_bus_call() {
        let api = api_reporting(
            "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset",
            "OpenDIAG v1.0.5",
        );
        let (transport, _) = open(api, "").expect("open");

        assert_eq!(
            transport.api().calls,
            vec![Call::Open("J2534-1:".to_string())]
        );
    }
}
