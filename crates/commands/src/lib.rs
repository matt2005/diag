// SPDX-License-Identifier: GPL-3.0-only
//! The command logic shared by the CLI and the desktop GUI backend.
//!
//! It holds the identity gate, the checks that must always run before a bus is touched, the
//! adapter listings, voltage, scan, read DID and the monitor, and the functions that open a driver or a
//! serial port. A frontend parses its input into the request types, calls these, and renders the
//! results with `opencardev-present`. It keeps no copy of any of this.

pub mod adapters;
pub mod confirm;
pub mod dashboard;
pub mod dbc;
pub mod debug_log;
pub mod error;
pub mod locale;
pub mod monitor;
pub mod open;
pub mod ops;
pub mod request;
pub mod script;

pub use confirm::{Confirm, Plan, authorize, authorize_lines, output_failure};
pub use debug_log::{DebugLog, DebugLogOutcome};
pub use error::Failure;
pub use locale::{output_locale, set_output_locale};
pub use open::{
    elm327_read_did, open_elm327, open_elm327_stream, open_elm327_stream_named, open_transport,
    open_transport_identified,
};
pub use request::{
    BusArgs, DriverArgs, Elm327Args, MonitorArgs, MonitorForm, ReadDidArgs, ScanArgs, Target,
};
