// SPDX-License-Identifier: GPL-3.0-only
//! What a command is asked to do: the driver, the bus and the targets. Plain data, parsed by
//! the frontend (the CLI's flags, the GUI's form) and checked here by the commands that use it.

use opencardev_core::{Bus, CanIdWidth, IsoTpAddressing};

/// The serial port for the ELM327 transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elm327Args {
    /// `--port`. `None` means: use the one listed OpenDIAG port on USB interface 0, or
    /// refuse when there is not exactly one.
    pub port: Option<String>,
}

/// The J2534 library and the device name to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverArgs {
    /// Path to the J2534 library (`--driver`).
    pub driver: String,
    /// Device name given to PassThruOpen (`--device`).
    pub device: String,
}

/// The raw CAN bus that the ISO-TP link runs on (AD-8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusArgs {
    pub id_width: CanIdWidth,
    pub bitrate_bps: u32,
}

impl BusArgs {
    pub fn bus(self) -> Bus {
        Bus::RawCan {
            id_width: self.id_width,
            bitrate_bps: self.bitrate_bps,
        }
    }

    pub fn describe(self) -> String {
        let width = match self.id_width {
            CanIdWidth::Bits11 => 11,
            CanIdWidth::Bits29 => 29,
        };
        opencardev_present::describe_bus(width, self.bitrate_bps)
    }
}

/// One ECU: the ID the tester sends to, and the ID the ECU answers on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub request_id: u32,
    pub response_id: u32,
}

impl Target {
    /// The ISO 15765 addressing for this ECU. The receive ID is the response ID.
    pub fn addressing(self, id_width: CanIdWidth) -> IsoTpAddressing {
        IsoTpAddressing {
            id_width,
            receive_id: self.response_id,
            transmit_id: self.request_id,
            extended: None,
        }
    }

    pub fn describe(self) -> String {
        opencardev_present::ecu_pair_line(self.request_id, self.response_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanArgs {
    pub driver: DriverArgs,
    pub bus: BusArgs,
    /// The explicit ECU list from `--ids`, in the order given.
    pub targets: Vec<Target>,
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadDidArgs {
    pub driver: DriverArgs,
    pub bus: BusArgs,
    pub target: Target,
    pub did: u16,
    pub yes: bool,
}
