//! Offline vehicle data file format (`opendiag-vehicle/1`) and its CSV importer.
//!
//! The file lists which ECUs a vehicle has and how to address them. It is not
//! evidence of coverage, ECU identity or verified status. Reading or writing a
//! file never opens a transport or touches an adapter, and the crate depends on
//! std, serde and serde_yaml_ng only.

mod can_id;
pub mod csv;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use can_id::{CanId, CanIdError};
pub use csv::{CsvImport, from_csv};

/// The only schema string this crate reads or writes.
pub const SCHEMA: &str = "opendiag-vehicle/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VehicleFile {
    pub schema: String,
    pub licence: String,
    pub source: String,
    pub vehicles: Vec<Vehicle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vehicle {
    pub project: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub years: Vec<u16>,
    pub ecus: Vec<Ecu>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ecu {
    pub node: String,
    pub model: String,
    pub bus: String,
    pub request_id: CanId,
    pub response_id: CanId,
    /// Exact strings: `"000001"` and `"1"` are different parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_numbers: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VehicleDataError {
    /// The YAML did not parse or did not match the model.
    Yaml(String),
    /// `schema` is not [`SCHEMA`].
    Schema(String),
    /// A required top-level text value is empty.
    EmptyField(&'static str),
    /// A CSV problem. `line` is the 1-based line of the input, header included.
    Csv { line: usize, message: String },
}

impl fmt::Display for VehicleDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Yaml(message) => write!(f, "invalid vehicle file: {message}"),
            Self::Schema(found) => {
                write!(f, "unsupported schema {found:?}, expected {SCHEMA:?}")
            }
            Self::EmptyField(name) => write!(f, "{name} must not be empty"),
            Self::Csv { line, message } => write!(f, "CSV line {line}: {message}"),
        }
    }
}

impl std::error::Error for VehicleDataError {}

/// Parses and validates a vehicle file. A file that fails any check is refused
/// whole; nothing is partly loaded.
pub fn from_yaml(text: &str) -> Result<VehicleFile, VehicleDataError> {
    let file: VehicleFile =
        serde_yaml_ng::from_str(text).map_err(|error| VehicleDataError::Yaml(error.to_string()))?;
    validate(&file)?;
    Ok(file)
}

/// Writes a vehicle file, refusing one that [`from_yaml`] would refuse.
pub fn to_yaml(file: &VehicleFile) -> Result<String, VehicleDataError> {
    validate(file)?;
    serde_yaml_ng::to_string(file).map_err(|error| VehicleDataError::Yaml(error.to_string()))
}

pub(crate) fn validate(file: &VehicleFile) -> Result<(), VehicleDataError> {
    if file.schema != SCHEMA {
        return Err(VehicleDataError::Schema(file.schema.clone()));
    }
    if file.licence.trim().is_empty() {
        return Err(VehicleDataError::EmptyField("licence"));
    }
    if file.source.trim().is_empty() {
        return Err(VehicleDataError::EmptyField("source"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = "\
schema: opendiag-vehicle/1
licence: user-supplied
source: example
vehicles:
  - project: EXAMPLE1
    name: Example vehicle
    version: phase1
    years: [2013, 2014]
    ecus:
      - node: ECU_A
        model: ECU_A_MODEL
        bus: HS.IS
        request_id: 0x7E0
        response_id: 0x7E8
        part_numbers: [\"000001\"]
";

    fn replace(from: &str, to: &str) -> String {
        EXAMPLE.replace(from, to)
    }

    #[test]
    fn example_round_trips() {
        let first = from_yaml(EXAMPLE).unwrap();
        assert_eq!(first.vehicles[0].ecus[0].request_id.value(), 0x7E0);
        let second = from_yaml(&to_yaml(&first).unwrap()).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn unknown_keys_are_refused_at_every_level() {
        for (anchor, extra) in [
            ("source: example\n", "source: example\nextra: 1\n"),
            ("    years:", "    extra: 1\n    years:"),
            ("        bus:", "        extra: 1\n        bus:"),
        ] {
            let text = replace(anchor, extra);
            assert!(
                matches!(from_yaml(&text), Err(VehicleDataError::Yaml(_))),
                "{extra}"
            );
        }
    }

    #[test]
    fn bad_schema_is_refused() {
        let text = replace("opendiag-vehicle/1", "opendiag-vehicle/2");
        assert_eq!(
            from_yaml(&text),
            Err(VehicleDataError::Schema("opendiag-vehicle/2".into()))
        );
    }

    #[test]
    fn missing_or_empty_licence_and_source_are_refused() {
        let no_licence = replace("licence: user-supplied\n", "");
        assert!(matches!(
            from_yaml(&no_licence),
            Err(VehicleDataError::Yaml(_))
        ));
        let empty_licence = replace("licence: user-supplied", "licence: \"\"");
        assert_eq!(
            from_yaml(&empty_licence),
            Err(VehicleDataError::EmptyField("licence"))
        );
        let no_source = replace("source: example\n", "");
        assert!(matches!(
            from_yaml(&no_source),
            Err(VehicleDataError::Yaml(_))
        ));
        let empty_source = replace("source: example", "source: \"\"");
        assert_eq!(
            from_yaml(&empty_source),
            Err(VehicleDataError::EmptyField("source"))
        );
    }

    #[test]
    fn bad_can_ids_are_refused_in_a_file() {
        for bad in ["0x20000000", "\"7E0\"", "0xZZZ", "-0x1", "\"\""] {
            let text = replace("request_id: 0x7E0", &format!("request_id: {bad}"));
            assert!(
                matches!(from_yaml(&text), Err(VehicleDataError::Yaml(_))),
                "{bad}"
            );
        }
        let extended = replace("request_id: 0x7E0", "request_id: 0x18DA0102");
        assert_eq!(
            from_yaml(&extended).unwrap().vehicles[0].ecus[0]
                .request_id
                .value(),
            0x18DA_0102
        );
    }

    #[test]
    fn part_numbers_stay_exact_strings() {
        let text = replace("[\"000001\"]", "[\"000001\", \"1\"]");
        let file = from_yaml(&text).unwrap();
        let again = from_yaml(&to_yaml(&file).unwrap()).unwrap();
        let parts = again.vehicles[0].ecus[0].part_numbers.as_ref().unwrap();
        assert_eq!(parts, &["000001", "1"]);
    }

    #[test]
    fn version_and_part_numbers_are_optional_and_skipped_when_none() {
        let text = replace("    version: phase1\n", "")
            .replace("        part_numbers: [\"000001\"]\n", "");
        let file = from_yaml(&text).unwrap();
        assert_eq!(file.vehicles[0].version, None);
        let out = to_yaml(&file).unwrap();
        assert!(!out.contains("version") && !out.contains("part_numbers"));
    }

    #[test]
    fn to_yaml_refuses_an_invalid_file() {
        let mut file = from_yaml(EXAMPLE).unwrap();
        file.schema = "x".into();
        assert!(to_yaml(&file).is_err());
    }

    #[test]
    fn errors_display_their_context() {
        let error = VehicleDataError::Csv {
            line: 3,
            message: "bad".into(),
        };
        assert_eq!(error.to_string(), "CSV line 3: bad");
        assert!(
            VehicleDataError::EmptyField("source")
                .to_string()
                .contains("source")
        );
    }
}
