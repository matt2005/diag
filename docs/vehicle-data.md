# Vehicle data storage

**Status.** The storage described here is implemented in `crates/vehicle-data` for the parts listed in section 9. Everything else is not covered and is listed in section 7. The values in every example are synthetic and are not vehicle data. All evidence is from host tests on synthetic trees: simulated only, no adapter and no vehicle.

## 1. Scope

The stored format is the DBMUXEv folder layout. The earlier single-file YAML format (`opendiag-vehicle/1`) is retired and has no reader or writer.

- A CSV importer produces vehicles in memory; `to_dir` stores them as a DBMUXEv tree.
- DBC importers and the DBMUXEv `buses/` and frame trees are a later step and need a separate decision.
- Importing vendor data that is encrypted or obfuscated is out of scope.
- Reading or writing a tree never opens a transport or touches an adapter.
- The tree describes which ECUs a vehicle lists and how to address them. It does not prove coverage, ECU identity or verified status. Do not infer any of these from filenames, folder names or labels.

## 2. The tree

Everything lives under a root folder the caller chooses.

```
opendiag.yml                              OpenDIAG metadata, not a DBMUXEv document
cars/{PROJECT}.yml                        one per project
nodes/{ARCH}.yml                          one per architecture, for example nodes/AEE2010.full.yml
diag/{ARCH}/{NODE}/{MODEL}/ecu.yml        one per node model
```

### 2.1 `opendiag.yml`

```yaml
schema: opendiag-vehicle/2
licence: user-supplied
source: example
```

All three keys are required. `schema` must be exactly `opendiag-vehicle/2`, and `licence` and `source` must be non-empty. Unknown keys are refused. This is the only file in the tree that refuses unknown keys.

### 2.2 `cars/{PROJECT}.yml`

```yaml
codes:
  EXAMPLE1: ['Example vehicle']
years: '2013-2014'
versions:
  phase1:
    architecture: 'AEE2010.full'
    years: '2013-2014'
    nodes:
      HS: ['ECU_A']
```

### 2.3 `nodes/{ARCH}.yml`

```yaml
ECU_A:
  bus: ['HS.IS']
```

### 2.4 `diag/{ARCH}/{NODE}/{MODEL}/ecu.yml`

```yaml
node: ECU_A
model: ECU_A_MODEL
protocols: [UDS]
addressing:
- transport: can-tp
  protocol: UDS
  bus: HS.IS
  request_id: 2016
  response_id: 2024
sessions:
  1: {en: Default session}
services: [16, 34, 39]
security_access:
- level: 3
  algorithm: PSA_SEED_KEY
tester_present: {request: 3E 00, period_ms: 2000}
cars: [EXAMPLE1]
variants:
  EXAMPLE1_V1:
    parts: ['000001']
    cars: [EXAMPLE1]
```

Identifiers and codes are written as plain integers (2016 is 0x7E0), which the DBMUXEv schema types as integers. Hex such as `0x7E0` is read as well. The optional keys `sessions`, `resets`, `services`, `security_access` and `tester_present` appear only when set.

## 3. Mapping

| Vehicle or Ecu field | DBMUXEv key |
| --- | --- |
| `Vehicle.project` | the file name `cars/{PROJECT}.yml`, the key of `codes`, and an entry of `cars` in each `ecu.yml` |
| `Vehicle.name` | first entry of `codes[PROJECT]`. All distinct names of the project are written, sorted. |
| `Vehicle.version` | key under `versions`. `None` is the key `default`. |
| `Vehicle.architecture` | `versions.{version}.architecture`, the folder `diag/{ARCH}/` and the file `nodes/{ARCH}.yml` |
| `Vehicle.years` | `versions.{version}.years` as `'a-b'`. The car-level `years` is the span over all versions. |
| `Ecu.node` | an entry of `versions.{version}.nodes.{NET}`, the folder `{NODE}`, and `node` |
| `Ecu.bus` | `addressing[0].bus`, and an entry of `bus` in `nodes/{ARCH}.yml`. `{NET}` is the part before the first dot. |
| `Ecu.model` | the folder `{MODEL}` and `model` |
| `Ecu.request_id`, `Ecu.response_id` | `addressing[0].request_id` and `response_id`, written as integers |
| `Ecu.services` | `services`, service identifiers as numeric codes |
| `Ecu.sessions`, `Ecu.resets` | `sessions` and `resets`: sub-function code to text by language code. An `en` entry is required. |
| `Ecu.tester_present` | `tester_present`: `request` (hex bytes) and `period_ms` |
| `Ecu.security_access` | `security_access`: per entry `level` and `algorithm` (the algorithm name). There is no key field. |
| `Ecu.part_numbers` | `variants`. Each part number is its own variant `{PROJECT}_V{n}`, numbered from 1 per project over the sorted parts, with `cars: [PROJECT]`. The key is left out when no vehicle supplies a part. |

The addressing entry is always `transport: can-tp`, `protocol: UDS`. Part numbers are exact strings, compared exactly and never numerically: `"000001"` and `"1"` are different parts. Quote them in YAML.

CAN identifiers are 11-bit (`0x000` to `0x7FF`) or 29-bit (up to `0x1FFFFFFF`). Text must carry a `0x` prefix, and YAML integers are accepted. Anything else is refused.

The diagnostic functions belong to the model file, so they apply to every project that lists the model.

## 4. Export: `to_dir(root, vehicles, licence, source)`

Every file is built in memory and every target is checked before any write. Folders are created as needed, and `opendiag.yml` is written last, so an interrupted export is not loadable. Vehicles are written sorted by (project, version), and a later import returns them in that order.

Refused, with nothing written:

- a target file that already exists (there is no overwrite in this version);
- an empty `licence` or `source`;
- a vehicle with no architecture, or an architecture that is empty or uses anything but ASCII letters, digits, `.` and `-` or starts with `.`;
- years that are not one contiguous range (gaps, duplicates, or none);
- a bus with no dot, so no network;
- two vehicles with the same project and version, where a missing version counts as `default`;
- the same architecture, node and model with different addressing (bus, request or response identifier) or different diagnostic functions in different vehicles. When they agree, `cars` and `variants` are merged;
- a `sessions` or `resets` text without an `en` entry, and a `tester_present` request that is not hex bytes;
- a project, node or model that is not usable as a folder name (ASCII letters, digits, `_`, `-`, `.`, not starting with `.`), an empty vehicle name, and a version that is empty or is the reserved word `default`;
- the same node twice in one vehicle.

## 5. Import: `from_dir(root)`

`opendiag.yml` is read first. A root without it, with another schema, or with an empty licence or source is refused and nothing is loaded. Any later refusal also loads nothing. Then `cars/*.yml` are read in sorted order.

- **Name**: the first entry of `codes[PROJECT]`, which may be a string or a list. If absent, the project code.
- **Years**: `'a-b'` or `'a'` only. Anything else is an error naming the file. A version without `years` uses the car-level `years`.
- **Version**: the key `default` is `None`. Other keys are `Some(key)`.
- **ECUs**: for each network and node in a version's `nodes`, the models in `diag/{ARCH}/{NODE}/*/ecu.yml` whose `cars` contain the project are the candidates. None is refused, naming the node and project. More than one is refused as ambiguous, naming both. The `model` key must equal its folder name and `node` its node folder.
- **Bus**: from the first addressing entry with `transport: can-tp` and `protocol: UDS`. A missing entry, bus or identifier is refused, naming the file. The network before the dot must equal the network key in the car file.
- **Part numbers**: the parts of the variants whose `cars` contain the project, unique and sorted. None means no part numbers.
- **Functions**: `services`, `sessions`, `resets`, `tester_present` and `security_access` are read when present. Codes may be hex or decimal.
- **Unknown keys** in DBMUXEv files are ignored, for example `protocols`, `display_name` or `identification`.
- **`optional_nodes`** is ignored in this version. An optional node is read like any other node of `nodes`.

Vehicles come back sorted by (project, version), and ECUs by (network, node, model). The result also carries `licence`, `source` and `dropped_key_values`.

## 6. The secret rule

Key values are never stored. Security access keeps its level and its algorithm name, which are part of the diagnostic specifications, and nothing else.

- `to_dir` has no field for a key and writes none.
- `from_dir` drops every `key` of a `security_access` entry and counts it in `dropped_key_values`, once per ECU file that supplied an ECU. No returned value and no error text carries a key. A `security_access` that is malformed is refused with a fixed message that does not echo the entry.

## 7. Not covered

- `buses/` and frame definitions, and the signals in them.
- DIDs, LIDs, routines, I/O controls and DTCs, and the definitions of the services themselves.
- Identification (how to read a part number from the ECU), functional and OBD addressing, and K-line or DoIP addressing.
- Security access key constants, which are never stored.
- Node names and display text (`name`, `display_name`), electronic unit codes (`id`), and `optional_nodes`.
- Overwriting or updating an existing tree.
- A node on more than one network in one vehicle, or more than one ECU for one node. Both are refused.
- A project whose vehicles have different names and versions: the names are all written, but import returns the first (sorted) name for every version of the project.
- Part numbers of a shared model are kept per project, not per version. Two versions of one project that use the same model read back with the union of their parts.

## 8. CSV import

One row per ECU. The header row is exactly:

```
project,name,version,years,node,model,bus,request_id,response_id,part_numbers
```

- `years` is semicolon-separated integers, for example `2013;2014`.
- `part_numbers` is semicolon-separated strings, for example `000001;000002`. It may be empty.
- `version` may be empty, which means no version.
- `request_id` and `response_id` use the same hex form and range as the tree.
- Rows with the same `project` and `name` group into one vehicle. A group keeps the `version` and `years` of its first row, and a later row in the group that disagrees is a bad row.
- The importer needs `licence`, `source` and `architecture` from its caller, since the CSV has no place for them. Every vehicle gets that architecture. An empty `licence` or `source`, or an invalid `architecture`, is refused.
- A bad row (wrong column count, bad integer, bad CAN identifier, missing required value) refuses the whole import with an error that names the line number. Rows are not skipped silently. The only rows an importer may drop are those carrying secret-type data, and it reports that count; today the header has no such column, so the count is always 0.

The importer returns the vehicles, the licence and source, and the drop count, so a result can be passed straight to `to_dir`.

## 9. Verification

The tests are host tests on synthetic data written inline or in temporary folders. They are simulated evidence only.

Implemented and covered:

- export then import of two vehicles (one versioned, one not, sharing a node model) returns the same records in sorted order with licence and source;
- a hand-written ECU file with `security_access` keeps its levels and algorithm, imports with `dropped_key_values` of 1, and the key text appears in no returned value, no written file and no error for a malformed `security_access`;
- a round trip of services, sessions, resets, tester present and a security access level;
- hex codes and text read from a hand-written file;
- refusals on import: a node with no ECU file, two ECU files that list the project, a bus on another network, a model that does not match its folder, bad addressing, bad years, a root with no `opendiag.yml`, a wrong schema, an empty licence or source, and unknown keys in `opendiag.yml`;
- unknown keys in a DBMUXEv `ecu.yml` are ignored;
- refusals on export: an existing target (nothing new is written), non-contiguous years, no architecture, a bus with no dot, a duplicate project and version, conflicting addressing, a reserved version, a node twice, and an unsafe folder name;
- CAN identifier parsing, and the CSV importer including its line-numbered errors.

Not claimed: any real vehicle, ECU identity, DBMUXEv schema validation of the written files, or adapter behaviour. The written files omit keys that the DBMUXEv schema requires and that this crate has no data for: `name` for each node in `nodes/{ARCH}.yml`. Names that DBMUXEv checks by pattern (upper-case node names, lower-case architecture variants and version keys) are not enforced here.
