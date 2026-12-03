// SPDX-License-Identifier: GPL-3.0-only
//! Storage of vehicles in the DBMUXEv folder layout.
//!
//! A root folder holds OpenDIAG's own `opendiag.yml` (schema, licence, source)
//! beside `cars/`, `nodes/` and `diag/` trees that follow the DBMUXEv
//! documents. [`to_dir`] writes a tree and refuses to overwrite anything;
//! [`from_dir`] reads one back and refuses what it cannot map exactly.
//!
//! Security access keeps its level and algorithm name. The key constant is
//! never stored: [`from_dir`] drops every `key` it meets and counts it, and
//! [`to_dir`] has nowhere to write one. No error text carries a key.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{CanId, Ecu, SCHEMA, SecurityAccess, TesterPresent, Vehicle, VehicleDataError};

const META_FILE: &str = "opendiag.yml";
/// Version key written for a vehicle with no version, and read back as `None`.
const DEFAULT_VERSION: &str = "default";
const PROTOCOL: &str = "UDS";
const TRANSPORT: &str = "can-tp";

/// What [`from_dir`] read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbmuxevImport {
    /// Sorted by (project, version).
    pub vehicles: Vec<Vehicle>,
    pub licence: String,
    pub source: String,
    /// Security access `key` values found in the ECU files that supplied an
    /// ECU, each file counted once. The values themselves are not kept.
    pub dropped_key_values: usize,
}

fn refuse(path: &Path, reason: impl Into<String>) -> VehicleDataError {
    VehicleDataError::Dbmuxev {
        path: path.display().to_string(),
        reason: reason.into(),
    }
}

fn io_error(path: &Path, error: &std::io::Error) -> VehicleDataError {
    VehicleDataError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    }
}

/// Licence and source are required and non-empty, so every tree names where
/// its data came from and under what terms.
pub(crate) fn check_metadata(licence: &str, source: &str) -> Result<(), VehicleDataError> {
    for (name, value) in [("licence", licence), ("source", source)] {
        if value.trim().is_empty() {
            return Err(refuse(
                Path::new(META_FILE),
                format!("{name} must not be empty"),
            ));
        }
    }
    Ok(())
}

/// Names that become a path component must not climb out of the root or
/// hide, so they use a plain character set and do not start with `.`.
fn safe_component(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('.')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// `(network, rest)` of a bus such as `HS.IS`; both parts non-empty.
fn split_bus(bus: &str) -> Option<(&str, &str)> {
    bus.split_once('.')
        .filter(|(network, rest)| !network.is_empty() && !rest.is_empty())
}

fn year_span(years: &[u16]) -> Option<(u16, u16)> {
    let mut sorted = years.to_vec();
    sorted.sort_unstable();
    let contiguous = sorted
        .windows(2)
        .all(|pair| u32::from(pair[1]) == u32::from(pair[0]) + 1);
    match (sorted.first(), sorted.last()) {
        (Some(&first), Some(&last)) if contiguous => Some((first, last)),
        _ => None,
    }
}

// ---------------------------------------------------------------- writing

#[derive(Serialize)]
struct MetaOut<'a> {
    schema: &'a str,
    licence: &'a str,
    source: &'a str,
}

#[derive(Serialize)]
struct CarOut {
    codes: BTreeMap<String, Vec<String>>,
    years: String,
    versions: BTreeMap<String, VersionOut>,
}

#[derive(Serialize)]
struct VersionOut {
    architecture: String,
    years: String,
    nodes: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize)]
struct NodeOut {
    bus: Vec<String>,
}

#[derive(Serialize)]
struct EcuOut {
    node: String,
    model: String,
    protocols: Vec<&'static str>,
    addressing: Vec<AddressingOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sessions: Option<BTreeMap<u8, BTreeMap<String, String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resets: Option<BTreeMap<u8, BTreeMap<String, String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    services: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    security_access: Option<Vec<SecurityAccess>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tester_present: Option<TesterPresent>,
    cars: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    variants: BTreeMap<String, VariantOut>,
}

#[derive(Serialize)]
struct AddressingOut {
    transport: &'static str,
    protocol: &'static str,
    bus: String,
    request_id: CanId,
    response_id: CanId,
}

#[derive(Serialize)]
struct VariantOut {
    parts: Vec<String>,
    cars: Vec<String>,
}

struct CarBuild {
    names: BTreeSet<String>,
    versions: BTreeMap<String, VersionOut>,
    first_year: u16,
    last_year: u16,
}

/// The diagnostic functions of an ECU model. They belong to the model file,
/// so every vehicle that shares a model must agree on them.
#[derive(Clone, PartialEq, Eq)]
struct Functions {
    services: Option<Vec<u8>>,
    sessions: Option<BTreeMap<u8, BTreeMap<String, String>>>,
    resets: Option<BTreeMap<u8, BTreeMap<String, String>>>,
    tester_present: Option<TesterPresent>,
    security_access: Option<Vec<SecurityAccess>>,
}

impl Functions {
    fn of(ecu: &Ecu) -> Self {
        Self {
            services: ecu.services.clone(),
            sessions: ecu.sessions.clone(),
            resets: ecu.resets.clone(),
            tester_present: ecu.tester_present.clone(),
            security_access: ecu.security_access.clone(),
        }
    }

    /// The text maps need an `en` entry, and the tester present request must
    /// be hex bytes, as the DBMUXEv schema requires.
    fn check(&self, path: &Path) -> Result<(), VehicleDataError> {
        for (name, map) in [("sessions", &self.sessions), ("resets", &self.resets)] {
            for texts in map.iter().flat_map(BTreeMap::values) {
                if texts.get("en").is_none_or(|text| text.is_empty()) {
                    return Err(refuse(
                        path,
                        format!("{name} text needs a non-empty 'en' entry"),
                    ));
                }
            }
        }
        if let Some(request) = self
            .tester_present
            .as_ref()
            .and_then(|t| t.request.as_deref())
        {
            let digits: String = request.chars().filter(|c| *c != ' ').collect();
            if digits.is_empty()
                || !digits.len().is_multiple_of(2)
                || !digits.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(refuse(path, "tester_present request must be hex bytes"));
            }
        }
        Ok(())
    }
}

struct ModelBuild {
    functions: Functions,
    bus: String,
    request_id: CanId,
    response_id: CanId,
    cars: BTreeSet<String>,
    parts: BTreeMap<String, BTreeSet<String>>,
}

fn render<T: Serialize>(path: &Path, value: &T) -> Result<String, VehicleDataError> {
    serde_yaml_ng::to_string(value).map_err(|error| refuse(path, error.to_string()))
}

/// Writes `vehicles` under `root` in the DBMUXEv layout.
///
/// Every file is built in memory and checked first. Nothing is written when
/// any target already exists (there is no overwrite), or when a vehicle has no
/// architecture, has years that are not one contiguous range, has a bus with
/// no dot, shares a project and version with another vehicle, or when one
/// architecture, node and model appear with different addressing. `opendiag.yml`
/// is written last, so an interrupted export is not loadable.
///
/// Vehicles are written sorted by (project, version). Names in a project's
/// `codes` are sorted, so a project whose vehicles have different names reads
/// back with the first of them for every version.
pub fn to_dir(
    root: &Path,
    vehicles: &[Vehicle],
    licence: &str,
    source: &str,
) -> Result<(), VehicleDataError> {
    check_metadata(licence, source)?;
    let mut sorted: Vec<&Vehicle> = vehicles.iter().collect();
    sorted.sort_by(|a, b| {
        a.project
            .cmp(&b.project)
            .then_with(|| a.version.cmp(&b.version))
    });

    let mut cars: BTreeMap<String, CarBuild> = BTreeMap::new();
    let mut nodes: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    let mut models: BTreeMap<(String, String, String), ModelBuild> = BTreeMap::new();

    for vehicle in sorted {
        let project = &vehicle.project;
        let car_path = root.join("cars").join(format!("{project}.yml"));
        if !safe_component(project) {
            return Err(refuse(
                &car_path,
                "project must use only ASCII letters, digits, '_', '-' and '.', and not start with '.'",
            ));
        }
        if vehicle.name.trim().is_empty() {
            return Err(refuse(&car_path, "vehicle name must not be empty"));
        }
        crate::check_architecture(vehicle)?;
        let Some(architecture) = &vehicle.architecture else {
            return Err(refuse(&car_path, "vehicle has no architecture"));
        };
        let Some((first_year, last_year)) = year_span(&vehicle.years) else {
            return Err(refuse(&car_path, "years must be one contiguous range"));
        };
        let version_key = match vehicle.version.as_deref() {
            None => DEFAULT_VERSION,
            Some(DEFAULT_VERSION | "") => {
                return Err(refuse(
                    &car_path,
                    "version must not be empty or the reserved word 'default'",
                ));
            }
            Some(version) => version,
        };

        let mut seen_nodes = BTreeSet::new();
        let mut version_nodes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for ecu in &vehicle.ecus {
            let diag_path = root
                .join("diag")
                .join(architecture)
                .join(&ecu.node)
                .join(&ecu.model)
                .join("ecu.yml");
            if !safe_component(&ecu.node) || !safe_component(&ecu.model) {
                return Err(refuse(
                    &car_path,
                    format!(
                        "node {:?} and model {:?} must use only ASCII letters, digits, '_', '-' and '.', and not start with '.'",
                        ecu.node, ecu.model
                    ),
                ));
            }
            let Some((network, _)) = split_bus(&ecu.bus) else {
                return Err(refuse(
                    &diag_path,
                    format!("bus {:?} has no network (expected NETWORK.BUS)", ecu.bus),
                ));
            };
            if !seen_nodes.insert(ecu.node.as_str()) {
                return Err(refuse(
                    &car_path,
                    format!("node {} appears twice in one vehicle", ecu.node),
                ));
            }
            version_nodes
                .entry(network.to_string())
                .or_default()
                .insert(ecu.node.clone());
            nodes
                .entry(architecture.clone())
                .or_default()
                .entry(ecu.node.clone())
                .or_default()
                .insert(ecu.bus.clone());

            let key = (architecture.clone(), ecu.node.clone(), ecu.model.clone());
            let functions = Functions::of(ecu);
            functions.check(&diag_path)?;
            let model = models.entry(key).or_insert_with(|| ModelBuild {
                functions: functions.clone(),
                bus: ecu.bus.clone(),
                request_id: ecu.request_id,
                response_id: ecu.response_id,
                cars: BTreeSet::new(),
                parts: BTreeMap::new(),
            });
            if model.bus != ecu.bus
                || model.request_id != ecu.request_id
                || model.response_id != ecu.response_id
            {
                return Err(refuse(
                    &diag_path,
                    "the same architecture, node and model appear with different addressing",
                ));
            }
            if model.functions != functions {
                return Err(refuse(
                    &diag_path,
                    "the same architecture, node and model appear with different diagnostic functions",
                ));
            }
            model.cars.insert(project.clone());
            if let Some(parts) = ecu.part_numbers.as_ref().filter(|p| !p.is_empty()) {
                model
                    .parts
                    .entry(project.clone())
                    .or_default()
                    .extend(parts.iter().cloned());
            }
        }

        let car = cars.entry(project.clone()).or_insert_with(|| CarBuild {
            names: BTreeSet::new(),
            versions: BTreeMap::new(),
            first_year,
            last_year,
        });
        car.names.insert(vehicle.name.clone());
        car.first_year = car.first_year.min(first_year);
        car.last_year = car.last_year.max(last_year);
        let version = VersionOut {
            architecture: architecture.clone(),
            years: format!("{first_year}-{last_year}"),
            nodes: version_nodes
                .into_iter()
                .map(|(network, set)| (network, set.into_iter().collect()))
                .collect(),
        };
        if car
            .versions
            .insert(version_key.to_string(), version)
            .is_some()
        {
            return Err(refuse(
                &car_path,
                format!("two vehicles share project {project} and version {version_key:?}"),
            ));
        }
    }

    let mut files: Vec<(PathBuf, String)> = Vec::new();
    for (project, car) in cars {
        let path = root.join("cars").join(format!("{project}.yml"));
        let out = CarOut {
            codes: BTreeMap::from([(project.clone(), car.names.into_iter().collect())]),
            years: format!("{}-{}", car.first_year, car.last_year),
            versions: car.versions,
        };
        files.push((path.clone(), render(&path, &out)?));
    }
    for (architecture, map) in nodes {
        let path = root.join("nodes").join(format!("{architecture}.yml"));
        let out: BTreeMap<String, NodeOut> = map
            .into_iter()
            .map(|(node, buses)| {
                (
                    node,
                    NodeOut {
                        bus: buses.into_iter().collect(),
                    },
                )
            })
            .collect();
        files.push((path.clone(), render(&path, &out)?));
    }
    for ((architecture, node, model), build) in models {
        let path = root
            .join("diag")
            .join(&architecture)
            .join(&node)
            .join(&model)
            .join("ecu.yml");
        let mut variants = BTreeMap::new();
        for (project, parts) in &build.parts {
            for (index, part) in parts.iter().enumerate() {
                variants.insert(
                    format!("{project}_V{}", index + 1),
                    VariantOut {
                        parts: vec![part.clone()],
                        cars: vec![project.clone()],
                    },
                );
            }
        }
        let out = EcuOut {
            node,
            model,
            protocols: vec![PROTOCOL],
            addressing: vec![AddressingOut {
                transport: TRANSPORT,
                protocol: PROTOCOL,
                bus: build.bus,
                request_id: build.request_id,
                response_id: build.response_id,
            }],
            sessions: build.functions.sessions,
            resets: build.functions.resets,
            services: build.functions.services,
            security_access: build.functions.security_access,
            tester_present: build.functions.tester_present,
            cars: build.cars.into_iter().collect(),
            variants,
        };
        files.push((path.clone(), render(&path, &out)?));
    }
    let meta_path = root.join(META_FILE);
    let meta = MetaOut {
        schema: SCHEMA,
        licence,
        source,
    };
    files.push((meta_path.clone(), render(&meta_path, &meta)?));

    // Refuse before writing anything. `symlink_metadata` also sees a dangling
    // link, which `exists` would report as free.
    for (path, _) in &files {
        if fs::symlink_metadata(path).is_ok() {
            return Err(refuse(path, "already exists; refusing to overwrite"));
        }
    }

    let mut created: Vec<&Path> = Vec::new();
    for (path, text) in &files {
        let result = write_new(path, text);
        match result {
            Ok(()) => created.push(path),
            Err(error) => {
                for done in created {
                    let _ = fs::remove_file(done);
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

fn write_new(path: &Path, text: &str) -> Result<(), VehicleDataError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| io_error(parent, &error))?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| io_error(path, &error))?;
    if let Err(error) = file.write_all(text.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(io_error(path, &error));
    }
    Ok(())
}

// ---------------------------------------------------------------- reading

/// `opendiag.yml` is OpenDIAG's own file, so unknown keys are refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MetaIn {
    schema: String,
    licence: String,
    source: String,
}

// The DBMUXEv structs below ignore unknown keys: those files carry sessions,
// services and more that this crate does not read.

#[derive(Deserialize)]
#[serde(untagged)]
enum Names {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct CarIn {
    #[serde(default)]
    codes: BTreeMap<String, Names>,
    years: Option<String>,
    versions: BTreeMap<String, VersionIn>,
}

/// `optional_nodes` is not read: an optional node is treated like any other
/// node of the `nodes` map.
#[derive(Deserialize)]
struct VersionIn {
    architecture: String,
    years: Option<String>,
    #[serde(default)]
    nodes: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct EcuIn {
    node: String,
    model: String,
    #[serde(default)]
    addressing: Vec<AddressingIn>,
    #[serde(default)]
    cars: Vec<String>,
    #[serde(default)]
    variants: BTreeMap<String, VariantIn>,
    services: Option<Vec<u8>>,
    sessions: Option<BTreeMap<u8, BTreeMap<String, String>>>,
    resets: Option<BTreeMap<u8, BTreeMap<String, String>>>,
    tester_present: Option<TesterPresent>,
    /// Held as an untyped value so that no parse error can quote an entry. It
    /// is converted by [`take_security`], which drops every `key`.
    security_access: Option<serde_yaml_ng::Value>,
}

#[derive(Deserialize)]
struct AddressingIn {
    transport: String,
    protocol: Option<String>,
    bus: Option<String>,
    request_id: Option<CanId>,
    response_id: Option<CanId>,
}

#[derive(Deserialize)]
struct VariantIn {
    #[serde(default)]
    parts: Vec<String>,
    #[serde(default)]
    cars: Vec<String>,
}

struct ParsedEcu {
    file: EcuIn,
    security: Option<Vec<SecurityAccess>>,
    dropped_keys: usize,
}

fn read_text(path: &Path) -> Result<String, VehicleDataError> {
    fs::read_to_string(path).map_err(|error| io_error(path, &error))
}

/// Converts the untyped `security_access` value into levels and algorithm
/// names, removing every `key` first and counting it. No error here carries
/// the entry text, since an entry may hold a key.
fn take_security(
    path: &Path,
    value: Option<serde_yaml_ng::Value>,
) -> Result<(Option<Vec<SecurityAccess>>, usize), VehicleDataError> {
    use serde_yaml_ng::Value;

    let bad = || {
        refuse(
            path,
            "security_access must be a list of entries with a numeric level and an optional algorithm",
        )
    };
    let entries = match value {
        None | Some(Value::Null) => return Ok((None, 0)),
        Some(Value::Sequence(entries)) => entries,
        Some(_) => return Err(bad()),
    };
    let mut levels = Vec::new();
    let mut dropped = 0;
    for entry in entries {
        let Value::Mapping(mut map) = entry else {
            return Err(bad());
        };
        if map.remove("key").is_some_and(|key| !key.is_null()) {
            dropped += 1;
        }
        levels.push(serde_yaml_ng::from_value(Value::Mapping(map)).map_err(|_| bad())?);
    }
    Ok((Some(levels), dropped))
}

/// Parses an ECU file. A parse error comes from the YAML reader and names a
/// position or a typed field, never the content of `security_access`.
fn parse_ecu(path: &Path) -> Result<ParsedEcu, VehicleDataError> {
    let text = read_text(path)?;
    let mut file: EcuIn =
        serde_yaml_ng::from_str(&text).map_err(|error| refuse(path, error.to_string()))?;
    let (security, dropped_keys) = take_security(path, file.security_access.take())?;
    Ok(ParsedEcu {
        file,
        security,
        dropped_keys,
    })
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>, VehicleDataError> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).map_err(|error| io_error(dir, &error))? {
        let entry = entry.map_err(|error| io_error(dir, &error))?;
        paths.push(entry.path());
    }
    paths.sort();
    Ok(paths)
}

fn parse_years(text: &str) -> Option<Vec<u16>> {
    let (first, last) = match text.split_once('-') {
        Some((first, last)) => (first, last),
        None => (text, text),
    };
    let first: u16 = parse_year(first)?;
    let last: u16 = parse_year(last)?;
    (first <= last).then(|| (first..=last).collect())
}

fn parse_year(text: &str) -> Option<u16> {
    (text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// Reads a tree written by [`to_dir`], or a hand-written one in the same
/// layout. `opendiag.yml` must exist, carry [`SCHEMA`], and have a non-empty
/// licence and source; otherwise nothing is loaded.
///
/// Each version's `nodes` map decides the ECUs. For every node, exactly one
/// `diag/{ARCH}/{NODE}/{MODEL}/ecu.yml` must list the project in `cars`; none
/// or several refuse the import. The bus comes from the first `can-tp`/`UDS`
/// addressing entry and its network must equal the network key of the car file.
/// Part numbers come from the variants that list the project. `optional_nodes`
/// is ignored. Unknown keys in DBMUXEv files are ignored; only `opendiag.yml`
/// refuses them. Security access keeps level and algorithm; each `key` is
/// dropped and counted.
///
/// Vehicles are sorted by (project, version) and ECUs by (network, node,
/// model).
pub fn from_dir(root: &Path) -> Result<DbmuxevImport, VehicleDataError> {
    let meta_path = root.join(META_FILE);
    let meta: MetaIn = serde_yaml_ng::from_str(&read_text(&meta_path)?)
        .map_err(|error| refuse(&meta_path, error.to_string()))?;
    if meta.schema != SCHEMA {
        return Err(refuse(
            &meta_path,
            format!("unsupported schema {:?}, expected {SCHEMA:?}", meta.schema),
        ));
    }
    check_metadata(&meta.licence, &meta.source).map_err(|error| match error {
        VehicleDataError::Dbmuxev { reason, .. } => refuse(&meta_path, reason),
        other => other,
    })?;

    let cars_dir = root.join("cars");
    let mut cache: BTreeMap<PathBuf, ParsedEcu> = BTreeMap::new();
    let mut counted: BTreeSet<PathBuf> = BTreeSet::new();
    let mut vehicles = Vec::new();
    let mut dropped_key_values = 0;

    for car_path in sorted_entries(&cars_dir)? {
        if car_path.extension().and_then(|e| e.to_str()) != Some("yml") || !car_path.is_file() {
            continue;
        }
        let Some(project) = car_path.file_stem().and_then(|s| s.to_str()) else {
            return Err(refuse(&car_path, "file name is not valid text"));
        };
        let car: CarIn = serde_yaml_ng::from_str(&read_text(&car_path)?)
            .map_err(|error| refuse(&car_path, error.to_string()))?;
        let name = match car.codes.get(project) {
            Some(Names::One(name)) => name.clone(),
            Some(Names::Many(names)) => names.first().cloned().unwrap_or_else(|| project.into()),
            None => project.to_string(),
        };

        for (version_key, version) in &car.versions {
            let years_text = version.years.as_deref().or(car.years.as_deref());
            let years = years_text.and_then(parse_years).ok_or_else(|| {
                refuse(
                    &car_path,
                    format!("version {version_key}: years must be 'YYYY-YYYY' or 'YYYY'"),
                )
            })?;
            let mut vehicle = Vehicle {
                project: project.to_string(),
                name: name.clone(),
                version: (version_key != DEFAULT_VERSION).then(|| version_key.clone()),
                architecture: Some(version.architecture.clone()),
                years,
                ecus: Vec::new(),
            };
            crate::check_architecture(&vehicle)?;

            let mut seen = BTreeSet::new();
            for (network, node_list) in &version.nodes {
                for node in node_list {
                    if !seen.insert((network.as_str(), node.as_str())) {
                        continue;
                    }
                    if !safe_component(node) {
                        return Err(refuse(
                            &car_path,
                            format!("node {node:?} is not a valid folder name"),
                        ));
                    }
                    let node_dir = root.join("diag").join(&version.architecture).join(node);
                    let ecu = resolve_ecu(
                        &node_dir,
                        project,
                        network,
                        node,
                        &mut cache,
                        &mut counted,
                        &mut dropped_key_values,
                    )?;
                    vehicle.ecus.push(ecu);
                }
            }
            vehicle.ecus.sort_by(|a, b| {
                let network = |ecu: &Ecu| split_bus(&ecu.bus).map(|(n, _)| n.to_string());
                network(a)
                    .cmp(&network(b))
                    .then_with(|| a.node.cmp(&b.node))
                    .then_with(|| a.model.cmp(&b.model))
            });
            vehicles.push(vehicle);
        }
    }
    vehicles.sort_by(|a, b| {
        a.project
            .cmp(&b.project)
            .then_with(|| a.version.cmp(&b.version))
    });
    Ok(DbmuxevImport {
        vehicles,
        licence: meta.licence,
        source: meta.source,
        dropped_key_values,
    })
}

/// Finds the one model of `node` that lists `project` and maps it to an
/// [`Ecu`].
fn resolve_ecu(
    node_dir: &Path,
    project: &str,
    network: &str,
    node: &str,
    cache: &mut BTreeMap<PathBuf, ParsedEcu>,
    counted: &mut BTreeSet<PathBuf>,
    dropped: &mut usize,
) -> Result<Ecu, VehicleDataError> {
    let mut candidates = Vec::new();
    if node_dir.is_dir() {
        for model_dir in sorted_entries(node_dir)? {
            let path = model_dir.join("ecu.yml");
            if path.is_file() {
                candidates.push((model_dir, path));
            }
        }
    }
    let mut matches = Vec::new();
    for (model_dir, path) in &candidates {
        if !cache.contains_key(path) {
            cache.insert(path.clone(), parse_ecu(path)?);
        }
        let parsed = &cache[path];
        let folder = model_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if parsed.file.model != folder {
            return Err(refuse(
                path,
                format!(
                    "model {:?} does not match its folder {folder:?}",
                    parsed.file.model
                ),
            ));
        }
        if parsed.file.node != node {
            return Err(refuse(
                path,
                format!(
                    "node {:?} does not match its folder {node:?}",
                    parsed.file.node
                ),
            ));
        }
        if parsed.file.cars.iter().any(|car| car == project) {
            matches.push(path);
        }
    }
    let path = match matches.as_slice() {
        [] => {
            return Err(refuse(
                node_dir,
                format!("no ECU file for node {node} lists project {project}"),
            ));
        }
        [path] => *path,
        [first, second, ..] => {
            return Err(refuse(
                node_dir,
                format!(
                    "node {node} is ambiguous for project {project}: {} and {} both list it",
                    first.display(),
                    second.display()
                ),
            ));
        }
    };

    let parsed = &cache[path];
    if counted.insert(path.clone()) {
        *dropped += parsed.dropped_keys;
    }
    let file = &parsed.file;
    let Some(address) = file
        .addressing
        .iter()
        .find(|entry| entry.transport == TRANSPORT && entry.protocol.as_deref() == Some(PROTOCOL))
    else {
        return Err(refuse(path, "no can-tp UDS addressing entry"));
    };
    let bus = address
        .bus
        .as_deref()
        .ok_or_else(|| refuse(path, "the can-tp UDS addressing entry has no bus"))?;
    let Some((bus_network, _)) = split_bus(bus) else {
        return Err(refuse(path, format!("bus {bus:?} has no network")));
    };
    if bus_network != network {
        return Err(refuse(
            path,
            format!("bus {bus:?} is not on network {network} of the car file"),
        ));
    }
    let (Some(request_id), Some(response_id)) = (address.request_id, address.response_id) else {
        return Err(refuse(
            path,
            "the can-tp UDS addressing entry needs request_id and response_id",
        ));
    };
    let parts: BTreeSet<String> = file
        .variants
        .values()
        .filter(|variant| variant.cars.iter().any(|car| car == project))
        .flat_map(|variant| variant.parts.iter().cloned())
        .collect();
    Ok(Ecu {
        node: node.to_string(),
        model: file.model.clone(),
        bus: bus.to_string(),
        request_id,
        response_id,
        part_numbers: (!parts.is_empty()).then(|| parts.into_iter().collect()),
        services: file.services.clone(),
        sessions: file.sessions.clone(),
        resets: file.resets.clone(),
        tester_present: file.tester_present.clone(),
        security_access: parsed.security.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ZZKEYTEXT9";
    const ARCH: &str = "AEE2010.full";

    /// A folder under the system temp dir, removed on drop.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "opencardev-vehicle-data-{}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, relative: &str, text: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn files(&self) -> Vec<PathBuf> {
            fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
                for entry in fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        walk(&path, out);
                    } else {
                        out.push(path);
                    }
                }
            }
            let mut out = Vec::new();
            walk(&self.0, &mut out);
            out.sort();
            out
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn ecu(node: &str, model: &str, bus: &str, request: u32, parts: Option<&[&str]>) -> Ecu {
        Ecu {
            node: node.into(),
            model: model.into(),
            bus: bus.into(),
            request_id: CanId::new(request).unwrap(),
            response_id: CanId::new(request + 8).unwrap(),
            part_numbers: parts.map(|p| p.iter().map(|s| s.to_string()).collect()),
            services: None,
            sessions: None,
            resets: None,
            tester_present: None,
            security_access: None,
        }
    }

    fn vehicle(project: &str, version: Option<&str>, ecus: Vec<Ecu>) -> Vehicle {
        Vehicle {
            project: project.into(),
            name: format!("{project} vehicle"),
            version: version.map(str::to_string),
            architecture: Some(ARCH.into()),
            years: vec![2013, 2014],
            ecus,
        }
    }

    fn two_vehicles() -> Vec<Vehicle> {
        vec![
            vehicle(
                "EXAMPLE2",
                None,
                vec![
                    ecu("ECU_B", "ECU_B_MODEL", "LS.CONF", 0x752, None),
                    ecu(
                        "ECU_A",
                        "ECU_A_MODEL",
                        "HS.IS",
                        0x7E0,
                        Some(&["000001", "1"]),
                    ),
                ],
            ),
            vehicle(
                "EXAMPLE1",
                Some("phase1"),
                vec![ecu(
                    "ECU_A",
                    "ECU_A_MODEL",
                    "HS.IS",
                    0x7E0,
                    Some(&["000002"]),
                )],
            ),
        ]
    }

    fn car_file(network: &str) -> String {
        format!(
            "codes:\n  P1: ['Example']\nyears: '2013-2014'\nversions:\n  default:\n    architecture: '{ARCH}'\n    years: '2013-2014'\n    nodes:\n      {network}: ['ECU_A']\n"
        )
    }

    fn ecu_file(model: &str, bus: &str, extra: &str) -> String {
        format!(
            "node: 'ECU_A'\nmodel: '{model}'\nprotocols: ['UDS']\naddressing:\n  - transport: 'can-tp'\n    protocol: 'UDS'\n    bus: '{bus}'\n    request_id: 0x7E0\n    response_id: 0x7E8\ncars: ['P1']\n{extra}"
        )
    }

    fn hand_tree(name: &str, network: &str, ecus: &[(&str, &str)]) -> Temp {
        let temp = Temp::new(name);
        temp.write(
            META_FILE,
            &format!("schema: {SCHEMA}\nlicence: user-supplied\nsource: example\n"),
        );
        temp.write("cars/P1.yml", &car_file(network));
        for (model, text) in ecus {
            temp.write(&format!("diag/{ARCH}/ECU_A/{model}/ecu.yml"), text);
        }
        temp
    }

    #[test]
    fn export_then_import_round_trips_in_sorted_order() {
        let temp = Temp::new("round-trip");
        let root = temp.0.join("tree");
        to_dir(&root, &two_vehicles(), "CC-BY-4.0", "synthetic").unwrap();
        let back = from_dir(&root).unwrap();
        assert_eq!(back.licence, "CC-BY-4.0");
        assert_eq!(back.source, "synthetic");
        assert_eq!(back.dropped_key_values, 0);
        assert_eq!(back.vehicles.len(), 2);

        let first = &back.vehicles[0];
        assert_eq!(first.project, "EXAMPLE1");
        assert_eq!(first.version.as_deref(), Some("phase1"));
        assert_eq!(first.name, "EXAMPLE1 vehicle");
        assert_eq!(first.architecture.as_deref(), Some(ARCH));
        assert_eq!(first.years, vec![2013, 2014]);
        // The shared model's parts are kept per project.
        assert_eq!(
            first.ecus,
            vec![ecu(
                "ECU_A",
                "ECU_A_MODEL",
                "HS.IS",
                0x7E0,
                Some(&["000002"])
            )]
        );

        let second = &back.vehicles[1];
        assert_eq!(second.project, "EXAMPLE2");
        assert_eq!(second.version, None);
        assert_eq!(
            second.ecus,
            vec![
                // Sorted by (network, node, model): HS before LS.
                ecu(
                    "ECU_A",
                    "ECU_A_MODEL",
                    "HS.IS",
                    0x7E0,
                    Some(&["000001", "1"])
                ),
                ecu("ECU_B", "ECU_B_MODEL", "LS.CONF", 0x752, None),
            ]
        );

        let model = fs::read_to_string(root.join(format!("diag/{ARCH}/ECU_A/ECU_A_MODEL/ecu.yml")))
            .unwrap();
        assert!(model.contains("EXAMPLE1_V1") && model.contains("EXAMPLE2_V2"));
        assert!(!model.contains("security_access"));
        assert!(model.contains("request_id: 2016"), "{model}");
        assert!(root.join(format!("nodes/{ARCH}.yml")).is_file());
    }

    fn security_extra() -> String {
        format!(
            "security_access:\n  - level: 0x03\n    algorithm: 'SOME_ALGORITHM'\n    key: '{KEY}'\n  - level: 0x11\n"
        )
    }

    #[test]
    fn security_levels_are_kept_and_keys_are_dropped_and_counted() {
        let temp = hand_tree(
            "security",
            "HS",
            &[("M1", &ecu_file("M1", "HS.IS", &security_extra()))],
        );
        let import = from_dir(&temp.0).unwrap();
        assert_eq!(import.dropped_key_values, 1);
        let shown = format!("{import:?}");
        assert!(!shown.contains(KEY));
        assert_eq!(
            import.vehicles[0].ecus[0].security_access,
            Some(vec![
                SecurityAccess {
                    level: 3,
                    algorithm: Some("SOME_ALGORITHM".into())
                },
                SecurityAccess {
                    level: 0x11,
                    algorithm: None
                },
            ])
        );

        // Exporting what was imported writes level and algorithm, never a key.
        let out = temp.0.join("out");
        to_dir(&out, &import.vehicles, &import.licence, &import.source).unwrap();
        let mut seen_algorithm = false;
        for path in temp.files().into_iter().filter(|p| p.starts_with(&out)) {
            let text = fs::read_to_string(&path).unwrap();
            assert!(!text.contains(KEY), "{}", path.display());
            assert!(!text.contains("key"), "{}", path.display());
            seen_algorithm |= text.contains("SOME_ALGORITHM");
        }
        assert!(seen_algorithm);
        let again = from_dir(&temp.0.join("out")).unwrap();
        assert_eq!(again.dropped_key_values, 0);
        assert_eq!(again.vehicles, import.vehicles);
    }

    #[test]
    fn a_malformed_security_access_is_refused_without_its_value() {
        for extra in [
            format!("security_access: '{KEY}'\n"),
            format!("security_access:\n  - '{KEY}'\n"),
            format!("security_access:\n  - level: '{KEY}'\n"),
        ] {
            let temp = hand_tree(
                "bad-security",
                "HS",
                &[("M1", &ecu_file("M1", "HS.IS", &extra))],
            );
            let error = from_dir(&temp.0).unwrap_err();
            assert!(!error.to_string().contains(KEY), "{extra}");
        }
    }

    fn texts(en: &str, fr: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("en".into(), en.into()), ("fr".into(), fr.into())])
    }

    fn with_functions(mut ecu: Ecu) -> Ecu {
        ecu.services = Some(vec![0x10, 0x22, 0x27]);
        ecu.sessions = Some(BTreeMap::from([
            (1, texts("Default session", "Session par defaut")),
            (3, texts("Extended session", "Session etendue")),
        ]));
        ecu.resets = Some(BTreeMap::from([(1, texts("Hard reset", "Reset"))]));
        ecu.tester_present = Some(TesterPresent {
            request: Some("3E 00".into()),
            period_ms: Some(2000),
        });
        ecu.security_access = Some(vec![SecurityAccess {
            level: 3,
            algorithm: Some("SOME_ALGORITHM".into()),
        }]);
        ecu
    }

    #[test]
    fn functions_and_security_levels_round_trip() {
        let temp = Temp::new("functions");
        let root = temp.0.join("tree");
        let vehicles = vec![vehicle(
            "EXAMPLE1",
            None,
            vec![with_functions(ecu(
                "ECU_A",
                "ECU_A_MODEL",
                "HS.IS",
                0x7E0,
                None,
            ))],
        )];
        to_dir(&root, &vehicles, "l", "s").unwrap();
        let text = fs::read_to_string(root.join(format!("diag/{ARCH}/ECU_A/ECU_A_MODEL/ecu.yml")))
            .unwrap();
        assert!(text.contains("services:") && text.contains("tester_present:"));
        assert!(text.contains("security_access:") && text.contains("SOME_ALGORITHM"));
        assert!(!text.contains("key"));
        let back = from_dir(&root).unwrap();
        assert_eq!(back.vehicles, vehicles);
        assert_eq!(back.dropped_key_values, 0);
    }

    #[test]
    fn hex_codes_and_text_are_read_from_a_hand_written_file() {
        let extra = "services: [0x10, 0x22]\nsessions:\n  0x01:\n    en: 'Default'\n    fr: 'Defaut'\nresets:\n  0x01:\n    en: 'Hard'\ntester_present:\n  request: '3E 00'\n  period_ms: 2000\n";
        let temp = hand_tree("hand", "HS", &[("M1", &ecu_file("M1", "HS.IS", extra))]);
        let ecu = &from_dir(&temp.0).unwrap().vehicles[0].ecus[0];
        assert_eq!(ecu.services, Some(vec![0x10, 0x22]));
        assert_eq!(ecu.sessions.as_ref().unwrap()[&1]["en"], "Default");
        assert_eq!(ecu.resets.as_ref().unwrap()[&1]["en"], "Hard");
        assert_eq!(
            ecu.tester_present,
            Some(TesterPresent {
                request: Some("3E 00".into()),
                period_ms: Some(2000)
            })
        );
        assert_eq!(ecu.security_access, None);
    }

    #[test]
    fn unknown_dbmuxev_keys_are_ignored() {
        let extra = "sessions:\n  0x01:\n    en: 'Default'\nservices: [0x10, 0x22]\nsurprise: 1\n";
        let temp = hand_tree("unknown", "HS", &[("M1", &ecu_file("M1", "HS.IS", extra))]);
        let import = from_dir(&temp.0).unwrap();
        assert_eq!(import.vehicles.len(), 1);
        assert_eq!(import.vehicles[0].ecus[0].request_id.value(), 0x7E0);
        assert_eq!(import.vehicles[0].name, "Example");
    }

    #[test]
    fn opendiag_yml_refuses_unknown_keys() {
        let temp = hand_tree(
            "meta-unknown",
            "HS",
            &[("M1", &ecu_file("M1", "HS.IS", ""))],
        );
        temp.write(
            META_FILE,
            &format!("schema: {SCHEMA}\nlicence: l\nsource: s\nextra: 1\n"),
        );
        assert!(from_dir(&temp.0).is_err());
    }

    #[test]
    fn a_node_with_no_ecu_file_is_refused_naming_the_node() {
        let temp = hand_tree("no-ecu", "HS", &[]);
        let error = from_dir(&temp.0).unwrap_err();
        assert!(error.to_string().contains("ECU_A"), "{error}");
    }

    #[test]
    fn two_models_listing_the_project_are_ambiguous() {
        let temp = hand_tree(
            "ambiguous",
            "HS",
            &[
                ("M1", &ecu_file("M1", "HS.IS", "")),
                ("M2", &ecu_file("M2", "HS.IS", "")),
            ],
        );
        let error = from_dir(&temp.0).unwrap_err().to_string();
        assert!(error.contains("ambiguous") && error.contains("M1") && error.contains("M2"));
    }

    #[test]
    fn a_model_not_listing_the_project_is_not_a_match() {
        let other = ecu_file("M2", "HS.IS", "").replace("cars: ['P1']", "cars: ['P9']");
        let temp = hand_tree(
            "other-car",
            "HS",
            &[("M1", &ecu_file("M1", "HS.IS", "")), ("M2", &other)],
        );
        assert_eq!(from_dir(&temp.0).unwrap().vehicles[0].ecus[0].model, "M1");
    }

    #[test]
    fn a_bus_on_another_network_is_refused() {
        let temp = hand_tree("network", "LS", &[("M1", &ecu_file("M1", "HS.IS", ""))]);
        assert!(
            from_dir(&temp.0)
                .unwrap_err()
                .to_string()
                .contains("network")
        );
    }

    #[test]
    fn model_key_must_match_its_folder() {
        let temp = hand_tree(
            "model-folder",
            "HS",
            &[("M1", &ecu_file("OTHER", "HS.IS", ""))],
        );
        assert!(from_dir(&temp.0).is_err());
    }

    #[test]
    fn addressing_problems_are_refused() {
        for text in [
            ecu_file("M1", "HS.IS", "").replace("protocol: 'UDS'", "protocol: 'KWP2000'"),
            ecu_file("M1", "HS.IS", "").replace("    bus: 'HS.IS'\n", ""),
            ecu_file("M1", "HSIS", ""),
            ecu_file("M1", "HS.IS", "").replace("    response_id: 0x7E8\n", ""),
        ] {
            let temp = hand_tree("addressing", "HS", &[("M1", &text)]);
            assert!(from_dir(&temp.0).is_err(), "{text}");
        }
    }

    #[test]
    fn bad_years_are_refused_naming_the_file() {
        for years in ["2013-", "13-14", "2014-2013", "abcd"] {
            let temp = hand_tree("years", "HS", &[("M1", &ecu_file("M1", "HS.IS", ""))]);
            let car = car_file("HS").replace(
                "years: '2013-2014'\n    nodes",
                &format!("years: '{years}'\n    nodes"),
            );
            temp.write("cars/P1.yml", &car);
            let error = from_dir(&temp.0).unwrap_err().to_string();
            assert!(error.contains("P1.yml"), "{years}: {error}");
        }
        let temp = hand_tree("single-year", "HS", &[("M1", &ecu_file("M1", "HS.IS", ""))]);
        let car =
            car_file("HS").replace("years: '2013-2014'\n    nodes", "years: '2013'\n    nodes");
        temp.write("cars/P1.yml", &car);
        assert_eq!(from_dir(&temp.0).unwrap().vehicles[0].years, vec![2013]);
    }

    #[test]
    fn codes_may_be_a_string_or_missing() {
        let temp = hand_tree("codes", "HS", &[("M1", &ecu_file("M1", "HS.IS", ""))]);
        temp.write(
            "cars/P1.yml",
            &car_file("HS").replace("['Example']", "'Single'"),
        );
        assert_eq!(from_dir(&temp.0).unwrap().vehicles[0].name, "Single");
        temp.write(
            "cars/P1.yml",
            &car_file("HS").replace("  P1: ['Example']\n", ""),
        );
        assert_eq!(from_dir(&temp.0).unwrap().vehicles[0].name, "P1");
    }

    #[test]
    fn export_refuses_an_existing_target_and_writes_nothing() {
        let temp = Temp::new("existing");
        let root = temp.0.join("tree");
        let vehicles = two_vehicles();
        let existing = root.join(format!("diag/{ARCH}/ECU_B/ECU_B_MODEL/ecu.yml"));
        fs::create_dir_all(existing.parent().unwrap()).unwrap();
        fs::write(&existing, "keep").unwrap();
        let before = temp.files();
        let error = to_dir(&root, &vehicles, "l", "s").unwrap_err();
        assert!(error.to_string().contains("already exists"));
        assert_eq!(temp.files(), before);
        assert_eq!(fs::read_to_string(&existing).unwrap(), "keep");

        // A second export into a finished tree is refused too.
        let done = temp.0.join("done");
        to_dir(&done, &vehicles, "l", "s").unwrap();
        let before = temp.files();
        assert!(to_dir(&done, &vehicles, "l", "s").is_err());
        assert_eq!(temp.files(), before);
    }

    #[test]
    fn export_refuses_bad_vehicles_and_writes_nothing() {
        let good = || vehicle("P1", None, vec![ecu("ECU_A", "M1", "HS.IS", 0x7E0, None)]);
        let mut cases: Vec<(&str, Vec<Vehicle>)> = Vec::new();

        let mut gap = good();
        gap.years = vec![2013, 2015];
        cases.push(("years", vec![gap]));
        let mut empty = good();
        empty.years = Vec::new();
        cases.push(("years", vec![empty]));
        let mut no_arch = good();
        no_arch.architecture = None;
        cases.push(("architecture", vec![no_arch]));
        let mut no_dot = good();
        no_dot.ecus[0].bus = "HSIS".into();
        cases.push(("network", vec![no_dot]));
        let mut versioned = good();
        versioned.name = "Other".into();
        cases.push(("share project", vec![good(), versioned]));
        let mut reserved = good();
        reserved.version = Some("default".into());
        cases.push(("default", vec![reserved]));
        let mut twice = good();
        twice.ecus.push(ecu("ECU_A", "M2", "HS.IS", 0x7E0, None));
        cases.push(("twice", vec![twice]));
        let mut escape = good();
        escape.ecus[0].node = "..".into();
        cases.push(("node", vec![escape]));
        let mut no_en = good();
        no_en.ecus[0].sessions = Some(BTreeMap::from([(
            1,
            BTreeMap::from([("fr".to_string(), "x".to_string())]),
        )]));
        cases.push(("'en'", vec![no_en]));
        let mut bad_tester = good();
        bad_tester.ecus[0].tester_present = Some(TesterPresent {
            request: Some("3E 0".into()),
            period_ms: None,
        });
        cases.push(("hex bytes", vec![bad_tester]));
        let mut functions = vehicle("P2", None, vec![ecu("ECU_A", "M1", "HS.IS", 0x7E0, None)]);
        functions.ecus[0].services = Some(vec![0x10]);
        functions.years = vec![2013];
        cases.push(("functions", vec![good(), functions]));
        let mut conflict = vehicle("P2", None, vec![ecu("ECU_A", "M1", "HS.IS", 0x7E1, None)]);
        conflict.years = vec![2013];
        cases.push(("addressing", vec![good(), conflict]));

        for (needle, vehicles) in cases {
            let temp = Temp::new("refused");
            let root = temp.0.join("tree");
            let error = to_dir(&root, &vehicles, "l", "s").unwrap_err().to_string();
            assert!(error.contains(needle), "{needle}: {error}");
            assert!(temp.files().is_empty(), "{needle}");
        }
        assert!(to_dir(Path::new("unused"), &[], "", "s").is_err());
    }

    #[test]
    fn same_model_with_the_same_addressing_merges() {
        let temp = Temp::new("merge");
        let root = temp.0.join("tree");
        let mut other = vehicle("P2", None, vec![ecu("ECU_A", "M1", "HS.IS", 0x7E0, None)]);
        other.years = vec![2020];
        let first = vehicle(
            "P1",
            None,
            vec![ecu("ECU_A", "M1", "HS.IS", 0x7E0, Some(&["7"]))],
        );
        to_dir(&root, &[other, first], "l", "s").unwrap();
        let text = fs::read_to_string(root.join(format!("diag/{ARCH}/ECU_A/M1/ecu.yml"))).unwrap();
        assert!(text.contains("P1") && text.contains("P2"));
        assert_eq!(from_dir(&root).unwrap().vehicles.len(), 2);
    }

    #[test]
    fn import_refuses_a_bad_opendiag_yml() {
        let temp = hand_tree("meta", "HS", &[("M1", &ecu_file("M1", "HS.IS", ""))]);
        assert!(from_dir(&temp.0).is_ok());

        for (name, text) in [
            (
                "wrong-schema",
                "schema: opendiag-vehicle/1\nlicence: l\nsource: s\n".to_string(),
            ),
            (
                "empty-licence",
                format!("schema: {SCHEMA}\nlicence: ''\nsource: s\n"),
            ),
            (
                "empty-source",
                format!("schema: {SCHEMA}\nlicence: l\nsource: '  '\n"),
            ),
            ("no-licence", format!("schema: {SCHEMA}\nsource: s\n")),
        ] {
            temp.write(META_FILE, &text);
            let error = from_dir(&temp.0).unwrap_err();
            assert!(error.to_string().contains(META_FILE), "{name}: {error}");
        }

        fs::remove_file(temp.0.join(META_FILE)).unwrap();
        let error = from_dir(&temp.0).unwrap_err();
        assert!(matches!(error, VehicleDataError::Io { .. }));
    }

    #[test]
    fn a_refused_import_returns_nothing() {
        // The first car is fine; the second is refused, so no vehicles return.
        let temp = hand_tree("partial", "HS", &[("M1", &ecu_file("M1", "HS.IS", ""))]);
        temp.write("cars/P2.yml", &car_file("HS").replace("P1", "P2"));
        assert!(from_dir(&temp.0).is_err());
    }
}
