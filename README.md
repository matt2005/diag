# OpenCarDev-Diag

Vehicle diagnostics over an OpenDIAG adapter, from a command line, an Android app and a desktop window, all on one
Rust core. The core talks to the adapter through J2534 (the OpenDIAG driver) or ELM327 (the adapter's serial port).
It is **read-only**: it reads adapter information and battery voltage, a data identifier, the vehicle identification
number (VIN), trouble codes, current data and ECU presence, and it has a terminal limited to a read-only allow-list.
Read VIN sends only services 0x22 and 0x09 and never writes. Every send is shown first and runs only
after you confirm it. It never clears codes, writes, flashes or resets, and no pin or voltage control exists yet.

**Status.** Built and tested on the host, on emulators and on the bench with an adapter. **On a vehicle, only the
Android app has run**: read-only requests to one vehicle on 2026-12-08 and 2026-12-09, under OD-14 approval given in
chat (see Phase 14 of the plan for what was and was not shown). The command line and the desktop window have not run
on a vehicle. Read VIN (command line, both transports) and `read-did` over ELM327 are built and tested in simulation
only: no adapter, bench or vehicle run of Read VIN has happened. Do not connect an adapter to a vehicle without
authorization; use a bench setup first. The details, by phase, are in
[docs/plan-opencardev-diag.md](docs/plan-opencardev-diag.md).

## Parts

| Part | Where | What it is |
|---|---|---|
| `opencardev` | `crates/cli` | the command line: `adapters`, `voltage`, `scan`, `read-did` (J2534 or ELM327), `read-vin` (J2534 or ELM327; methods `did`, `obd`, `functional`), `monitor` |

`read-vin --method functional` takes no `--ecu`. Over J2534 it sends to 0x7DF on an 11-bit bus and to 0x18DB33F1 on a
29-bit bus; the 29-bit responder addresses follow ISO 15765-4 and are not yet checked against a captured reply. Over
ELM327 the request and reply IDs must both fit in 11 bits, and `--rx-offset` is not accepted; the reply ID is
`--rx-ids`. `read-vin` and `read-did` print the plan and ask before anything is sent, as `scan` does.
| Android app | `android/`, `crates/android` | a Compose app over USB serial (application id `org.opendiag.app`) |
| Desktop window | `desktop/`, `crates/gui` | a Tauri 2 window, "OpenCarDev-Diag" (read-only) |
| Shared Rust | `crates/core`, `link`, `transports`, `elm327`, `services`, `commands`, `present`, `monitor`, `ffi`, `vehicle-data` | the one implementation of the logic, parsing, wording and decoding that the three frontends render |

The frontends only render and forward; parsing, validation, confirmation text, failure wording and result decoding
live in Rust, so the same input gives the same text everywhere.

## Build and test

Everything builds in Docker, from the WSL Debian distro on Windows. See
[docs/building-and-release.md](docs/building-and-release.md) for each part, the packages and the GitHub Actions
workflow.

```sh
mkdir -p build/docker
docker compose run --rm --build test           # fmt, clippy, tests for the whole workspace
docker compose run --rm --build desktop-windows
```

## More

- [docs/plan-opencardev-diag.md](docs/plan-opencardev-diag.md): the plan and where each phase stands.
- [docs/architecture-opencardev-diag/](docs/architecture-opencardev-diag/): the architecture spine and its decisions.
- [docs/translation.md](docs/translation.md): how messages are worded once, shown in three frontends, and
  translated.
- [docs/desktop-bench-checklist.md](docs/desktop-bench-checklist.md) and
  [docs/android-bench-checklist.md](docs/android-bench-checklist.md): what has and has not been run on a real machine.

## Licence

GPL-3.0-only. See [LICENSE](LICENSE).
