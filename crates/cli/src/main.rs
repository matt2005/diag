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

use opencardev_commands::request::VinRead;
use opencardev_commands::{
    Confirm, DebugLog, Failure, adapters, monitor, open_elm327, open_elm327_stream_named,
    open_transport, ops, output_failure, script,
};
use opencardev_monitor::Timing as MonitorTiming;
use opencardev_services::exchange::Timing;

use args::{Command, USAGE};

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let outcome = args::split_debug_options(&raw)
        .and_then(|(debug, rest)| args::parse(&rest).map(|command| (command, debug)))
        .and_then(|(command, debug)| run_with_debug_log(command, &debug));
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

/// Runs the command, with the adapter's console recorded beside it when `--debug-log` was
/// given. The log starts before the command and is closed after it, whether the command
/// succeeded or not, and the command's own result is the one returned. The console is only
/// read.
fn run_with_debug_log(command: Command, debug: &args::DebugOptions) -> Result<(), Failure> {
    let Some(dir) = debug.dir.as_deref() else {
        return run(command);
    };
    let evidence = match &command {
        Command::Monitor(monitor_args) => monitor_args.evidence,
        _ => opencardev_monitor::Evidence::NotStated,
    };
    let log = DebugLog::start(std::path::Path::new(dir), debug.port.as_deref(), evidence)?;
    let result = run(command);
    match log.stop() {
        Ok(outcome) => println!("{}", outcome.describe()),
        Err(failure) => eprintln!("opencardev: {failure}"),
    }
    result
}

fn run(command: Command) -> Result<(), Failure> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    match command {
        Command::ScriptCheck(path) => {
            script::check(&path, &mut out)?;
        }
        Command::ScriptRun { path, args } => {
            let transport = open_transport(&args.driver)?;
            let mut confirm = StdinConfirm;
            script::run(transport, &path, &args, &mut confirm, &mut out)?;
        }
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
        Command::Elm327ReadDid(args) => {
            // An ID that does not fit in 11 bits is refused before the port is opened.
            ops::check_elm327_ids(Some(args.target))?;
            let (stream, adapter) = open_elm327_stream_named(&args.port)?;
            let mut confirm = StdinConfirm;
            ops::read_did_elm327(stream, &adapter, &args, &mut confirm, &mut out)?;
        }
        Command::ReadVin { args, read } => {
            let transport = open_transport(&args.driver)?;
            let mut confirm = StdinConfirm;
            let timing = Timing::default();
            match read {
                VinRead::Did(target) => {
                    ops::read_vin(transport, &args, target, timing, &mut confirm, &mut out)?;
                }
                VinRead::Obd(target) => {
                    ops::read_vin_obd(transport, &args, target, timing, &mut confirm, &mut out)?;
                }
                VinRead::Functional => {
                    ops::read_vin_functional(transport, &args, timing, &mut confirm, &mut out)?;
                }
            }
        }
        Command::Elm327ReadVin { args, read } => {
            // An ID that does not fit in 11 bits is refused before the port is opened.
            ops::check_elm327_ids(read.target())?;
            let (stream, adapter) = open_elm327_stream_named(&args.port)?;
            let mut confirm = StdinConfirm;
            ops::read_vin_elm327(stream, &adapter, &args, read, &mut confirm, &mut out)?;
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
