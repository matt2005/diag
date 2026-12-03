// SPDX-License-Identifier: GPL-3.0-only
//! Offline vehicle data: an in-memory model, a CSV importer, and storage in
//! the DBMUXEv folder layout (see `docs/vehicle-data.md`).
//!
//! The data lists which ECUs a vehicle has and how to address them. It is not
//! evidence of coverage, ECU identity or verified status. Reading or writing a
//! tree never opens a transport or touches an adapter, and the crate depends on
//! std, serde and serde_yaml_ng only.

mod can_id;
pub mod csv;
pub mod dbmuxev;

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

pub use can_id::{CanId, CanIdError};
pub use csv::{CsvImport, from_csv};
pub use dbmuxev::{DbmuxevImport, from_dir, to_dir};

/// The schema string of OpenDIAG's own `opendiag.yml`, the only one this crate
/// reads or writes.
pub const SCHEMA: &str = "opendiag-vehicle/2";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vehicle {
    pub project: String,
    pub name: String,
    pub version: Option<String>,
    /// The architecture and variant the vehicle uses, for example
    /// `"AEE2010.full"`. Storing a vehicle needs it; the CSV importer sets it
    /// from its caller.
    pub architecture: Option<String>,
    pub years: Vec<u16>,
    pub ecus: Vec<Ecu>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ecu {
    pub node: String,
    pub model: String,
    pub bus: String,
    pub request_id: CanId,
    pub response_id: CanId,
    /// Exact strings: `"000001"` and `"1"` are different parts.
    pub part_numbers: Option<Vec<String>>,
    /// Supported diagnostic service identifiers, as plain numeric codes.
    pub services: Option<Vec<u8>>,
    /// DiagnosticSessionControl sub-function -> text by language code.
    pub sessions: Option<BTreeMap<u8, BTreeMap<String, String>>>,
    /// ECUReset sub-function -> text by language code.
    pub resets: Option<BTreeMap<u8, BTreeMap<String, String>>>,
    pub tester_present: Option<TesterPresent>,
    /// Security access levels and algorithm names. The key constant of a level
    /// has no field here: it is never held, written or returned.
    pub security_access: Option<Vec<SecurityAccess>>,
}

/// One security access level: its requestSeed sub-function and the name of
/// the seed/key algorithm. There is deliberately no key field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityAccess {
    pub level: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<String>,
}

/// TesterPresent settings: the request bytes as hex text, and the period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TesterPresent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VehicleDataError {
    /// A vehicle's `architecture` is empty or has a character outside
    /// ASCII letters, digits, `.` and `-`.
    Architecture { project: String, value: String },
    /// A CSV problem. `line` is the 1-based line of the input, header included.
    Csv { line: usize, message: String },
    /// A problem with a file of the stored tree, or with data that cannot be
    /// stored. `reason` never contains a secret value.
    Dbmuxev { path: String, reason: String },
    /// A file system operation failed. `message` is the io error text.
    Io { path: String, message: String },
}

impl fmt::Display for VehicleDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Architecture { project, value } => write!(
                f,
                "vehicle {project}: architecture {value:?} must be non-empty and use only ASCII letters, digits, '.' and '-'"
            ),
            Self::Csv { line, message } => write!(f, "CSV line {line}: {message}"),
            Self::Dbmuxev { path, reason } => write!(f, "{path}: {reason}"),
            Self::Io { path, message } => write!(f, "{path}: {message}"),
        }
    }
}

impl std::error::Error for VehicleDataError {}

/// Checks a vehicle's `architecture` when it has one. A path component is
/// built from it, so a leading `.` is refused as well.
pub(crate) fn check_architecture(vehicle: &Vehicle) -> Result<(), VehicleDataError> {
    if let Some(architecture) = &vehicle.architecture {
        let valid = !architecture.trim().is_empty()
            && !architecture.starts_with('.')
            && architecture
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        if !valid {
            return Err(VehicleDataError::Architecture {
                project: vehicle.project.clone(),
                value: architecture.clone(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vehicle(architecture: Option<&str>) -> Vehicle {
        Vehicle {
            project: "EXAMPLE1".into(),
            name: "Example vehicle".into(),
            version: None,
            architecture: architecture.map(str::to_string),
            years: vec![2013],
            ecus: Vec::new(),
        }
    }

    #[test]
    fn bad_architecture_is_refused_and_names_the_project() {
        for bad in [
            "AEE 2010",
            "AEE2010/full",
            "",
            "  ",
            "AEE_2010",
            "..",
            ".hidden",
        ] {
            match check_architecture(&vehicle(Some(bad))) {
                Err(VehicleDataError::Architecture { project, .. }) => {
                    assert_eq!(project, "EXAMPLE1", "{bad}");
                }
                other => panic!("{bad}: {other:?}"),
            }
        }
        assert!(check_architecture(&vehicle(Some("AEE2010.full"))).is_ok());
        assert!(check_architecture(&vehicle(None)).is_ok());
    }

    #[test]
    fn errors_display_their_context() {
        let error = VehicleDataError::Csv {
            line: 3,
            message: "bad".into(),
        };
        assert_eq!(error.to_string(), "CSV line 3: bad");
        let error = VehicleDataError::Architecture {
            project: "EXAMPLE1".into(),
            value: "a b".into(),
        };
        assert!(error.to_string().contains("EXAMPLE1"));
        let error = VehicleDataError::Dbmuxev {
            path: "cars/X.yml".into(),
            reason: "bad".into(),
        };
        assert_eq!(error.to_string(), "cars/X.yml: bad");
        let error = VehicleDataError::Io {
            path: "p".into(),
            message: "denied".into(),
        };
        assert_eq!(error.to_string(), "p: denied");
    }
}
