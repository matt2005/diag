# OpenCarDev-Diag

Vehicle diagnostics over an OpenDIAG adapter, from a command line, an Android app and a desktop window, all on one
Rust core. The core talks to the adapter through J2534 (the OpenDIAG driver) or ELM327 (the adapter's serial port).
It is **read-only**: it reads adapter information and battery voltage, a data identifier, trouble codes, current data
and ECU presence, and it has a terminal limited to a read-only allow-list. Every send is shown first and runs only
after you confirm it. It never clears codes, writes, flashes or resets, and no pin or voltage control exists yet.

**Status.** Built and tested on the host, on emulators and on the bench with an adapter. **On a vehicle, only the
Android app has run**: read-only requests to one vehicle on 2026-12-08 and 2026-12-09, under OD-14 approval given in
chat (see Phase 14 of the plan for what was and was not shown). The command line and the desktop window have not run
on a vehicle. Do not connect an adapter to a vehicle without authorization; use a bench setup first. The
details, by phase, are in [docs/plan-opencardev-diag.md](docs/plan-opencardev-diag.md).

## Parts

| Part | Where | What it is |
|---|---|---|
| `opencardev` | `crates/cli` | the command line: `adapters`, `voltage`, `scan`, `read-did`, `monitor` |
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
