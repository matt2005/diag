// SPDX-License-Identifier: GPL-3.0-only
use std::time::Duration;

use crate::error::CoreError;

/// How a bus's frames are assembled into messages (AD-8).
///
/// `RawFrames` means the core runs ISO-TP itself. `AdapterFramed` means the
/// adapter returns complete messages, as J2534 does for ISO 15765, K-Line, and
/// J1850. Services see the same complete-message type either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    RawFrames,
    AdapterFramed,
}

/// CAN identifier width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanIdWidth {
    Bits11,
    Bits29,
}

/// The two lines of a K-Line bus. `KOnly` is the K line alone, which matches
/// the J2534 `K_LINE_ONLY` flag. `KAndL` also drives the L line on pin 15.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KLines {
    KOnly,
    KAndL,
}

/// ISO 14230 start-up. Five-baud init sends one address byte. Fast init sends a
/// request message and expects the ECU's reply to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KwpInit {
    FiveBaud,
    Fast,
}

/// The second address byte used by ISO 15765 extended addressing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtendedAddress {
    /// Extended address the adapter accepts.
    pub receive: u8,
    /// Extended address the adapter transmits to.
    pub transmit: u8,
}

/// Addressing for one ISO 15765 conversation.
///
/// `receive_id` is the CAN ID the adapter accepts (J2534 `LocalAddress`).
/// `transmit_id` is the vehicle endpoint's CAN ID (J2534 `RemoteAddress`). For
/// a tester talking to an ECU that answers on 0x7E8, the transmit ID is 0x7E0
/// and the receive ID is 0x7E8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoTpAddressing {
    pub id_width: CanIdWidth,
    pub receive_id: u32,
    pub transmit_id: u32,
    pub extended: Option<ExtendedAddress>,
}

impl IsoTpAddressing {
    /// Both identifiers must fit the ID width and must differ.
    pub fn validate(&self) -> Result<(), CoreError> {
        let limit = match self.id_width {
            CanIdWidth::Bits11 => 0x7FF,
            CanIdWidth::Bits29 => 0x1FFF_FFFF,
        };
        if self.receive_id > limit || self.transmit_id > limit {
            return Err(CoreError::InvalidArgument {
                what: "CAN identifier wider than its ID width",
            });
        }
        if self.receive_id == self.transmit_id {
            return Err(CoreError::InvalidArgument {
                what: "receive and transmit identifiers must differ",
            });
        }
        Ok(())
    }
}

/// A bus the caller asks the transport to open, with the parameters it needs.
///
/// Transports may map these onto their own protocol identifiers. Each variant
/// names one bus mode, so an unsupported combination is refused before any
/// hardware is touched (AD-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bus {
    /// Raw CAN frames. The core runs ISO-TP on top, so this mode is `RawFrames`.
    RawCan {
        id_width: CanIdWidth,
        bitrate_bps: u32,
    },
    /// ISO 15765 (ISO-TP) on CAN. The transport segments and reassembles.
    IsoTp {
        bitrate_bps: u32,
        addressing: IsoTpAddressing,
    },
    /// SAE J1850 VPW, fixed at 10.4 kbit/s.
    J1850Vpw,
    /// SAE J1850 PWM, fixed at 41.6 kbit/s.
    J1850Pwm,
    /// ISO 9141-2. Five-baud init is started through `Session` on the transport.
    Iso9141 {
        bitrate_bps: u32,
        lines: KLines,
        checksum: bool,
    },
    /// ISO 14230-4 (KWP2000).
    Iso14230 {
        bitrate_bps: u32,
        lines: KLines,
        checksum: bool,
        init: KwpInit,
    },
}

/// The bus modes, without their parameters. Capabilities are keyed by this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusKind {
    RawCan,
    IsoTp,
    J1850Vpw,
    J1850Pwm,
    Iso9141,
    Iso14230,
}

impl BusKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::RawCan => "raw CAN",
            Self::IsoTp => "ISO 15765 (ISO-TP)",
            Self::J1850Vpw => "SAE J1850 VPW",
            Self::J1850Pwm => "SAE J1850 PWM",
            Self::Iso9141 => "ISO 9141-2",
            Self::Iso14230 => "ISO 14230-4 (KWP2000)",
        }
    }
}

impl Bus {
    pub fn kind(&self) -> BusKind {
        match self {
            Self::RawCan { .. } => BusKind::RawCan,
            Self::IsoTp { .. } => BusKind::IsoTp,
            Self::J1850Vpw => BusKind::J1850Vpw,
            Self::J1850Pwm => BusKind::J1850Pwm,
            Self::Iso9141 { .. } => BusKind::Iso9141,
            Self::Iso14230 { .. } => BusKind::Iso14230,
        }
    }

    pub fn bitrate_bps(&self) -> u32 {
        match *self {
            Self::RawCan { bitrate_bps, .. }
            | Self::IsoTp { bitrate_bps, .. }
            | Self::Iso9141 { bitrate_bps, .. }
            | Self::Iso14230 { bitrate_bps, .. } => bitrate_bps,
            Self::J1850Vpw => 10_400,
            Self::J1850Pwm => 41_600,
        }
    }

    /// Rejects identifiers that do not fit their width, before a transport sees them.
    pub fn validate(&self) -> Result<(), CoreError> {
        match self {
            Self::IsoTp { addressing, .. } => addressing.validate(),
            _ => Ok(()),
        }
    }
}

/// The bit rates a transport accepts for one bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitRates {
    /// Only these rates.
    Fixed(&'static [u32]),
    /// Any rate from `min` to `max`, inclusive.
    Range { min: u32, max: u32 },
}

impl BitRates {
    pub fn contains(&self, rate: u32) -> bool {
        match self {
            Self::Fixed(rates) => rates.contains(&rate),
            Self::Range { min, max } => (*min..=*max).contains(&rate),
        }
    }
}

/// One bus a transport supports, and how its frames are framed (AD-7, AD-8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusCapability {
    pub kind: BusKind,
    pub framing: Framing,
    pub bitrates: BitRates,
}

/// The declared capability set of a transport (AD-7).
///
/// An operation that needs a bus or control missing from this set refuses to
/// start. [`Capabilities::most_restrictive`] is what an unidentified adapter
/// gets, so unknown hardware never silently claims support.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Capabilities {
    pub buses: Vec<BusCapability>,
    pub pin_control: bool,
    pub programming_voltage: bool,
}

impl Capabilities {
    pub fn most_restrictive() -> Self {
        Self::default()
    }

    /// Returns `Ok` when the transport can open this bus at this rate.
    pub fn check(&self, bus: &Bus) -> Result<(), CoreError> {
        bus.validate()?;
        let capability = self
            .buses
            .iter()
            .find(|capability| capability.kind == bus.kind())
            .ok_or(CoreError::Unsupported {
                capability: bus.kind().name(),
            })?;
        if !capability.bitrates.contains(bus.bitrate_bps()) {
            return Err(CoreError::Unsupported {
                capability: "bit rate",
            });
        }
        Ok(())
    }
}

/// One message received from the adapter.
///
/// `bytes` is the message data as the adapter returns it. For CAN buses that
/// starts with the 4-byte CAN identifier. K-Line and J1850 messages keep their
/// headers. With checksum enabled, which is the default, the adapter appends the
/// checksum or CRC on transmit and removes it on receive, so the host never sees
/// it. Only K-Line with checksum disabled passes the checksum through to the host.
/// The caller builds outgoing messages in the same layout.
///
/// `timestamp_ms` is the adapter's message timestamp, extended to 64 bits. It is
/// not the host's receipt time. Its wrap handling assumes each frame is read within
/// about 35 minutes of arriving, which the transport does not enforce. The session
/// never compares it with wall-clock time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub timestamp_ms: u64,
    pub bytes: Vec<u8>,
    /// The adapter echoed one of our own transmissions.
    pub echo: bool,
    /// The adapter reported an error on the bus while receiving this message.
    pub error_indication: bool,
    /// Messages were lost before this one.
    pub buffer_overflow: bool,
    /// The adapter flagged an ISO 15765 frame whose padding did not match what the
    /// protocol expects (J2534 `ISO15765_PADDING_ERROR`). The data is suspect.
    pub padding_error: bool,
}

/// The only path from the core to hardware (AD-2).
///
/// Native implementations (J2534, serial ELM327, BLE on Android) sit behind
/// this trait. `Session` is the only code that calls `connect` and `disconnect`,
/// so the session alone owns the link.
pub trait Transport {
    fn capabilities(&self) -> &Capabilities;

    fn connect(&mut self, bus: &Bus) -> Result<(), CoreError>;

    fn disconnect(&mut self);

    fn send(&mut self, bytes: &[u8]) -> Result<(), CoreError>;

    /// Blocks for at most `timeout`. Returns `Ok(None)` when no message arrived.
    fn receive(&mut self, timeout: Duration) -> Result<Option<Frame>, CoreError>;

    /// Starts a K-Line bus with five-baud init. Returns the two key bytes.
    fn five_baud_init(&mut self, _address: u8) -> Result<[u8; 2], CoreError> {
        Err(CoreError::Unsupported {
            capability: "five-baud init",
        })
    }

    /// Starts a K-Line bus with fast init. Returns the ECU's reply to `request`.
    fn fast_init(&mut self, _request: &[u8]) -> Result<Vec<u8>, CoreError> {
        Err(CoreError::Unsupported {
            capability: "fast init",
        })
    }

    /// Adds a second channel on the bus that `connect` opened, for a transport that holds several at
    /// once (an adapter with more than one ISO 15765 channel). Returns the index that
    /// [`Self::select_channel`] takes. A transport that holds one channel refuses it.
    fn connect_channel(&mut self, _bus: &Bus) -> Result<usize, CoreError> {
        Err(CoreError::Unsupported {
            capability: "a second channel on one transport",
        })
    }

    /// Makes the channel at `index` the one that `send` and `receive` use.
    fn select_channel(&mut self, _index: usize) -> Result<(), CoreError> {
        Err(CoreError::Unsupported {
            capability: "choosing a channel on one transport",
        })
    }
}
