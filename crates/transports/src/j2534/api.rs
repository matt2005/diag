// SPDX-License-Identifier: GPL-3.0-only
//! The J2534 API as safe Rust, one method per API function.
//!
//! [`Library`](super::Library) implements this over a loaded DLL. Tests implement
//! it with an in-memory fake, so the transport logic runs without an adapter.
//! Each method returns the API status as `Err` unless the call succeeded.

use super::constants::Status;

/// One message in the API's own layout, with the data copied out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawMessage {
    pub protocol_id: u32,
    pub rx_status: u32,
    pub tx_flags: u32,
    /// Free-running microsecond counter from power-up (SAE §7.2.1).
    pub timestamp_us: u32,
    pub data: Vec<u8>,
}

/// The arguments of PassThruConnect, after validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectRequest {
    pub protocol_id: u32,
    pub flags: u32,
    pub baud_rate: u32,
    pub connector: u32,
    pub pins: Vec<u32>,
}

/// The ISO 15765 channel descriptor (§9.19). Addresses are 4 CAN ID bytes,
/// most significant first, plus the extended address byte when the flag is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iso15765Descriptor {
    pub local_tx_flags: u32,
    pub remote_tx_flags: u32,
    pub local_address: [u8; 5],
    pub remote_address: [u8; 5],
}

/// The API's version strings, as returned by PassThruReadVersion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub firmware: String,
    pub dll: String,
    pub api: String,
}

pub trait Api {
    /// PassThruOpen. `name` is the full `J2534-1:` designation.
    fn open(&mut self, name: &str) -> Result<u32, Status>;

    fn close(&mut self, device: u32) -> Result<(), Status>;

    fn read_version(&mut self, device: u32) -> Result<Version, Status>;

    fn connect(&mut self, device: u32, request: &ConnectRequest) -> Result<u32, Status>;

    fn disconnect(&mut self, channel: u32) -> Result<(), Status>;

    fn logical_connect(
        &mut self,
        physical: u32,
        protocol_id: u32,
        flags: u32,
        descriptor: &Iso15765Descriptor,
    ) -> Result<u32, Status>;

    fn logical_disconnect(&mut self, channel: u32) -> Result<(), Status>;

    /// PassThruReadMsgs. Returns the messages read, which may be none when the
    /// wait ended with nothing queued. Errors other than that are `Err`.
    fn read_msgs(
        &mut self,
        channel: u32,
        max: usize,
        timeout_ms: u32,
    ) -> Result<Vec<RawMessage>, Status>;

    /// PassThruQueueMsgs. Returns how many messages were queued.
    fn queue_msgs(&mut self, channel: u32, messages: &[RawMessage]) -> Result<usize, Status>;

    /// PassThruStartMsgFilter. Returns the filter ID.
    fn start_msg_filter(
        &mut self,
        channel: u32,
        filter_type: u32,
        mask: &RawMessage,
        pattern: &RawMessage,
    ) -> Result<u32, Status>;

    fn stop_msg_filter(&mut self, channel: u32, filter_id: u32) -> Result<(), Status>;

    /// FIVE_BAUD_INIT on a K-Line channel. Returns the two key bytes.
    fn five_baud_init(&mut self, channel: u32, address: u8) -> Result<[u8; 2], Status>;

    /// FAST_INIT on an ISO 14230 channel. Returns the ECU's reply.
    fn fast_init(&mut self, channel: u32, request: &RawMessage) -> Result<Vec<u8>, Status>;

    /// SET_CONFIG for one parameter on a channel (§7.4.2).
    fn set_config(&mut self, channel: u32, parameter: u32, value: u32) -> Result<(), Status>;

    /// READ_PIN_VOLTAGE on the device. Returns millivolts.
    fn read_pin_voltage_mv(&mut self, device: u32, pin: u32) -> Result<u32, Status>;

    /// PassThruGetLastError: the description for the most recent failure.
    fn last_error(&mut self) -> String;
}
