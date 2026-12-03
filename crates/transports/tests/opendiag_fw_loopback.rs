// SPDX-License-Identifier: GPL-3.0-only
//! Phase 10 step 3: `opendiag_fw::open` against the real Linux J2534 driver and a
//! loopback peer over TCP. EMULATOR evidence: no adapter is touched.
//!
//! `tools/docker/driver-loopback.sh` starts the peer, writes the driver's config, and
//! sets `OPENCARDEV_J2534_DRIVER` and `OPENCARDEV_LOOPBACK_PEER`. For this test it also
//! turns on the driver's API trace, then checks the trace and the peer log after the
//! test ends. The test is compiled only with the `driver-loopback` feature.
//!
//! Each test runs against one peer and skips the other, so each run makes exactly one
//! connection to the peer:
//! - `firmware`: the firmware J2534 core, with the bus faked. It reports wire revision
//!   3, so it is identified and gets the full OpenDIAG profile; a raw CAN connect
//!   reaches the driver. Nothing is sent.
//! - `mock`: the driver's mock peer reports no wire revision, so it is unidentified
//!   and gets the empty set. A raw CAN connect is refused before any driver call
//!   (AD-7, D3), and no channel exists to send on.

use opencardev_core::{Bus, CanIdWidth, Capabilities, CoreError, Transport};
use opencardev_transports::j2534::{Library, opendiag_capabilities};
use opencardev_transports::opendiag_fw::{self, PROFILE_WIRE_REVISION, Unidentified};

fn driver_path() -> String {
    std::env::var("OPENCARDEV_J2534_DRIVER")
        .expect("OPENCARDEV_J2534_DRIVER must name libopendiag.so (tools/docker/driver-loopback.sh sets it)")
}

/// The peer this run talks to. An unknown value fails rather than skipping both tests.
fn peer() -> String {
    let peer = std::env::var("OPENCARDEV_LOOPBACK_PEER").unwrap_or_else(|_| "mock".to_string());
    assert!(
        peer == "mock" || peer == "firmware",
        "unknown OPENCARDEV_LOOPBACK_PEER {peer:?}"
    );
    peer
}

fn raw_can() -> Bus {
    Bus::RawCan {
        id_width: CanIdWidth::Bits11,
        bitrate_bps: 500_000,
    }
}

/// EMULATOR: the firmware core built for the host reports
/// `"OpenDIAG host-test; protobuf wire 3; J2534 05.00 subset"`
/// (`test/host/stubs/idf_stub.c:69`, `main/j2534.c:2039`). It is identified at the
/// pinned wire revision, the full profile is declared, and a raw CAN connect
/// succeeds. No frame is sent; the script checks the peer log for that.
#[test]
fn the_firmware_peer_is_identified_at_wire_3_with_the_full_profile() {
    if peer() != "firmware" {
        eprintln!("skipped: this test is for the firmware peer");
        return;
    }

    let library = Library::load(driver_path()).expect("load the driver library");
    let (mut transport, identification) =
        opendiag_fw::open(library, "OpenDIAG").expect("open the device through the driver");

    assert_eq!(identification.version.api, "05.00");
    let identity = identification
        .identity
        .as_ref()
        .unwrap_or_else(|why| panic!("unidentified ({why}): {:?}", identification.version));
    assert_eq!(identity.wire, 3);
    assert_eq!(identity.wire, PROFILE_WIRE_REVISION);
    assert_eq!(identity.firmware, "host-test");
    assert_eq!(transport.capabilities(), &opendiag_capabilities());

    transport
        .connect(&raw_can())
        .expect("connect raw CAN at 500 kbit/s");
    transport.disconnect();
}

/// EMULATOR: the mock peer's firmware text, `"OpenDIAG deterministic test peer"`
/// (`j2534_driver/tests/mock_peer.py:138`), has no wire revision. It is unidentified,
/// the empty set is declared, and a raw CAN connect is refused with `Unsupported`.
///
/// The refusal comes from the capability check, which runs before the transport makes
/// any driver call for the bus. After it, no channel exists, so a send is refused as a
/// closed session without reaching the driver. The script confirms from the driver's
/// API trace that no `PassThruConnect` or `PassThruQueueMsgs` was made.
#[test]
fn the_mock_peer_is_unidentified_and_reaches_no_bus() {
    if peer() != "mock" {
        eprintln!("skipped: this test is for the mock peer");
        return;
    }

    let library = Library::load(driver_path()).expect("load the driver library");
    let (mut transport, identification) =
        opendiag_fw::open(library, "OpenDIAG").expect("open the device through the driver");

    assert_eq!(
        identification.identity,
        Err(Unidentified::NoWireRevision),
        "{:?}",
        identification.version
    );
    assert!(!identification.is_identified());
    assert_eq!(transport.capabilities(), &Capabilities::most_restrictive());

    assert!(matches!(
        transport.connect(&raw_can()),
        Err(CoreError::Unsupported { .. })
    ));
    // The frame the driver_loopback test sends; it must not get as far as the driver.
    assert_eq!(
        transport.send(&[0x00, 0x00, 0x07, 0xE0, 0x01, 0x00]),
        Err(CoreError::SessionClosed)
    );
}
