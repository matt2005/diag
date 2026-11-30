# ELM327 capability matrix

Evidence for OD-6 (`docs/plan-opencardev-diag.md`). Each row is one device on one transport, measured on the bench.
Values are what the device reported. They are not taken from the clone label or the product name.

Evidence kind for every row of the matrix below: **real hardware, bench, no vehicle, no ECU on the bus.** The Phase 9
section at the end labels each of its rows separately (simulated, host, bench, vehicle).

## Commands sent

Read-only identity and status queries. None transmits a request on the bus.

| Command | Meaning |
|---|---|
| `ATI` | Adapter identity string |
| `AT@1` | Device description |
| `ATRV` | Voltage on pin 16 |
| `ATDP` | Protocol in use, described |
| `ATDPN` | Protocol in use, numbered |

## Matrix

| Device | Transport | Port | `ATI` | `AT@1` | `ATRV` | `ATDP` | `ATDPN` | Date |
|---|---|---|---|---|---|---|---|---|
| OpenDIAG adapter | USB CDC (first port, protocol traffic) | COM5 | `ELM327 v2.3` | `Maximus64 OpenDiag (v1.0.4-36-g2be0495-dirty)` | `0.3V` | `AUTO` | `0` | 2026-11-21 |
| OpenDIAG adapter | BLE | parked (see notes) | not measured | not measured | not measured | not measured | not measured | 2026-11-22 |
| Clone ELM327 v1.5 | Classic Bluetooth | not measured | | | | | | |
| Serial ELM327 v1.3 | Serial | not measured | | | | | | |

## Notes

- **OpenDIAG, USB CDC.** COM5 is interface `MI_00`, the first CDC port. COM6 is the console (`MI_02`) and was not used.
  The first attempt with DTR and RTS unset returned no data. Setting DTR and RTS, with a 0.8 s settle after open, fixed it.
- **Firmware build.** `AT@1` reports a build from commit `2be0495` with uncommitted changes. This is not the v1.0.4 release,
  so results are for this build only.
- **Voltage.** `ATRV` reads 0.3 V with no vehicle connected. It is not a battery reading. Phase 3 read 313 mV through the J2534 path.
- **Protocol.** `ATDPN` returns `0` and `ATDP` returns `AUTO`. No protocol has been detected, because nothing was connected to a bus.
- **Not measured yet.** Protocol connect and timing need a bus with an ECU, or a receive-only listen. Neither has been run.
- **COM7** is a Bluetooth serial link and was not opened. It is not known to be the clone.
- **OpenDIAG, BLE: parked.** The Windows client gets a GATT connection and enabled notifications, but the adapter never
  registers the link (`ble` reports `connected: no` on every poll while Windows holds the connection). No identity query
  got a reply. The phone app does get `ATI` answered over BLE, so the adapter's BLE path works. The fault is on the Windows
  client side or in the bond, and is not diagnosed. The USB row is the measured OpenDIAG result for OD-6 for now.
- **Clone and serial v1.3:** still not measured. Measuring them needs a separate approval.

## Phone app observation: OBD Vault over BLE

Evidence kind: **phone app data, read through the OBD Vault MCP server (read-only).** Not a bench measurement, and not
recorded by this workspace. The app records the scan, not the adapter's identity, so this row does not say which adapter
was used.

| Field | Value |
|---|---|
| Source | OBD Vault MCP, `get_latest_status` for vehicle `b047a724` (named "My Vehicle") |
| Scan | 2026-11-21 23:15:34 to 23:15:46 UTC, completeness `partial`, connection `disconnected` |
| Adapter identity | not recorded by the app. Not verified as the OpenDIAG adapter. |
| `0100` (supported PIDs) | `SEARCHING...`, then `?`, then `adapter_error` (5685 ms) |
| `0101` (readiness) | `Timed out waiting for a response`, then `BLE device disconnected while connecting` (7089 ms reconnect) |
| Commands not answered | `0100`, `0101`, `03`, `07`, `0A`, `0902`, `0904` |
| DTCs | none reported |

Notes:
- The `?` after `SEARCHING...` is the ELM327 reply to a command it does not accept or cannot complete. The scan does not show
  whether the car was on or whether an ECU was present.
- The BLE link dropped while the app was reconnecting. This is the same symptom as the Windows client's silent link, but the
  data cannot show the cause. Do not treat it as a firmware result.
- This row does not change the bench rows above. Its purpose is to record a BLE session that the phone app had, for later
  comparison.

## Phase 9: desktop ELM327 transport

Evidence for the Rust desktop path (`crates/transports` ELM327 transport, serial backend, and the `opendiag` CLI), as of
2026-11-30. Each row has its own evidence kind. The bench row on 2026-11-21 above (COM5, Python) is unchanged.

| Evidence kind | What | Result | Date |
|---|---|---|---|
| Simulated and host | Transport, serial backend and CLI, built and tested against simulated byte streams. Gate: 695 tests (commits `110c047`, `9e72b54`, `972bc81`, `a43f2eb`). No hardware was used by these tests. | Passed. Says nothing about electrical behaviour, timing or adapter compatibility. | 2026-11-29 |
| Bench, no vehicle | Rust path on COM5: `opendiag voltage --transport elm327 --port COM5`, first attempts | **Refused before any setup command:** "the port did not answer ATI with a prompt; not an ELM327 protocol port". One `ATI` per attempt. Superseded by the row below. | 2026-11-29 |
| Bench, no vehicle | Rust path on COM5, after the DCB fix (`a43f2eb`): `opendiag voltage --transport elm327 --port COM5` | **Passed**, with one recorded difference. `ATI` `ELM327 v2.3`, `ATDP` `AUTO`, `ATDPN` `0`, `ATRV` `0.3V`, all matching the 2026-11-21 row. `AT@1` `Maximus64 OpenDiag (v1.0.5)` differs from the 2026-11-21 `Maximus64 OpenDiag (v1.0.4-36-g2be0495-dirty)`; the firmware build string changed, and this is recorded rather than judged. Five read-only commands and the transport's connect setup (`ATE0`, `ATH1`, `ATS1`). No other command. | 2026-11-29 |
| Bench, no ECU | Rust path on COM5: `ATE0`, `ATH1`, `ATS1`, `ATSH7DF`, then mode 01 PID 00 (`0100`) through the transport's functional request (step 6, one run) | **Passed:** the adapter answered `SEARCHING...` then `?` after about 5.6 s. The transport returned the named `NO_ECU_REPLY` result without a hang. Its meaning on this firmware is not established, so it does not claim that no ECU is connected. Commit `c1636d4`. | 2026-11-29 |
| Bench, no vehicle | Rust path on COM5 at HEAD `74fdeca` (after the L2 identify change): `opendiag adapters --transport elm327`, then `opendiag voltage --transport elm327 --port COM5`. Read-only: `ATI`, `AT@1`, `ATDP`, `ATDPN`, `ATRV` and the transport's connect setup. No command to a bus or ECU. Every query was answered, so the optional-query timeout path (`None`) was not exercised; that path stays simulated. | **Passed.** Values match the 2026-11-29 run: `ATI` `ELM327 v2.3`, `AT@1` `Maximus64 OpenDiag (v1.0.5)`, `ATDP` `AUTO`, `ATDPN` `0`, `ATRV` `0.3V`. The adapter listed on COM5 (interface 0, protocol port) and COM6 (interface 2, not the protocol port). | 2026-11-30 |
| Vehicle | none | Not run. | not measured |

Notes:
- **Cause of the refusal, found.** On Windows, `serialport` raises DTR and RTS with `EscapeCommFunction`. On this
  adapter under usbser.sys those calls do not bring up the firmware's USB data link, so `ATI` goes unanswered. Setting
  the same lines through the port's DCB (`SetCommState`, as .NET and pyserial do) gets the answer at once. Observed in
  replayed Win32 calls (bench, 2026-11-29). Why the escape calls fail is not established.
- The adapter dropped off USB for a while during that session. The cause is not known.
- The 2026-11-21 Python run on the same COM5 did get `ATI` answered (`ELM327 v2.3`). The Rust path now matches it.
- BLE and classic Bluetooth stay parked (OD-6). The clone ELM327 v1.5 and the serial v1.3 are still not measured.
