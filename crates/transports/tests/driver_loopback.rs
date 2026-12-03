// SPDX-License-Identifier: GPL-3.0-only
//! Phase 2: the transport against the real Linux J2534 driver, using a loopback peer
//! over TCP. Host only; no adapter is touched.
//!
//! `tools/docker/driver-loopback.sh` starts the peer, writes the driver's config,
//! sets `OPENCARDEV_J2534_DRIVER`, and sets `OPENCARDEV_LOOPBACK_PEER`. The test is
//! compiled only with the `driver-loopback` feature, so the normal workspace test run
//! does not need a driver.
//!
//! The device is opened through `opendiag_fw::open`, the only route to the OpenDIAG
//! profile (D3). The two peers answer differently, and the test checks each one for
//! what it does:
//! - `mock`: the driver's mock peer reports no wire revision, so it is unidentified and
//!   every bus is refused before connect. Its frame loop-back is no longer reached.
//! - `firmware`: the firmware core, with the bus faked. It accepts the frame and does
//!   not echo it while echo is off (the default). With echo requested (OD-15) it
//!   returns the frame as an echo. The echo test does not run against the mock
//!   peer, which loops frames back as normal receives, not as echoes.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use opencardev_core::{Bus, CanIdWidth, CoreError, Transport};
use opencardev_transports::j2534::Library;
use opencardev_transports::opendiag_fw;

/// The peer serves one connection at a time and the firmware core is process-global,
/// so the tests must not overlap.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn driver_path() -> String {
    std::env::var("OPENCARDEV_J2534_DRIVER")
        .expect("OPENCARDEV_J2534_DRIVER must name libopendiag.so (tools/docker/driver-loopback.sh sets it)")
}

#[test]
fn raw_can_send_and_receive_through_the_driver() {
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let peer = std::env::var("OPENCARDEV_LOOPBACK_PEER").unwrap_or_else(|_| "mock".to_string());

    let library = Library::load(driver_path()).expect("load the driver library");
    // The identity path is the only route to the OpenDIAG profile (D3).
    let (mut transport, identification) =
        opendiag_fw::open(library, "OpenDIAG").expect("open the device through the driver");
    assert!(!identification.version.api.is_empty());

    let bus = Bus::RawCan {
        id_width: CanIdWidth::Bits11,
        bitrate_bps: 500_000,
    };
    if peer == "mock" {
        // The mock peer's firmware text carries no wire revision, so it is
        // unidentified and gets the empty set: the connect is refused before it
        // reaches the driver (AD-7, D3).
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

    // The frame carries its 4-byte big-endian CAN identifier, then the data (AD-13).
    let frame = [0x00, 0x00, 0x07, 0xE0, 0x01, 0x00];
    transport.send(&frame).expect("queue one frame");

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

/// OD-15: with echo requested, the firmware core returns our own transmission as an
/// echo (RxStatus TX_MSG_TYPE), which the transport reports as `Frame::echo`.
#[test]
fn raw_can_echo_comes_back_flagged_through_the_driver() {
    if std::env::var("OPENCARDEV_LOOPBACK_PEER").as_deref() != Ok("firmware") {
        eprintln!("skipped: only the firmware peer echoes; the mock loops frames as receives");
        return;
    }
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());

    let library = Library::load(driver_path()).expect("load the driver library");
    let (mut transport, identification) =
        opendiag_fw::open(library, "OpenDIAG").expect("open the device through the driver");
    assert!(
        identification.is_identified(),
        "{:?}",
        identification.identity
    );
    transport.set_echo(true);
    transport
        .connect(&Bus::RawCan {
            id_width: CanIdWidth::Bits11,
            bitrate_bps: 500_000,
        })
        .expect("connect raw CAN with echo enabled");

    // A different frame from the no-echo test, so the script can tell them apart.
    let frame = [0x00, 0x00, 0x07, 0xE0, 0x02, 0x00];
    transport.send(&frame).expect("queue one frame");

    let deadline = Instant::now() + Duration::from_millis(2000);
    let echoed = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match transport.receive(left).expect("receive") {
            Some(received) if received.echo => break received,
            Some(_) => {}
            None => panic!("the firmware core returned no echo while echo was on"),
        }
    };
    assert_eq!(echoed.bytes, frame);

    transport.disconnect();
}
