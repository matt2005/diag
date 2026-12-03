// SPDX-License-Identifier: GPL-3.0-only
//! CSV importer for the vehicle data. Its output is stored with
//! [`to_dir`](crate::to_dir).
//!
//! One row per ECU. Fields are split on commas with no quoting, so a field that
//! contains a comma is a bad row (wrong column count). Any bad row refuses the
//! whole import, and the error carries the 1-based line number of the input,
//! where the header is line 1. Blank lines are skipped. CRLF and LF both work.

use crate::{CanId, Ecu, Vehicle, VehicleDataError};

const HEADER: &str =
    "project,name,version,years,node,model,bus,request_id,response_id,part_numbers";
const COLUMNS: usize = 10;

/// The imported vehicles, the metadata the caller gave, and how many
/// secret-type rows were dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvImport {
    pub vehicles: Vec<Vehicle>,
    pub licence: String,
    pub source: String,
    /// The header is fixed and has no secret column, so no row can carry secret
    /// data and this is always 0 today. It exists so a future importer that can
    /// see such rows has somewhere to report them.
    pub dropped_secret_rows: usize,
}

/// Imports CSV text in the fixed header layout. `licence`, `source` and
/// `architecture` come from the caller because the CSV has no place for them;
/// every vehicle gets that architecture.
pub fn from_csv(
    text: &str,
    licence: &str,
    source: &str,
    architecture: &str,
) -> Result<CsvImport, VehicleDataError> {
    crate::dbmuxev::check_metadata(licence, source)?;
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line))
        .filter(|(_, line)| !line.trim().is_empty());
    let Some((number, header)) = lines.next() else {
        return Err(row_error(1, "missing header row"));
    };
    if header.trim_end() != HEADER {
        return Err(row_error(
            number,
            format!("header must be exactly {HEADER}"),
        ));
    }

    let mut vehicles: Vec<Vehicle> = Vec::new();
    let dropped_secret_rows = 0;
    for (number, line) in lines {
        let fields: Vec<&str> = line.split(',').collect();
        if fields.len() != COLUMNS {
            return Err(row_error(
                number,
                format!("expected {COLUMNS} columns, found {}", fields.len()),
            ));
        }
        let row = parse_row(&fields).map_err(|message| row_error(number, message))?;
        match vehicles
            .iter_mut()
            .find(|v| v.project == row.project && v.name == row.name)
        {
            Some(vehicle) => {
                if vehicle.version != row.version || vehicle.years != row.years {
                    return Err(row_error(
                        number,
                        "version or years differ from the first row of this vehicle",
                    ));
                }
                vehicle.ecus.push(row.ecu);
            }
            None => vehicles.push(Vehicle {
                project: row.project,
                name: row.name,
                version: row.version,
                architecture: Some(architecture.to_string()),
                years: row.years,
                ecus: vec![row.ecu],
            }),
        }
    }

    for vehicle in &vehicles {
        crate::check_architecture(vehicle)?;
    }
    Ok(CsvImport {
        vehicles,
        licence: licence.to_string(),
        source: source.to_string(),
        dropped_secret_rows,
    })
}

struct Row {
    project: String,
    name: String,
    version: Option<String>,
    years: Vec<u16>,
    ecu: Ecu,
}

fn row_error(line: usize, message: impl Into<String>) -> VehicleDataError {
    VehicleDataError::Csv {
        line,
        message: message.into(),
    }
}

fn required<'a>(value: &'a str, column: &str) -> Result<&'a str, String> {
    if value.is_empty() {
        Err(format!("{column} is empty"))
    } else {
        Ok(value)
    }
}

fn parse_id(value: &str, column: &str) -> Result<CanId, String> {
    value
        .parse()
        .map_err(|error| format!("{column}: {error}: {value:?}"))
}

fn parse_row(fields: &[&str]) -> Result<Row, String> {
    let years = required(fields[3], "years")?
        .split(';')
        .map(|year| {
            year.parse::<u16>()
                .map_err(|_| format!("years: bad integer {year:?}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let part_numbers = if fields[9].is_empty() {
        None
    } else {
        Some(
            fields[9]
                .split(';')
                .map(|part| required(part, "part_numbers").map(str::to_string))
                .collect::<Result<Vec<_>, _>>()?,
        )
    };
    Ok(Row {
        project: required(fields[0], "project")?.to_string(),
        name: required(fields[1], "name")?.to_string(),
        version: (!fields[2].is_empty()).then(|| fields[2].to_string()),
        years,
        ecu: Ecu {
            node: required(fields[4], "node")?.to_string(),
            model: required(fields[5], "model")?.to_string(),
            bus: required(fields[6], "bus")?.to_string(),
            request_id: parse_id(fields[7], "request_id")?,
            response_id: parse_id(fields[8], "response_id")?,
            part_numbers,
            services: None,
            sessions: None,
            resets: None,
            tester_present: None,
            security_access: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARCH: &str = "AEE2010.full";
    const ROW: &str =
        "EXAMPLE1,Example vehicle,phase1,2013;2014,ECU_A,ECU_A_MODEL,HS.IS,0x7E0,0x7E8,000001";

    fn csv(rows: &[&str]) -> String {
        let mut text = String::from(HEADER);
        for row in rows {
            text.push('\n');
            text.push_str(row);
        }
        text
    }

    fn import(rows: &[&str]) -> Result<CsvImport, VehicleDataError> {
        from_csv(&csv(rows), "user-supplied", "example", ARCH)
    }

    fn expected() -> Vec<Vehicle> {
        vec![Vehicle {
            project: "EXAMPLE1".to_string(),
            name: "Example vehicle".to_string(),
            version: Some("phase1".to_string()),
            architecture: Some(ARCH.to_string()),
            years: vec![2013, 2014],
            ecus: vec![Ecu {
                node: "ECU_A".to_string(),
                model: "ECU_A_MODEL".to_string(),
                bus: "HS.IS".to_string(),
                request_id: CanId::new(0x7E0).unwrap(),
                response_id: CanId::new(0x7E8).unwrap(),
                part_numbers: Some(vec!["000001".to_string()]),
                services: None,
                sessions: None,
                resets: None,
                tester_present: None,
                security_access: None,
            }],
        }]
    }

    #[test]
    fn spec_example_imports() {
        let result = import(&[ROW]).unwrap();
        assert_eq!(result.vehicles, expected());
        assert_eq!(result.licence, "user-supplied");
        assert_eq!(result.source, "example");
        assert_eq!(result.dropped_secret_rows, 0);
    }

    #[test]
    fn crlf_and_blank_lines_are_accepted() {
        let text = format!("{HEADER}\r\n\r\n{ROW}\r\n\r\n");
        assert_eq!(
            from_csv(&text, "user-supplied", "example", ARCH)
                .unwrap()
                .vehicles,
            expected()
        );
    }

    #[test]
    fn bad_row_names_its_line() {
        let bad = "EXAMPLE1,Example vehicle,phase1,20x3,ECU_B,M,HS.IS,0x7E1,0x7E9,";
        let error = import(&[ROW, bad]).unwrap_err();
        assert!(matches!(error, VehicleDataError::Csv { line: 3, .. }));
        assert!(error.to_string().starts_with("CSV line 3:"));
    }

    #[test]
    fn other_bad_rows_are_refused() {
        for bad in [
            "EXAMPLE1,Example vehicle,phase1,2013;2014,ECU_B,M,HS.IS,0x7E1,0x7E9",
            "EXAMPLE1,Example vehicle,phase1,2013;2014,ECU_B,M,HS.IS,7E1,0x7E9,",
            "EXAMPLE1,Example vehicle,phase1,2013;2014,ECU_B,M,HS.IS,0x7E1,0x20000000,",
            "EXAMPLE1,Example vehicle,phase1,2013;2014,,M,HS.IS,0x7E1,0x7E9,",
            "EXAMPLE1,Example vehicle,phase1,,ECU_B,M,HS.IS,0x7E1,0x7E9,",
            "EXAMPLE1,Example vehicle,phase1,70000,ECU_B,M,HS.IS,0x7E1,0x7E9,",
            "EXAMPLE1,Example vehicle,phase1,2013,ECU_B,M,HS.IS,0x7E1,0x7E9,a;;b",
            "EXAMPLE1,\"Example, vehicle\",phase1,2013,ECU_B,M,HS.IS,0x7E1,0x7E9,",
        ] {
            let error = import(&[bad]).unwrap_err();
            assert!(
                matches!(error, VehicleDataError::Csv { line: 2, .. }),
                "{bad}"
            );
        }
    }

    #[test]
    fn group_disagreement_is_refused() {
        let other_version = "EXAMPLE1,Example vehicle,phase2,2013;2014,ECU_B,M,HS.IS,0x7E1,0x7E9,";
        let other_years = "EXAMPLE1,Example vehicle,phase1,2013,ECU_B,M,HS.IS,0x7E1,0x7E9,";
        let no_version = "EXAMPLE1,Example vehicle,,2013;2014,ECU_B,M,HS.IS,0x7E1,0x7E9,";
        for bad in [other_version, other_years, no_version] {
            let error = import(&[ROW, bad]).unwrap_err();
            assert!(
                matches!(error, VehicleDataError::Csv { line: 3, .. }),
                "{bad}"
            );
        }
    }

    #[test]
    fn wrong_header_is_refused() {
        let swapped = HEADER.replace("project,name", "name,project");
        for head in [swapped.as_str(), "project,name", "EXAMPLE1"] {
            let error = from_csv(&format!("{head}\n{ROW}"), "l", "s", ARCH).unwrap_err();
            assert!(matches!(error, VehicleDataError::Csv { line: 1, .. }));
        }
        assert!(from_csv("", "l", "s", ARCH).is_err());
    }

    #[test]
    fn same_project_and_name_group_in_first_seen_order() {
        let second = "EXAMPLE1,Example vehicle,phase1,2013;2014,ECU_B,M,HS.IS,0x7E1,0x18DA0102,";
        let other = "EXAMPLE2,Other,,2020,ECU_C,M,MS,0x7E2,0x7EA,1;000001";
        let result = import(&[ROW, other, second]).unwrap();
        let vehicles = &result.vehicles;
        assert_eq!(vehicles.len(), 2);
        assert_eq!(vehicles[0].project, "EXAMPLE1");
        assert_eq!(vehicles[0].ecus.len(), 2);
        assert_eq!(vehicles[0].ecus[1].part_numbers, None);
        assert_eq!(vehicles[1].version, None);
        let parts = vehicles[1].ecus[0].part_numbers.as_ref().unwrap();
        assert_eq!(parts, &["1", "000001"]);
    }

    #[test]
    fn empty_licence_or_source_is_refused() {
        assert!(from_csv(&csv(&[ROW]), "", "example", ARCH).is_err());
        assert!(from_csv(&csv(&[ROW]), "user-supplied", "", ARCH).is_err());
    }

    #[test]
    fn bad_architecture_is_refused() {
        let error = from_csv(&csv(&[ROW]), "l", "s", "AEE 2010").unwrap_err();
        assert!(matches!(error, VehicleDataError::Architecture { .. }));
    }
}
