// SPDX-License-Identifier: GPL-3.0-only
//! The bus modes the OpenDIAG adapter accepts, as declared capabilities (AD-7).
//!
//! Source: `opendiag-firmware/main/j2534.c`, `connect_channel` and
//! `logical_connect`, and `main/kline_codec.h` for the K-Line range. The SAE
//! text limits CAN to 125, 250, and 500 kbit/s, and the firmware also accepts
//! 50 kbit/s and 1 Mbit/s. Both are declared because the adapter accepts them.
//! That is recorded in `docs/j2534-review-notes.md` for review.

use opencardev_core::{BitRates, BusCapability, BusKind, Capabilities, Framing};

const CAN_RATES_BPS: [u32; 5] = [50_000, 125_000, 250_000, 500_000, 1_000_000];

/// K-Line rates the firmware validates: `KLINE_BAUD_MIN` to `KLINE_BAUD_HW_MAX`.
const KLINE_MIN_BPS: u32 = 1_200;
const KLINE_MAX_BPS: u32 = 15_625;

/// True when the adapter can echo our own transmissions on this bus (AD-7).
///
/// Only raw CAN is declared. The firmware keeps ECHO_PHYSICAL_CHANNEL_TX per CAN
/// channel (main/j2534.c:1259-1280) and the SAE table lists CAN only. The other
/// buses would forward the setting to a bus driver that has not been tested.
pub fn supports_echo(kind: BusKind) -> bool {
    matches!(kind, BusKind::RawCan)
}

/// The capabilities of the OpenDIAG adapter's J2534 firmware.
///
/// Pin control and programming voltage are not declared. They change the
/// adapter's output pins, so they stay out until they go through preflight and
/// `Authorized<T>` (AD-5).
pub fn opendiag_capabilities() -> Capabilities {
    Capabilities {
        buses: vec![
            BusCapability {
                kind: BusKind::RawCan,
                framing: Framing::RawFrames,
                bitrates: BitRates::Fixed(&CAN_RATES_BPS),
            },
            BusCapability {
                kind: BusKind::IsoTp,
                framing: Framing::AdapterFramed,
                bitrates: BitRates::Fixed(&CAN_RATES_BPS),
            },
            BusCapability {
                kind: BusKind::J1850Vpw,
                framing: Framing::AdapterFramed,
                bitrates: BitRates::Fixed(&[10_400]),
            },
            BusCapability {
                kind: BusKind::J1850Pwm,
                framing: Framing::AdapterFramed,
                bitrates: BitRates::Fixed(&[41_600]),
            },
            BusCapability {
                kind: BusKind::Iso9141,
                framing: Framing::AdapterFramed,
                bitrates: BitRates::Range {
                    min: KLINE_MIN_BPS,
                    max: KLINE_MAX_BPS,
                },
            },
            BusCapability {
                kind: BusKind::Iso14230,
                framing: Framing::AdapterFramed,
                bitrates: BitRates::Range {
                    min: KLINE_MIN_BPS,
                    max: KLINE_MAX_BPS,
                },
            },
        ],
        pin_control: false,
        programming_voltage: false,
    }
}

#[cfg(test)]
mod tests {
    use opencardev_core::{Bus, CanIdWidth, KLines, KwpInit};

    use super::*;

    fn accepts(bus: Bus) -> bool {
        opendiag_capabilities().check(&bus).is_ok()
    }

    fn capability(kind: BusKind) -> BusCapability {
        opendiag_capabilities()
            .buses
            .into_iter()
            .find(|capability| capability.kind == kind)
            .expect("the profile declares this bus")
    }

    // Review item 1 (open) asks whether 50 kbit/s and 1 Mbit/s belong in the
    // declared set. This locks in the five firmware rates until that review closes.
    #[test]
    fn raw_can_accepts_the_five_firmware_rates() {
        assert_eq!(
            capability(BusKind::RawCan).bitrates,
            BitRates::Fixed(&[50_000, 125_000, 250_000, 500_000, 1_000_000])
        );
        let at = |bitrate_bps| Bus::RawCan {
            id_width: CanIdWidth::Bits11,
            bitrate_bps,
        };
        assert!(accepts(at(1_000_000)));
        assert!(!accepts(at(800_000)));
    }

    // Review item 2 (open) asks whether the K-Line range is right. Five-baud init
    // is guarded in transport.rs (review item 20), not here.
    #[test]
    fn k_line_range_is_1200_to_15625() {
        let iso9141 = |bitrate_bps| Bus::Iso9141 {
            bitrate_bps,
            lines: KLines::KOnly,
            checksum: true,
        };
        let iso14230 = |bitrate_bps| Bus::Iso14230 {
            bitrate_bps,
            lines: KLines::KOnly,
            checksum: true,
            init: KwpInit::FiveBaud,
        };
        for bitrate_bps in [1_200, 15_625] {
            assert!(accepts(iso9141(bitrate_bps)));
            assert!(accepts(iso14230(bitrate_bps)));
        }
        for bitrate_bps in [1_199, 15_626] {
            assert!(!accepts(iso9141(bitrate_bps)));
            assert!(!accepts(iso14230(bitrate_bps)));
        }
    }

    #[test]
    fn j1850_rates_are_fixed() {
        // The J1850 bus variants carry no rate, so the 10_401 refusal is checked
        // against the declared set rather than through `check`.
        let vpw = capability(BusKind::J1850Vpw);
        assert_eq!(vpw.bitrates, BitRates::Fixed(&[10_400]));
        assert!(!vpw.bitrates.contains(10_401));
        assert!(accepts(Bus::J1850Vpw));

        assert!(accepts(Bus::J1850Pwm));
        assert_eq!(
            capability(BusKind::J1850Pwm).bitrates,
            BitRates::Fixed(&[41_600])
        );
    }

    #[test]
    fn echo_is_declared_for_raw_can_only() {
        assert!(supports_echo(BusKind::RawCan));
        for kind in [
            BusKind::IsoTp,
            BusKind::J1850Vpw,
            BusKind::J1850Pwm,
            BusKind::Iso9141,
            BusKind::Iso14230,
        ] {
            assert!(!supports_echo(kind));
        }
    }

    #[test]
    fn profile_declares_no_pin_control_or_programming_voltage() {
        let capabilities = opendiag_capabilities();
        assert!(!capabilities.pin_control);
        assert!(!capabilities.programming_voltage);
    }
}
