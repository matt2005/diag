// SPDX-License-Identifier: GPL-3.0-only
//! The only code that loads a J2534 driver or opens a serial port. Every frontend opens its
//! transport through these two functions, so the identity gate runs the same way for all.

use opencardev_elm327::check_standard_ids;
use opencardev_transports::elm327::{self, Elm327Transport, IdentifiedPort, SerialStream};
use opencardev_transports::j2534::{J2534Transport, Library};
use opencardev_transports::opendiag_fw::{self, Identification};

use crate::error::Failure;
use crate::ops::IdentifiedTransport;
use crate::request::{DriverArgs, Elm327Args};

/// Loads the library, opens the device, reads its version (`opendiag_fw::open`) and admits
/// it only if the identity check passed. This is the only place a driver DLL is loaded.
///
/// The device is opened with the empty capability set. Only an identified OpenDIAG
/// firmware gets the OpenDIAG profile; any other driver keeps the empty set, and the
/// opener refuses it (`IdentifiedTransport::admit`) before any command runs, so
/// before any connect or pin read (AD-7, D3). A failed version read fails the command.
/// The driver finds its adapter through its own config file (`OPENDIAG_DRIVER_CONFIG`),
/// which this program neither reads nor sets (D5).
pub fn open_transport(
    driver: &DriverArgs,
) -> Result<IdentifiedTransport<J2534Transport<Library>>, Failure> {
    Ok(open_transport_identified(driver)?.0)
}

/// `open_transport`, and also what the driver reported about itself (the version strings and
/// the identity), for a frontend that shows them. The gate is the same: an unidentified driver
/// is refused here, so the transport is only returned for an identified OpenDIAG adapter.
pub fn open_transport_identified(
    driver: &DriverArgs,
) -> Result<(IdentifiedTransport<J2534Transport<Library>>, Identification), Failure> {
    let library = Library::load(&driver.driver).map_err(|error| {
        Failure::Operation(format!("cannot load driver {}: {error}", driver.driver))
    })?;
    let (transport, identification) = opendiag_fw::open(library, &driver.device)?;
    let admitted = IdentifiedTransport::admit(transport, &identification)?;
    Ok((admitted, identification))
}

/// The port choice and the open, shared by every ELM327 command: select the port, open it and
/// require `ATI` to answer `ELM327` (nothing else is written first). Returns the stream, the
/// port name and the `ATI` answer.
fn open_elm327_serial(args: &Elm327Args) -> Result<IdentifiedPort, Failure> {
    let listed = match elm327::list_elm327_ports() {
        Ok(listed) => listed,
        Err(_) if args.port.is_some() => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let selection = elm327::select_port(&listed, args.port.as_deref())?;
    Ok(elm327::open_elm327_port(
        &selection,
        &elm327::SerialSettings::default(),
    )?)
}

/// The ELM327 serial port as a byte stream, chosen and opened as for every ELM327 command (the
/// `ATI` identity check has passed; nothing else was written). For the operations that run on a
/// stream through `ops`.
pub fn open_elm327_stream(args: &Elm327Args) -> Result<SerialStream, Failure> {
    Ok(open_elm327_serial(args)?.stream)
}

/// `open_elm327_stream`, and the adapter text for the plan and the log header: the port name and
/// the `ATI` answer, as `open_elm327` words them.
pub fn open_elm327_stream_named(args: &Elm327Args) -> Result<(SerialStream, String), Failure> {
    let port = open_elm327_serial(args)?;
    let adapter = format!("{} ({})", port.name, port.version);
    Ok((port.stream, adapter))
}

/// Reads one DID over the ELM327 serial port: an ID that does not fit in 11 bits is refused
/// before the port is opened, then the port is chosen and opened as for every ELM327 command,
/// and the read runs through `ops::read_did_on_stream`. Read-only: ReadDataByIdentifier is the
/// only service sent.
pub fn elm327_read_did(
    args: &Elm327Args,
    request_id: u32,
    response_id: u32,
    did: u16,
) -> Result<Vec<u8>, Failure> {
    check_standard_ids(request_id, response_id)?;
    let port = open_elm327_serial(args)?;
    crate::ops::read_did_on_stream(port.stream, request_id, response_id, did)
}

/// Chooses and opens the serial port, and requires `ATI` to answer `ELM327` before the
/// transport is built (`open_elm327_port` writes nothing else before that check). The
/// returned text names the port and the `ATI` answer.
///
/// A port named with `--port` is taken as given and still has to pass the `ATI` check.
/// The listing only decides the automatic choice and the refusal text, so when the user
/// named the port a listing failure is not fatal. Without `--port` it is.
pub fn open_elm327(args: &Elm327Args) -> Result<(Elm327Transport<SerialStream>, String), Failure> {
    let port = open_elm327_serial(args)?;
    let adapter = format!("{} ({})", port.name, port.version);
    // The open already sent and checked `ATI`; the transport must not send it again.
    Ok((
        Elm327Transport::identified(port.stream, port.version),
        adapter,
    ))
}
