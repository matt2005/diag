// SPDX-License-Identifier: GPL-3.0-only
//! The desktop serial backend of the ELM327 transport (Phase 9, step 3).
//!
//! [`SerialStream`] is a [`ByteStream`] over a serial port from the `serialport` crate,
//! for the OpenDIAG adapter's USB CDC port. Port selection and the identity probe are
//! here too, so the CLI (step 4) only wires them together.
//!
//! Open sequence. The port opens at 115 200 baud, 8N1, no flow control. Then DTR is
//! set, then RTS, then the stream waits the settle time (0.8 s by default), then it
//! clears the input buffer, and nothing else: the open sequence writes no byte. The
//! bench notes on the OpenDIAG USB CDC row of `docs/elm327-capability-matrix.md` found
//! that without both lines set and the settle the adapter returns no data. That is one
//! bench run with a Python script, so the settle is a setting with the measured value
//! as its default, and step 5 checks it on this path. The input is cleared after the
//! settle, not before, so whatever the firmware sent while the lines came up is never
//! read as the first reply. Dropping the stream clears DTR and RTS, best effort; a
//! stream whose open sequence failed is dropped the same way. On Windows DTR and RTS
//! are set through the port's DCB, not `EscapeCommFunction` (see the `COMPort` impl).
//!
//! Port selection. The OpenDIAG adapter is USB 1209:D1A6 with two CDC ports. The first,
//! USB interface 0, carries protocol traffic; the second (interface 2) is the firmware
//! console, and AT text written there lands in its logs. `list_elm327_ports` lists
//! only 1209:D1A6 ports, with the interface number the platform reports (Windows reads
//! `MI_xx` from the hardware ID, Linux reads sysfs). [`select_port`] picks a port by
//! itself only when exactly one listed port reports interface 0. A port whose interface
//! is not reported is protocol-unknown and never picked: the user names the port. On
//! macOS the reported number can be the data interface (1 for the protocol port), so
//! there too the port must be named.
//!
//! Identity. [`open_elm327_port`] writes `ATI` first and requires the answer to start
//! with `ELM327`, before any setup command. A port that does not answer, or answers
//! something else, is refused with a named error, and the stream is dropped (DTR and
//! RTS cleared) with nothing more written. `ATI` reaches only a listed OpenDIAG port or
//! a port the user named; for a named port that is not listed, the refusal says so.
//!
//! Errors. Every failure is a `CoreError` with an existing variant (no core change).
//! Open and selection failures come as [`SerialError`], which adds the port name in
//! words, since `CoreError::Transport` carries a reason and no text.
//!
//! | Where | Cause | Result |
//! |---|---|---|
//! | read | `TimedOut`, `WouldBlock`, `Interrupted` | `Ok(None)`: nothing arrived |
//! | read | the port returned 0 bytes (end of file) | `Transport { Disconnected }` |
//! | read, write | `BrokenPipe`, `NotConnected`, `UnexpectedEof`, `ConnectionAborted`, `ConnectionReset`, `NotFound` | `Transport { Disconnected }` |
//! | read, write | an OS code for a removed device (below) | `Transport { Disconnected }` |
//! | read, write | `PermissionDenied` | `Transport { PermissionDenied }` |
//! | write | `TimedOut` | `Timeout` |
//! | DTR, RTS, clear, timeout | `serialport` `NoDevice` | `Transport { Disconnected }` |
//! | DTR, RTS, clear, timeout | `Io(kind)` | as read and write above |
//! | open | `NoDevice` (not found, or busy; on Windows also access denied) | `Transport { Other }`, port name in the text |
//! | open | `Io(NotFound)` | `Transport { Other }`, port name in the text |
//! | open | `Io(PermissionDenied)` | `Transport { PermissionDenied }`, port name in the text |
//! | open | anything else | `Transport { Other }`, port name in the text |
//! | identity | no `>` prompt within the wait | `Protocol` ("did not answer ATI") |
//! | identity | an answer that does not start with `ELM327` | `Protocol` ("did not identify as an ELM327") |
//! | selection | no port, none with interface 0, or more than one | `Transport { Other }`, ports in the text |
//! | selection | a blank port name | `InvalidArgument` |
//! | anything else | | `Transport { Other }` |
//!
//! Once the port is open, not-found means the device went away, so it reads as
//! `Disconnected`; before that it is `Other` with the port name. The removed-device OS
//! codes are, on Windows, `ERROR_ACCESS_DENIED` (5, once the port is open),
//! `ERROR_BAD_COMMAND` (22), `ERROR_GEN_FAILURE` (31), `ERROR_NO_SUCH_DEVICE` (433),
//! `ERROR_OPERATION_ABORTED` (995), `ERROR_DEVICE_NOT_CONNECTED` (1167) and
//! `ERROR_DEVICE_REMOVED` (1617), and on Unix `EIO` (5), `ENXIO` (6) and `ENODEV` (19).
//! `serialport` drops the OS code on some Unix paths; an unplug there shows up as
//! `BrokenPipe` (poll hang-up), or as `Other` when the code is lost.
//!
//! Evidence for this module is simulated only: a recording port and a scripted stream.
//! No test opens a serial port, and nothing here says how a real COM port behaves.

use std::fmt;
use std::io::{self, ErrorKind as IoKind};
use std::thread;
use std::time::{Duration, Instant};

use opencardev_core::{CoreError, TransportReason};
use opencardev_elm327::{ByteStream, NOT_ELM327, ReplyFramer};
use serialport::{DataBits, ErrorKind as PortKind, FlowControl, Parity, SerialPort, StopBits};

use super::command::{Command, squash};

/// The OpenDIAG adapter's USB vendor ID (pid.codes).
pub const OPENDIAG_USB_VID: u16 = 0x1209;

/// The OpenDIAG adapter's USB product ID.
pub const OPENDIAG_USB_PID: u16 = 0xD1A6;

/// The USB interface of the first CDC port, the one that carries protocol traffic.
pub const PROTOCOL_INTERFACE: u8 = 0;

/// The USB interface of the second CDC port, the firmware console where its own log lines
/// come out (`opendiag-firmware` `main/usb_cdc.c`; on the bench the console was COM6, Windows
/// interface `MI_02`). Windows and Linux report it; a platform that does not leaves the
/// port to be named.
pub const CONSOLE_INTERFACE: u8 = 2;

/// The settle after DTR and RTS are set, as measured on the bench (matrix notes).
pub const DEFAULT_SETTLE: Duration = Duration::from_millis(800);

/// What `ATI` must start with before any setup command is written.
const IDENTITY_PREFIX: &str = "ELM327";

const NO_ANSWER: &str = "the port did not answer ATI with a prompt; not an ELM327 protocol port";
const NO_PORT: &str = "no OpenDIAG port (USB 1209:D1A6) was found; connect it or name the port";

const BLANK_NAME: CoreError = CoreError::InvalidArgument {
    what: "serial port name is blank",
};

/// The longest one read waits on the port. The callers loop until their own deadline,
/// so a shorter wait costs nothing, and it keeps the port timeout at a few values
/// instead of a new one for every read.
const READ_SLICE: Duration = Duration::from_millis(100);

/// The shortest timeout given to the port. `serialport` 4.10.1 on Windows truncates
/// the timeout to whole milliseconds (`COMPort::timeout_constant`, `as_millis`), so a
/// last read with less than 1 ms left would set `ReadTotalTimeoutConstant` to 0. With
/// the interval and multiplier at `MAXDWORD`, as that crate sets them, Microsoft
/// documents the return-at-once behaviour only for a constant above 0, so 0 is kept
/// out. The extra wait is under 1 ms.
const MIN_PORT_TIMEOUT: Duration = Duration::from_millis(1);

/// Bytes read from the port in one call.
const READ_CHUNK: usize = 256;

/// Read errors that mean only that nothing arrived in time.
const QUIET_READS: [IoKind; 3] = [IoKind::TimedOut, IoKind::WouldBlock, IoKind::Interrupted];

/// OS error codes that mean the device went away while the port was open.
#[cfg(windows)]
const DEVICE_GONE_OS_CODES: &[i32] = &[5, 22, 31, 433, 995, 1167, 1617];
#[cfg(unix)]
const DEVICE_GONE_OS_CODES: &[i32] = &[5, 6, 19];
#[cfg(not(any(unix, windows)))]
const DEVICE_GONE_OS_CODES: &[i32] = &[];

/// How the serial port is opened. The framing (8N1, no flow control) is fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SerialSettings {
    pub baud_rate: u32,
    /// The wait after DTR and RTS are set, before the input is cleared.
    pub settle: Duration,
    /// How long one write, and its flush, may take.
    pub write_timeout: Duration,
    /// How long the `ATI` identity probe waits for its prompt.
    pub identity_wait: Duration,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            baud_rate: 115_200,
            settle: DEFAULT_SETTLE,
            write_timeout: Duration::from_secs(1),
            identity_wait: Duration::from_secs(2),
        }
    }
}

/// A failure of this module: the core error, and the same failure in words with the
/// port name, which `CoreError::Transport` has no room for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialError {
    pub error: CoreError,
    pub detail: String,
}

impl SerialError {
    fn new(error: CoreError, detail: impl Into<String>) -> Self {
        Self {
            error,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for SerialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for SerialError {}

impl From<SerialError> for CoreError {
    fn from(error: SerialError) -> Self {
        error.error
    }
}

fn transport(reason: TransportReason) -> CoreError {
    CoreError::Transport { reason }
}

/// The calls [`SerialStream`] makes on a port. The real port is a `serialport::COMPort`
/// on Windows and a `Box<dyn serialport::SerialPort>` elsewhere; the seam lets the open
/// sequence, the drop and the error mapping be tested with a simulated port.
pub trait SerialLine: Send {
    fn write_data_terminal_ready(&mut self, level: bool) -> serialport::Result<()>;
    fn write_request_to_send(&mut self, level: bool) -> serialport::Result<()>;
    fn clear_input(&mut self) -> serialport::Result<()>;
    fn set_timeout(&mut self, timeout: Duration) -> serialport::Result<()>;
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize>;
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()>;
}

impl SerialLine for Box<dyn SerialPort> {
    fn write_data_terminal_ready(&mut self, level: bool) -> serialport::Result<()> {
        SerialPort::write_data_terminal_ready(&mut **self, level)
    }

    fn write_request_to_send(&mut self, level: bool) -> serialport::Result<()> {
        SerialPort::write_request_to_send(&mut **self, level)
    }

    fn clear_input(&mut self) -> serialport::Result<()> {
        SerialPort::clear(&**self, serialport::ClearBuffer::Input)
    }

    fn set_timeout(&mut self, timeout: Duration) -> serialport::Result<()> {
        SerialPort::set_timeout(&mut **self, timeout)
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        io::Read::read(&mut **self, buffer)
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        io::Write::write_all(&mut **self, bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::Write::flush(&mut **self)
    }
}

/// The real port. On Windows it is the `COMPort` itself, so DTR and RTS can be set
/// through the DCB; elsewhere it is the boxed port.
#[cfg(windows)]
type NativePort = serialport::COMPort;
#[cfg(not(windows))]
type NativePort = Box<dyn SerialPort>;

/// On Windows, DTR and RTS are set by their DCB control fields (`SetCommState`), as
/// .NET and pyserial do, not by `EscapeCommFunction` as `serialport` does. On the
/// OpenDIAG adapter under usbser.sys the escape calls succeed but the firmware never
/// sees DTR and RTS both set, so it does not bind its data link to USB and `ATI` goes
/// unanswered (bench, 2026-11-29); the DCB fields reach it.
#[cfg(windows)]
impl SerialLine for serialport::COMPort {
    fn write_data_terminal_ready(&mut self, level: bool) -> serialport::Result<()> {
        dcb::set_line(self, ControlLine::Dtr, level)
    }

    fn write_request_to_send(&mut self, level: bool) -> serialport::Result<()> {
        dcb::set_line(self, ControlLine::Rts, level)
    }

    fn clear_input(&mut self) -> serialport::Result<()> {
        SerialPort::clear(self, serialport::ClearBuffer::Input)
    }

    fn set_timeout(&mut self, timeout: Duration) -> serialport::Result<()> {
        SerialPort::set_timeout(self, timeout)
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        io::Read::read(self, buffer)
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        io::Write::write_all(self, bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::Write::flush(self)
    }
}

/// A modem-control output with a two-bit control field in the DCB flags.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy)]
enum ControlLine {
    Dtr,
    Rts,
}

/// `flags` with `line`'s control field set to ENABLE (1, the line held on) when `level`,
/// else DISABLE (0, held off). Every other bit is kept. The fields are `fDtrControl`
/// (bits 4-5) and `fRtsControl` (bits 12-13) of the Win32 DCB.
#[cfg(any(windows, test))]
fn with_line_control(flags: u32, line: ControlLine, level: bool) -> u32 {
    let shift = match line {
        ControlLine::Dtr => 4,
        ControlLine::Rts => 12,
    };
    (flags & !(0b11 << shift)) | (u32::from(level) << shift)
}

/// The DCB read and write behind [`ControlLine`] on Windows.
#[cfg(windows)]
mod dcb {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;

    use super::{ControlLine, with_line_control};

    /// `DCB` from winbase.h. Only `flags` is changed; the rest goes back as read.
    #[repr(C)]
    #[derive(Default)]
    #[allow(dead_code)] // Read and written by the OS; this code touches only `flags`.
    struct Dcb {
        length: u32,
        baud_rate: u32,
        flags: u32,
        reserved: u16,
        xon_lim: u16,
        xoff_lim: u16,
        byte_size: u8,
        parity: u8,
        stop_bits: u8,
        xon_char: i8,
        xoff_char: i8,
        error_char: i8,
        eof_char: i8,
        evt_char: i8,
        reserved1: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCommState(file: *mut c_void, dcb: *mut Dcb) -> i32;
        fn SetCommState(file: *mut c_void, dcb: *mut Dcb) -> i32;
    }

    /// Reads the port's DCB, sets `line`'s control field, and writes it back, which
    /// also drives the line.
    pub(super) fn set_line(
        port: &serialport::COMPort,
        line: ControlLine,
        level: bool,
    ) -> serialport::Result<()> {
        let handle = port.as_raw_handle();
        let mut dcb = Dcb {
            length: size_of::<Dcb>() as u32,
            ..Dcb::default()
        };
        // SAFETY: `handle` is the open COM handle `port` owns, and `dcb` is a DCB whose
        // length field is set, as both calls require.
        if unsafe { GetCommState(handle, &mut dcb) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        dcb.flags = with_line_control(dcb.flags, line, level);
        // SAFETY: as above.
        if unsafe { SetCommState(handle, &mut dcb) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
}

/// An ELM327 byte stream over a serial port. See the module text for the open
/// sequence; dropping it clears DTR and RTS.
pub struct SerialStream<P: SerialLine = NativePort> {
    port: P,
    /// The timeout the port is set to, so it is changed only when a call needs another.
    /// `None` until this stream has set it.
    timeout: Option<Duration>,
    write_timeout: Duration,
}

impl SerialStream {
    /// Opens `port_name` and runs the open sequence. Writes nothing; the identity
    /// probe is [`open_elm327_port`]'s job.
    pub fn open(port_name: &str, settings: &SerialSettings) -> Result<Self, SerialError> {
        let builder = serialport::new(port_name, settings.baud_rate)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(settings.write_timeout);
        #[cfg(windows)]
        let port = builder.open_native();
        #[cfg(not(windows))]
        let port = builder.open();
        let port = port.map_err(|error| open_error(port_name, &error))?;
        let detail = format!("serial port {port_name} opened, but its open sequence failed");
        Self::start(port, settings, thread::sleep).map_err(|error| SerialError::new(error, detail))
    }
}

impl<P: SerialLine> SerialStream<P> {
    /// The open sequence on a port that is already open: DTR, RTS, settle, clear input.
    /// `sleep` waits the settle; it is a parameter so a test can record it.
    fn start(
        port: P,
        settings: &SerialSettings,
        sleep: impl FnOnce(Duration),
    ) -> Result<Self, CoreError> {
        // Built first, so any failure below drops it and clears DTR and RTS again.
        let mut stream = Self {
            port,
            timeout: None,
            write_timeout: settings.write_timeout,
        };
        let port = &mut stream.port;
        port.write_data_terminal_ready(true).map_err(line_err)?;
        port.write_request_to_send(true).map_err(line_err)?;
        sleep(settings.settle);
        port.clear_input().map_err(line_err)?;
        Ok(stream)
    }

    fn use_timeout(&mut self, timeout: Duration) -> Result<(), CoreError> {
        let timeout = timeout.max(MIN_PORT_TIMEOUT);
        if self.timeout != Some(timeout) {
            self.port.set_timeout(timeout).map_err(line_err)?;
            self.timeout = Some(timeout);
        }
        Ok(())
    }
}

impl<P: SerialLine> ByteStream for SerialStream<P> {
    fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        // The port timeout also bounds writes, and the last read may have left it short.
        self.use_timeout(self.write_timeout)?;
        self.port.write_all(bytes).map_err(write_err)?;
        self.port.flush().map_err(write_err)
    }

    fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        self.use_timeout(timeout.min(READ_SLICE))?;
        let mut buffer = [0u8; READ_CHUNK];
        let result = self.port.read(&mut buffer);
        read_outcome(result, &buffer)
    }

    /// Always 0. USB CDC is flow controlled end to end, so the host does not lose bytes
    /// unless its own driver buffer overruns, and `serialport` reports no such count.
    /// A loss here cannot be seen; the reply parser's checks are what remain.
    fn take_dropped_bytes(&mut self) -> u32 {
        0
    }
}

impl<P: SerialLine> Drop for SerialStream<P> {
    fn drop(&mut self) {
        // Best effort: the device may already be gone, and a drop cannot report.
        let _ = self.port.write_data_terminal_ready(false);
        let _ = self.port.write_request_to_send(false);
    }
}

/// What one port read means for the stream.
fn read_outcome(result: io::Result<usize>, buffer: &[u8]) -> Result<Option<Vec<u8>>, CoreError> {
    match result {
        // A read that returns nothing without a timeout is end of file: the device is
        // gone. (Windows reports a timeout as `TimedOut`, never as 0 bytes.)
        Ok(0) => Err(transport(TransportReason::Disconnected)),
        Ok(count) => Ok(Some(buffer[..count.min(buffer.len())].to_vec())),
        Err(error) if is_quiet(error.kind()) => Ok(None),
        Err(error) => Err(transport(io_reason(&error))),
    }
}

fn write_err(error: io::Error) -> CoreError {
    if error.kind() == IoKind::TimedOut {
        CoreError::Timeout
    } else {
        transport(io_reason(&error))
    }
}

/// A read that ended with nothing to read, which is not an error.
fn is_quiet(kind: IoKind) -> bool {
    QUIET_READS.contains(&kind)
}

/// An I/O error on a port that is open.
fn io_reason(error: &io::Error) -> TransportReason {
    match error.raw_os_error() {
        Some(code) if DEVICE_GONE_OS_CODES.contains(&code) => TransportReason::Disconnected,
        _ => kind_reason(error.kind()),
    }
}

fn kind_reason(kind: IoKind) -> TransportReason {
    match kind {
        // The port was open, so a missing device has been removed.
        IoKind::BrokenPipe
        | IoKind::NotConnected
        | IoKind::UnexpectedEof
        | IoKind::ConnectionAborted
        | IoKind::ConnectionReset
        | IoKind::NotFound => TransportReason::Disconnected,
        IoKind::PermissionDenied => TransportReason::PermissionDenied,
        _ => TransportReason::Other,
    }
}

fn line_err(error: serialport::Error) -> CoreError {
    transport(line_reason(&error))
}

/// A line-control or setting error on a port that is open. `serialport` documents
/// `NoDevice` there as a disconnected device.
fn line_reason(error: &serialport::Error) -> TransportReason {
    match error.kind() {
        PortKind::NoDevice => TransportReason::Disconnected,
        PortKind::Io(kind) => kind_reason(kind),
        PortKind::InvalidInput | PortKind::Unknown => TransportReason::Other,
    }
}

fn open_error(port: &str, error: &serialport::Error) -> SerialError {
    SerialError::new(transport(open_reason(error)), open_detail(port, error))
}

/// An error opening (or listing) ports. Not found and busy are `Other`: core has no
/// reason for them, and the text names the port.
fn open_reason(error: &serialport::Error) -> TransportReason {
    match error.kind() {
        PortKind::Io(IoKind::PermissionDenied) => TransportReason::PermissionDenied,
        // Not found, busy (on Windows also access denied), and everything else.
        _ => TransportReason::Other,
    }
}

fn open_detail(port: &str, error: &serialport::Error) -> String {
    let what = match error.kind() {
        PortKind::NoDevice => "is missing or busy (open in another program)",
        PortKind::Io(IoKind::NotFound) => "was not found",
        PortKind::Io(IoKind::PermissionDenied) => "cannot be opened: permission denied",
        _ => "could not be opened",
    };
    format!("serial port {port} {what}: {error}")
}

/// The USB identity the platform reports for a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbIds {
    pub vid: u16,
    pub pid: u16,
    /// The USB interface number, `None` when the platform does not report it.
    pub interface: Option<u8>,
}

/// One serial port as the platform lists it. `usb` is `None` for a port that is not
/// on USB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortDescription {
    pub name: String,
    pub usb: Option<UsbIds>,
}

/// What a listed OpenDIAG port is, by its USB interface number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortRole {
    /// Interface 0: the first CDC port, which carries protocol traffic.
    Protocol,
    /// Another interface; on Windows and Linux, interface 2 is the firmware console.
    NotProtocol,
    /// The platform did not report the interface. Never selected automatically.
    Unknown,
}

/// A serial port with the OpenDIAG USB VID and PID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elm327Port {
    pub name: String,
    pub interface: Option<u8>,
}

impl Elm327Port {
    pub fn role(&self) -> PortRole {
        match self.interface {
            Some(PROTOCOL_INTERFACE) => PortRole::Protocol,
            Some(_) => PortRole::NotProtocol,
            None => PortRole::Unknown,
        }
    }
}

/// The ports with USB VID 0x1209 and PID 0xD1A6, in the order given. Everything else,
/// including other USB serial adapters, is left out.
pub fn opendiag_ports(ports: &[PortDescription]) -> Vec<Elm327Port> {
    ports
        .iter()
        .filter_map(|port| {
            let usb = port.usb?;
            if usb.vid != OPENDIAG_USB_VID || usb.pid != OPENDIAG_USB_PID {
                return None;
            }
            Some(Elm327Port {
                name: port.name.clone(),
                interface: usb.interface,
            })
        })
        .collect()
}

/// The OpenDIAG ports on this machine. Opens no port.
#[cfg(feature = "enumeration")]
pub fn list_elm327_ports() -> Result<Vec<Elm327Port>, SerialError> {
    check_enumeration()?;
    let ports = serialport::available_ports().map_err(list_error)?;
    let ports: Vec<PortDescription> = ports.into_iter().map(describe).collect();
    Ok(opendiag_ports(&ports))
}

#[cfg(feature = "enumeration")]
fn list_error(error: serialport::Error) -> SerialError {
    let detail = format!("cannot list serial ports: {error}");
    SerialError::new(transport(open_reason(&error)), detail)
}

/// `serialport` panics when Linux has no `/sys/class/tty` (a bare container, say);
/// that is reported as an error instead.
#[cfg(all(feature = "enumeration", target_os = "linux"))]
fn check_enumeration() -> Result<(), SerialError> {
    if std::path::Path::new("/sys/class/tty").is_dir() {
        return Ok(());
    }
    let detail = "cannot list serial ports: /sys/class/tty is missing";
    Err(SerialError::new(transport(TransportReason::Other), detail))
}

#[cfg(all(feature = "enumeration", not(target_os = "linux")))]
fn check_enumeration() -> Result<(), SerialError> {
    Ok(())
}

#[cfg(feature = "enumeration")]
fn describe(info: serialport::SerialPortInfo) -> PortDescription {
    let usb = match info.port_type {
        serialport::SerialPortType::UsbPort(usb) => Some(UsbIds {
            vid: usb.vid,
            pid: usb.pid,
            interface: usb.interface,
        }),
        _ => None,
    };
    PortDescription {
        name: info.port_name,
        usb,
    }
}

/// How a port was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionKind {
    /// The one listed OpenDIAG port with interface 0.
    Auto,
    /// Named by the user. `listed` is the matching OpenDIAG port, `None` when the name
    /// is not a listed 1209:D1A6 port.
    Explicit { listed: Option<Elm327Port> },
}

/// A port to open, made by [`select_port`] only, so an automatic choice is always a
/// listed protocol port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortSelection {
    name: String,
    kind: SelectionKind,
}

impl PortSelection {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> &SelectionKind {
        &self.kind
    }
}

/// Chooses the port to open. A name given by the user is taken as given (it still has
/// to pass the identity check when opened). Without one, the port is chosen only when
/// exactly one listed port reports interface 0; otherwise the user must name it.
pub fn select_port(
    listed: &[Elm327Port],
    explicit: Option<&str>,
) -> Result<PortSelection, SerialError> {
    if let Some(name) = explicit {
        let name = name.trim();
        if name.is_empty() {
            return Err(SerialError::new(
                BLANK_NAME,
                "the serial port name is blank",
            ));
        }
        let listed = listed
            .iter()
            .find(|port| same_port_name(&port.name, name))
            .cloned();
        let kind = SelectionKind::Explicit { listed };
        return Ok(PortSelection {
            name: name.to_owned(),
            kind,
        });
    }
    let protocol: Vec<&Elm327Port> = listed
        .iter()
        .filter(|port| port.role() == PortRole::Protocol)
        .collect();
    match protocol.as_slice() {
        [only] => Ok(PortSelection {
            name: only.name.clone(),
            kind: SelectionKind::Auto,
        }),
        _ => {
            let detail = auto_refusal(listed, protocol.len());
            Err(SerialError::new(transport(TransportReason::Other), detail))
        }
    }
}

/// Chooses the adapter's console port for a debug log: the one listed OpenDIAG port that
/// reports [`CONSOLE_INTERFACE`]. A name given by the user is taken as given. Without one, the
/// choice is made only when exactly one console port is listed, so a second adapter, or a
/// platform that does not report the interface, makes the user name it; a debug log is never
/// recorded from a port that was guessed.
pub fn select_console_port(
    listed: &[Elm327Port],
    explicit: Option<&str>,
) -> Result<String, SerialError> {
    if let Some(name) = explicit {
        let name = name.trim();
        if name.is_empty() {
            return Err(SerialError::new(
                BLANK_NAME,
                "the console port name is blank",
            ));
        }
        return Ok(name.to_owned());
    }
    let console: Vec<&Elm327Port> = listed
        .iter()
        .filter(|port| port.interface == Some(CONSOLE_INTERFACE))
        .collect();
    match console.as_slice() {
        [only] => Ok(only.name.clone()),
        _ => {
            let detail = if listed.is_empty() {
                NO_PORT.to_owned()
            } else if console.is_empty() {
                format!(
                    "no OpenDIAG port reports USB interface {CONSOLE_INTERFACE}, the console ({}); name the console port",
                    describe_ports(listed)
                )
            } else {
                format!(
                    "{} OpenDIAG ports report USB interface {CONSOLE_INTERFACE}, the console ({}); name the console port",
                    console.len(),
                    describe_ports(listed)
                )
            };
            Err(SerialError::new(transport(TransportReason::Other), detail))
        }
    }
}

/// Windows port names are case-insensitive (`COM5` and `com5`); elsewhere they are paths.
fn same_port_name(listed: &str, given: &str) -> bool {
    if cfg!(windows) {
        listed.eq_ignore_ascii_case(given)
    } else {
        listed == given
    }
}

fn auto_refusal(listed: &[Elm327Port], protocol_ports: usize) -> String {
    if listed.is_empty() {
        return NO_PORT.to_owned();
    }
    let ports = describe_ports(listed);
    if protocol_ports == 0 {
        format!("no OpenDIAG port reports USB interface 0 ({ports}); name the port")
    } else {
        format!("{protocol_ports} OpenDIAG ports report interface 0 ({ports}); name the port")
    }
}

fn describe_ports(ports: &[Elm327Port]) -> String {
    let described: Vec<String> = ports.iter().map(describe_port).collect();
    described.join(", ")
}

fn describe_port(port: &Elm327Port) -> String {
    match port.interface {
        Some(interface) => format!("{} interface {interface}", port.name),
        None => format!("{} interface not reported", port.name),
    }
}

/// An open port that answered `ATI` as an ELM327. No setup command has been written.
pub struct IdentifiedPort {
    pub stream: SerialStream,
    pub name: String,
    /// The `ATI` answer, for example `ELM327 v2.3`.
    pub version: String,
}

/// Opens the selected port, runs the open sequence, and requires `ATI` to answer
/// `ELM327...` before returning it. On a refusal the stream is dropped, which clears
/// DTR and RTS; nothing but `ATI` has been written.
pub fn open_elm327_port(
    selection: &PortSelection,
    settings: &SerialSettings,
) -> Result<IdentifiedPort, SerialError> {
    let mut stream = SerialStream::open(selection.name(), settings)?;
    match check_elm327_identity(&mut stream, settings.identity_wait) {
        Ok(version) => Ok(IdentifiedPort {
            stream,
            name: selection.name().to_owned(),
            version,
        }),
        Err(error) => {
            let detail = identity_detail(selection, &error);
            Err(SerialError::new(error, detail))
        }
    }
}

/// Writes `ATI` and waits up to `wait` for its prompt. The first line that is neither
/// the echo nor `OK` must start with `ELM327`. Exactly one write, whatever the outcome.
pub fn check_elm327_identity<S: ByteStream>(
    stream: &mut S,
    wait: Duration,
) -> Result<String, CoreError> {
    let command = Command::Identify.encode();
    let echo = squash(&command);
    let mut framer = ReplyFramer::default();
    let _ = stream.take_dropped_bytes();
    stream.write(format!("{command}\r").as_bytes())?;
    let start = Instant::now();
    loop {
        let elapsed = start.elapsed();
        if elapsed >= wait {
            return Err(CoreError::Protocol { what: NO_ANSWER });
        }
        let received = stream.read(wait - elapsed)?;
        if stream.take_dropped_bytes() > 0 {
            return Err(transport(TransportReason::Other));
        }
        if let Some(bytes) = received {
            framer.push(&bytes);
        }
        if let Some(lines) = framer.next_reply() {
            let answer = lines
                .into_iter()
                .find(|line| squash(line) != echo && line != "OK");
            return match answer {
                Some(version) if version.starts_with(IDENTITY_PREFIX) => Ok(version),
                _ => Err(CoreError::Protocol { what: NOT_ELM327 }),
            };
        }
    }
}

/// The refusal in words, with the port name and why this port was tried.
fn identity_detail(selection: &PortSelection, error: &CoreError) -> String {
    let name = selection.name();
    let cause = match error {
        CoreError::Protocol { what } => (*what).to_owned(),
        other => format!("{other:?}"),
    };
    let note = match selection.kind() {
        SelectionKind::Auto => String::new(),
        SelectionKind::Explicit { listed } => explicit_note(listed.as_ref()),
    };
    format!("{name} was refused before any setup command: {cause}{note}")
}

/// Why a port the user named may not be the protocol port.
fn explicit_note(listed: Option<&Elm327Port>) -> String {
    match listed.map(|port| port.interface) {
        None => "; it was named explicitly and is not a listed 1209:D1A6 port".to_owned(),
        Some(Some(PROTOCOL_INTERFACE)) => String::new(),
        Some(Some(interface)) => format!("; it is interface {interface}, likely the console"),
        Some(None) => "; its interface is not reported, so it may be the console".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::elm327::testing::ScriptedStream;

    // Every test here is SIMULATED evidence: a recording port stands in for the serial
    // port, and adapter text is hand-written. No test opens a serial port.

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Dtr(bool),
        Rts(bool),
        Settle(Duration),
        ClearInput,
        Timeout(Duration),
        Read,
        Write(Vec<u8>),
        Flush,
    }

    /// Records every call in order. Reads are served from `reads`, then time out.
    #[derive(Clone, Default)]
    struct SimulatedPort {
        log: Arc<Mutex<Vec<Call>>>,
        reads: Arc<Mutex<VecDeque<io::Result<Vec<u8>>>>>,
        /// Setting RTS true fails with this.
        rts_error: Option<PortKind>,
        /// Every write fails with this.
        write_error: Option<IoKind>,
    }

    impl SimulatedPort {
        fn record(&self, call: Call) {
            self.log.lock().expect("log lock").push(call);
        }

        fn calls(&self) -> Vec<Call> {
            self.log.lock().expect("log lock").clone()
        }

        fn serve(&self, read: io::Result<Vec<u8>>) {
            self.reads.lock().expect("reads lock").push_back(read);
        }
    }

    impl SerialLine for SimulatedPort {
        fn write_data_terminal_ready(&mut self, level: bool) -> serialport::Result<()> {
            self.record(Call::Dtr(level));
            Ok(())
        }

        fn write_request_to_send(&mut self, level: bool) -> serialport::Result<()> {
            self.record(Call::Rts(level));
            match self.rts_error {
                Some(kind) if level => Err(serialport::Error::new(kind, "simulated")),
                _ => Ok(()),
            }
        }

        fn clear_input(&mut self) -> serialport::Result<()> {
            self.record(Call::ClearInput);
            Ok(())
        }

        fn set_timeout(&mut self, timeout: Duration) -> serialport::Result<()> {
            self.record(Call::Timeout(timeout));
            Ok(())
        }

        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.record(Call::Read);
            let next = self.reads.lock().expect("reads lock").pop_front();
            match next {
                Some(Ok(bytes)) => {
                    buffer[..bytes.len()].copy_from_slice(&bytes);
                    Ok(bytes.len())
                }
                Some(Err(error)) => Err(error),
                None => Err(io::Error::from(IoKind::TimedOut)),
            }
        }

        fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            if let Some(kind) = self.write_error {
                return Err(io::Error::from(kind));
            }
            self.record(Call::Write(bytes.to_vec()));
            Ok(())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.record(Call::Flush);
            Ok(())
        }
    }

    /// The four calls of the open sequence come first in every started port's log.
    const OPEN_CALLS: usize = 4;

    /// Runs the open sequence on `port`, recording the settle in the port's log.
    fn start(port: &SimulatedPort) -> Result<SerialStream<SimulatedPort>, CoreError> {
        let recorder = port.clone();
        let settle = move |wait| recorder.record(Call::Settle(wait));
        SerialStream::start(port.clone(), &SerialSettings::default(), settle)
    }

    fn started(port: &SimulatedPort) -> SerialStream<SimulatedPort> {
        match start(port) {
            Ok(stream) => stream,
            Err(error) => panic!("open sequence failed: {error:?}"),
        }
    }

    fn usb(name: &str, vid: u16, pid: u16, interface: Option<u8>) -> PortDescription {
        PortDescription {
            name: name.to_owned(),
            usb: Some(UsbIds {
                vid,
                pid,
                interface,
            }),
        }
    }

    fn opendiag(name: &str, interface: Option<u8>) -> Elm327Port {
        Elm327Port {
            name: name.to_owned(),
            interface,
        }
    }

    fn disconnected() -> CoreError {
        transport(TransportReason::Disconnected)
    }

    fn denied() -> CoreError {
        transport(TransportReason::PermissionDenied)
    }

    fn other() -> CoreError {
        transport(TransportReason::Other)
    }

    fn assert_mentions(detail: &str, words: &str) {
        assert!(detail.contains(words), "{detail:?} lacks {words:?}");
    }

    /// Asserts that `map` gives `want` for every one of `kinds`.
    fn assert_port_kinds(
        map: fn(&serialport::Error) -> TransportReason,
        kinds: &[PortKind],
        want: TransportReason,
    ) {
        for &kind in kinds {
            let error = serialport::Error::new(kind, "simulated");
            assert_eq!(map(&error), want, "{kind:?}");
        }
    }

    /// SIMULATED. Only USB 1209:D1A6 is listed: not another vendor with the same PID,
    /// not the same vendor with another PID, not a port off USB.
    #[test]
    fn listing_keeps_only_opendiag_vid_and_pid() {
        let ports = [
            usb("COM5", 0x1209, 0xD1A6, Some(0)),
            usb("COM6", 0x1209, 0xD1A6, Some(2)),
            usb("COM7", 0x0403, 0xD1A6, Some(0)),
            usb("COM8", 0x1209, 0x6001, Some(0)),
            PortDescription {
                name: "COM1".to_owned(),
                usb: None,
            },
            usb("COM9", 0x1209, 0xD1A6, None),
        ];
        let expected = [
            opendiag("COM5", Some(0)),
            opendiag("COM6", Some(2)),
            opendiag("COM9", None),
        ];
        assert_eq!(opendiag_ports(&ports), expected);
    }

    /// SIMULATED. Interface 0 is the protocol port, any other number is not, and an
    /// unreported interface is unknown.
    #[test]
    fn port_role_follows_the_interface_number() {
        assert_eq!(opendiag("COM5", Some(0)).role(), PortRole::Protocol);
        assert_eq!(opendiag("COM6", Some(2)).role(), PortRole::NotProtocol);
        assert_eq!(opendiag("COM9", None).role(), PortRole::Unknown);
    }

    /// SIMULATED. With the protocol and console ports listed, interface 0 is chosen.
    #[test]
    fn the_single_interface_zero_port_is_selected() {
        let listed = [opendiag("COM6", Some(2)), opendiag("COM5", Some(0))];
        let selection = select_port(&listed, None).expect("one protocol port");
        assert_eq!(selection.name(), "COM5");
        assert_eq!(selection.kind(), &SelectionKind::Auto);
    }

    /// SIMULATED. Ports whose interface is not reported are protocol-unknown and never
    /// chosen, even when there is only one.
    #[test]
    fn a_port_without_an_interface_number_is_not_selected() {
        let one = [opendiag("COM5", None)];
        let two = [opendiag("COM5", None), opendiag("COM6", None)];
        for listed in [&one[..], &two[..]] {
            let error = select_port(listed, None).expect_err("must be named");
            assert_eq!(error.error, other());
            assert_mentions(&error.detail, "COM5 interface not reported");
            assert_mentions(&error.detail, "name the port");
        }
    }

    /// SIMULATED. The debug log's port is the one listed port that reports the console
    /// interface, whichever order the ports come in.
    #[test]
    fn the_single_interface_two_port_is_the_console() {
        let listed = [opendiag("COM5", Some(0)), opendiag("COM6", Some(2))];
        assert_eq!(
            select_console_port(&listed, None).expect("one console"),
            "COM6"
        );
        let reversed = [opendiag("COM6", Some(2)), opendiag("COM5", Some(0))];
        assert_eq!(
            select_console_port(&reversed, None).expect("one console"),
            "COM6"
        );
    }

    /// SIMULATED. A console port is never guessed: none, two, a missing interface number and
    /// an empty list all ask for a name, and a name settles it.
    #[test]
    fn the_console_port_is_never_guessed() {
        let protocol_only = [opendiag("COM5", Some(0))];
        let unreported = [opendiag("COM5", None), opendiag("COM6", None)];
        let two_adapters = [opendiag("COM6", Some(2)), opendiag("COM8", Some(2))];
        for listed in [
            &protocol_only[..],
            &unreported[..],
            &two_adapters[..],
            &[][..],
        ] {
            let error = select_console_port(listed, None).expect_err("must be named");
            assert_eq!(error.error, other());
            if !listed.is_empty() {
                assert_mentions(&error.detail, "name the console port");
            }
        }
        assert_eq!(
            select_console_port(&two_adapters, Some(" COM8 ")).expect("named"),
            "COM8"
        );
        assert!(select_console_port(&two_adapters, Some("  ")).is_err());
    }

    /// SIMULATED. The console port alone (interface 2) is not chosen.
    #[test]
    fn the_console_port_alone_is_not_selected() {
        let listed = [opendiag("COM6", Some(2))];
        let error = select_port(&listed, None).expect_err("console only");
        assert_eq!(error.error, other());
        assert_mentions(&error.detail, "COM6 interface 2");
    }

    /// SIMULATED. Two adapters both reporting interface 0: no guess, the user names one.
    #[test]
    fn two_interface_zero_ports_require_an_explicit_name() {
        let listed = [opendiag("COM5", Some(0)), opendiag("COM7", Some(0))];
        let error = select_port(&listed, None).expect_err("ambiguous");
        assert_eq!(error.error, other());
        assert_mentions(&error.detail, "COM5 interface 0");
        assert_mentions(&error.detail, "COM7 interface 0");
        assert_mentions(&error.detail, "name the port");
    }

    /// SIMULATED. No adapter listed: nothing is chosen.
    #[test]
    fn no_listed_port_refuses_automatic_selection() {
        let error = select_port(&[], None).expect_err("nothing listed");
        assert_eq!(error.error, other());
        assert_mentions(&error.detail, "1209:D1A6");
    }

    /// SIMULATED. A named port is accepted as given, whether or not it is listed, and
    /// the selection says which. A name also settles the ambiguous case.
    #[test]
    fn an_explicit_name_is_accepted() {
        let listed = [opendiag("COM5", Some(0)), opendiag("COM6", Some(2))];

        let named = select_port(&listed, Some("COM6")).expect("listed name");
        assert_eq!(named.name(), "COM6");
        let expected = SelectionKind::Explicit {
            listed: Some(opendiag("COM6", Some(2))),
        };
        assert_eq!(named.kind(), &expected);

        let unlisted = select_port(&listed, Some(" COM9 ")).expect("unlisted");
        assert_eq!(unlisted.name(), "COM9");
        assert_eq!(unlisted.kind(), &SelectionKind::Explicit { listed: None });

        let both = [opendiag("COM5", Some(0)), opendiag("COM7", Some(0))];
        let chosen = select_port(&both, Some("COM7")).expect("named");
        assert_eq!(chosen.name(), "COM7");
    }

    /// SIMULATED.
    #[test]
    fn a_blank_explicit_name_is_refused() {
        let error = select_port(&[], Some("  ")).expect_err("blank");
        assert_eq!(error.error, BLANK_NAME);
    }

    /// SIMULATED. The open sequence is DTR true, RTS true, the 0.8 s settle, then clear
    /// input, and nothing is written or read.
    #[test]
    fn open_sequence_sets_dtr_then_rts_then_settles_then_clears_input() {
        let port = SimulatedPort::default();
        let _stream = started(&port);
        let expected = [
            Call::Dtr(true),
            Call::Rts(true),
            Call::Settle(Duration::from_millis(800)),
            Call::ClearInput,
        ];
        assert_eq!(port.calls(), expected);
    }

    /// SIMULATED. The measured values are the defaults.
    #[test]
    fn default_settings_are_115200_baud_and_the_measured_settle() {
        let settings = SerialSettings::default();
        assert_eq!(settings.baud_rate, 115_200);
        assert_eq!(settings.settle, DEFAULT_SETTLE);
        assert_eq!(DEFAULT_SETTLE, Duration::from_millis(800));
    }

    /// SIMULATED. Dropping the stream clears DTR and RTS.
    #[test]
    fn drop_clears_dtr_and_rts() {
        let port = SimulatedPort::default();
        drop(started(&port));
        let expected = [Call::Dtr(false), Call::Rts(false)];
        assert_eq!(port.calls()[OPEN_CALLS..], expected);
    }

    /// SIMULATED. A failure in the open sequence stops it (no settle, no clear) and the
    /// stream is dropped with DTR and RTS cleared.
    #[test]
    fn a_failed_open_sequence_clears_dtr_and_rts() {
        let port = SimulatedPort {
            rts_error: Some(PortKind::NoDevice),
            ..SimulatedPort::default()
        };
        let Err(error) = start(&port) else {
            panic!("an RTS failure must fail the open sequence");
        };
        assert_eq!(error, disconnected());
        let expected = [
            Call::Dtr(true),
            Call::Rts(true),
            Call::Dtr(false),
            Call::Rts(false),
        ];
        assert_eq!(port.calls(), expected);
    }

    /// SIMULATED. A read timeout is "nothing arrived", not an error, and one read never
    /// waits on the port longer than the read slice.
    #[test]
    fn a_read_timeout_returns_none() {
        let port = SimulatedPort::default();
        let mut stream = started(&port);
        assert_eq!(stream.read(Duration::from_secs(8)), Ok(None));
        assert_eq!(stream.read(Duration::from_millis(20)), Ok(None));
        let expected = [
            Call::Timeout(READ_SLICE),
            Call::Read,
            Call::Timeout(Duration::from_millis(20)),
            Call::Read,
        ];
        assert_eq!(port.calls()[OPEN_CALLS..], expected);
    }

    /// SIMULATED. F8: a wait under 1 ms (or zero) reaches the port as 1 ms, never as a
    /// timeout `serialport` would truncate to 0 ms; 1 ms and longer pass unchanged.
    /// Checks only the value handed to the recording port, not Windows behaviour.
    #[test]
    fn a_sub_millisecond_wait_is_clamped_to_one_millisecond_at_the_port() {
        let port = SimulatedPort::default();
        let mut stream = started(&port);
        for wait in [
            Duration::from_micros(500),
            Duration::from_nanos(1),
            Duration::ZERO,
        ] {
            assert_eq!(stream.read(wait), Ok(None), "{wait:?}");
        }
        assert_eq!(stream.read(Duration::from_millis(2)), Ok(None));
        let expected = [
            Call::Timeout(MIN_PORT_TIMEOUT),
            Call::Read,
            Call::Read,
            Call::Read,
            Call::Timeout(Duration::from_millis(2)),
            Call::Read,
        ];
        assert_eq!(port.calls()[OPEN_CALLS..], expected);
        assert_eq!(MIN_PORT_TIMEOUT, Duration::from_millis(1));
    }

    /// SIMULATED. Received bytes are returned as read; a zero-byte read is end of file.
    #[test]
    fn read_returns_bytes_and_end_of_file_is_disconnected() {
        let port = SimulatedPort::default();
        let reply = b"ELM327 v2.3\r\r>".to_vec();
        port.serve(Ok(reply.clone()));
        port.serve(Ok(Vec::new()));
        let mut stream = started(&port);
        let wait = Duration::from_millis(50);
        assert_eq!(stream.read(wait), Ok(Some(reply)));
        assert_eq!(stream.read(wait), Err(disconnected()));
    }

    /// SIMULATED. The read half of the error table.
    #[test]
    fn read_errors_map_through_the_table() {
        type ReadOutcome = Result<Option<Vec<u8>>, CoreError>;
        let table: [(IoKind, ReadOutcome); 12] = [
            (IoKind::TimedOut, Ok(None)),
            (IoKind::WouldBlock, Ok(None)),
            (IoKind::Interrupted, Ok(None)),
            (IoKind::BrokenPipe, Err(disconnected())),
            (IoKind::NotConnected, Err(disconnected())),
            (IoKind::UnexpectedEof, Err(disconnected())),
            (IoKind::ConnectionAborted, Err(disconnected())),
            (IoKind::ConnectionReset, Err(disconnected())),
            (IoKind::NotFound, Err(disconnected())),
            (IoKind::PermissionDenied, Err(denied())),
            (IoKind::Other, Err(other())),
            (IoKind::InvalidData, Err(other())),
        ];
        let wait = Duration::from_millis(10);
        for (kind, expected) in table {
            let port = SimulatedPort::default();
            port.serve(Err(io::Error::from(kind)));
            let mut stream = started(&port);
            assert_eq!(stream.read(wait), expected, "{kind:?}");
        }
    }

    /// SIMULATED. An OS code for a removed device is a disconnect, whatever kind the
    /// standard library gives it.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_removed_device_os_code_is_disconnected() {
        #[cfg(unix)]
        const GONE: i32 = 19; // ENODEV
        #[cfg(windows)]
        const GONE: i32 = 1167; // ERROR_DEVICE_NOT_CONNECTED
        let port = SimulatedPort::default();
        port.serve(Err(io::Error::from_raw_os_error(GONE)));
        let mut stream = started(&port);
        let wait = Duration::from_millis(10);
        assert_eq!(stream.read(wait), Err(disconnected()));
        let error = io::Error::from_raw_os_error(GONE);
        assert_eq!(io_reason(&error), TransportReason::Disconnected);
    }

    /// SIMULATED. A write sets the write timeout, then write_all, then flush.
    #[test]
    fn write_uses_write_all_then_flush() {
        let port = SimulatedPort::default();
        let mut stream = started(&port);
        assert_eq!(stream.write(b"ATI\r"), Ok(()));
        let expected = [
            Call::Timeout(Duration::from_secs(1)),
            Call::Write(b"ATI\r".to_vec()),
            Call::Flush,
        ];
        assert_eq!(port.calls()[OPEN_CALLS..], expected);
    }

    /// SIMULATED. The write half of the error table: a write timeout is `Timeout`.
    #[test]
    fn write_errors_map_through_the_table() {
        let table = [
            (IoKind::TimedOut, CoreError::Timeout),
            (IoKind::BrokenPipe, disconnected()),
            (IoKind::NotConnected, disconnected()),
            (IoKind::PermissionDenied, denied()),
            (IoKind::Other, other()),
        ];
        for (kind, expected) in table {
            let port = SimulatedPort {
                write_error: Some(kind),
                ..SimulatedPort::default()
            };
            let mut stream = started(&port);
            assert_eq!(stream.write(b"ATI\r"), Err(expected), "{kind:?}");
        }
    }

    /// SIMULATED. Line control and settings after open: `NoDevice` is a disconnect.
    #[test]
    fn line_control_errors_map_through_the_table() {
        let gone = [PortKind::NoDevice, PortKind::Io(IoKind::BrokenPipe)];
        assert_port_kinds(line_reason, &gone, TransportReason::Disconnected);
        let refused = [PortKind::Io(IoKind::PermissionDenied)];
        assert_port_kinds(line_reason, &refused, TransportReason::PermissionDenied);
        let rest = [PortKind::InvalidInput, PortKind::Unknown];
        assert_port_kinds(line_reason, &rest, TransportReason::Other);
    }

    /// SIMULATED. Open errors: not found and busy are `Other`, with the port name in the
    /// text; only a permission error is `PermissionDenied`.
    #[test]
    fn open_errors_map_through_the_table() {
        let rest = [
            PortKind::NoDevice,
            PortKind::Io(IoKind::NotFound),
            PortKind::InvalidInput,
            PortKind::Unknown,
        ];
        assert_port_kinds(open_reason, &rest, TransportReason::Other);
        let refused = [PortKind::Io(IoKind::PermissionDenied)];
        assert_port_kinds(open_reason, &refused, TransportReason::PermissionDenied);

        let words = [
            (PortKind::NoDevice, "busy"),
            (PortKind::Io(IoKind::NotFound), "not found"),
            (PortKind::Io(IoKind::PermissionDenied), "permission"),
            (PortKind::Unknown, "could not"),
        ];
        for (kind, word) in words {
            let detail = open_detail("COM5", &serialport::Error::new(kind, "simulated"));
            assert_mentions(&detail, "serial port COM5");
            assert_mentions(&detail, word);
        }
    }

    /// SIMULATED. The serial stream cannot see drops, so it reports none.
    #[test]
    fn take_dropped_bytes_is_always_zero() {
        let port = SimulatedPort::default();
        let mut stream = started(&port);
        assert_eq!(stream.take_dropped_bytes(), 0);
    }

    /// SIMULATED. ATI answered as an ELM327 (echo still on) passes; ATI is the only write.
    #[test]
    fn identity_check_accepts_an_elm327_answer() {
        let script = ScriptedStream::new().then("ATI\rELM327 v2.3\r\r>");
        let mut stream = script.clone();
        let answer = check_elm327_identity(&mut stream, Duration::from_millis(200));
        assert_eq!(answer, Ok("ELM327 v2.3".to_owned()));
        assert_eq!(script.written(), ["ATI\r"]);
    }

    /// SIMULATED. Any other answer is refused, and nothing else is written.
    #[test]
    fn identity_check_refuses_another_answer() {
        let script = ScriptedStream::new().then("ATI\rconsole ready\r\r>");
        let mut stream = script.clone();
        let answer = check_elm327_identity(&mut stream, Duration::from_millis(200));
        assert_eq!(answer, Err(CoreError::Protocol { what: NOT_ELM327 }));
        assert_eq!(script.written(), ["ATI\r"]);
    }

    /// SIMULATED. A port that never prompts (the console, say) is refused once the wait
    /// has passed, with ATI the only write.
    #[test]
    fn identity_check_refuses_a_silent_port() {
        let script = ScriptedStream::new();
        let mut stream = script.clone();
        let answer = check_elm327_identity(&mut stream, Duration::from_millis(30));
        assert_eq!(answer, Err(CoreError::Protocol { what: NO_ANSWER }));
        assert_eq!(script.written(), ["ATI\r"]);
    }

    /// SIMULATED. A refused port that was named but not listed says so, and a listed
    /// console port says which interface it is.
    #[test]
    fn identity_refusal_text_names_the_port_and_why_it_was_tried() {
        let error = CoreError::Protocol { what: NO_ANSWER };

        let unlisted = select_port(&[], Some("COM9")).expect("named");
        let detail = identity_detail(&unlisted, &error);
        assert_mentions(&detail, "COM9 was refused");
        assert_mentions(&detail, "named explicitly");
        assert_mentions(&detail, "1209:D1A6");

        let listed = [opendiag("COM6", Some(2)), opendiag("COM5", Some(0))];
        let console = select_port(&listed, Some("COM6")).expect("named");
        let detail = identity_detail(&console, &error);
        assert_mentions(&detail, "interface 2");
        assert_mentions(&detail, "console");

        let auto = select_port(&listed, None).expect("auto");
        let detail = identity_detail(&auto, &error);
        assert_mentions(&detail, "COM5 was refused");
        assert!(!detail.contains("named explicitly"), "{detail}");
    }

    /// SIMULATED. Setting DTR or RTS through the DCB changes only that line's two-bit
    /// control field (fDtrControl bits 4-5, fRtsControl bits 12-13), to ENABLE or
    /// DISABLE. No DCB is read from a port here.
    #[test]
    fn line_control_changes_only_its_own_field() {
        // fBinary, with RTS and DTR both in handshake mode (2), so a stale bit shows.
        let flags = 0x1 | (0b10 << 4) | (0b10 << 12);
        let dtr_on = with_line_control(flags, ControlLine::Dtr, true);
        assert_eq!(dtr_on, 0x1 | (0b01 << 4) | (0b10 << 12));
        let both_on = with_line_control(dtr_on, ControlLine::Rts, true);
        assert_eq!(both_on, 0x1011);
        assert_eq!(with_line_control(both_on, ControlLine::Dtr, false), 0x1001);
        assert_eq!(with_line_control(both_on, ControlLine::Rts, false), 0x0011);
        assert_eq!(
            with_line_control(u32::MAX, ControlLine::Rts, false),
            !(0b11 << 12)
        );
    }
}
