# ELM327 capability matrix

Evidence for OD-6 (`docs/plan-opencardev-diag.md`). Each row is one device on one transport, measured on the bench.
Values are what the device reported. They are not taken from the clone label or the product name.

Evidence kind for every row: **real hardware, bench, no vehicle, no ECU on the bus.**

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
