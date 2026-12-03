// SPDX-License-Identifier: GPL-3.0-only
//! The bus the ELM327 transport declares, as capabilities (AD-7).
//!
//! Only ISO-TP over 11-bit CAN at 500 kbit/s. The adapter runs on protocol AUTO and
//! is never told a bit rate (no `ATSP`, no `ATTP`; D4), so the rate is checked after
//! the fact: the first successful exchange must report `ATDPN` 6, ISO 15765-4 CAN
//! 11/500. The 11-bit limit is not part of `Capabilities`, so `connect` refuses a
//! 29-bit bus itself.
//!
//! Raw CAN is not declared: with CAN auto formatting on, the ELM327 returns no raw
//! frames. J1850 and K-Line are not declared because they have not been measured on
//! this link. Pin control and programming voltage are not declared, and `AT PROGV`
//! is not on the command allow-list.

use opencardev_core::{BitRates, BusCapability, BusKind, Capabilities, Framing};

/// The one bit rate an `ATDPN` of 6 stands for.
const ISO_15765_4_RATE_BPS: u32 = 500_000;

/// The capabilities of an ELM327 behind [`super::Elm327Transport`].
pub fn elm327_capabilities() -> Capabilities {
    Capabilities {
        buses: vec![BusCapability {
            kind: BusKind::IsoTp,
            framing: Framing::AdapterFramed,
            bitrates: BitRates::Fixed(&[ISO_15765_4_RATE_BPS]),
        }],
        pin_control: false,
        programming_voltage: false,
    }
}

#[cfg(test)]
mod tests {
    use opencardev_core::{Bus, CanIdWidth, IsoTpAddressing, KLines};

    use super::*;

    fn iso_tp(bitrate_bps: u32) -> Bus {
        Bus::IsoTp {
            bitrate_bps,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id: 0x7E8,
                transmit_id: 0x7E0,
                extended: None,
            },
        }
    }

    /// SIMULATED: the declared profile only.
    #[test]
    fn only_adapter_framed_iso_tp_at_500k_is_declared() {
        let capabilities = elm327_capabilities();
        assert_eq!(
            capabilities.buses,
            vec![BusCapability {
                kind: BusKind::IsoTp,
                framing: Framing::AdapterFramed,
                bitrates: BitRates::Fixed(&[500_000]),
            }]
        );
        assert!(capabilities.check(&iso_tp(500_000)).is_ok());
        assert!(capabilities.check(&iso_tp(250_000)).is_err());
        for bus in [
            Bus::RawCan {
                id_width: CanIdWidth::Bits11,
                bitrate_bps: 500_000,
            },
            Bus::J1850Vpw,
            Bus::J1850Pwm,
            Bus::Iso9141 {
                bitrate_bps: 10_400,
                lines: KLines::KOnly,
                checksum: true,
            },
        ] {
            assert!(
                matches!(
                    capabilities.check(&bus),
                    Err(opencardev_core::CoreError::Unsupported { .. })
                ),
                "{bus:?}"
            );
        }
    }

    /// SIMULATED: the declared profile only.
    #[test]
    fn profile_declares_no_pin_control_or_programming_voltage() {
        let capabilities = elm327_capabilities();
        assert!(!capabilities.pin_control);
        assert!(!capabilities.programming_voltage);
    }
}
