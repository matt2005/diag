// SPDX-License-Identifier: GPL-3.0-only
//! Phase 5 against the real Linux J2534 driver: an ISO-TP single frame sent through
//! the link, over the raw CAN transport. Host only; no adapter is touched.
//!
//! `tools/docker/driver-loopback.sh` starts the peer and sets `OPENCARDEV_LOOPBACK_PEER`.
//! The device is opened through `opendiag_fw::open`, the only route to the OpenDIAG
//! profile (D3). The peers answer differently, and the test checks each one for what it
//! does:
//! - `mock`: the driver's mock peer reports no wire revision, so it is unidentified and
//!   the raw CAN connect is refused. Its frame loop-back is no longer reached.
//! - `firmware`: the firmware core accepts the frame and does not echo it.
//!
//! Multi-frame: the firmware peer answers a first frame with a flow-control frame, staged
//! on its fake CAN bus (`contract_stage_response`), so the link can finish the send. The
//! mock peer only loops frames back, so the multi-frame test skips on it.

use std::time::Duration;

use opencardev_core::{Bus, CanIdWidth, CoreError, IsoTpAddressing, Transport};
use opencardev_link::IsoTpLink;
use opencardev_transports::j2534::Library;
use opencardev_transports::opendiag_fw;

#[test]
fn iso_tp_single_frame_through_the_driver() {
    let peer = std::env::var("OPENCARDEV_LOOPBACK_PEER").unwrap_or_else(|_| "mock".to_string());
    let path = std::env::var("OPENCARDEV_J2534_DRIVER")
        .expect("OPENCARDEV_J2534_DRIVER must name libopendiag.so");

    let library = Library::load(path).expect("load the driver library");
    let (mut transport, identification) =
        opendiag_fw::open(library, "OpenDIAG").expect("open the device through the driver");
    let bus = Bus::RawCan {
        id_width: CanIdWidth::Bits11,
        bitrate_bps: 500_000,
    };
    if peer == "mock" {
        // The mock peer is unidentified, so it gets the empty set and the connect is
        // refused before it reaches the driver (AD-7, D3).
        assert!(
            !identification.is_identified(),
            "{:?}",
            identification.version
        );
        assert!(matches!(
            transport.connect(&bus),
            Err(CoreError::Unsupported { .. })
        ));
        return;
    }
    assert!(
        identification.is_identified(),
        "{:?}",
        identification.identity
    );
    transport
        .connect(&bus)
        .expect("connect raw CAN at 500 kbit/s");

    let addressing = IsoTpAddressing {
        id_width: CanIdWidth::Bits11,
        receive_id: 0x7E8,
        transmit_id: 0x7E0,
        extended: None,
    };
    IsoTpLink::new(&mut transport, addressing)
        .expect("link over the raw CAN transport")
        .send(&[0x3E, 0x00])
        .expect("send one ISO-TP single frame");

    let received = transport
        .receive(Duration::from_millis(1000))
        .expect("receive");
    match peer.as_str() {
        "firmware" => assert!(
            received.is_none(),
            "the firmware core must not echo a frame while echo is off"
        ),
        other => panic!("unknown OPENCARDEV_LOOPBACK_PEER {other:?}"),
    }

    transport.disconnect();
}

#[test]
fn iso_tp_multi_frame_through_the_driver() {
    let peer = std::env::var("OPENCARDEV_LOOPBACK_PEER").unwrap_or_else(|_| "mock".to_string());
    if peer != "firmware" {
        eprintln!(
            "skipped: only the firmware peer answers a first frame with a flow-control frame"
        );
        return;
    }
    let path = std::env::var("OPENCARDEV_J2534_DRIVER")
        .expect("OPENCARDEV_J2534_DRIVER must name libopendiag.so");

    let library = Library::load(path).expect("load the driver library");
    let (mut transport, identification) =
        opendiag_fw::open(library, "OpenDIAG").expect("open the device through the driver");
    assert!(
        identification.is_identified(),
        "{:?}",
        identification.identity
    );
    let bus = Bus::RawCan {
        id_width: CanIdWidth::Bits11,
        bitrate_bps: 500_000,
    };
    transport
        .connect(&bus)
        .expect("connect raw CAN at 500 kbit/s");

    let addressing = IsoTpAddressing {
        id_width: CanIdWidth::Bits11,
        receive_id: 0x7E8,
        transmit_id: 0x7E0,
        extended: None,
    };
    // Ten bytes need a first frame, then one consecutive frame. The link can finish only if
    // the flow-control frame the peer stages after the first frame reaches it through the driver.
    IsoTpLink::new(&mut transport, addressing)
        .expect("link over the raw CAN transport")
        .send(&[0x22, 0xF1, 0x90, 1, 2, 3, 4, 5, 6, 7])
        .expect("send a multi-frame message; the flow-control frame must arrive");

    transport.disconnect();
}
