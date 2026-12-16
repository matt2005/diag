// SPDX-License-Identifier: GPL-3.0-only
//! The J2534 transport: one device, one physical channel, and optionally one
//! ISO 15765 logical channel on that physical channel.
//!
//! Each core [`Bus`] maps onto one connect sequence. Physical channels that
//! carry raw messages get a pass-all filter, because J2534's default is to pass
//! nothing (SAE §7.3.14). ISO 15765 logical channels need no filter. Their
//! descriptor already names the addresses they accept.

use std::time::{Duration, Instant};

use opencardev_core::{
    Bus, CanIdWidth, Capabilities, CoreError, Frame, IsoTpAddressing, KLines, KwpInit, Transport,
    TransportReason,
};

use super::api::{Api, ConnectRequest, Iso15765Descriptor, RawMessage, Version};
use super::constants::*;
use super::profile::supports_echo;

/// The connection the transport holds while a bus is open.
#[derive(Debug, Clone, Copy)]
struct Connection {
    bus: Bus,
    physical: u32,
    logical: Option<u32>,
}

/// Extends the adapter's 32-bit microsecond counter, which wraps about every
/// 71 minutes, into a 64-bit one.
///
/// The adapter's step from the last message is known only modulo 2^32. The host's
/// elapsed time between the two deliveries picks the wrap count whose step is
/// closest to it. This is correct only while each frame is returned by `receive`
/// within 35 minutes of arriving at the adapter, half a wrap. The firmware holds
/// received messages until the host reads them, so a caller that falls behind can
/// break this. Nothing here detects that case. A small backward step (a slightly
/// out-of-order message) is still read as a negative step, not as a wrap, because
/// the host's elapsed time is then near zero.
#[derive(Debug, Default)]
struct Clock {
    /// The last raw counter value, its extended value, and the host instant it
    /// was delivered.
    last: Option<(u32, u64, Instant)>,
}

impl Clock {
    fn micros(&mut self, raw_us: u32, now: Instant) -> u64 {
        let extended = match self.last {
            None => u64::from(raw_us),
            Some((last_raw, last_extended, last_host)) => {
                let step = i64::from(raw_us.wrapping_sub(last_raw) as i32);
                let host = i64::try_from(now.saturating_duration_since(last_host).as_micros())
                    .unwrap_or(i64::MAX);
                // The wrap count that brings the step closest to the host's elapsed time.
                let wraps = host
                    .saturating_sub(step)
                    .saturating_add(1i64 << 31)
                    .div_euclid(1i64 << 32);
                let delta = step.saturating_add(wraps.saturating_mul(1i64 << 32));
                last_extended.saturating_add_signed(delta)
            }
        };
        self.last = Some((raw_us, extended, now));
        extended
    }
}

/// A J2534 device exposed through the core [`Transport`] port.
///
/// Dropping the transport disconnects any open channel and closes the device,
/// so the adapter is released even when the session is dropped on an error path.
pub struct J2534Transport<A: Api> {
    api: A,
    device: u32,
    capabilities: Capabilities,
    /// The open channels. The first is the one `connect` opened, on a physical channel; each later one
    /// is an ISO 15765 channel on that same physical channel (`connect_channel`). Every channel shares
    /// the physical channel, so it is released once.
    connections: Vec<Connection>,
    /// The index of the channel `send` and `receive` use.
    selected: usize,
    clock: Clock,
    /// Ask the adapter to echo our transmissions on the next connect.
    echo: bool,
}

impl<A: Api> J2534Transport<A> {
    /// Opens the device named `device_name`. The designation `J2534-1:` is added
    /// for you. An empty name selects the default device (§7.3.3).
    ///
    /// The transport starts with the empty capability set, so every bus is refused
    /// before connect (AD-7, D3). The caller cannot supply a set: a driver is not
    /// trusted to honour a profile because a frontend chose it. Only the identity
    /// path in [`crate::opendiag_fw`] replaces the set, after it has read the
    /// adapter's version. Reading the version and the pin 16 voltage need no
    /// capability, so they work on any driver.
    pub fn open(mut api: A, device_name: &str) -> Result<Self, CoreError> {
        let name = format!("J2534-1:{device_name}");
        let device = api
            .open(&name)
            .map_err(|code| adapter_error(&mut api, code))?;
        Ok(Self {
            api,
            device,
            capabilities: Capabilities::most_restrictive(),
            connections: Vec::new(),
            selected: 0,
            clock: Clock::default(),
            echo: false,
        })
    }

    /// Asks the adapter to echo our own transmissions as received frames with
    /// `Frame::echo` set. It takes effect on the next `connect` and is off by
    /// default. A bus the profile does not declare echo for is refused at connect,
    /// before any API call (AD-7).
    pub fn set_echo(&mut self, enabled: bool) {
        self.echo = enabled;
    }

    /// Replaces the declared capabilities.
    ///
    /// Crate-private, and [`Self::open`] takes no set, so a frontend cannot hand a
    /// transport a profile (AD-7): only the identity path in [`crate::opendiag_fw`]
    /// calls this outside tests, after it has read the adapter's version. Refused
    /// while a bus is connected, because the
    /// open channel was checked against the old set; swapping the set under it
    /// would leave a bus running that the new set may not declare.
    pub(crate) fn declare(&mut self, capabilities: Capabilities) -> Result<(), CoreError> {
        self.refuse_declare_while_connected()?;
        self.capabilities = capabilities;
        Ok(())
    }

    /// The refusal [`Self::declare`] gives while a bus is connected, without the
    /// change, so the identity path can refuse before it reads anything.
    pub(crate) fn refuse_declare_while_connected(&self) -> Result<(), CoreError> {
        if !self.connections.is_empty() {
            return Err(CoreError::Unsupported {
                capability: "a capability change while a bus is connected",
            });
        }
        Ok(())
    }

    /// The API, so tests outside this module can see the calls a fake recorded.
    #[cfg(test)]
    pub(crate) fn api(&self) -> &A {
        &self.api
    }

    /// The API, so tests outside this module can change what a fake returns.
    #[cfg(test)]
    pub(crate) fn api_mut(&mut self) -> &mut A {
        &mut self.api
    }

    pub fn read_version(&mut self) -> Result<Version, CoreError> {
        self.api
            .read_version(self.device)
            .map_err(|code| self.fail(code))
    }

    /// Battery voltage on pin 16 (VBATT), in millivolts (§6.1.2, §7.4.3).
    pub fn battery_voltage_mv(&mut self) -> Result<u32, CoreError> {
        self.api
            .read_pin_voltage_mv(self.device, PIN_VBATT)
            .map_err(|code| self.fail(code))
    }

    fn connect_physical(
        &mut self,
        protocol_id: u32,
        flags: u32,
        baud_rate: u32,
        pins: &[u32],
    ) -> Result<u32, CoreError> {
        let request = ConnectRequest {
            protocol_id,
            flags,
            baud_rate,
            connector: CONNECTOR_J1962,
            pins: pins.to_vec(),
        };
        self.api
            .connect(self.device, &request)
            .map_err(|code| self.fail(code))
    }

    /// A pass filter that accepts every message on a physical channel (§7.3.14).
    fn pass_all(
        &mut self,
        channel: u32,
        protocol_id: u32,
        tx_flags: u32,
        length: usize,
    ) -> Result<(), CoreError> {
        let zeros = RawMessage {
            protocol_id,
            tx_flags,
            data: vec![0; length],
            ..RawMessage::default()
        };
        self.api
            .start_msg_filter(channel, FILTER_PASS, &zeros, &zeros)
            .map(|_| ())
            .map_err(|code| self.fail(code))
    }

    /// Opens a physical channel and its pass-all filter. Any failure after the
    /// connect disconnects the channel, so the adapter is not left with a claim.
    fn open_physical_passing_all(
        &mut self,
        protocol_id: u32,
        flags: u32,
        baud_rate: u32,
        pins: &[u32],
        filter_length: usize,
    ) -> Result<u32, CoreError> {
        let physical = self.connect_physical(protocol_id, flags, baud_rate, pins)?;
        // The filter accepts a flag only on CAN, and only the 29-bit one. The K-Line
        // and J1850 connect flags would make the firmware refuse the filter
        // (main/j2534.c:1706-1709), after the bus is already claimed.
        let filter_flags = if protocol_id == PROTOCOL_CAN {
            flags
        } else {
            0
        };
        if let Err(error) = self.pass_all(physical, protocol_id, filter_flags, filter_length) {
            let _ = self.api.disconnect(physical);
            return Err(error);
        }
        Ok(physical)
    }

    fn open_bus(&mut self, bus: &Bus) -> Result<Connection, CoreError> {
        match *bus {
            Bus::RawCan {
                id_width,
                bitrate_bps,
            } => {
                let flags = id_flags(id_width);
                let physical = self.open_physical_passing_all(
                    PROTOCOL_CAN,
                    flags,
                    bitrate_bps,
                    &[PIN_CAN_HIGH, PIN_CAN_LOW],
                    CAN_ID_LENGTH,
                )?;
                Ok(Connection {
                    bus: *bus,
                    physical,
                    logical: None,
                })
            }
            Bus::IsoTp {
                bitrate_bps,
                addressing,
            } => {
                let width = id_flags(addressing.id_width);
                let physical = self.connect_physical(
                    PROTOCOL_CAN,
                    width,
                    bitrate_bps,
                    &[PIN_CAN_HIGH, PIN_CAN_LOW],
                )?;
                // Local is the ID the adapter receives on, and remote is the ID it
                // transmits to (SAE §7.3.7.5). The firmware maps them the same way.
                self.logical_on(physical, bus).inspect_err(|_| {
                    let _ = self.api.disconnect(physical);
                })
            }
            Bus::J1850Vpw => {
                let physical = self.open_physical_passing_all(
                    PROTOCOL_J1850VPW,
                    0,
                    bus.bitrate_bps(),
                    &[PIN_J1850_BUS_POSITIVE],
                    1,
                )?;
                Ok(Connection {
                    bus: *bus,
                    physical,
                    logical: None,
                })
            }
            Bus::J1850Pwm => {
                let physical = self.open_physical_passing_all(
                    PROTOCOL_J1850PWM,
                    0,
                    bus.bitrate_bps(),
                    &[PIN_J1850_BUS_POSITIVE, PIN_J1850_BUS_NEGATIVE],
                    1,
                )?;
                Ok(Connection {
                    bus: *bus,
                    physical,
                    logical: None,
                })
            }
            Bus::Iso9141 {
                bitrate_bps,
                lines,
                checksum,
            } => {
                let physical = self.open_physical_passing_all(
                    PROTOCOL_ISO9141,
                    kline_flags(lines, checksum),
                    bitrate_bps,
                    kline_pins(lines),
                    1,
                )?;
                Ok(Connection {
                    bus: *bus,
                    physical,
                    logical: None,
                })
            }
            Bus::Iso14230 {
                bitrate_bps,
                lines,
                checksum,
                ..
            } => {
                let physical = self.open_physical_passing_all(
                    PROTOCOL_ISO14230,
                    kline_flags(lines, checksum),
                    bitrate_bps,
                    kline_pins(lines),
                    1,
                )?;
                Ok(Connection {
                    bus: *bus,
                    physical,
                    logical: None,
                })
            }
        }
    }

    /// The ISO 15765 channel for `bus` on `physical`. A failure leaves `physical` open, because a
    /// caller that shares it with other channels must not release it here.
    fn logical_on(&mut self, physical: u32, bus: &Bus) -> Result<Connection, CoreError> {
        let Bus::IsoTp { addressing, .. } = *bus else {
            return Err(CoreError::InvalidArgument {
                what: "bus is not an ISO 15765 bus",
            });
        };
        // Local is the ID the adapter receives on, and remote is the ID it
        // transmits to (SAE §7.3.7.5). The firmware maps them the same way.
        let extended = addressing.extended.map(|e| (e.receive, e.transmit));
        let flags = iso_tp_flags(&addressing);
        let descriptor = Iso15765Descriptor {
            local_tx_flags: flags,
            remote_tx_flags: iso_tp_remote_flags(&addressing),
            local_address: address_bytes(addressing.receive_id, extended.map(|e| e.0)),
            remote_address: address_bytes(addressing.transmit_id, extended.map(|e| e.1)),
        };
        match self
            .api
            .logical_connect(physical, PROTOCOL_ISO15765_LOGICAL, 0, &descriptor)
        {
            Ok(logical) => Ok(Connection {
                bus: *bus,
                physical,
                logical: Some(logical),
            }),
            Err(code) => Err(self.fail(code)),
        }
    }

    fn connection(&self) -> Result<Connection, CoreError> {
        self.connections
            .get(self.selected)
            .copied()
            .ok_or(CoreError::SessionClosed)
    }

    /// Maps a failed API call and, when the device has gone, forgets the channel.
    /// Otherwise a later connect would report a second channel on a dead session.
    fn fail(&mut self, code: Status) -> CoreError {
        let error = adapter_error(&mut self.api, code);
        if let CoreError::Transport { .. } = error {
            self.connections.clear();
        }
        error
    }

    fn frame(&mut self, message: RawMessage) -> Frame {
        Frame {
            timestamp_ms: self.clock.micros(message.timestamp_us, Instant::now()) / 1000,
            bytes: message.data,
            echo: message.rx_status & RX_STATUS_TX_MSG_TYPE != 0,
            error_indication: message.rx_status & RX_STATUS_ERROR_INDICATION != 0,
            buffer_overflow: message.rx_status & RX_STATUS_BUFFER_OVERFLOW != 0,
            padding_error: message.rx_status & RX_STATUS_ISO15765_PADDING_ERROR != 0,
        }
    }
}

impl<A: Api> Transport for J2534Transport<A> {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn connect(&mut self, bus: &Bus) -> Result<(), CoreError> {
        if !self.connections.is_empty() {
            return Err(CoreError::Unsupported {
                capability: "a second channel on one transport",
            });
        }
        // The session checks first, but the transport must not trust its caller
        // to have done so (AD-7).
        self.capabilities.check(bus)?;
        if self.echo && !supports_echo(bus.kind()) {
            return Err(CoreError::Unsupported {
                capability: "echo on this bus",
            });
        }
        let connection = self.open_bus(bus)?;
        if self.echo
            && let Err(code) = self.api.set_config(
                connection.physical,
                CONFIG_ECHO_PHYSICAL_CHANNEL_TX,
                ENABLE_ECHO,
            )
        {
            // The adapter refused the echo, so release the channel it just claimed.
            let error = self.fail(code);
            let _ = self.api.disconnect(connection.physical);
            return Err(error);
        }
        self.connections.push(connection);
        Ok(())
    }

    fn connect_channel(&mut self, bus: &Bus) -> Result<usize, CoreError> {
        let first = *self.connections.first().ok_or(CoreError::SessionClosed)?;
        // A later channel rides the physical channel `connect` opened, so its bus must be that bus:
        // the same ISO 15765 bit rate and identifier width, or the physical channel cannot carry it.
        let same_physical_bus = matches!(bus, Bus::IsoTp { .. })
            && bus.bitrate_bps() == first.bus.bitrate_bps()
            && matches!(
                (bus, &first.bus),
                (Bus::IsoTp { addressing: a, .. }, Bus::IsoTp { addressing: b, .. })
                    if a.id_width == b.id_width
            );
        if !same_physical_bus {
            return Err(CoreError::Unsupported {
                capability: "a second channel on another physical bus",
            });
        }
        self.capabilities.check(bus)?;
        let connection = self.logical_on(first.physical, bus)?;
        self.connections.push(connection);
        Ok(self.connections.len() - 1)
    }

    fn select_channel(&mut self, index: usize) -> Result<(), CoreError> {
        if index >= self.connections.len() {
            return Err(CoreError::InvalidArgument {
                what: "no open channel at that index",
            });
        }
        self.selected = index;
        Ok(())
    }

    fn disconnect(&mut self) {
        // Teardown continues past errors so the adapter is always released. This
        // runs from `Drop`, where there is nowhere to report them. Disconnecting
        // the physical channel also resets its filters (§7.3.6).
        let connections = std::mem::take(&mut self.connections);
        self.selected = 0;
        for connection in &connections {
            if let Some(logical) = connection.logical {
                let _ = self.api.logical_disconnect(logical);
            }
        }
        if let Some(first) = connections.first() {
            let _ = self.api.disconnect(first.physical);
        }
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        let connection = self.connection()?;
        let channel = connection.logical.unwrap_or(connection.physical);
        // Each message must carry the same width, address-type and padding bits as the
        // descriptor's remote flags, or the firmware refuses it (main/j2534.c:351-352).
        let tx_flags = match connection.bus {
            Bus::RawCan { id_width, .. } => id_flags(id_width),
            Bus::IsoTp { addressing, .. } => iso_tp_remote_flags(&addressing),
            _ => 0,
        };
        let message = RawMessage {
            protocol_id: protocol_of(&connection.bus),
            tx_flags,
            data: bytes.to_vec(),
            ..RawMessage::default()
        };
        let queued = self
            .api
            .queue_msgs(channel, std::slice::from_ref(&message))
            .map_err(|code| self.fail(code))?;
        if queued != 1 {
            return Err(CoreError::Adapter {
                code: ERR_BUFFER_FULL,
                description: "the adapter queued no message".to_string(),
            });
        }
        Ok(())
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Frame>, CoreError> {
        let connection = self.connection()?;
        let channel = connection.logical.unwrap_or(connection.physical);
        // A timeout too large for an Instant means no deadline: the loop ends only on a frame.
        let deadline = Instant::now().checked_add(timeout);
        loop {
            // Longer waits are split, because the API caps one wait at 30 s (§7.3.10.2).
            let remaining = deadline.map_or(Duration::MAX, |deadline| {
                deadline.saturating_duration_since(Instant::now())
            });
            let wait_ms = remaining.as_millis().min(u128::from(READ_TIMEOUT_MAX_MS)) as u32;
            let messages = self
                .api
                .read_msgs(channel, 1, wait_ms)
                .map_err(|code| self.fail(code))?;
            // A partial indication is not a message, so it falls through to the
            // deadline check rather than restarting the loop unchecked.
            if let Some(message) = messages.into_iter().next()
                && !is_partial_indication(message.rx_status)
            {
                return Ok(Some(self.frame(message)));
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Ok(None);
            }
        }
    }

    fn five_baud_init(&mut self, address: u8) -> Result<[u8; 2], CoreError> {
        let connection = self.connection()?;
        match connection.bus {
            Bus::Iso9141 { .. }
            | Bus::Iso14230 {
                init: KwpInit::FiveBaud,
                ..
            } => {
                // The adapter cannot sync the five-baud wake-up outside this range,
                // and would fail only after the bus is claimed (kline_codec.c:20-21).
                // This gates the configured rate. The rate the ECU actually syncs at is
                // not checked here (review item 20).
                let rate = connection.bus.bitrate_bps();
                if !(FIVE_BAUD_SYNC_MIN_BPS..=FIVE_BAUD_SYNC_MAX_BPS).contains(&rate) {
                    return Err(CoreError::InvalidArgument {
                        what: "five-baud init needs a bus rate between 1128 and 11024 bit/s",
                    });
                }
                self.api
                    .five_baud_init(connection.physical, address)
                    .map_err(|code| self.fail(code))
            }
            _ => Err(CoreError::Unsupported {
                capability: "five-baud init on this bus",
            }),
        }
    }

    fn fast_init(&mut self, request: &[u8]) -> Result<Vec<u8>, CoreError> {
        let connection = self.connection()?;
        match connection.bus {
            Bus::Iso14230 {
                init: KwpInit::Fast,
                ..
            } => {
                let message = RawMessage {
                    protocol_id: PROTOCOL_ISO14230,
                    data: request.to_vec(),
                    ..RawMessage::default()
                };
                self.api
                    .fast_init(connection.physical, &message)
                    .map_err(|code| self.fail(code))
            }
            _ => Err(CoreError::Unsupported {
                capability: "fast init on this bus",
            }),
        }
    }
}

impl<A: Api> Drop for J2534Transport<A> {
    fn drop(&mut self) {
        self.disconnect();
        let _ = self.api.close(self.device);
    }
}

/// Start-of-message and break indications are not complete messages. On an ISO
/// 15765 channel the start indication carries a partial assembly, so passing it
/// on would give the service layer an incomplete message (AD-6). The complete
/// message follows without the start bit. Error indications are kept.
fn is_partial_indication(rx_status: u32) -> bool {
    rx_status & (RX_STATUS_START_OF_MESSAGE | RX_STATUS_BREAK) != 0
        && rx_status & RX_STATUS_ERROR_INDICATION == 0
}

/// The TxFlags of an ISO 15765 message on this channel: the ID width, plus the
/// address-type bit when extended addressing is in use.
fn iso_tp_flags(addressing: &IsoTpAddressing) -> u32 {
    let addr_type = if addressing.extended.is_some() {
        TX_FLAG_ISO15765_ADDR_TYPE
    } else {
        0
    };
    id_flags(addressing.id_width) | addr_type
}

/// The remote TxFlags of an ISO 15765 channel: [`iso_tp_flags`] plus frame padding.
/// The descriptor and every message written on the channel use these bits, since
/// the firmware compares a multi-frame message's flags with the channel's remote flags.
fn iso_tp_remote_flags(addressing: &IsoTpAddressing) -> u32 {
    iso_tp_flags(addressing) | TX_FLAG_ISO15765_FRAME_PAD
}

/// CAN filter and channel flags for an ID width. Both are the same bit.
fn id_flags(width: CanIdWidth) -> u32 {
    match width {
        CanIdWidth::Bits11 => 0,
        CanIdWidth::Bits29 => FLAG_CAN_29BIT_ID,
    }
}

/// Filter length for raw CAN: the 4-byte CAN identifier.
const CAN_ID_LENGTH: usize = 4;

/// The lowest bit rate the adapter can sync a five-baud init at: 1200 * 94 / 100
/// (main/kline_codec.c:20-21).
const FIVE_BAUD_SYNC_MIN_BPS: u32 = 1_128;

/// The highest bit rate the adapter can sync a five-baud init at: 10400 * 106 / 100
/// (main/kline_codec.c:20-21).
const FIVE_BAUD_SYNC_MAX_BPS: u32 = 11_024;

fn protocol_of(bus: &Bus) -> u32 {
    match bus {
        Bus::RawCan { .. } => PROTOCOL_CAN,
        Bus::IsoTp { .. } => PROTOCOL_ISO15765_LOGICAL,
        Bus::J1850Vpw => PROTOCOL_J1850VPW,
        Bus::J1850Pwm => PROTOCOL_J1850PWM,
        Bus::Iso9141 { .. } => PROTOCOL_ISO9141,
        Bus::Iso14230 { .. } => PROTOCOL_ISO14230,
    }
}

fn kline_flags(lines: KLines, checksum: bool) -> u32 {
    let mut flags = 0;
    if lines == KLines::KOnly {
        flags |= FLAG_K_LINE_ONLY;
    }
    if !checksum {
        flags |= FLAG_CHECKSUM_DISABLED;
    }
    flags
}

fn kline_pins(lines: KLines) -> &'static [u32] {
    match lines {
        KLines::KOnly => &[PIN_K_LINE],
        KLines::KAndL => &[PIN_K_LINE, PIN_L_LINE],
    }
}

/// A CAN ID as the 4 address bytes of the channel descriptor, most significant
/// first, followed by the extended address byte when present (§9.19).
fn address_bytes(id: u32, extended: Option<u8>) -> [u8; 5] {
    [
        (id >> 24) as u8,
        (id >> 16) as u8,
        (id >> 8) as u8,
        id as u8,
        extended.unwrap_or(0),
    ]
}

/// Maps a failed API call onto the core error type. The adapter's own
/// description is kept, so a refusal can be traced to a specific status.
fn adapter_error<A: Api>(api: &mut A, code: Status) -> CoreError {
    if code == ERR_DEVICE_NOT_CONNECTED {
        return CoreError::Transport {
            reason: TransportReason::Disconnected,
        };
    }
    let detail = api.last_error();
    let description = if detail.is_empty() {
        status_name(code).to_string()
    } else {
        format!("{}: {detail}", status_name(code))
    };
    CoreError::Adapter { code, description }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use opencardev_core::{CoreError, ExtendedAddress, IsoTpAddressing, KwpInit, Session};

    use super::*;
    use crate::j2534::opendiag_capabilities;
    use crate::j2534::testing::{Call, FakeApi};

    /// Opens the fake and declares the OpenDIAG profile through the crate-private
    /// `declare`, as the identity path would. These tests check the transport
    /// against the profile, not the identity gate, which `opendiag_fw` tests.
    fn open(api: FakeApi) -> J2534Transport<FakeApi> {
        let mut transport = J2534Transport::open(api, "").expect("open");
        transport
            .declare(opendiag_capabilities())
            .expect("declare before any bus is connected");
        transport
    }

    fn raw_can(id_width: CanIdWidth, bitrate_bps: u32) -> Bus {
        Bus::RawCan {
            id_width,
            bitrate_bps,
        }
    }

    fn iso_tp_11(receive_id: u32, transmit_id: u32) -> Bus {
        Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id,
                transmit_id,
                extended: None,
            },
        }
    }

    fn iso14230(init: KwpInit) -> Bus {
        iso14230_at(10_400, init)
    }

    fn iso14230_at(bitrate_bps: u32, init: KwpInit) -> Bus {
        Bus::Iso14230 {
            bitrate_bps,
            lines: KLines::KOnly,
            checksum: true,
            init,
        }
    }

    fn connect_request(
        protocol_id: u32,
        flags: u32,
        baud_rate: u32,
        pins: &[u32],
    ) -> ConnectRequest {
        ConnectRequest {
            protocol_id,
            flags,
            baud_rate,
            connector: CONNECTOR_J1962,
            pins: pins.to_vec(),
        }
    }

    fn has_filter(calls: &[Call]) -> bool {
        calls
            .iter()
            .any(|call| matches!(call, Call::StartFilter { .. }))
    }

    fn has_five_baud(calls: &[Call]) -> bool {
        calls
            .iter()
            .any(|call| matches!(call, Call::FiveBaud { .. }))
    }

    /// The TxFlags of every filter the transport started, in order.
    fn filter_tx_flags(calls: &[Call]) -> Vec<u32> {
        calls
            .iter()
            .filter_map(|call| match call {
                Call::StartFilter { mask, .. } => Some(mask.tx_flags),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn open_names_the_device_with_the_j2534_designation() {
        let transport = open(FakeApi::default());
        assert_eq!(
            transport.api.calls,
            vec![Call::Open("J2534-1:".to_string())]
        );
    }

    #[test]
    fn raw_can_connects_on_pins_6_and_14_and_passes_everything() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        assert_eq!(
            transport.api.calls[1],
            Call::Connect {
                request: connect_request(PROTOCOL_CAN, 0, 500_000, &[6, 14]),
                channel: 1,
            }
        );
        let pass_all = RawMessage {
            protocol_id: PROTOCOL_CAN,
            data: vec![0; 4],
            ..RawMessage::default()
        };
        assert_eq!(
            transport.api.calls[2],
            Call::StartFilter {
                channel: 1,
                filter_type: FILTER_PASS,
                mask: pass_all.clone(),
                pattern: pass_all,
            }
        );
    }

    #[test]
    fn raw_can_29_bit_sets_the_width_flag_on_connect_filter_and_messages() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&raw_can(CanIdWidth::Bits29, 250_000))
            .expect("connect");
        transport
            .send(&[0x00, 0x00, 0x07, 0xE0, 0x3E, 0x00])
            .expect("send");

        let Call::Connect { request, .. } = &transport.api.calls[1] else {
            panic!("expected connect, got {:?}", transport.api.calls[1]);
        };
        assert_eq!(request.flags, FLAG_CAN_29BIT_ID);
        assert_eq!(request.baud_rate, 250_000);
        let Call::StartFilter { mask, .. } = &transport.api.calls[2] else {
            panic!("expected filter, got {:?}", transport.api.calls[2]);
        };
        assert_eq!(mask.tx_flags, FLAG_CAN_29BIT_ID);
        let Call::Queue { messages, .. } = transport.api.calls.last().expect("queue") else {
            panic!("expected queue");
        };
        assert_eq!(messages[0].tx_flags, FLAG_CAN_29BIT_ID);
        assert_eq!(messages[0].protocol_id, PROTOCOL_CAN);
    }

    #[test]
    fn iso_tp_opens_can_then_a_logical_channel_with_remote_as_transmit() {
        // Locks in review item 14 (open): the descriptor's remote address is the transmit ID.
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");

        assert_eq!(
            transport.api.calls[1],
            Call::Connect {
                request: connect_request(PROTOCOL_CAN, 0, 500_000, &[6, 14]),
                channel: 1,
            }
        );
        assert_eq!(
            transport.api.calls[2],
            Call::LogicalConnect {
                physical: 1,
                protocol_id: PROTOCOL_ISO15765_LOGICAL,
                flags: 0,
                descriptor: Iso15765Descriptor {
                    local_tx_flags: 0,
                    remote_tx_flags: TX_FLAG_ISO15765_FRAME_PAD,
                    local_address: [0, 0, 0x07, 0xE8, 0],
                    remote_address: [0, 0, 0x07, 0xE0, 0],
                },
                channel: 2,
            }
        );
        assert!(!has_filter(&transport.api.calls));
    }

    #[test]
    fn iso_tp_extended_addressing_sets_addr_type_and_the_extra_byte() {
        let bus = Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits29,
                receive_id: 0x18DA_F110,
                transmit_id: 0x18DA_10F1,
                extended: Some(ExtendedAddress {
                    receive: 0xF1,
                    transmit: 0x10,
                }),
            },
        };
        let mut transport = open(FakeApi::default());
        transport.connect(&bus).expect("connect");

        let Call::Connect { request, .. } = &transport.api.calls[1] else {
            panic!("expected connect");
        };
        assert_eq!(request.flags, FLAG_CAN_29BIT_ID);
        let Call::LogicalConnect { descriptor, .. } = &transport.api.calls[2] else {
            panic!("expected logical connect");
        };
        let width_and_addr_type = FLAG_CAN_29BIT_ID | TX_FLAG_ISO15765_ADDR_TYPE;
        assert_eq!(descriptor.local_tx_flags, width_and_addr_type);
        assert_eq!(
            descriptor.remote_tx_flags,
            width_and_addr_type | TX_FLAG_ISO15765_FRAME_PAD
        );
        assert_eq!(descriptor.local_address, [0x18, 0xDA, 0xF1, 0x10, 0xF1]);
        assert_eq!(descriptor.remote_address, [0x18, 0xDA, 0x10, 0xF1, 0x10]);
    }

    #[test]
    fn j1850_vpw_is_fixed_at_10400_on_pin_2() {
        let mut transport = open(FakeApi::default());
        transport.connect(&Bus::J1850Vpw).expect("connect");

        assert_eq!(
            transport.api.calls[1],
            Call::Connect {
                request: connect_request(PROTOCOL_J1850VPW, 0, 10_400, &[2]),
                channel: 1,
            }
        );
    }

    #[test]
    fn j1850_pwm_is_fixed_at_41600_on_pins_2_and_10() {
        let mut transport = open(FakeApi::default());
        transport.connect(&Bus::J1850Pwm).expect("connect");

        assert_eq!(
            transport.api.calls[1],
            Call::Connect {
                request: connect_request(PROTOCOL_J1850PWM, 0, 41_600, &[2, 10]),
                channel: 1,
            }
        );
    }

    #[test]
    fn iso9141_on_the_k_line_alone_sets_the_k_only_flag_and_one_pin() {
        let bus = Bus::Iso9141 {
            bitrate_bps: 10_400,
            lines: KLines::KOnly,
            checksum: true,
        };
        let mut transport = open(FakeApi::default());
        transport.connect(&bus).expect("connect");

        assert_eq!(
            transport.api.calls[1],
            Call::Connect {
                request: connect_request(PROTOCOL_ISO9141, FLAG_K_LINE_ONLY, 10_400, &[7]),
                channel: 1,
            }
        );
        assert_eq!(filter_tx_flags(&transport.api.calls), vec![0]);
    }

    #[test]
    fn k_line_filter_carries_no_connect_flags_when_checksum_is_off() {
        // The firmware refuses a filter that carries K_ONLY or CHECKSUM_DISABLED
        // (main/j2534.c:1706-1709), so the filter must have TxFlags 0.
        let bus = Bus::Iso14230 {
            bitrate_bps: 10_400,
            lines: KLines::KOnly,
            checksum: false,
            init: KwpInit::FiveBaud,
        };
        let mut transport = open(FakeApi::default());
        transport.connect(&bus).expect("connect");

        assert_eq!(
            transport.api.calls[1],
            Call::Connect {
                request: connect_request(
                    PROTOCOL_ISO14230,
                    FLAG_K_LINE_ONLY | FLAG_CHECKSUM_DISABLED,
                    10_400,
                    &[7],
                ),
                channel: 1,
            }
        );
        assert_eq!(filter_tx_flags(&transport.api.calls), vec![0]);
    }

    #[test]
    fn j1850_filter_carries_no_flags() {
        let mut transport = open(FakeApi::default());
        transport.connect(&Bus::J1850Vpw).expect("connect");
        assert_eq!(filter_tx_flags(&transport.api.calls), vec![0]);

        let mut transport = open(FakeApi::default());
        transport.connect(&Bus::J1850Pwm).expect("connect");
        assert_eq!(filter_tx_flags(&transport.api.calls), vec![0]);
    }

    #[test]
    fn iso_tp_29_bit_send_matches_the_descriptor_remote_flags() {
        // The firmware refuses a message whose 29-bit flag differs from the
        // physical channel (main/j2534.c:333), so the send carries the same flag.
        let bus = Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits29,
                receive_id: 0x18DA_F110,
                transmit_id: 0x18DA_10F1,
                extended: None,
            },
        };
        let mut transport = open(FakeApi::default());
        transport.connect(&bus).expect("connect");
        transport
            .send(&[0x18, 0xDA, 0x10, 0xF1, 0x02, 0x3E, 0x00])
            .expect("send");

        let Call::LogicalConnect { descriptor, .. } = &transport.api.calls[2] else {
            panic!("expected logical connect");
        };
        let Call::Queue { messages, .. } = transport.api.calls.last().expect("queue") else {
            panic!("expected queue");
        };
        assert_eq!(
            messages[0].tx_flags,
            FLAG_CAN_29BIT_ID | TX_FLAG_ISO15765_FRAME_PAD
        );
        assert_eq!(messages[0].tx_flags, descriptor.remote_tx_flags);
    }

    #[test]
    fn iso_tp_extended_send_sets_the_address_type_flag() {
        // With extended addressing the firmware refuses a send that does not match
        // the descriptor's address-type bit (main/j2534.c:351-352).
        let bus = Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits29,
                receive_id: 0x18DA_F110,
                transmit_id: 0x18DA_10F1,
                extended: Some(ExtendedAddress {
                    receive: 0xF1,
                    transmit: 0x10,
                }),
            },
        };
        let mut transport = open(FakeApi::default());
        transport.connect(&bus).expect("connect");
        transport
            .send(&[0x18, 0xDA, 0x10, 0xF1, 0x10, 0x02, 0x3E, 0x00])
            .expect("send");

        let Call::Queue { messages, .. } = transport.api.calls.last().expect("queue") else {
            panic!("expected queue");
        };
        assert_eq!(
            messages[0].tx_flags,
            FLAG_CAN_29BIT_ID | TX_FLAG_ISO15765_ADDR_TYPE | TX_FLAG_ISO15765_FRAME_PAD
        );
    }

    #[test]
    fn iso14230_with_both_lines_and_no_checksum_sets_checksum_disabled() {
        let bus = Bus::Iso14230 {
            bitrate_bps: 10_400,
            lines: KLines::KAndL,
            checksum: false,
            init: KwpInit::FiveBaud,
        };
        let mut transport = open(FakeApi::default());
        transport.connect(&bus).expect("connect");

        assert_eq!(
            transport.api.calls[1],
            Call::Connect {
                request: connect_request(
                    PROTOCOL_ISO14230,
                    FLAG_CHECKSUM_DISABLED,
                    10_400,
                    &[7, 15]
                ),
                channel: 1,
            }
        );
    }

    #[test]
    fn five_baud_init_runs_on_the_k_line_and_returns_the_key_bytes() {
        let mut api = FakeApi::default();
        api.key_bytes = [0x08, 0x08];
        let mut transport = open(api);
        transport
            .connect(&iso14230(KwpInit::FiveBaud))
            .expect("connect");

        assert_eq!(transport.five_baud_init(0x33).expect("init"), [0x08, 0x08]);
        assert_eq!(
            transport.api.calls.last(),
            Some(&Call::FiveBaud {
                channel: 1,
                address: 0x33,
            })
        );
    }

    #[test]
    fn five_baud_init_is_refused_on_a_fast_init_bus_without_touching_the_adapter() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso14230(KwpInit::Fast))
            .expect("connect");
        let before = transport.api.calls.len();

        assert_eq!(
            transport.five_baud_init(0x33),
            Err(CoreError::Unsupported {
                capability: "five-baud init on this bus",
            })
        );
        assert_eq!(transport.api.calls.len(), before);
    }

    #[test]
    fn five_baud_init_is_refused_above_the_adapter_sync_range() {
        let bus = Bus::Iso14230 {
            bitrate_bps: 12_500,
            lines: KLines::KAndL,
            checksum: true,
            init: KwpInit::FiveBaud,
        };
        let mut transport = open(FakeApi::default());
        transport.connect(&bus).expect("connect");

        assert!(matches!(
            transport.five_baud_init(0x33),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(!has_five_baud(&transport.api.calls));
    }

    // OD-10. The connect range (1200 to 15625) is wider than the rates the firmware
    // syncs a five-baud init at (1128 to 11024). The floor of the connect range is
    // inside the sync range, so only the top of it is refused.
    #[test]
    fn five_baud_init_accepts_the_top_of_the_sync_range_and_refuses_one_bit_above() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso14230_at(11_024, KwpInit::FiveBaud))
            .expect("connect at the sync maximum");
        transport
            .five_baud_init(0x33)
            .expect("five-baud init at 11024 bit/s");
        transport.disconnect();

        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso14230_at(11_025, KwpInit::FiveBaud))
            .expect("connect at 11025 bit/s is inside the connect range");
        let before = transport.api.calls.len();
        assert!(matches!(
            transport.five_baud_init(0x33),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert_eq!(transport.api.calls.len(), before);
    }

    #[test]
    fn five_baud_init_accepts_the_floor_of_the_connect_range() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso14230_at(1_200, KwpInit::FiveBaud))
            .expect("connect at 1200 bit/s");
        transport
            .five_baud_init(0x33)
            .expect("five-baud init at 1200 bit/s");
    }

    #[test]
    fn fast_init_sends_the_request_and_returns_the_reply() {
        let mut api = FakeApi::default();
        api.fast_reply = vec![0x80, 0x00];
        let mut transport = open(api);
        transport
            .connect(&iso14230(KwpInit::Fast))
            .expect("connect");

        let request = [0x81, 0x11, 0xF1, 0x81];
        assert_eq!(
            transport.fast_init(&request).expect("init"),
            vec![0x80, 0x00]
        );
        assert_eq!(
            transport.api.calls.last(),
            Some(&Call::FastInit {
                channel: 1,
                request: RawMessage {
                    protocol_id: PROTOCOL_ISO14230,
                    data: request.to_vec(),
                    ..RawMessage::default()
                },
            })
        );
    }

    #[test]
    fn refused_rate_never_reaches_the_driver() {
        let mut transport = open(FakeApi::default());

        assert_eq!(
            transport.connect(&raw_can(CanIdWidth::Bits11, 800_000)),
            Err(CoreError::Unsupported {
                capability: "bit rate",
            })
        );
        assert!(transport.api.hardware_calls().is_empty());
    }

    fn set_config_calls(calls: &[Call]) -> Vec<&Call> {
        calls
            .iter()
            .filter(|call| matches!(call, Call::SetConfig { .. }))
            .collect()
    }

    // OD-15. Echo is off unless asked for, so a default connect sends no SET_CONFIG.
    #[test]
    fn echo_is_off_by_default_and_sends_no_set_config() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        assert!(set_config_calls(&transport.api.calls).is_empty());
    }

    #[test]
    fn echo_on_sends_one_set_config_after_the_filter() {
        let mut transport = open(FakeApi::default());
        transport.set_echo(true);
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        // Open, connect, filter, then the echo setting, on the physical channel.
        assert_eq!(
            transport.api.calls[3],
            Call::SetConfig {
                channel: 1,
                parameter: 0x31,
                value: 1,
            }
        );
        assert_eq!(set_config_calls(&transport.api.calls).len(), 1);
    }

    #[test]
    fn refused_echo_fails_the_connect_and_releases_the_channel() {
        let mut api = FakeApi::default();
        api.fail_set_config = Some(ERR_IOCTL_PARAM_ID_NOT_SUPPORTED);
        api.description = "no echo".to_string();
        let mut transport = open(api);
        transport.set_echo(true);

        assert_eq!(
            transport.connect(&raw_can(CanIdWidth::Bits11, 500_000)),
            Err(CoreError::Adapter {
                code: ERR_IOCTL_PARAM_ID_NOT_SUPPORTED,
                description: "ERR_IOCTL_PARAM_ID_NOT_SUPPORTED: no echo".to_string(),
            })
        );
        assert!(transport.api.calls.contains(&Call::Disconnect(1)));
        assert_eq!(transport.send(&[0x3E]), Err(CoreError::SessionClosed));
    }

    #[test]
    fn echo_on_a_bus_the_profile_does_not_declare_is_refused_before_any_api_call() {
        for bus in [
            iso_tp_11(0x7E8, 0x7E0),
            Bus::J1850Vpw,
            Bus::J1850Pwm,
            iso14230(KwpInit::Fast),
        ] {
            let mut transport = open(FakeApi::default());
            transport.set_echo(true);

            assert_eq!(
                transport.connect(&bus),
                Err(CoreError::Unsupported {
                    capability: "echo on this bus",
                })
            );
            assert!(transport.api.hardware_calls().is_empty());
        }
    }

    #[test]
    fn an_echoed_frame_arrives_with_the_echo_flag() {
        let mut api = FakeApi::default();
        api.inbox.push_back(RawMessage {
            protocol_id: PROTOCOL_CAN,
            rx_status: RX_STATUS_TX_MSG_TYPE,
            data: vec![0, 0, 0x07, 0xE0, 0x01, 0x00],
            ..RawMessage::default()
        });
        let mut transport = open(api);
        transport.set_echo(true);
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        let frame = transport
            .receive(Duration::from_millis(10))
            .expect("receive")
            .expect("frame");
        assert!(frame.echo);
        assert_eq!(frame.bytes, vec![0, 0, 0x07, 0xE0, 0x01, 0x00]);
    }

    #[test]
    fn send_queues_one_message_for_the_logical_channel() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");

        transport
            .send(&[0x00, 0x00, 0x07, 0xE0, 0x3E, 0x00])
            .expect("send");
        assert_eq!(
            transport.api.calls.last(),
            Some(&Call::Queue {
                channel: 2,
                messages: vec![RawMessage {
                    protocol_id: PROTOCOL_ISO15765_LOGICAL,
                    tx_flags: TX_FLAG_ISO15765_FRAME_PAD,
                    data: vec![0x00, 0x00, 0x07, 0xE0, 0x3E, 0x00],
                    ..RawMessage::default()
                }],
            })
        );
    }

    #[test]
    fn send_before_connect_reports_a_closed_session() {
        let mut transport = open(FakeApi::default());
        assert_eq!(transport.send(&[0x3E]), Err(CoreError::SessionClosed));
    }

    #[test]
    fn receive_skips_partial_and_break_indications_but_keeps_errors() {
        // Locks in review item 15 (open): partial and break indications are not returned as frames.
        let mut api = FakeApi::default();
        api.inbox.push_back(RawMessage {
            protocol_id: PROTOCOL_ISO15765_LOGICAL,
            rx_status: RX_STATUS_START_OF_MESSAGE,
            timestamp_us: 1_000,
            data: vec![0x10, 0x14, 0x62],
            ..RawMessage::default()
        });
        api.inbox.push_back(RawMessage {
            protocol_id: PROTOCOL_ISO9141,
            rx_status: RX_STATUS_BREAK,
            timestamp_us: 2_000,
            ..RawMessage::default()
        });
        api.inbox.push_back(RawMessage {
            protocol_id: PROTOCOL_ISO15765_LOGICAL,
            rx_status: RX_STATUS_ERROR_INDICATION,
            timestamp_us: 3_000,
            data: b"timeout".to_vec(),
            ..RawMessage::default()
        });
        api.inbox.push_back(RawMessage {
            protocol_id: PROTOCOL_ISO15765_LOGICAL,
            rx_status: 0,
            timestamp_us: 4_000,
            data: vec![0x62, 0xF1, 0x90],
            ..RawMessage::default()
        });
        let mut transport = open(api);
        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");

        let error = transport
            .receive(Duration::from_millis(10))
            .expect("receive")
            .expect("error frame");
        assert!(error.error_indication);
        assert_eq!(error.bytes, b"timeout".to_vec());

        let complete = transport
            .receive(Duration::from_millis(10))
            .expect("receive")
            .expect("complete frame");
        assert!(!complete.error_indication);
        assert_eq!(complete.bytes, vec![0x62, 0xF1, 0x90]);
    }

    #[test]
    fn receive_returns_the_frame_with_its_flags_and_a_millisecond_timestamp() {
        let mut api = FakeApi::default();
        api.inbox.push_back(RawMessage {
            protocol_id: PROTOCOL_CAN,
            rx_status: RX_STATUS_TX_MSG_TYPE | RX_STATUS_BUFFER_OVERFLOW,
            timestamp_us: 1_500_000,
            data: vec![0, 0, 0x07, 0xE8, 0x02, 0x7E, 0x00],
            ..RawMessage::default()
        });
        let mut transport = open(api);
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        assert_eq!(
            transport
                .receive(Duration::from_millis(10))
                .expect("receive"),
            Some(Frame {
                timestamp_ms: 1_500,
                bytes: vec![0, 0, 0x07, 0xE8, 0x02, 0x7E, 0x00],
                echo: true,
                error_indication: false,
                buffer_overflow: true,
                padding_error: false,
            })
        );
    }

    #[test]
    fn receive_reports_the_iso15765_padding_error_bit() {
        let mut api = FakeApi::default();
        api.inbox.push_back(RawMessage {
            protocol_id: PROTOCOL_CAN,
            rx_status: RX_STATUS_ISO15765_PADDING_ERROR,
            data: vec![0, 0, 0x07, 0xE8, 0x02, 0x7E, 0x00],
            ..RawMessage::default()
        });
        let mut transport = open(api);
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        let frame = transport
            .receive(Duration::from_millis(10))
            .expect("receive")
            .expect("frame");
        assert!(frame.padding_error);
        assert!(!frame.echo && !frame.error_indication && !frame.buffer_overflow);
    }

    #[test]
    fn receive_with_nothing_queued_returns_none_after_a_zero_wait() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        assert_eq!(
            transport.api.calls.last(),
            Some(&Call::ReadMsgs {
                channel: 1,
                max: 1,
                timeout_ms: 0,
            })
        );
    }

    #[test]
    fn receive_returns_none_at_its_deadline_after_partial_indications() {
        let mut api = FakeApi::default();
        for timestamp_us in [1_000, 2_000, 3_000] {
            api.inbox.push_back(RawMessage {
                protocol_id: PROTOCOL_ISO15765_LOGICAL,
                rx_status: RX_STATUS_START_OF_MESSAGE,
                timestamp_us,
                data: vec![0x10, 0x14, 0x62],
                ..RawMessage::default()
            });
        }
        let mut transport = open(api);
        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");

        assert_eq!(transport.receive(Duration::ZERO), Ok(None));
        let reads = transport
            .api
            .calls
            .iter()
            .filter(|call| matches!(call, Call::ReadMsgs { .. }))
            .count();
        assert_eq!(reads, 1);
        assert_eq!(transport.api.inbox.len(), 2);
    }

    #[test]
    fn receive_caps_each_wait_at_the_api_limit() {
        let mut api = FakeApi::default();
        api.inbox.push_back(RawMessage::default());
        let mut transport = open(api);
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        transport.receive(Duration::from_secs(60)).expect("receive");
        assert_eq!(
            transport.api.calls.last(),
            Some(&Call::ReadMsgs {
                channel: 1,
                max: 1,
                timeout_ms: READ_TIMEOUT_MAX_MS,
            })
        );
    }

    #[test]
    fn device_disconnect_during_a_read_is_transport_loss() {
        let mut api = FakeApi::default();
        api.fail_read = Some(ERR_DEVICE_NOT_CONNECTED);
        let mut transport = open(api);
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        assert_eq!(
            transport.receive(Duration::from_millis(10)),
            Err(CoreError::Transport {
                reason: TransportReason::Disconnected,
            })
        );
    }

    #[test]
    fn a_lost_device_clears_the_channel_so_a_reconnect_is_not_refused() {
        let mut api = FakeApi::default();
        api.fail_read = Some(ERR_DEVICE_NOT_CONNECTED);
        let mut transport = open(api);
        let bus = raw_can(CanIdWidth::Bits11, 500_000);
        transport.connect(&bus).expect("connect");

        assert_eq!(
            transport.receive(Duration::from_millis(10)),
            Err(CoreError::Transport {
                reason: TransportReason::Disconnected,
            })
        );
        transport.api.fail_read = None;
        assert_eq!(transport.connect(&bus), Ok(()));
    }

    #[test]
    fn failed_logical_connect_releases_the_physical_channel() {
        let mut api = FakeApi::default();
        api.fail_logical_connect = Some(ERR_INVALID_CHANNEL_DESCRIPTOR);
        api.description = "bad descriptor".to_string();
        let mut transport = open(api);

        assert_eq!(
            transport.connect(&iso_tp_11(0x7E8, 0x7E0)),
            Err(CoreError::Adapter {
                code: ERR_INVALID_CHANNEL_DESCRIPTOR,
                description: "ERR_INVALID_CHANNEL_DESCRIPTOR: bad descriptor".to_string(),
            })
        );
        assert!(transport.api.calls.contains(&Call::Disconnect(1)));
        assert_eq!(transport.send(&[0x3E]), Err(CoreError::SessionClosed));
    }

    #[test]
    fn adapter_refusal_without_a_description_is_named_by_its_status() {
        let mut api = FakeApi::default();
        api.fail_connect = Some(ERR_BAUDRATE_NOT_SUPPORTED);
        let mut transport = open(api);

        assert_eq!(
            transport.connect(&raw_can(CanIdWidth::Bits11, 500_000)),
            Err(CoreError::Adapter {
                code: ERR_BAUDRATE_NOT_SUPPORTED,
                description: "ERR_BAUDRATE_NOT_SUPPORTED".to_string(),
            })
        );
    }

    #[test]
    fn disconnect_releases_the_logical_channel_before_the_physical_one() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");

        transport.disconnect();
        let tail = &transport.api.calls[transport.api.calls.len() - 2..];
        assert_eq!(tail, [Call::LogicalDisconnect(2), Call::Disconnect(1)]);
    }

    /// SIMULATED: fake API. A second ISO 15765 channel rides the physical channel the first one opened,
    /// and a send goes out on the channel `select_channel` chose.
    #[test]
    fn a_second_iso_tp_channel_shares_the_physical_channel_and_takes_its_own_sends() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");

        assert_eq!(transport.connect_channel(&iso_tp_11(0x7E9, 0x7E1)), Ok(1));
        let physicals: Vec<u32> = transport
            .api
            .calls
            .iter()
            .filter_map(|call| match call {
                Call::LogicalConnect { physical, .. } => Some(*physical),
                _ => None,
            })
            .collect();
        assert_eq!(physicals, vec![1, 1]);

        transport.select_channel(1).expect("select the second");
        transport.send(&[0x3E, 0x00]).expect("send");
        assert!(matches!(
            transport.api.calls.last(),
            Some(Call::Queue { channel: 3, .. })
        ));
    }

    /// SIMULATED: fake API. Disconnect releases each logical channel, then the physical channel once.
    #[test]
    fn disconnect_releases_every_logical_channel_then_the_shared_physical_once() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");
        transport
            .connect_channel(&iso_tp_11(0x7E9, 0x7E1))
            .expect("second channel");

        transport.disconnect();
        let tail = &transport.api.calls[transport.api.calls.len() - 3..];
        assert_eq!(
            tail,
            [
                Call::LogicalDisconnect(2),
                Call::LogicalDisconnect(3),
                Call::Disconnect(1),
            ]
        );
        assert_eq!(
            transport
                .api
                .calls
                .iter()
                .filter(|call| matches!(call, Call::Disconnect(_)))
                .count(),
            1
        );
    }

    /// SIMULATED: a second channel must share the first one's bus. Another bit rate is refused
    /// before any API call.
    #[test]
    fn a_second_channel_on_another_bit_rate_is_refused_before_any_api_call() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");
        let calls = transport.api.calls.len();
        let other = Bus::IsoTp {
            bitrate_bps: 250_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id: 0x7E9,
                transmit_id: 0x7E1,
                extended: None,
            },
        };

        assert_eq!(
            transport.connect_channel(&other),
            Err(CoreError::Unsupported {
                capability: "a second channel on another physical bus",
            })
        );
        assert_eq!(transport.api.calls.len(), calls);
    }

    /// SIMULATED: a second channel is refused before there is a first one, and a channel index that is
    /// not open is refused.
    #[test]
    fn a_second_channel_needs_a_first_and_only_open_channels_can_be_selected() {
        let mut transport = open(FakeApi::default());
        assert_eq!(
            transport.connect_channel(&iso_tp_11(0x7E9, 0x7E1)),
            Err(CoreError::SessionClosed)
        );

        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");
        assert!(transport.select_channel(0).is_ok());
        assert!(transport.select_channel(1).is_err());
    }

    /// SIMULATED: a refused second channel leaves the first one open and usable, and the physical
    /// channel is not released by the refusal.
    #[test]
    fn a_refused_second_channel_leaves_the_first_open() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&iso_tp_11(0x7E8, 0x7E0))
            .expect("connect");
        transport.api.fail_logical_connect = Some(ERR_INVALID_CHANNEL_DESCRIPTOR);
        transport.api.description = "bad descriptor".to_string();

        assert!(transport.connect_channel(&iso_tp_11(0x7E9, 0x7E1)).is_err());
        assert!(!transport.api.calls.contains(&Call::Disconnect(1)));
        assert!(transport.send(&[0x3E]).is_ok());
    }

    /// SIMULATED: in-memory fake API. The public `open` takes no capability set and
    /// starts with the empty one, so a frontend that opens any driver directly gets
    /// every bus refused before any API call (AD-7, D3).
    #[test]
    fn open_starts_with_the_empty_set_and_refuses_every_bus() {
        let mut transport = J2534Transport::open(FakeApi::default(), "").expect("open");

        assert_eq!(transport.capabilities(), &Capabilities::most_restrictive());
        assert!(matches!(
            transport.connect(&raw_can(CanIdWidth::Bits11, 500_000)),
            Err(CoreError::Unsupported { .. })
        ));
        assert!(transport.api.hardware_calls().is_empty());
    }

    /// SIMULATED: in-memory fake API. A connected bus keeps the set it was checked
    /// against; the change is accepted again once the bus is released.
    #[test]
    fn declare_is_refused_while_a_bus_is_connected() {
        let mut transport = open(FakeApi::default());
        transport
            .connect(&raw_can(CanIdWidth::Bits11, 500_000))
            .expect("connect");

        assert_eq!(
            transport.declare(Capabilities::most_restrictive()),
            Err(CoreError::Unsupported {
                capability: "a capability change while a bus is connected",
            })
        );
        assert_eq!(transport.capabilities(), &opendiag_capabilities());

        transport.disconnect();
        assert_eq!(transport.declare(Capabilities::most_restrictive()), Ok(()));
        assert_eq!(transport.capabilities(), &Capabilities::most_restrictive());
    }

    /// SIMULATED: in-memory fake API. After the empty set is declared, every bus is
    /// refused before any API call (AD-7).
    #[test]
    fn declaring_the_empty_set_refuses_every_bus_before_any_api_call() {
        let mut transport = open(FakeApi::default());
        transport
            .declare(Capabilities::most_restrictive())
            .expect("declare");

        assert!(matches!(
            transport.connect(&raw_can(CanIdWidth::Bits11, 500_000)),
            Err(CoreError::Unsupported { .. })
        ));
        assert!(transport.api.hardware_calls().is_empty());
    }

    #[test]
    fn battery_voltage_is_read_from_pin_16() {
        let mut api = FakeApi::default();
        api.millivolts = 12_600;
        let mut transport = open(api);

        // SAE J2534-1 Table 28 gives VBATT as pin 16.
        assert_eq!(transport.battery_voltage_mv().expect("voltage"), 12_600);
        assert_eq!(
            transport.api.calls.last(),
            Some(&Call::PinVoltage { device: 1, pin: 16 })
        );
    }

    #[test]
    fn clock_extends_the_microsecond_counter_across_a_wrap() {
        // Locks in review item 17 (open): the clock tests need review before any change.
        let base = Instant::now();
        let mut clock = Clock::default();
        assert_eq!(clock.micros(0xFFFF_F000, base), 0xFFFF_F000);
        assert_eq!(
            clock.micros(0x0000_1000, base + Duration::from_micros(0x2000)),
            (1u64 << 32) | 0x1000
        );
    }

    #[test]
    fn clock_does_not_count_an_out_of_order_message_as_a_wrap() {
        // Locks in review item 17 (open): the clock tests need review before any change.
        let base = Instant::now();
        let mut clock = Clock::default();
        assert_eq!(clock.micros(2_000_000, base), 2_000_000);
        assert_eq!(
            clock.micros(1_900_000, base + Duration::from_micros(1_000)),
            1_900_000
        );
        assert_eq!(
            clock.micros(2_100_000, base + Duration::from_micros(2_000)),
            2_100_000
        );
    }

    #[test]
    fn clock_extends_a_gap_longer_than_35_minutes_using_the_host_clock() {
        // Locks in review item 17 (open): the clock tests need review before any change.
        // 40 minutes of host time. The raw counter moves by the same amount, modulo 2^32.
        let base = Instant::now();
        let mut clock = Clock::default();
        let first_raw = 1_000_000u32;
        assert_eq!(clock.micros(first_raw, base), 1_000_000);
        let later_raw = first_raw.wrapping_add(2_400_000_000);
        assert_eq!(
            clock.micros(later_raw, base + Duration::from_micros(2_400_000_000)),
            1_000_000 + 2_400_000_000
        );
    }

    #[test]
    fn session_refuses_an_unsupported_bus_before_connecting() {
        let result = Session::open(
            open(FakeApi::default()),
            raw_can(CanIdWidth::Bits11, 800_000),
        );
        assert_eq!(
            result.err(),
            Some(CoreError::Unsupported {
                capability: "bit rate",
            })
        );
    }

    #[test]
    fn oversized_identifiers_are_rejected_before_connecting() {
        let mut transport = open(FakeApi::default());
        let bus = Bus::IsoTp {
            bitrate_bps: 500_000,
            addressing: IsoTpAddressing {
                id_width: CanIdWidth::Bits11,
                receive_id: 0x800,
                transmit_id: 0x7E0,
                extended: None,
            },
        };

        assert!(matches!(
            transport.connect(&bus),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(transport.api.hardware_calls().is_empty());
    }
}
