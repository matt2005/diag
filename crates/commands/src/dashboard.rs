// SPDX-License-Identifier: GPL-3.0-only
//! Live dashboards over an identified J2534 session. The caller shows the plan and asks the user
//! first, as for a script run. This module checks the multi-ECU gate before anything is opened,
//! opens the session the same way a script run does, and runs the cycle loop over it.

use std::path::Path;
use std::time::SystemTime;

use opencardev_core::Transport;
use opencardev_dashboard::{Control, Dashboard, Event, SystemPacer, Trace, check_ecus, run};
use opencardev_monitor::console::console_stamp;
use opencardev_present::Message;
use opencardev_transports::opendiag_fw::IdentifiedTransport;

use crate::error::Failure;
use crate::locale::output_locale;
use crate::ops::open_session;
use crate::request::BusArgs;
use crate::script::SessionExchange;

/// Writes a recording's lines to `folder` as `dashboard-record-<stamp>.csv` and returns its path.
/// A file that cannot be written is a failure with its path and the reason, so a recording is
/// never reported as saved when it was not.
pub fn write_record(folder: &str, lines: &[String]) -> Result<String, Failure> {
    let stamp = console_stamp(SystemTime::now());
    let path = Path::new(folder)
        .join(format!("dashboard-record-{stamp}.csv"))
        .to_string_lossy()
        .into_owned();
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(&path, text).map_err(|error| {
        let reason = error.to_string();
        Failure::Operation(
            Message::DashboardRecordFailed {
                path: &path,
                reason: &reason,
            }
            .render(output_locale()),
        )
    })?;
    Ok(path)
}

/// Runs `dashboard` over the identified adapter's session, after the user has confirmed its plan.
/// A file that addresses more than one ECU is refused before the session opens, unless
/// `multi_ecu_gate` is on. The run goes on until `control` stops it or a link error ends it; the
/// trace says which. A link error is worded by the caller with `describe`.
pub fn run_confirmed<T: Transport>(
    transport: IdentifiedTransport<T>,
    bus: BusArgs,
    dashboard: &Dashboard,
    multi_ecu_gate: bool,
    control: &mut dyn Control,
    on_event: &mut dyn FnMut(&Event),
) -> Result<Trace, Failure> {
    check_ecus(dashboard, multi_ecu_gate, output_locale()).map_err(Failure::Operation)?;
    let mut session = open_session(transport, &bus)?;
    let transport = session.transport_mut()?;
    Ok(run(
        dashboard,
        &mut SessionExchange { transport },
        &mut SystemPacer::started(),
        control,
        on_event,
    ))
}
