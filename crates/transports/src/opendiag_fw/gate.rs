// SPDX-License-Identifier: GPL-3.0-only
//! The identity gate for the J2534 commands (D3), shared by every frontend.
//!
//! [`IdentifiedTransport::admit`] is the only way to build the type, and every J2534 command
//! takes it, so the gate runs once in the opener and no command can reach a connect, a bus or
//! the pin 16 read without it. It lives here, beside [`Identification`], so a host with no
//! driver (Android, over the wire link) admits a transport through the same code as the desktop
//! and the CLI.

use std::fmt;

use super::{Identification, Unidentified, profile_wire_text};
use crate::j2534::Version;

/// Why the gate refused: the identity check's reason and the version strings as the driver
/// returned them. [`fmt::Display`] is the refusal text every frontend shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityRefusal {
    pub reason: Unidentified,
    pub version: Version,
}

impl fmt::Display for IdentityRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "refused: the driver did not identify an OpenDIAG adapter ({reason}). \
             It reported firmware {:?}, DLL {:?}, API {:?}. Only the OpenDIAG driver with \
             OpenDIAG firmware at protobuf wire {} gets the OpenDIAG \
             profile, so voltage, scan and read-did are refused before any bus connect or pin \
             read.",
            self.version.firmware,
            self.version.dll,
            self.version.api,
            profile_wire_text(),
            reason = self.reason,
        )
    }
}

impl std::error::Error for IdentityRefusal {}

/// The identity gate for the J2534 commands (D3). An identified OpenDIAG firmware passes.
/// Anything else is refused with the reason the identity check gave, and the version strings
/// as the driver returned them.
///
/// The decision is the identity result itself, not the capability set and not a match on any
/// text: the empty set alone would let `voltage` through, because a pin 16 read needs no
/// declared bus. D3 applies the empty set to `voltage` too.
pub fn require_identified(identification: &Identification) -> Result<(), IdentityRefusal> {
    let Err(reason) = &identification.identity else {
        return Ok(());
    };
    Err(IdentityRefusal {
        reason: *reason,
        version: identification.version.clone(),
    })
}

/// A transport whose driver passed the identity gate (D3). The only way to build one is
/// [`Self::admit`], which runs [`require_identified`]: the extra private field keeps a struct
/// literal out of reach of every other module and crate, while `transport` stays readable for
/// the commands that run on it.
// A private field rather than `#[non_exhaustive]`: the attribute binds other crates only, and the
// literal must be out of reach of the rest of this crate too.
#[allow(clippy::manual_non_exhaustive)]
pub struct IdentifiedTransport<T> {
    pub transport: T,
    _admitted: (),
}

impl<T> IdentifiedTransport<T> {
    /// Refuses an unidentified driver with the identity check's reason. Nothing has been sent
    /// to the transport yet, and a refused transport is dropped, never handed on.
    pub fn admit(transport: T, identification: &Identification) -> Result<Self, IdentityRefusal> {
        require_identified(identification)?;
        Ok(Self {
            transport,
            _admitted: (),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::OpenDiagIdentity;
    use super::*;
    use crate::j2534::testing::FakeApi;
    use crate::j2534::{J2534Transport, opendiag_capabilities};

    fn version(firmware: &str, dll: &str) -> Version {
        Version {
            firmware: firmware.to_string(),
            dll: dll.to_string(),
            api: "05.00".to_string(),
        }
    }

    fn identified() -> Identification {
        Identification {
            version: version(
                "OpenDIAG host-test; protobuf wire 4; J2534 05.00 subset",
                "OpenDIAG v1.0.5",
            ),
            identity: Ok(OpenDiagIdentity {
                firmware: "host-test".to_string(),
                wire: 4,
                dll: "v1.0.5".to_string(),
            }),
        }
    }

    fn mock_peer() -> Identification {
        Identification {
            version: version("OpenDIAG deterministic test peer", "OpenDIAG v1.0.5"),
            identity: Err(Unidentified::NoWireRevision),
        }
    }

    /// SIMULATED (constructed identity results). The full refusal text for the driver's mock
    /// peer: the identity check's reason and the strings as read. The same text the commands
    /// crate pinned before the gate moved here.
    #[test]
    fn the_refusal_names_the_reason_and_the_version_strings() {
        assert_eq!(
            require_identified(&mock_peer()).unwrap_err().to_string(),
            "refused: the driver did not identify an OpenDIAG adapter (the firmware \
             reports no protobuf wire revision). It reported firmware \"OpenDIAG \
             deterministic test peer\", DLL \"OpenDIAG v1.0.5\", API \"05.00\". Only the \
             OpenDIAG driver with OpenDIAG firmware at protobuf wire 4 gets the OpenDIAG \
             profile, so voltage, scan and read-did are refused before any bus connect \
             or pin read."
        );
        assert_eq!(require_identified(&identified()), Ok(()));
    }

    /// SIMULATED (in-memory fake API). An unidentified driver is refused by `admit`, which
    /// hands back the identity check's reason; the refused transport is dropped.
    #[test]
    fn admit_refuses_an_unidentified_transport_before_any_bus_call() {
        let transport = J2534Transport::open(FakeApi::default(), "").expect("open");

        let refused = IdentifiedTransport::admit(transport, &mock_peer());

        assert_eq!(
            refused.err().map(|refusal| refusal.reason),
            Some(Unidentified::NoWireRevision)
        );
    }

    /// SIMULATED (in-memory fake API). An identified driver is admitted with its transport,
    /// and admitting connects nothing.
    #[test]
    fn admit_passes_an_identified_transport_and_connects_nothing() {
        let mut transport = J2534Transport::open(FakeApi::default(), "").expect("open");
        transport
            .declare(opendiag_capabilities())
            .expect("declare before any bus is connected");

        let admitted = IdentifiedTransport::admit(transport, &identified()).expect("identified");

        assert!(admitted.transport.api().hardware_calls().is_empty());
    }
}
