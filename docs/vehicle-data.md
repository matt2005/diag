# Vehicle data file format

**SPECIFICATION, NOT YET IMPLEMENTED.** Written 2026-11-22. No code exists for this format yet. The values in every example are synthetic and are not vehicle data.

## 1. Scope

This version covers two things: a YAML vehicle file format, and a CSV importer that produces it.

- DBC and DBMUXEv importers are a later step and need a separate decision.
- Importing vendor data that is encrypted or obfuscated is out of scope.
- The format is read and written offline. Nothing in it talks to an adapter.
- The file describes which ECUs a vehicle lists and how to address them. It does not prove coverage, ECU identity or verified status. Do not infer any of these from filenames or labels.

## 2. File format

Top-level keys:

| Key | Type | Required | Notes |
| --- | --- | --- | --- |
| `schema` | string | yes | Must be exactly `opendiag-vehicle/1`. |
| `licence` | string | yes | For example `CC-BY-4.0` or `user-supplied`. |
| `source` | string | yes | Names where the data came from. |
| `vehicles` | list | yes | Zero or more vehicles. |

Each vehicle:

| Key | Type | Required | Notes |
| --- | --- | --- | --- |
| `project` | string | yes | Project code. |
| `name` | string | yes | |
| `version` | string | no | |
| `years` | list of integers | yes | |
| `ecus` | list | yes | |

Each ECU:

| Key | Type | Required | Notes |
| --- | --- | --- | --- |
| `node` | string | yes | |
| `model` | string | yes | |
| `bus` | string | yes | For example `HS.IS`. |
| `request_id` | CAN identifier | yes | Hex with `0x` prefix. |
| `response_id` | CAN identifier | yes | Hex with `0x` prefix. |
| `part_numbers` | list of strings | no | |

Example:

```yaml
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
        part_numbers: ["000001"]
```

## 3. Rules

- **Unknown keys are an error** at every level (deny unknown fields).
- **CAN identifiers** are 11-bit (`0x000` to `0x7FF`) or 29-bit (up to `0x1FFFFFFF`). Files write them in hex with a `0x` prefix. Anything else is a validation error.
- **Refused files.** A file missing `licence` or `source`, or with a `schema` other than `opendiag-vehicle/1`, is refused. Nothing is partly loaded.
- **No secrets.** Fields for keys, seeds, PINs, immobiliser, security access or programming secrets do not exist in the format. An importer must drop any such row and report how many it dropped. It never copies such a value into a file.
- **Part numbers are exact strings.** They are compared exactly, never numerically. `"000001"` and `"1"` are different parts. Quote them in YAML.
- **Offline only.** Reading or writing a file never opens a transport or touches an adapter.

## 4. CSV import

One row per ECU. The header row is exactly:

```
project,name,version,years,node,model,bus,request_id,response_id,part_numbers
```

- `years` is semicolon-separated integers, for example `2013;2014`.
- `part_numbers` is semicolon-separated strings, for example `000001;000002`. It may be empty.
- `version` may be empty, which means the key is left out.
- `request_id` and `response_id` use the same hex form and range as the file format.
- Rows with the same `project` and `name` group into one vehicle. A group keeps the `version` and `years` of its first row, and a later row in the group that disagrees is a bad row.
- The importer needs `licence` and `source` from its caller, since the CSV has no place for them. The output file gets `schema: opendiag-vehicle/1`.
- A bad row (wrong column count, bad integer, bad CAN identifier, missing required value) refuses the whole import with an error that names the line number. Rows are not skipped silently. The only rows an importer may drop are those carrying secret-type data (section 3), and it reports that count.

Example:

```csv
project,name,version,years,node,model,bus,request_id,response_id,part_numbers
EXAMPLE1,Example vehicle,phase1,2013;2014,ECU_A,ECU_A_MODEL,HS.IS,0x7E0,0x7E8,000001
```

This imports to the YAML example in section 2.

## 5. Verification

The implementation step adds these tests. All are host tests with no adapter, so they are simulated evidence only.

- YAML round trip: the example parses, writes and parses to an equal value.
- Unknown key refusal, at top level, vehicle level and ECU level.
- Bad `schema` refusal.
- Missing `licence` refusal, and missing `source` refusal.
- Bad CAN identifier refusal: over `0x1FFFFFFF`, no `0x` prefix, not hex, negative.
- Security-field drop count: rows carrying key, seed, PIN, immobiliser or security-access data are dropped, and the count reported equals the number dropped.
- CSV import of the example above gives the YAML example.
- CSV bad row refusal with the line number in the error.

Not covered, and not claimed: any real vehicle, ECU identity or adapter behaviour.
