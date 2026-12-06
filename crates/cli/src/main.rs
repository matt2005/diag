// SPDX-License-Identifier: GPL-3.0-only
//! The `opencardev` command-line frontend.
//!
//! Parses arguments, loads the J2534 library named by `--driver` (or opens the serial
//! port of `--transport elm327`), and renders results. This is the only file that loads
//! a driver or opens a port. The command logic in
//! `commands` is generic over the core `Transport` port (AD-2).

mod args;

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use opencardev_commands::{
    Confirm, Failure, adapters, monitor, open_elm327, open_elm327_stream_named, open_transport,
    ops, output_failure,
};
use opencardev_monitor::Timing as MonitorTiming;
use opencardev_services::exchange::Timing;

use args::{Command, USAGE};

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
            writeln!(out, "opencardev {}", opencardev_core::VERSION).map_err(output_failure)?;
        }
        Command::Help => {
            writeln!(out, "{USAGE}").map_err(output_failure)?;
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
            let mut transport = open_transport(&driver)?;
            ops::voltage(&mut transport, &mut out)?;
        }
        Command::Elm327Voltage(args) => {
            let (mut transport, adapter) = open_elm327(&args)?;
            ops::elm327_voltage(&mut transport, &adapter, &mut out)?;
        }
        Command::Scan(args) => {
            let transport = open_transport(&args.driver)?;
            let mut confirm = StdinConfirm;
            ops::scan(transport, &args, Timing::default(), &mut confirm, &mut out)?;
        }
        Command::ReadDid(args) => {
            let transport = open_transport(&args.driver)?;
            let mut confirm = StdinConfirm;
            ops::read_did(transport, &args, Timing::default(), &mut confirm, &mut out)?;
        }
        Command::Monitor(args) => {
            let (stream, adapter) = open_elm327_stream_named(&args.port)?;
            let mut confirm = StdinConfirm;
            monitor::monitor(
                stream,
                &adapter,
                &args,
                &MonitorTiming::default(),
                &mut confirm,
                &mut out,
            )?;
        }
    }
    Ok(())
}

/// Asks on the terminal. Anything other than `y` or `yes` is a no.
struct StdinConfirm;

impl Confirm for StdinConfirm {
    fn confirm(&mut self) -> bool {
        let mut stdout = io::stdout();
        if write!(stdout, "{}", opencardev_present::CONFIRM_PROMPT)
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return false;
        }
        let mut line = String::new();
        if io::stdin().lock().read_line(&mut line).is_err() {
            return false;
        }
        opencardev_present::is_yes(&line)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_the_shared_build_version() {
        assert!(!opencardev_core::VERSION.is_empty());
    }
}
