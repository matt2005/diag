//! The `opencardev` command-line frontend.
//!
//! Parses arguments, loads the J2534 library named by `--driver` (or opens the serial
//! port of `--transport elm327`), and renders results. This is the only file that loads
//! a driver or opens a port. The command logic in
//! `commands` is generic over the core `Transport` port (AD-2).

mod adapters;
mod args;
mod commands;
mod confirm;
mod error;

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use opencardev_services::exchange::Timing;
use opencardev_transports::elm327::{self, Elm327Transport, SerialStream};
use opencardev_transports::j2534::{J2534Transport, Library};
use opencardev_transports::opendiag_fw::{self, Identification};

use args::{Command, DriverArgs, Elm327Args, USAGE};
use confirm::Confirm;
use error::Failure;

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let outcome = args::parse(&raw).and_then(run);
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("opencardev: {failure}");
            if failure.is_usage() {
                eprintln!("\n{USAGE}");
            }
            ExitCode::from(failure.exit_code())
        }
    }
}

fn run(command: Command) -> Result<(), Failure> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    match command {
        Command::Version => {
            writeln!(out, "opencardev {}", env!("CARGO_PKG_VERSION")).map_err(output)?;
        }
        Command::Help => {
            writeln!(out, "{USAGE}").map_err(output)?;
        }
        Command::Adapters => {
            let found = adapters::list()?;
            adapters::render(&found, &mut out)?;
        }
        Command::Elm327Adapters => {
            let found = adapters::list_elm327()?;
            adapters::render_elm327(&found, &mut out)?;
        }
        Command::Voltage(driver) => {
            let (mut transport, identification) = open_transport(&driver)?;
            commands::voltage(&mut transport, &identification, &mut out)?;
        }
        Command::Elm327Voltage(args) => {
            let (mut transport, adapter) = open_elm327(&args)?;
            commands::elm327_voltage(&mut transport, &adapter, &mut out)?;
        }
        Command::Scan(args) => {
            let (transport, identification) = open_transport(&args.driver)?;
            let mut confirm = StdinConfirm;
            commands::scan(
                transport,
                &identification,
                &args,
                Timing::default(),
                &mut confirm,
                &mut out,
            )?;
        }
        Command::ReadDid(args) => {
            let (transport, identification) = open_transport(&args.driver)?;
            let mut confirm = StdinConfirm;
            commands::read_did(
                transport,
                &identification,
                &args,
                Timing::default(),
                &mut confirm,
                &mut out,
            )?;
        }
    }
    Ok(())
}

/// Loads the library, opens the device and reads its version (`opendiag_fw::open`).
/// This is the only place a driver DLL is loaded.
///
/// The device is opened with the empty capability set. Only an identified OpenDIAG
/// firmware gets the OpenDIAG profile; any other driver keeps the empty set, and the
/// commands refuse it from the returned identification before any connect or pin read
/// (AD-7, D3). A failed version read fails the command. The driver finds its adapter
/// through its own config file (`OPENDIAG_DRIVER_CONFIG`), which this program neither
/// reads nor sets (D5).
fn open_transport(
    driver: &DriverArgs,
) -> Result<(J2534Transport<Library>, Identification), Failure> {
    let library = Library::load(&driver.driver).map_err(|error| {
        Failure::Operation(format!("cannot load driver {}: {error}", driver.driver))
    })?;
    Ok(opendiag_fw::open(library, &driver.device)?)
}

/// Chooses and opens the serial port, and requires `ATI` to answer `ELM327` before the
/// transport is built (`open_elm327_port` writes nothing else before that check). The
/// returned text names the port and the `ATI` answer.
///
/// A port named with `--port` is taken as given and still has to pass the `ATI` check.
/// The listing only decides the automatic choice and the refusal text, so when the user
/// named the port a listing failure is not fatal. Without `--port` it is.
fn open_elm327(args: &Elm327Args) -> Result<(Elm327Transport<SerialStream>, String), Failure> {
    let listed = match elm327::list_elm327_ports() {
        Ok(listed) => listed,
        Err(_) if args.port.is_some() => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let selection = elm327::select_port(&listed, args.port.as_deref())?;
    let port = elm327::open_elm327_port(&selection, &elm327::SerialSettings::default())?;
    let adapter = format!("{} ({})", port.name, port.version);
    Ok((Elm327Transport::new(port.stream), adapter))
}

fn output(error: io::Error) -> Failure {
    Failure::Operation(format!("cannot write output: {error}"))
}

/// Asks on the terminal. Anything other than `y` or `yes` is a no.
struct StdinConfirm;

impl Confirm for StdinConfirm {
    fn confirm(&mut self) -> bool {
        let mut stdout = io::stdout();
        if write!(stdout, "Proceed? [y/N] ")
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return false;
        }
        let mut line = String::new();
        if io::stdin().lock().read_line(&mut line).is_err() {
            return false;
        }
        matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_comes_from_the_workspace() {
        assert!(!env!("CARGO_PKG_VERSION").is_empty());
    }
}
