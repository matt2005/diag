# Android bench and vehicle checklist

**Status:** the Test adapter and Scan over USB steps have run on a Pixel 8 Pro with the bench adapter and no vehicle (see `phase-11-android.md`, milestone 6). On a vehicle (2026-12-08 and 2026-12-09, read-only, OD-14 approval given in chat) the app ran Test adapter, Find ECUs, Read DID, modes 03 and 07 and the CAN monitor; details are in Phase 14 of `plan-opencardev-diag.md`. The other steps are untested. Treat each step as untested until its result is recorded on this page with the device and the bus used.

## What the app can do

All actions are read-only. Each one shows a confirmation dialog that names exactly what will be sent.

| Action | What it sends | Works on the current firmware |
| --- | --- | --- |
| Test adapter | ELM327 identity queries (`ATI`, `AT@1`, `ATDP`, `ATDPN`, `ATRV`) | yes, once the adapter is connected |
| Run scan over USB | ELM327 setup and OBD mode 01 requests | yes |
| Read data identifier | ReadDataByIdentifier (0x22) to one ECU, with a reply ID | yes |
| Read J2534 messages | J2534 listen-only read: Open, Connect (listen-only bit), pass filter, Read, Disconnect, Close | **no**, see below |

Writes, clears, resets, session changes and security access are not in the app.

## Before the session

1. Get explicit authorization for the vehicle, the bus and the ECU IDs. Without it, only the bench adapter is used.
2. Confirm the bench setup: adapter on USB, phone connected, the ELM327 data port selected.
3. Build the APK: `android/README.md`, the Gradle command in Docker. Install it only when you choose to.

## ELM327 steps (can run on the current firmware)

1. Open the app and tap **Test adapter**. Record the version and protocol it reports.
2. Tap **Run scan over USB**. Record which mode 01 PIDs answered.
3. Tap **Read data identifier** with the request ID, reply ID and DID you have authorized. Record the bytes returned, and any negative response code. A security-access refusal (NRC 0x33) is a valid result: it shows the ECU protects that service.

## J2534 steps (need the reflash first)

The adapter currently running the firmware rejects a Connect that sets the listen-only bit. The read will fail at Connect and return the adapter to ELM327 safely. Do not run the J2534 read on a vehicle until the reflash is done.

After the reflash, with authorization:

1. Tap **Read J2534 messages** on the bench first, with no vehicle, to confirm the mode switch and the return to ELM327 when the USB connection closes.
2. Then, on the vehicle, with the authorized request and reply IDs. Record the message count and the IDs seen.
3. After each read, confirm an ELM327 command works again. If it does not, stop and record it.

## CAN monitor steps (need firmware with the listen-only Connect)

The `opendiag-firmware` source in this workspace has it (wire 4 only, `J2534_CONNECT_LISTEN_ONLY`); which build your adapter runs is not recorded here, so check it, and update firmware older than wire 4. The capture checks the wire revision itself and refuses another before connecting anything, and a firmware that rejects the listen-only bit fails at Connect and is closed again. Bench first, with no vehicle:

1. Open **CAN monitor**, leave the fields empty, choose **bench** and **candump**, press **Start capture** and confirm. With a CAN source on the adapter's pins, frames should appear; press **Stop capture** and confirm the summary says it was stopped by the user. Record the frame count and the lost-frames line, if any.
2. Open the log file named under the result (`Android/data/org.opendiag.app/files/`) and check its header says `evidence: bench`, and that it opens in can-utils or SavvyCAN.
3. Confirm an ELM327 command (Test adapter) works again after the capture. If it does not, stop and record it.
4. Do not run it on a vehicle without written OD-14 approval.

## Not run on a vehicle, or not built

- **Find ECUs** (TesterPresent to a list of candidate IDs): now in the app (`FindEcusSection.kt`, `elm327_find_ecus`), but not run on any adapter or vehicle. The CLI's `scan` command does the same.
- **Read trouble codes** (modes 03, 07, 0A to the functional address): now in the app (`DtcSection.kt`, `elm327_read_dtcs`), read-only, with no mode 04. Simulated, JVM-tested, and its Compose tests passed on the LDPlayer emulator and the Pixel 8 Pro (2026-12-02); not run on any adapter or vehicle.
- **J2534 writes**: deliberately absent. They need preflight wiring and a separate authorization.

## Record of each run

| Date | Device | Bus and vehicle, or bench | Step | Result | Evidence type |
| --- | --- | --- | --- | --- | --- |
| | | | | | |

Evidence types: **simulated** (host tests), **bench** (adapter, no vehicle), **vehicle** (real ECU, with authorization).
