// SPDX-License-Identifier: GPL-3.0-only
//! An in-memory J2534 library for tests. It records every call, so tests can
//! check the exact arguments a driver would receive.

use std::collections::{HashMap, VecDeque};

use super::api::{Api, ConnectRequest, Iso15765Descriptor, RawMessage, Version};
use super::constants::{
    ERR_INVALID_MSG, ERR_IOCTL_ID_NOT_SUPPORTED, ERR_MSG_NOT_ALLOWED, ERR_RESOURCE_CONFLICT,
    FLAG_CAN_29BIT_ID, FLAG_K_LINE_ONLY, PROTOCOL_CAN, PROTOCOL_ISO9141, PROTOCOL_ISO14230,
    PROTOCOL_J1850PWM, PROTOCOL_J1850VPW, Status, TX_FLAG_ISO15765_ADDR_TYPE,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Open(String),
    Close(u32),
    Connect {
        request: ConnectRequest,
        channel: u32,
    },
    Disconnect(u32),
    LogicalConnect {
        physical: u32,
        protocol_id: u32,
        flags: u32,
        descriptor: Iso15765Descriptor,
        channel: u32,
    },
    LogicalDisconnect(u32),
    StartFilter {
        channel: u32,
        filter_type: u32,
        mask: RawMessage,
        pattern: RawMessage,
    },
    Queue {
        channel: u32,
        messages: Vec<RawMessage>,
    },
    ReadMsgs {
        channel: u32,
        max: usize,
        timeout_ms: u32,
    },
    FiveBaud {
        channel: u32,
        address: u8,
    },
    FastInit {
        channel: u32,
        request: RawMessage,
    },
    SetConfig {
        channel: u32,
        parameter: u32,
        value: u32,
    },
    PinVoltage {
        device: u32,
        pin: u32,
    },
}

#[derive(Default)]
pub struct FakeApi {
    pub calls: Vec<Call>,
    /// Messages handed back by `read_msgs`, in order.
    pub inbox: VecDeque<RawMessage>,
    pub fail_open: Option<Status>,
    pub fail_connect: Option<Status>,
    pub fail_logical_connect: Option<Status>,
    pub fail_read: Option<Status>,
    pub fail_set_config: Option<Status>,
    pub key_bytes: [u8; 2],
    pub fast_reply: Vec<u8>,
    pub millivolts: u32,
    pub description: String,
    /// The strings `read_version` returns. `None` keeps the placeholders
    /// `fw`, `dll` and `05.00`, which identify no adapter.
    pub version: Option<Version>,
    /// When set, `read_version` fails with this status instead of returning
    /// `version`.
    pub fail_read_version: Option<Status>,
    /// The descriptor's remote flags for each logical channel, which every
    /// message on that channel must match.
    remote_flags: HashMap<u32, u32>,
    /// The protocol each physical channel was connected with. Five-baud init is
    /// accepted only on a K-Line channel.
    channel_protocols: HashMap<u32, u32>,
    next_handle: u32,
}

impl FakeApi {
    fn handle(&mut self) -> u32 {
        self.next_handle += 1;
        self.next_handle
    }

    /// Calls that touch hardware: every call except open, close, and version reads.
    pub fn hardware_calls(&self) -> Vec<&Call> {
        self.calls
            .iter()
            .filter(|call| !matches!(call, Call::Open(_) | Call::Close(_)))
            .collect()
    }
}

/// The number of pins the firmware requires for a physical connect (main/j2534.c
/// 1031-1051). K-Line uses pin 7, plus pin 15 unless `K_LINE_ONLY` is set. Returns
/// `None` for protocols this fake does not check.
fn expected_pin_count(protocol_id: u32, flags: u32) -> Option<usize> {
    match protocol_id {
        PROTOCOL_CAN | PROTOCOL_J1850PWM => Some(2),
        PROTOCOL_J1850VPW => Some(1),
        PROTOCOL_ISO9141 | PROTOCOL_ISO14230 => {
            Some(if flags & FLAG_K_LINE_ONLY != 0 { 1 } else { 2 })
        }
        _ => None,
    }
}

impl Api for FakeApi {
    fn open(&mut self, name: &str) -> Result<u32, Status> {
        self.calls.push(Call::Open(name.to_string()));
        match self.fail_open {
            Some(status) => Err(status),
            None => Ok(1),
        }
    }

    fn close(&mut self, device: u32) -> Result<(), Status> {
        self.calls.push(Call::Close(device));
        Ok(())
    }

    fn read_version(&mut self, _device: u32) -> Result<Version, Status> {
        if let Some(status) = self.fail_read_version {
            return Err(status);
        }
        Ok(self.version.clone().unwrap_or_else(|| Version {
            firmware: "fw".to_string(),
            dll: "dll".to_string(),
            api: "05.00".to_string(),
        }))
    }

    fn connect(&mut self, _device: u32, request: &ConnectRequest) -> Result<u32, Status> {
        if let Some(status) = self.fail_connect {
            return Err(status);
        }
        // A wrong pin count is refused with J2534_CONFLICT before any bus is claimed.
        if expected_pin_count(request.protocol_id, request.flags)
            .is_some_and(|expected| request.pins.len() != expected)
        {
            return Err(ERR_RESOURCE_CONFLICT);
        }
        let channel = self.handle();
        self.channel_protocols.insert(channel, request.protocol_id);
        self.calls.push(Call::Connect {
            request: request.clone(),
            channel,
        });
        Ok(channel)
    }

    fn disconnect(&mut self, channel: u32) -> Result<(), Status> {
        self.channel_protocols.remove(&channel);
        self.calls.push(Call::Disconnect(channel));
        Ok(())
    }

    fn logical_connect(
        &mut self,
        physical: u32,
        protocol_id: u32,
        flags: u32,
        descriptor: &Iso15765Descriptor,
    ) -> Result<u32, Status> {
        if let Some(status) = self.fail_logical_connect {
            return Err(status);
        }
        let channel = self.handle();
        self.remote_flags
            .insert(channel, descriptor.remote_tx_flags);
        self.calls.push(Call::LogicalConnect {
            physical,
            protocol_id,
            flags,
            descriptor: descriptor.clone(),
            channel,
        });
        Ok(channel)
    }

    fn logical_disconnect(&mut self, channel: u32) -> Result<(), Status> {
        self.calls.push(Call::LogicalDisconnect(channel));
        Ok(())
    }

    fn read_msgs(
        &mut self,
        channel: u32,
        max: usize,
        timeout_ms: u32,
    ) -> Result<Vec<RawMessage>, Status> {
        self.calls.push(Call::ReadMsgs {
            channel,
            max,
            timeout_ms,
        });
        if let Some(status) = self.fail_read {
            return Err(status);
        }
        let mut out = Vec::new();
        while out.len() < max {
            match self.inbox.pop_front() {
                Some(message) => out.push(message),
                None => break,
            }
        }
        Ok(out)
    }

    fn queue_msgs(&mut self, channel: u32, messages: &[RawMessage]) -> Result<usize, Status> {
        // On a logical channel, the 29-bit and address-type bits must match the
        // descriptor's remote flags. The firmware refuses any other combination
        // with J2534_MSG_NOT_ALLOWED (main/j2534.c:351-352).
        if let Some(&remote) = self.remote_flags.get(&channel) {
            let addressing = FLAG_CAN_29BIT_ID | TX_FLAG_ISO15765_ADDR_TYPE;
            if messages
                .iter()
                .any(|message| (message.tx_flags ^ remote) & addressing != 0)
            {
                return Err(ERR_MSG_NOT_ALLOWED);
            }
        }
        self.calls.push(Call::Queue {
            channel,
            messages: messages.to_vec(),
        });
        Ok(messages.len())
    }

    fn start_msg_filter(
        &mut self,
        channel: u32,
        filter_type: u32,
        mask: &RawMessage,
        pattern: &RawMessage,
    ) -> Result<u32, Status> {
        // Only CAN accepts a flag on a filter, and only the 29-bit one. Any other
        // flag makes the firmware refuse the filter with J2534_MSG
        // (main/j2534.c:1706-1709).
        let allowed = if mask.protocol_id == PROTOCOL_CAN {
            FLAG_CAN_29BIT_ID
        } else {
            0
        };
        if (mask.tx_flags | pattern.tx_flags) & !allowed != 0 {
            return Err(ERR_INVALID_MSG);
        }
        self.calls.push(Call::StartFilter {
            channel,
            filter_type,
            mask: mask.clone(),
            pattern: pattern.clone(),
        });
        Ok(self.handle())
    }

    fn stop_msg_filter(&mut self, _channel: u32, _filter_id: u32) -> Result<(), Status> {
        Ok(())
    }

    fn five_baud_init(&mut self, channel: u32, address: u8) -> Result<[u8; 2], Status> {
        // The firmware refuses five-baud init on any channel that is not K-Line
        // (main/j2534.c:1323-1325). A channel this fake never connected is unknown,
        // so it is refused the same way.
        if !matches!(
            self.channel_protocols.get(&channel),
            Some(&(PROTOCOL_ISO9141 | PROTOCOL_ISO14230))
        ) {
            return Err(ERR_IOCTL_ID_NOT_SUPPORTED);
        }
        self.calls.push(Call::FiveBaud { channel, address });
        Ok(self.key_bytes)
    }

    fn fast_init(&mut self, channel: u32, request: &RawMessage) -> Result<Vec<u8>, Status> {
        self.calls.push(Call::FastInit {
            channel,
            request: request.clone(),
        });
        Ok(self.fast_reply.clone())
    }

    fn set_config(&mut self, channel: u32, parameter: u32, value: u32) -> Result<(), Status> {
        if let Some(status) = self.fail_set_config {
            return Err(status);
        }
        self.calls.push(Call::SetConfig {
            channel,
            parameter,
            value,
        });
        Ok(())
    }

    fn read_pin_voltage_mv(&mut self, device: u32, pin: u32) -> Result<u32, Status> {
        self.calls.push(Call::PinVoltage { device, pin });
        Ok(self.millivolts)
    }

    fn last_error(&mut self) -> String {
        self.description.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::j2534::constants::CONNECTOR_J1962;

    fn request(protocol_id: u32, flags: u32, pins: &[u32]) -> ConnectRequest {
        ConnectRequest {
            protocol_id,
            flags,
            baud_rate: 500_000,
            connector: CONNECTOR_J1962,
            pins: pins.to_vec(),
        }
    }

    #[test]
    fn connect_refuses_a_wrong_pin_count_and_records_nothing() {
        let mut api = FakeApi::default();

        assert_eq!(
            api.connect(1, &request(PROTOCOL_CAN, 0, &[6])),
            Err(ERR_RESOURCE_CONFLICT)
        );
        assert!(api.calls.is_empty());
    }

    #[test]
    fn k_line_pin_count_depends_on_k_line_only() {
        let mut api = FakeApi::default();

        assert!(
            api.connect(1, &request(PROTOCOL_ISO14230, FLAG_K_LINE_ONLY, &[7]))
                .is_ok()
        );
        assert_eq!(
            api.connect(1, &request(PROTOCOL_ISO9141, 0, &[7])),
            Err(ERR_RESOURCE_CONFLICT)
        );
        assert!(
            api.connect(1, &request(PROTOCOL_ISO9141, 0, &[7, 15]))
                .is_ok()
        );
    }

    #[test]
    fn five_baud_init_is_refused_on_a_channel_that_is_not_k_line() {
        let mut api = FakeApi::default();
        let can = api
            .connect(1, &request(PROTOCOL_CAN, 0, &[6, 14]))
            .expect("CAN connect");
        let kline = api
            .connect(1, &request(PROTOCOL_ISO14230, FLAG_K_LINE_ONLY, &[7]))
            .expect("K-Line connect");

        assert_eq!(
            api.five_baud_init(can, 0x33),
            Err(ERR_IOCTL_ID_NOT_SUPPORTED)
        );
        assert!(api.five_baud_init(kline, 0x33).is_ok());
        let five_baud = api
            .calls
            .iter()
            .filter(|call| matches!(call, Call::FiveBaud { .. }))
            .count();
        assert_eq!(five_baud, 1);
    }
}
