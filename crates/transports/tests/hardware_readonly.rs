// SPDX-License-Identifier: GPL-3.0-only
//! Phase 3, step 1: against a real adapter, open, read the version, read the battery
//! voltage on pin 16, and close. Read only: nothing is connected to a bus and nothing
//! is sent.
//!
//! This runs on Windows, as a 32-bit program, against the 05.00 driver DLL, because the
//! adapter's driver is a Windows DLL. It is feature-gated and never runs in CI or in
//! the Docker test path. Run it with `tools/hardware/readonly-windows.ps1`.
//!
//! Environment:
//!   OPENCARDEV_J2534_DRIVER  path to opendiag32.dll (the 05.00 DLL)
//!   OPENDIAG_DRIVER_CONFIG   the driver config, which must name the adapter's COM port

use opencardev_transports::j2534::{J2534Transport, Library};
use opencardev_transports::opendiag_fw;

#[test]
fn open_read_version_battery_voltage_close() {
    let path = std::env::var("OPENCARDEV_J2534_DRIVER")
        .expect("OPENCARDEV_J2534_DRIVER must name opendiag32.dll");
    let config = std::env::var("OPENDIAG_DRIVER_CONFIG")
        .expect("OPENDIAG_DRIVER_CONFIG must name the driver config");
    println!("driver: {path}");
    println!("config: {config}");

    let library = Library::load(&path).expect("load the driver DLL");
    // The empty set is enough: the version and pin 16 reads need no capability.
    let mut transport =
        J2534Transport::open(library, "OpenDIAG").expect("open the device through the driver");

    let version = transport
        .read_version()
        .expect("read the firmware and driver version");
    println!("firmware: {}", version.firmware);
    println!("dll: {}", version.dll);
    println!("api: {}", version.api);

    // Recorded, not asserted: the value depends on whether a vehicle is connected
    // (review item 11). Pin 16 is VBATT in SAE J2534-1 Table 28.
    let millivolts = transport
        .battery_voltage_mv()
        .expect("read the battery voltage on pin 16");
    println!("battery voltage on pin 16: {millivolts} mV");

    // Dropping the transport closes the device. It never connected a channel.
}

/// Phase 3, step 2: connect one raw CAN bus at 500 kbit/s and receive for ten seconds.
/// Nothing is sent: the test calls `receive` only.
#[test]
fn receive_only_raw_can_for_ten_seconds() {
    use std::time::{Duration, Instant};

    use opencardev_core::{Bus, CanIdWidth, Transport};

    let path = std::env::var("OPENCARDEV_J2534_DRIVER")
        .expect("OPENCARDEV_J2534_DRIVER must name opendiag32.dll");
    let library = Library::load(&path).expect("load the driver DLL");
    // The raw CAN connect needs the OpenDIAG profile, which only the identity path
    // declares (D3). An unidentified adapter fails here, before any connect.
    let (mut transport, identification) =
        opendiag_fw::open(library, "OpenDIAG").expect("open the device through the driver");
    println!("identity: {:?}", identification.identity);
    assert!(
        identification.is_identified(),
        "{:?}",
        identification.version
    );

    let bus = Bus::RawCan {
        id_width: CanIdWidth::Bits11,
        bitrate_bps: 500_000,
    };
    transport
        .connect(&bus)
        .expect("connect raw CAN at 500 kbit/s");

    let end = Instant::now() + Duration::from_secs(10);
    let mut frames = 0;
    let mut errors = 0;
    while Instant::now() < end {
        match transport.receive(Duration::from_millis(500)) {
            Ok(Some(frame)) => {
                frames += 1;
                if frame.error_indication {
                    errors += 1;
                }
                if frames <= 20 {
                    println!("frame {frames}: {:02X?}", frame.bytes);
                }
            }
            Ok(None) => {}
            Err(error) => panic!("receive failed: {error:?}"),
        }
    }
    println!("received {frames} frames in 10 s, {errors} with an error indication");

    transport.disconnect();
}
