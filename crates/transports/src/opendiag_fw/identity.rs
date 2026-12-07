// SPDX-License-Identifier: GPL-3.0-only
//! Who is behind the driver: the parse of the PassThruReadVersion strings.
//!
//! The OpenDIAG firmware answers the version request with
//! `"OpenDIAG <tag>; protobuf wire <n>; J2534 05.00 subset"` (`main/j2534.c:2039`,
//! `<tag>` is the ESP-IDF `PROJECT_VER`, from `git describe`). The OpenDIAG driver
//! fills in the other two itself: `"OpenDIAG <tag>"` for the DLL and `"05.00"` for
//! the API (`j2534_driver/driver/api.cpp:936-937`).
//!
//! The text is a contract the firmware does not promise to keep (FO-6). Every rule
//! here therefore fails closed: a string that does not match the known layout
//! exactly is unidentified, and an unidentified driver gets the empty capability
//! set (AD-7, D3). A changed format costs the user the profile, never a bus the
//! adapter was not checked for.

use std::fmt;

use crate::j2534::Version;

/// The wire revisions the OpenDIAG profile was derived from (D4, AD-14), as a set and not a
/// range: a revision outside it is refused.
///
/// The firmware reports `J2534_PROTOCOL_REVISION` (`main/j2534.h`, 3 at v1.0.5, 4 with the
/// batched read). The driver accepts the same two. Revision 4 adds a batched `Read` and
/// changes no bus, pin or voltage behaviour, so the capability set derived from revision 3
/// holds for it. A firmware and driver bumped together to a revision not listed here would pass
/// the driver's check with a bus set that `opendiag_capabilities()` was never compared
/// against; pinning the set here catches that case. Change it only together with the profile.
pub const PROFILE_WIRE_REVISIONS: [u32; 2] = [3, 4];

/// The revisions of [`PROFILE_WIRE_REVISIONS`] as the refusal and usage texts word them,
/// for example `3 or 4`.
pub fn profile_wire_text() -> String {
    let revisions: Vec<String> = PROFILE_WIRE_REVISIONS.iter().map(u32::to_string).collect();
    revisions.join(" or ")
}

/// The only API version the transport speaks (OD-5).
pub const API_VERSION: &str = "05.00";

/// Both the firmware text and the DLL text start with this name, space included,
/// so `OpenDIAGX` or `Not OpenDIAG` do not match.
const NAME_PREFIX: &str = "OpenDIAG ";

const WIRE_PREFIX: &str = "protobuf wire ";

/// The last field of the firmware text. Anything else after the wire field is a
/// format this parser has not seen.
const SUBSET_FIELD: &str = "J2534 05.00 subset";

/// The firmware text separates its fields with exactly this.
const FIELD_SEPARATOR: &str = "; ";

/// An identified OpenDIAG adapter behind the OpenDIAG driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenDiagIdentity {
    /// The firmware's build tag, for example `v1.0.5`, or `host-test` for the
    /// firmware core built for the host.
    pub firmware: String,
    /// The firmware's wire revision. Always one of [`PROFILE_WIRE_REVISIONS`] here, because
    /// any other value is unidentified.
    pub wire: u32,
    /// The driver's build tag, for example `v1.0.5`.
    pub dll: String,
}

/// Why the version strings did not identify OpenDIAG firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unidentified {
    /// The API text is not `05.00`.
    ApiVersion,
    /// The DLL text is not `OpenDIAG <tag>`: another vendor's driver.
    DriverNotOpenDiag,
    /// The firmware text does not start with `OpenDIAG `, or is empty.
    FirmwareNotOpenDiag,
    /// The firmware text has no `protobuf wire <n>` field after its tag, or the
    /// number is not a plain decimal. The driver's mock peer is one such text.
    NoWireRevision,
    /// The firmware reports a wire revision other than the pinned one (D4).
    WireRevision { found: u32 },
    /// The firmware text has the name and a wire field but not the known layout:
    /// a bad tag, a different last field, or extra fields.
    UnknownFormat,
}

impl fmt::Display for Unidentified {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApiVersion => write!(f, "the driver does not report J2534 API {API_VERSION}"),
            Self::DriverNotOpenDiag => write!(f, "the driver is not the OpenDIAG driver"),
            Self::FirmwareNotOpenDiag => write!(f, "the firmware is not OpenDIAG firmware"),
            Self::NoWireRevision => write!(f, "the firmware reports no protobuf wire revision"),
            Self::WireRevision { found } => write!(
                f,
                "the firmware reports protobuf wire {found}, and the OpenDIAG profile \
                 is for wire {}",
                profile_wire_text()
            ),
            Self::UnknownFormat => write!(f, "the firmware version text has an unknown format"),
        }
    }
}

/// Decides from the three PassThruReadVersion strings whether the driver is the
/// OpenDIAG driver talking to OpenDIAG firmware at the pinned wire revision.
///
/// Pure: it reads only its argument, so it is tested without a device. The checks
/// run API, then DLL, then firmware, and the first failure is the reason given.
pub fn identify(version: &Version) -> Result<OpenDiagIdentity, Unidentified> {
    if version.api != API_VERSION {
        return Err(Unidentified::ApiVersion);
    }
    let dll = parse_dll(&version.dll)?;
    let (firmware, wire) = parse_firmware(&version.firmware)?;
    Ok(OpenDiagIdentity {
        firmware: firmware.to_string(),
        wire,
        dll: dll.to_string(),
    })
}

/// `"OpenDIAG <tag>"`, returning the tag. The driver writes `unknown` as the tag
/// when it was built without git, which still names the OpenDIAG driver.
fn parse_dll(text: &str) -> Result<&str, Unidentified> {
    match text.strip_prefix(NAME_PREFIX) {
        Some(tag) if is_tag(tag) => Ok(tag),
        _ => Err(Unidentified::DriverNotOpenDiag),
    }
}

/// `"OpenDIAG <tag>; protobuf wire <n>; J2534 05.00 subset"`, returning the tag and
/// the revision. The revision must be one of [`PROFILE_WIRE_REVISIONS`].
fn parse_firmware(text: &str) -> Result<(&str, u32), Unidentified> {
    let Some(rest) = text.strip_prefix(NAME_PREFIX) else {
        return Err(Unidentified::FirmwareNotOpenDiag);
    };
    let mut fields = rest.split(FIELD_SEPARATOR);
    // `split` always yields a first field, possibly empty.
    let tag = fields.next().unwrap_or_default();
    let wire = fields
        .next()
        .and_then(|field| field.strip_prefix(WIRE_PREFIX))
        .and_then(parse_decimal)
        .ok_or(Unidentified::NoWireRevision)?;
    if !is_tag(tag) || fields.next() != Some(SUBSET_FIELD) || fields.next().is_some() {
        return Err(Unidentified::UnknownFormat);
    }
    if !PROFILE_WIRE_REVISIONS.contains(&wire) {
        return Err(Unidentified::WireRevision { found: wire });
    }
    Ok((tag, wire))
}

/// A build tag as `git describe --always --tags --dirty` writes it: one or more
/// printable ASCII characters, with no space and no field separator.
fn is_tag(tag: &str) -> bool {
    !tag.is_empty() && tag.chars().all(|c| c.is_ascii_graphic() && c != ';')
}

/// A decimal as `%u` prints it: digits only, no sign, no leading zero, and in
/// range. `"03"`, `"+3"` and `" 3"` are refused rather than read as 3.
fn parse_decimal(text: &str) -> Option<u32> {
    let canonical = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    if !canonical {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The DLL text of the v1.0.5 release driver (`"OpenDIAG " OPENDIAG_VERSION_TAG`).
    const DLL_V105: &str = "OpenDIAG v1.0.5";

    fn version(firmware: &str, dll: &str, api: &str) -> Version {
        Version {
            firmware: firmware.to_string(),
            dll: dll.to_string(),
            api: api.to_string(),
        }
    }

    fn firmware(text: &str) -> Result<OpenDiagIdentity, Unidentified> {
        identify(&version(text, DLL_V105, "05.00"))
    }

    /// SIMULATED: the text the firmware J2534 core built for the host returns, as
    /// the driver's firmware peer serves it (`test/host/stubs/idf_stub.c:69`).
    #[test]
    fn the_firmware_peer_text_is_identified_at_wire_3() {
        assert_eq!(
            firmware("OpenDIAG host-test; protobuf wire 3; J2534 05.00 subset"),
            Ok(OpenDiagIdentity {
                firmware: "host-test".to_string(),
                wire: 3,
                dll: "v1.0.5".to_string(),
            })
        );
    }

    /// SIMULATED: the text a v1.0.5 release image would return, built from
    /// `main/j2534.c:2039` with `PROJECT_VER` `v1.0.5`. Not read from an adapter.
    #[test]
    fn a_v1_0_5_release_text_is_identified() {
        assert_eq!(
            firmware("OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset"),
            Ok(OpenDiagIdentity {
                firmware: "v1.0.5".to_string(),
                wire: 3,
                dll: "v1.0.5".to_string(),
            })
        );
    }

    /// SIMULATED: a development build between tags keeps its `git describe` tag.
    /// The tag is reported, not pinned; only the wire revision is (D4).
    #[test]
    fn a_git_describe_tag_is_identified() {
        let text = "OpenDIAG v1.0.5-3-g1a2b3c4-dirty; protobuf wire 3; J2534 05.00 subset";
        let identity = firmware(text).expect("identified");
        assert_eq!(identity.firmware, "v1.0.5-3-g1a2b3c4-dirty");
    }

    /// SIMULATED: an older wire revision is refused even though the name matches.
    #[test]
    fn wire_2_is_unidentified() {
        assert_eq!(
            firmware("OpenDIAG v1.0.1; protobuf wire 2; J2534 05.00 subset"),
            Err(Unidentified::WireRevision { found: 2 })
        );
    }

    /// SIMULATED: revision 4 (the batched read) is identified like 3, and the identity
    /// reports the revision found.
    #[test]
    fn wire_4_is_identified() {
        let identity =
            firmware("OpenDIAG v1.1.0; protobuf wire 4; J2534 05.00 subset").expect("identified");
        assert_eq!((identity.firmware.as_str(), identity.wire), ("v1.1.0", 4));
    }

    /// SIMULATED: the pinned revisions are a set, not a range: the next revision, 0 and a
    /// huge one are refused, because the profile was derived from revision 3 and 4 code (D4,
    /// AD-14).
    #[test]
    fn a_revision_outside_the_set_is_unidentified() {
        for found in [0, 1, 2, 5, 6, 100] {
            let text = format!("OpenDIAG v1.1.0; protobuf wire {found}; J2534 05.00 subset");
            assert_eq!(
                firmware(&text),
                Err(Unidentified::WireRevision { found }),
                "{text}"
            );
        }
        assert_eq!(profile_wire_text(), "3 or 4");
        assert_eq!(
            Unidentified::WireRevision { found: 5 }.to_string(),
            "the firmware reports protobuf wire 5, and the OpenDIAG profile is for wire 3 or 4"
        );
    }

    /// SIMULATED: the name alone is not enough; the wire field must be present.
    #[test]
    fn a_missing_wire_field_is_unidentified() {
        assert_eq!(
            firmware("OpenDIAG v1.0.5; J2534 05.00 subset"),
            Err(Unidentified::NoWireRevision)
        );
        assert_eq!(
            firmware("OpenDIAG v1.0.5"),
            Err(Unidentified::NoWireRevision)
        );
    }

    /// SIMULATED: a wire number not printed the way `%u` prints it is refused.
    #[test]
    fn a_malformed_wire_number_is_unidentified() {
        for text in [
            "OpenDIAG v1.0.5; protobuf wire ; J2534 05.00 subset",
            "OpenDIAG v1.0.5; protobuf wire 03; J2534 05.00 subset",
            "OpenDIAG v1.0.5; protobuf wire +3; J2534 05.00 subset",
            "OpenDIAG v1.0.5; protobuf wire three; J2534 05.00 subset",
            "OpenDIAG v1.0.5; protobuf wire 4294967299; J2534 05.00 subset",
        ] {
            assert_eq!(firmware(text), Err(Unidentified::NoWireRevision), "{text}");
        }
    }

    /// SIMULATED: the driver's mock peer names itself OpenDIAG but carries no wire
    /// revision (`j2534_driver/tests/mock_peer.py:138`), so it gets no profile.
    #[test]
    fn the_mock_peer_text_is_unidentified() {
        assert_eq!(
            firmware("OpenDIAG deterministic test peer"),
            Err(Unidentified::NoWireRevision)
        );
    }

    /// SIMULATED: another vendor's firmware text or DLL text is refused, even with a
    /// 05.00 API and a wire field that looks right.
    #[test]
    fn a_third_party_name_is_unidentified() {
        assert_eq!(
            firmware("OBDLink MX+ 5.6.19"),
            Err(Unidentified::FirmwareNotOpenDiag)
        );
        assert_eq!(
            firmware("Not OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset"),
            Err(Unidentified::FirmwareNotOpenDiag)
        );
        assert_eq!(
            firmware("OpenDIAGX v1.0.5; protobuf wire 3; J2534 05.00 subset"),
            Err(Unidentified::FirmwareNotOpenDiag)
        );
        assert_eq!(
            identify(&version(
                "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset",
                "Tactrix OpenPort 2.0",
                "05.00",
            )),
            Err(Unidentified::DriverNotOpenDiag)
        );
    }

    /// SIMULATED: only the 05.00 API is spoken (OD-5), whatever the other texts say.
    #[test]
    fn a_non_05_00_api_is_unidentified() {
        for api in ["04.04", "05.00 ", "5.00", ""] {
            assert_eq!(
                identify(&version(
                    "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset",
                    DLL_V105,
                    api,
                )),
                Err(Unidentified::ApiVersion),
                "{api:?}"
            );
        }
    }

    /// SIMULATED: an empty firmware or DLL text identifies nothing.
    #[test]
    fn an_empty_string_is_unidentified() {
        assert_eq!(firmware(""), Err(Unidentified::FirmwareNotOpenDiag));
        assert_eq!(
            identify(&version(
                "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset",
                "",
                "05.00",
            )),
            Err(Unidentified::DriverNotOpenDiag)
        );
        assert_eq!(
            identify(&version("", "", "")),
            Err(Unidentified::ApiVersion)
        );
    }

    /// SIMULATED: a text with the name and the wire field but not the known layout
    /// is refused, so a format change fails closed (FO-6).
    #[test]
    fn an_unknown_layout_is_unidentified() {
        for text in [
            "OpenDIAG ; protobuf wire 3; J2534 05.00 subset",
            "OpenDIAG v1 0 5; protobuf wire 3; J2534 05.00 subset",
            "OpenDIAG v1.0.5; protobuf wire 3",
            "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 full",
            "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset; extra",
            "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset ",
        ] {
            assert_eq!(firmware(text), Err(Unidentified::UnknownFormat), "{text}");
        }
    }
}
