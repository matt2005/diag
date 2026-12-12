# OpenCarDev-Diag plan

Status as of 2026-12-09 (vehicle runs 2026-12-08 and 2026-12-09, Phase 14 status below; Phase 12 built and run on the bench, see Phase 12; earlier: Phase 14 added and Phases 3, 4, 5, 7, 8, 9, 10 and 11 closed or moved 2026-12-02, see Phase 14; Phases 7, 8 and 9 and the Android commit count updated 2026-12-01; Phase 10 updated 2026-11-30: Phase 10-A is done, recorded in `154bee4`; BLE, 10-B, is deferred. Where things stand, Phase 11, and Phases 5 to 8 and OD-6 updated 2026-11-22; the gate line below is from 2026-11-21; other sections last edited 2026-11-21 or earlier). The invariants live in the architecture spine
(`docs/architecture-opencardev-diag/architecture-opencardev-diag.md`). The reasoning behind each decision is in
its memlog. Firmware and driver concerns are in `docs/j2534-review-notes.md`. This plan replaces the status
sections that the spine previously carried.

## Where things stand

**Done, verified in Docker (host only):**

- Workspace, Dockerfiles, `compose.yaml`, and the `tools/docker` scripts. `docker compose` is not installed in the
  WSL distro, so the same images are built with `docker build` and run with `docker run`.
- Core: `Transport` port with bus types, capability check before connect, session ownership, and `CoreError`.
  The FFI mirrors the error enum.
- J2534 transport (`crates/transports/src/j2534`): 28 transport tests against an in-memory `Api`. The
  transports crate also builds and passes clippy for `i686-pc-windows-gnu`.
- `check-core-deps.sh`: the core has no platform crates (AD-1).

**Not done, and not run:**

- Drivers have been loaded and adapters reached, on the bench: the CLI loaded the x86 OpenDIAG
  driver (Phase 10), and the desktop window loaded the OpenDIAG x64 driver on a Windows 10 machine (2026-12-03, user
  report). Neither the CLI nor the desktop window has reached a vehicle. The Android app has (2026-12-08 and 2026-12-09,
  see the Phase 14 status). Hardware tests need explicit authorization (workspace rule).
- Phase 7 (Part A, 2026-11-29) and Phase 8 code exists: the preflight framework in `crates/core`, with no write path,
  and the read-only `opencardev` binary in `crates/cli`. Tests passed in the 2026-11-29 gate (599 tests, host only).
  On hardware, the Phase 10 bench steps (5 and 7) read pin 16 voltage through the driver, with no vehicle.
  `scan` and `read-did` have not run on hardware.
- Phase 9 (ELM327 transport) steps 1 to 6 pass. Host steps 1 to 4 are committed with simulated evidence (gate 695
  tests). The bench identity read (step 5) and protocol check (step 6) pass on COM5, with no vehicle. Step 7 (vehicle
  read) needs approval, so the phase is not marked done. See Phase 9 below.
- Every task that needs a vehicle or a written approval is now in Phase 14. Phases 3, 5, 7, 8, 9, 10 and 11 are closed on host, emulator and bench evidence only, with their vehicle steps listed there. Closing a phase does not mean it was verified on a vehicle.
- No write-class service, pin control, or programming voltage exists anywhere, so nothing consumes `Authorized<T>` yet.
- 86 commits on `main` (the branch was `feat/initial-workspace`; there is no remote yet, so nothing is pushed), up to
  `b8cce16`. `git log` has the full list. The work after that is in the working tree and **not committed**: Phase 12
  (the desktop window and the Rust logic moved out of the frontends for it), CLI and desktop packaging, a GitHub
  Actions build and release workflow, the SPDX headers and these docs. See Phase 12 and
  `docs/building-and-release.md`. The workflow has run on GitHub (2026-12-03 to 2026-12-05): all jobs pass, and the tag `v0.1.0` run published a release. The APK signing key comes from repository secrets (see the signing section there).

Gate run, 2026-12-03: passed. Workspace gate (fmt, clippy with `-D warnings`, tests, core-deps): 966 tests. Android gate: 45 + 57 Rust tests, Gradle unit tests and the debug APK. CLI repository: fmt, clippy and 304 + 19 + 11 + 1 tests. Desktop shell: fmt, clippy, tests and both packages. Not covered: the loopback gate, the phone `androidTest`s, and the window on a Linux desktop.

Gate run, 2026-11-22 (historical): passed. `tools/docker/test.sh` in the pinned rust image (linux/amd64, host only): fmt, clippy with `-D warnings`, and 381 tests (cli 38, core 36, ffi 5, link 148, services 99, transports 55), exit 0. The 2026-11-21 gate ran 299. Not covered by this run: the Windows i686 build, the `driver-loopback` and `cli-loopback` features (so the simulated loopback tests are not in this count), `hardware-readonly`, and any hardware.

**Firmware and driver, read only (`opendiag-firmware`):**

- `09ea89b` fixes the buffer-too-small path in `PassThruReadMsgs`. Review item 4 is partly fixed.
- `2be0495` builds Linux J2534 libraries in Docker: `libopendiag.so` (05.00) and `libopendiag0404.so` (04.04), for
  x86_64, armhf, and arm64. The x86_64 build runs the driver's host tests. armhf and arm64 are link checks only.
- `j2534_driver/docs/` is still untracked, so the spec draft is not in committed state.
- `PassThruOpen` accepts the name `J2534-1:` with no device name (`driver/api.cpp:320-321`). The transport uses it.

## Phases

Each phase has an exit condition. A phase does not start until its blocking decision is recorded.

### Phase 0 — Foundation (done)

Workspace, Docker builds, core ports, FFI error mapping.

### Phase 1 — J2534 transport on fakes (done)

Bus mapping for raw CAN, ISO-TP, J1850 VPW and PWM, ISO 9141, and ISO 14230. Five-baud and fast init. Partial
indications dropped, clock extension. Tested against the in-memory `Api`.

### Phase 2 — Driver loopback, no hardware (done, host only)

Status: `crates/transports/tests/driver_loopback.rs` passes against the x86_64 `libopendiag.so` built from firmware
2be0495 in `Dockerfile.unix`, with two peers (`OPENCARDEV_LOOPBACK_PEER`, run by `tools/docker/driver-loopback.sh`
in `docker/driver-loopback.Dockerfile`):
- `mock`: the driver's `mock_peer.py`, which loops a queued frame back. Checks the bytes come back.
- `firmware`: the firmware J2534 core built from `test/host` (`libj2534_contract_firmware.so`), with the bus faked.
  Checks the send is accepted, the frame appears in the firmware fake bus's transmit log (`FIRMWARE_CAN_TX
  000007e00100`, read by the peer after the connection closes), and no echo comes back, because the transport never
  enables echo (review item 6). A copy with the send removed fails the script, so the transmit check is not vacuous.

Shown 2026-11-21 (OD-15): with echo on, the firmware core returns the transmitted frame with `echo == true`. The mock
peer skips this case. The CI wiring is deferred until the project works (see the decision on where CI gets the
driver).

Goal: check `library.rs` against real code. Load the x86_64 `libopendiag.so` built by the firmware repo's
`Dockerfile.unix` (linux-x86_64 stage) and run it against the driver's loopback peer. The driver's test target
already runs that peer (`firmware_peer.py` and `j2534_contract_firmware`, per the firmware `AGENTS.md`).

- Checks the calling convention, the packed structs, `ReadMsgs` through the real driver, and the open and close
  sequence.
- Exit: open, read version, connect, send and receive on raw CAN, disconnect, and close pass against the peer.
- This is a host test. It does not touch an adapter, and it does not need hardware authorization. It needs the `.so`
  mounted into the test container, and an ignored-by-default test that is run on request.

### Phase 3 — Read-only adapter checks (hardware, needs approval)

Status (2026-11-19): approved by the user, adapter on USB as `VID_1209&PID_D1A6` (COM5 and COM6). Step 1 and step 2
done on Windows against the installed 05.00 DLL (`C:\OpenDIAG\opendiag32.dll`), with a scratch config that names COM5.
Runner: `tools/hardware/readonly-windows.ps1`, test: `crates/transports/tests/hardware_readonly.rs` (feature
`hardware-readonly`, 32-bit, never in CI). Results:
- Step 1, passed: firmware `v1.0.4`, DLL `v1.0.3-33-gb56f133` (the fork's pre-release build, not the v1.0.4 release),
  API 05.00. Pin 16 read 313 mV with no vehicle evidently connected. Not a vehicle battery reading (review item 11).
- Step 2, passed: connected raw CAN at 500 kbit/s and received for 10 s, nothing sent. 0 frames. Consistent with no
  vehicle on the port, but not evidence that the CAN path works (review items 15 to 17 are not settled).
- Step 3 (passive ISO-TP capture) not run: needs a vehicle and a known ECU address. Phase 3 is closed as far as it can
  go without a vehicle (2026-11-19). Phases 4 onward need a vehicle or an open decision (OD-13, the echo choice).
- The installed DLL differs from the release DLL (SHA256 AD52… against release 24A4…). The config at
  `C:\OpenDIAG\opendiag.ini` names COM10, which the adapter does not have; not edited.

Each action is listed and approved before it runs. In order:

1. Open, read version, read battery voltage on pin 16, close. Settles review item 11.
2. Connect to one bus and receive only. Nothing is sent. Settles items 15 to 17 and the clock.
3. A passive ISO-TP capture if the vehicle permits. Settles item 14 (address mapping) only with a known ECU.

Exit: the evidence is recorded per bus and per adapter. Simulated and real-hardware results are reported separately.

Status (2026-12-02): **closed** as far as it can go without a vehicle. Steps 1 and 2 passed. Step 3 (passive ISO-TP capture) moved to Phase 14.

### Phase 4 — Diagnostic requests (hardware, needs approval) — moved to Phase 14

Status (2026-12-02): **moved to Phase 14 as a whole.** Every step needs a vehicle and approval, and none has run. Nothing in this phase is authorized by being moved.

Send read-only UDS or KWP requests (for example, tester present and reading a DID) to a known ECU. Settles items 12
and 19. Writes to ECUs stay out of this phase (see Phase 7).

### Phase 5 — Link layer

ISO-TP framing for `RawFrames` transports (AD-6, AD-8). OD-13 (padding error as a frame flag) is settled (2026-11-21).

Exit condition (stated 2026-12-02): the link segments, reassembles and flow-controls ISO-TP correctly, refuses a flagged or malformed frame without keeping a partial message, and this is shown by host tests, a mutation review and a multi-frame pass through the real driver against the firmware peer's fake bus. Real-hardware evidence is not part of this exit; it is in Phase 14.

Status (2026-12-02): **closed** on host and firmware-fake-bus evidence. Multi-frame and address mapping on a real bus are not shown, and moved to Phase 14 (item 1, passive ISO-TP capture, and item 5, CAN receive on hardware).

Status (2026-11-19): started on OD-13's default (not a flag yet), so a padding error is not visible to the link. Done:
- `crates/link/src/isotp.rs`: PDU codec for single, first, consecutive and flow-control frames. STmin mapping per ISO 15765-2.
- `crates/link/src/link.rs`: `IsoTpLink` over a raw CAN transport. Segments on send, honours flow control (CTS, WAIT, OVERFLOW, block size, STmin). Reassembles on receive, sends flow control, checks sequence numbers, enforces N_Bs and N_Cr. Adds and strips the 4-byte CAN ID (AD-13). Refuses a transport that frames ISO-TP itself (AD-8).
- `CoreError::Protocol` added, mirrored in the FFI.
- Host: the link's unit tests pass, including multi-frame send and receive, block size, WAIT, sequence wrap, timeouts and bus errors.
- Reviewed (2026-11-19, mutation review of 14 mutants): five survived the first suite. Each is now caught: block-size flow control, FC gating at block boundaries, N_Cr re-arm, separation time, and the 4095-byte and 8-byte edge cases. Two code fixes followed: separation time applies only inside a block (matching the comment), and encoding asserts sequence < 16. Reassembly policy is documented: a bad peer PDU ends the message with `Protocol`.
- Real driver (`crates/link/tests/driver_loopback_isotp.rs`): an ISO-TP single frame over the J2534 raw CAN transport, against both peers. Passes with the firmware core, which logs the frame on its fake bus.
- Update (2026-11-22, host only): extended addressing and the escaped 32-bit length are implemented, with boundary and mutation tests. The link lib tests pass (148, in the 2026-11-22 gate, after the receive cap and functional addressing).
- Update (2026-11-22, host only, Phase 5 pass): two OD-13 tests added in `crates/link/src/link.rs`. A flagged first frame is refused without a flow-control frame, and after a refused consecutive frame the next single frame arrives cleanly, so no partial message survives. `cargo test -p opencardev-link` gives 150 lib tests passing. Simulated, scripted transport only.
- Multi-frame over the real driver: covered by a firmware-peer-only test, `iso_tp_multi_frame_through_the_driver`. The mock cannot complete a multi-frame exchange, so the test does not run against it. Passes (2026-11-28) through `tools/docker/loopback-gate.sh` with `firmware` peer, using the v1.0.5 release `libopendiag.so` (sha256 `6c1374b8…`). The firmware export `contract_stage_response` came from firmware PR #43, merged into `main` and shipped in v1.0.5. Simulated by the firmware fake bus, not real hardware.
- Receiver length cap (2026-11-22, host only): `MAX_RECEIVE_LENGTH` is 4095 bytes. A first frame over the limit gets an Overflow flow-control frame (0x32), and nothing is buffered. The default refuses escaped first frames, so messages over 4095 bytes are not received unless a link raises `max_receive_length`. Tested in scripted transport tests only. **Decided 2026-11-22: keep the 4095-byte default, refusing escaped first frames unless a link raises the cap.**

### Phase 6 — Services

UDS (14229), KWP2000 (14230), and OBD J1979. Replies are checked strictly, and each failure is a typed error.

Status (2026-11-19): done on the host, read-only only. Evidence is simulated (scripted links) plus the two loopback peers. No hardware was used.
- `crates/services/src/exchange.rs`: shared request and response. Positive reply is service+0x40, `0x7F` maps to `NegativeResponse`, `0x78` extends the wait (P2*) up to a bound, unrelated traffic is skipped. 7 tests.
- `crates/services/src/uds.rs`: tester present, session control (default and extended only), read DID, read DTC by status mask, read VIN. 20 tests.
- `crates/services/src/kwp2000.rs`: StartCommunication (fast init request and reply), tester present, session, read ECU identification, read by local ID, read DTC (by status, all, status). 19 tests.
- `crates/services/src/obd.rs`: supported PIDs (chained), current data, freeze frame, modes 03/07/0A DTCs, mode 06, mode 09 (VIN, calibration ID, supported). Decoders for rpm, speed, coolant, load, intake air, throttle, MAF, voltage. 34 tests.
- `crates/link/src/kline.rs` and `crates/link/src/j1850.rs`: header and checksum framing for ISO 9141-2, ISO 14230-2 and J1850 VPW/PWM, with `KLineLink` and `J1850Link` implementing `MessageLink`. The link takes the connected `Bus`, so the checksum setting cannot disagree with the bus. Checksum ownership follows the firmware (review item 21).
- Write-class services are absent from every module, not gated. A test in each module proves that every public request starts with a read-only service byte. They return in Phase 7 behind `Authorized<T>`.
- Not implemented: mode 04, mode 08, J1850 in-frame response.
- Update (2026-11-22, host only, simulated): mode 05, the multi-message VIN (with a VERIFY marker on the multi-message layout), and VIN validation are added. Functional addressing (multiple responders) is added to the link on 2026-11-22 as `IsoTpLink::request_functional`, with 16 tests and a mutation check (simulated, scripted transports). Services use it for `functional_current_data` (mode 01 to 0x7DF, eight J1979 responders, one result per ECU), with 8 tests and the read-only test extended. FFI does not use it yet. Real adapter timing is untested.

Constants review (review items 22 to 26, 2026-11-22): 22 confirmed, 23 partly confirmed, 24 confirmed for the firmware's own rule, 25 and 26 not checkable from the repos. Known looseness, not yet tightened: a UDS session reply with trailing bytes is accepted (only short replies are refused). The earlier `read_vin` looseness (any ASCII) is addressed by the VIN validation above.

### Phase 7 — Preflight and write paths

Build `Authorized<T>`, the preflight module, and the `Interaction` port (AD-5). `--yes` answers the confirmation only.
Only then add pin control and programming voltage to the J2534 transport, and declare them in the profile. Until
then the profile keeps both false. No write path ships without a test that it cannot be called without preflight.

Status (2026-12-02): **closed for Part A.** The exit condition is redefined to what is possible without approval: the preflight framework, the session binding and the tests, which are done on the host. Part B (pin and voltage on the transport, any write service, and a test of a real write function that cannot be called without preflight) moved to Phase 14. It is not done and not authorized.

Status (2026-12-01): Part A is in (`d477803`, 2026-11-29; see the update below). Part B is not started: pin and voltage on the transport, and any write service, need separate written approval. Exit condition not met.

Status (2026-11-22, historical): framework only, not done. Its core tests (33 unit, 3 compile-fail doc-tests) pass in the 2026-11-22 Linux gate.

Update (2026-11-29, host only, simulated): Part A of `plans/2026-11-28-phase-7-preflight-write-paths.md` is in. Session binding: `WriteAuthorisation::check` refuses a token for a different session, ECU or action (`TokenMismatch`), and a closed session returns `SessionClosed`. `WriteAction` has the six write-class variants the architecture lists (types only, no service). `ReadIdentity` is built from an ECU reply, and preflight refuses one read from a different ECU (`IdentityEcuMismatch`). A `Compatible` claim with no read counts as `Unknown`. A repeated-character part number is `Unknown`. `vin::project_code` maps a VIN over a caller-supplied rule table (`Found`, `NoRule`, `Ambiguous`, `InvalidVin`). `uds::read_identification` is a read-only 0x22 read, with the DID supplied by the caller. Still no write path, no pin or voltage call on the J2534 transport, and no caller of `authorize_write` outside tests. The write-class services stay behind approval B. Gate (`tools/docker/test.sh` in the `opencardev-rust` image, Docker in WSL Debian): 599 tests pass, up from 563 at the baseline, with fmt, clippy `-D warnings` and no warnings. Evidence: simulated only.
- Exists (core, host only): `WriteAction` (8 gated actions) and `Authorized<T>` in `crates/core/src/authorize.rs:16,148`;
  `authorize_write` in `crates/core/src/preflight.rs:64`; `Interaction`, `Decline`, `AutoConfirm`, `ScriptedInteraction` in
  `crates/core/src/interaction.rs:32-95`. Re-exported at `crates/core/src/lib.rs:16,22`.
- Checks in order: explicit non-blank vehicle (`preflight.rs:77`), identity (`:82`, `Mismatch` always refuses, `Unknown`
  only with `allow_unknown_identity`), pin and voltage capability (`:92`), then `Interaction::confirm` (`:115`). Token
  construction needs a `PreflightSeal` whose field is private to `preflight.rs` (`:57`), and `grant` is `pub(crate)`
  (`authorize.rs:156`). `Authorized` has no `Clone`, `Copy` or `Default`.
- Tests written: 16 in `preflight.rs` (refusal order, `--yes` equivalent `AutoConfirm` not overriding identity, override
  not skipping confirmation, capability refusal before any prompt) and 7 in `authorize.rs` (not `Clone`, no `Default`,
  by a probe technique). `interaction.rs` has 5 (added 2026-11-22). Result: pass in the 2026-11-22 gate.
- Not met: there is no write path to test. No write-class service, no pin or voltage call on the J2534 transport, and no
  caller of `authorize_write` outside its own tests (grep of `crates/`). The profile still declares both false
  (`crates/transports/src/j2534/profile.rs:62-63`), and `uds.rs:13` and `kwp2000.rs:12` still say write services return
  here. So "a write cannot be called without preflight" is a property of the type design, not shown by any test of a
  real write function. The compile-fail doc-tests (`authorize.rs:152-166`) cover external construction and the unexported seal. Forging the seal from inside `crates/core` is not tested, and the field's privacy is the only guard.
- Update (2026-11-22, host only): `RefusalReason` is added (`ExplicitVehicle`, `IdentityMismatch`, `IdentityUnknown`,
  `ConfirmationDeclined`), so a refusal says which check stopped it. There is no `Capability` reason: a missing
  capability stays `Unsupported`. Compile-fail doc-tests and interaction tests are added. Still no write path to test.
- Update (2026-11-22, host only, Phase 7 pass): eight ordering and exhaustiveness tests added in `crates/core/src/preflight.rs`. Core passes 41 unit tests (was 33) and 3 doc-tests, and clippy is clean. The checks cover: a missing vehicle is reported before a mismatch or unknown identity; a blank VIN counts as missing; an identity refusal comes before a missing capability; a mismatch refuses all eight actions, including with `AutoConfirm` and the unknown override; an unknown identity refuses all eight without the override; a declined confirmation refuses every action; a capability refusal happens even when the user would confirm; the prompt names the vehicle and the override.
- Open: compatibility is supplied by the caller, and nothing computes it from a real ECU read yet. **Decided 2026-11-22:** `Compatibility::Compatible` follows the PSA-RE data model (`/peugot/PSA-RE`, Apache-2.0). Only its layout is used; no PSA-RE data is imported, because the data is PSA-specific. An ECU model's `ecu.yml` lists the cars it fits (`cars`), the identification DID to read (for example `22 F1 89` or `22 F0 FE`), and its `variants`, each with the `parts` numbers the ECU returns. `Compatible` needs both checks: the car's project code (from the VIN) is listed for that ECU model, and the part number the ECU itself returns matches a listed variant. A VIN alone, or a part number alone, is `Unknown`, which refuses writes unless the override is given. Two cautions from that data: some entries are placeholders (for example `9999999999999999` in `ABS_KP1`), and an identity claim must come from the ECU's own reply, not from the file name (agent.md). The rule is in `crates/core/src/identity.rs` (`assess_compatibility`, 8 tests; core passes 49 unit tests and 3 doc-tests, host only). The real read is still open: the VIN-to-project-code mapping and the identification read are not built yet.
- Decided 2026-11-22: `--yes` answers the confirmation and nothing else, as the spine says. The CLI commands are read-only and have no `WriteAction`, so `authorize_write` has no caller, and `crates/cli/src/confirm.rs` is unchanged. A future write command must call `authorize_write`.

### Phase 8 — CLI

The `opencardev` binary:

- list adapters
- read battery voltage
- scan ISO-TP ECU identifiers
- read DIDs
- read the VIN (added 2026-12-12, see the Read VIN status below)

On Windows the CLI loads the i686 driver DLL (AD-11). On Linux it loads `libopendiag.so`. The J2534 transport does not
change between the two. Only the library path differs.

Status (2026-12-12): **Read VIN is built in the CLI and tested on the host, in simulation only.** Spec: `plans/2026-12-12-opencardev-diag-read-vin-spec.md`. Steps 1 to 5 are in the working tree, uncommitted. Built: `read-vin` on J2534 and ELM327 with methods `did` (UDS `22 F1 90`, the default), `obd` (OBD mode 09 PID 02 to one ECU) and `functional` (mode 09 PID 02 to 0x7DF, one line per responding ECU, and a line saying so when the VINs differ); `read-did` also runs over ELM327 (`--transport elm327`); one strict VIN check in core (17 characters, no I, O or Q, no lowercase) used by both readers; one ELM327 reply kind for services 0x22 and 0x09; multi-frame assembly in the ELM327 functional parser; the new message ids in `present`. Same plan, confirmation and `--yes` rules as `read-did`. Constraints: `functional` takes no `--ecu`; on J2534 it sends to 0x7DF on an 11-bit bus and to 0x18DB33F1 on a 29-bit bus (the 29-bit responders follow ISO 15765-4 and are not verified against a capture); over ELM327 both IDs must fit in 11 bits and `--rx-offset` is refused. Only services 0x22 and 0x09 are sent. The VIN is printed once, as the result, and written nowhere else. Tested: scripted streams and fake links on the host (simulated), no captured replies. **Not run:** no adapter, no bench ECU, no vehicle. Nothing here is verified on hardware, and F190 and mode 09 support, functional replies and multi-frame timing on a real bus are unknown. Built in the FFI and the Android app over ELM327 (method choice in the screen, simulated tests only; the Kotlin is not yet compiled here). Not yet built: the desktop Read VIN screen, and any J2534 path in the Android app (spec step 6). A bench or vehicle run needs its own approval (OD-14 for a vehicle).

Status (2026-12-02): **closed on simulated, emulator and bench evidence.** The exit condition is redefined to the four commands existing, tested against fakes and the firmware peer, and guarded by the identity gate. The original condition, the four commands working against a real driver, is **not met** and moved to Phase 14, along with the bench approval draft in `plans/2026-12-02-phase-8-bench-approval-scan-read-did.md` (unapproved).

Status (2026-12-01): the read-only CLI is in, and the 2026-11-30 identity gate (Phase 10) guards `voltage`, `scan` and
`read-did`. The exit condition (the four commands work against a real driver) is not met. On hardware, only the
Phase 10 bench steps have run, and they read pin 16 voltage. `scan` and `read-did` have not run on hardware.

Status (2026-11-22, historical): code written, partly wired, not done. Its tests pass in the 2026-11-22 gate. No command had been run against a
driver or an adapter at that date.
- Wired to a transport: `voltage`, `scan` and `read-did` reach `J2534Transport<Library>` through `open_transport`
  (`crates/cli/src/main.rs:52-65,71-80`; `Library::load` of `--driver`, `opendiag_capabilities()`). `voltage` calls
  `battery_voltage_mv` (`commands.rs:24-28`, `transport.rs:107`). `scan` sends TesterPresent and `read-did` sends 0x22
  over `IsoTpLink` on raw CAN (`commands.rs:66,109`). Only read services are sent.
  Correction (2026-11-30, Phase 10): the line numbers and the `opendiag_capabilities()` call above describe the
  2026-11-22 tree, where the CLI chose the profile. A frontend does not choose it now. `J2534Transport::open` always
  starts with the empty set, and the OpenDIAG profile is declared only through `opendiag_fw::open`, after the
  identity check (Phase 10, D3 and D4).
- Wired to the user: `args.rs:122-190` parses `adapters`, `voltage`, `scan`, `read-did`; `--yes` is parsed apart from the
  target lists. `adapters` reads the Windows registry and loads no driver (`adapters.rs:68`); on other platforms
  `list` is a separate stub (`adapters.rs:54-59`, content not reviewed).
- Tests (pass in the 2026-11-22 gate, 38 in all: 37 unit plus the `adapters_platform` test): `args.rs` 20, `commands.rs` 11 (scripted raw-CAN bus: declined scan sends and connects
  nothing, `--yes` skips only the question, capability refusal before the question), `confirm.rs` 2, `adapters.rs` 3,
  `main.rs` 1. All use fakes. Nothing exercises `Library` or `main` end to end.
- Differs from the phase text: `scan` does not discover ECUs. It sends TesterPresent to an explicit `--ids` list
  (`args.rs:19-21`, `commands.rs:62`), so "scan ISO-TP ECU identifiers" is only met as a probe of listed IDs.
- Not wired to Phase 7: the CLI has its own `Confirm` and `Plan` (`confirm.rs:11,39`), not `Interaction` or
  `authorize_write`. This is acceptable only while every command is read-only. Any write command must go through
  `authorize_write`. Also, read-only commands prompt, which OD-14 does not require.
- Update (2026-11-22, simulated by the firmware fake bus): a CLI loopback test against the firmware peer covers `voltage`,
  `scan` and `read-did`, and there is an `adapters` test for non-Windows. The four commands are not yet tested on a real
  driver or hardware.
- Decided 2026-11-22: `scan` probes only the IDs it is given, with no sweep, so it means a probe of listed IDs. Read-only commands keep the confirmation prompt. `--yes` skips only the question. The CLI's `Confirm` stays separate from `authorize_write` while every command is read-only; a write command must use `authorize_write`.
- Update (2026-11-22, host only, Phase 8 pass): the usage text now explains `--driver`, `--device` and hex IDs. New tests: argument parsing (bitrate, RX offset, repeated flags, `read-did` ECU and DID, 29-bit IDs), exit codes and error text (`error.rs`, previously untested), and `crates/cli/tests/cli_usage.rs`, which runs the built binary for help, version, usage errors (exit 2, nothing sent) and a missing driver file (an operational failure, no driver loaded). CLI counts: 48 unit tests, plus 1 `adapters_platform` and 6 `cli_usage`. Full gate: exit 0, with fmt, clippy `-D warnings` and every crate's tests passing (core 41, link 150, services 99, cli 48, android 13, ffi 5). This replaces the earlier count of 38. Still no write command, and `confirm.rs` is unchanged.
- Exit condition (the four commands work against a real driver) is not met. OD-11 default (user-supplied `--driver`
  path) is what the code does.

### Phase 9 — ELM327 transport

Serial, BLE, and classic Bluetooth on desktop. OD-6 is narrowed on 2026-11-28 to the OpenDIAG adapter only: the
clone and serial v1.3 rows are parked, and the OpenDIAG USB CDC row is already measured. The BLE row is parked too.

Status (2026-12-02): **closed on bench evidence, steps 1 to 6.** Step 7 (vehicle read) moved to Phase 14 and still needs its own approval.

Status (2026-12-01): **not marked done.** Steps 1 to 6 pass (below). Step 7 needs approval. Detailed plan: `plans/2026-11-28-phase-9-elm327-transport.md`.

- Host steps 1 to 4 are complete and committed (`110c047`, `9e72b54`, `972bc81`): the ELM327 transport, the serial
  backend, and the CLI path. Evidence is simulated streams only, gate 695 tests. No hardware was used by the tests.
- Step 8 (documentation) is complete: this section, `docs/elm327-capability-matrix.md`, and the crate doc.
- Step 5 (bench identity read) **passes** on COM5 (2026-11-29, commit `a43f2eb` and the identity-print change). `ATI`,
  `ATDP`, `ATDPN` and `ATRV` match the 2026-11-21 row. `AT@1` differs in its firmware build string (`v1.0.5` now,
  `v1.0.4-36-g2be0495-dirty` then); the difference is recorded, not judged. The first attempts were refused because on
  Windows `serialport` set DTR and RTS with `EscapeCommFunction`, which this adapter did not act on. The fix sets them
  through the DCB.
- Step 6 (bench protocol check) **passes** on COM5 (2026-11-29, commit `c1636d4`). The adapter answers `ATE0`, `ATH1`,
  `ATS1`, `ATSH7DF` and `0100` with no ECU attached. The reply is `SEARCHING...` then `?` after about 5.6 s. The
  transport returns the named `NO_ECU_REPLY` result without a hang. What `?` means after a search is not established,
  so the result does not claim that no ECU is connected.
- Step 7 (vehicle read) has not been run and needs a separate approval. Phase 9 is not marked done until it is decided.
- Not claimed: BLE, classic Bluetooth, clone v1.5, serial v1.3, any real ECU, any vehicle, any write service.
  BLE and classic Bluetooth stay parked (OD-6).

### Phase 10 — OpenDIAG firmware transport

USB CDC and BLE. The firmware speaks two front-ends on its link: ELM327 and J2534 (with a protobuf RPC inside
`J253` framing, `protocol/j2534.proto`). Blocked on OD-12 (route through the J2534 driver, or speak the firmware's
RPC directly). Speaking the RPC directly means tracking `J2534_PROTOCOL_REVISION`, which the driver checks for an
exact match. OD-12 is settled (through the J2534 driver). Detailed plan: `plans/2026-11-29-phase-10-firmware-transport.md`.

Status (2026-12-02): 10-A stays closed. CAN receive on hardware and any vehicle or ECU result moved to Phase 14. BLE (10-B) stays deferred.

Status (2026-11-30): **Phase 10-A is done.** Steps 1 to 7 have run and passed their exits. Step 1 (identity gate,
`opendiag_fw`) is `9e0b588` and step 2 (CLI) is `0e6cd79`, both simulated (step 2 also emulator). Step 3 (loopback
against the real v1.0.5 driver and the firmware and mock peers, `9a1408c`) is emulator evidence, not hardware. Step 4
is the docs, `1b3678a`. Steps 5 to 7 are bench (real adapter, no vehicle): the adapter identified as OpenDIAG at wire 3
(firmware "OpenDIAG v1.0.5; protobuf wire 3; J2534 05.00 subset") and pin 16 read 313 mV on Windows USB CDC (step 5) and
again on Linux USB CDC (step 7); a 10 s receive-only raw CAN run at 500 kbit/s saw 0 frames and no driver error (step 6).
The 313 mV matches the Phase 3 reading and is not a vehicle battery reading. Zero frames is expected with no vehicle and
is not evidence that the CAN path works. Logs are under `build/docker/phase10-bench/` and
`build/docker/phase10-linux-bench/`. Not verified: any vehicle or ECU result, CAN receive on hardware, the electrical
accuracy of the 313 mV reading, and the running of the i686 test binaries. The i686 build of the transports test now compiles and clippy passes on i686, in Docker (b75c241, `build/docker/i686-after.log`); the test binaries were compiled, not run. BLE (10-B) is deferred (D8) and
untested on hardware.

Usage: the driver's data port is USB interface 00, the first CDC port, which carries protocol traffic. The CLI reads
`OPENDIAG_DRIVER_CONFIG` only as the driver does: the CLI neither reads nor sets it (D5). `voltage`, `scan` and
`read-did` refuse any driver that is not identified as OpenDIAG firmware at protobuf wire 4 (D3; wire 3 was dropped on 2026-12-11, older firmware must be updated).

### Phase 11 — Android app

Kotlin and Compose. BLE, USB host, and classic Bluetooth transports pass whole frames across the FFI (AD-3).

Status (2026-11-22, corrected 2026-11-30, DTC screen and ELM327 resync added 2026-12-02): milestones 1 to 5 done on the host or the emulator, with the evidence labelled in the detailed plan; milestone 5 is done on the host and in JVM tests (the screen lists supported PIDs, decoded values, per-ECU results and, since 2026-12-02, stored, pending and permanent DTCs from a read-only screen; its Compose tests, `ScanScreenTest` and `DtcSectionTest`, passed on the LDPlayer 14 emulator and on the Pixel 8 Pro on 2026-12-02, 6 of 6 each, with no adapter attached). Milestone 6 is built and checked on the bench without a vehicle; the vehicle check it needs has not been run. On the Pixel 8 Pro with an OpenDIAG adapter and no vehicle: USB permission, attach and detach, the adapter identity queries, and the scan reaching the adapter all work. The adapter answers `?` because nothing is on its bus, so no ECU replies have been seen yet. Milestone 7 (BLE) is parked. Not yet verified: ECU replies over the bus, and the 16 KB page-size warning. JNA and AndroidX still fail the 16 KB check; that blocks a release, not development. Android commits continue after `8638cc5` on `feat/initial-workspace` (2026-11-30 fixes and refactors). Not pushed.

Status (2026-12-02): **milestones 1 to 5 closed** on host, emulator and phone evidence, with no adapter. M1 (ELM327 resync) and M5 (DTC export, screen and tests) are done, and the DTC export and screen stay in Phase 11. Milestone 6 on a named vehicle, including the first real ECU reply for the DTC read and the resync, moved to Phase 14. Milestone 7 (BLE) stays parked. The 16 KB page-size failure (JNA, AndroidX) stays open here as a release blocker.

Detailed plan: [phase-11-android.md](phase-11-android.md).

### Phase 12 — Desktop GUI

Framework undecided (OD-4). Later.

Status (2026-12-02): **planned to follow the Android app**: the same screens, the same read-only contract, and shared Rust, in two slices. Plan: `plans/2026-12-02-phase-12-desktop-gui-follows-android.md`. Still nothing implemented, and the framework (OD-4) is not chosen. Compose Desktop is reopened as an option now that Android milestones 1 to 5 are closed. Reuse rule (2026-12-02): reuse existing code, and where it cannot be reused, extend or replace it with one implementation that supports both the J2534 and ELM327 paths, so the desktop adds no second copy. Logic rule (2026-12-02): all complex code, including input parsing, confirmation and failure text and result formatting, lives in Rust; the UI only renders and forwards actions. The aim is one standard across the Android UI, the CLI and the desktop: the same input parsing, confirmation text, failure wording and result lines from one Rust implementation. Open decisions are listed at the end of that plan.

Status (2026-11-22): draft plan in [phase-12-desktop-gui.md](phase-12-desktop-gui.md), written with BMAD party mode. It recommends Tauri 2 with a vanilla frontend in a new `crates/gui` leaf, with egui as the fallback, and a first read-only slice that wraps the four CLI commands and `adapters`. A local web UI is rejected because a localhost port that drives a car can be reached by a browser (CSRF). Decisions for you are OD-4 (framework) and OD-G1 to OD-G6 in that draft. Nothing is implemented.

Status (2026-12-03): **built, statically tested, and run on the bench by the user; closes on host and bench evidence.** The framework is chosen (Tauri 2, vanilla frontend). Shared logic and UI text moved into Rust (`opencardev-present`, `opencardev-commands`, `opencardev-services`, `opencardev-elm327`); `opencardev-gui` is the leaf backend (12 read-only commands, plan then confirm then run); `desktop/` is the Tauri shell with its own lockfile; slice 1 (adapter list, info, voltage, DID) and slice 2 (trouble codes, current data, find ECUs, scan, terminal) are in the window. The app's display name is "OpenCarDev-Diag"; crate, binary and package file names keep the `opencardev-` prefix. Windows x64 and Linux x86_64 packages build in Docker, unsigned, with no installer. Gates, 2026-12-03: workspace 966 tests (fmt, clippy `-D warnings`, tests, core-deps), Android gate (45 + 57 Rust tests, Gradle unit tests, debug APK), CLI repository tests, the desktop shell's fmt, clippy and tests, both packages.

Run on the bench by the user (no vehicle; user reports, not observed by me; details in [desktop-bench-checklist.md](desktop-bench-checklist.md)): the window starts on a Windows 10 machine; the adapter list fills `OpenDIAG` and greys out 32-bit entries; J2534 Adapter info and Read voltage work through the OpenDIAG x64 driver (05.00); ELM327 Adapter info and Read voltage work; the terminal answers `ATRV`. The 04.04 shim loads and opens the adapter and is then refused at the identity gate (OD-5, 05.00 only); the list now greys out 04.04 entries. Trouble codes, current data and find ECUs cannot return data without a vehicle: the adapter searches every protocol and finds nothing, which the fixed firmware reports as `UNABLE TO CONNECT` (it reported `?` before) and the window words as "no vehicle answered: the adapter's protocol search found nothing". Not run: any screen against a vehicle, and the Linux window. Records: `plans/2026-12-02-phase-12-step-1-findings.md`.

Findings that changed other parts: the J2534 library loader no longer demands `PassThruLogicalConnect`, `PassThruLogicalDisconnect` or `PassThruQueueMsgs` (a 04.04 library has `PassThruWriteMsgs` instead); an adapter error line on a bus request names the request (`? after 0100`); and a CI workflow (`.github/workflows/build.yml`) builds the CLI, the desktop window and the Android debug APK, and publishes a release on a `v*.*.*` tag (run twice on GitHub on 2026-12-03, not yet green end to end; see [building-and-release.md](building-and-release.md)).

### Phase 13 — DoIP

ISO 13400 transport, after the link and services phases. The capability model already accommodates it (AD-7).

Status (2026-12-02): **parked** by decision. Not started, and not touched by Phase 12 or Phase 14.

### Phase 14 — Vehicle and write-path validation (needs approval)

Added 2026-12-02. Every item here needs a named vehicle, a written approval, or both. Nothing here runs without them (workspace safety rules, OD-14). Moving an item here does not authorize it. Proposal: `plans/2026-12-02-phase-14-vehicle-validation-proposal.md`.

Order, lowest risk first: adapter voltage read (done, bench), receive-only listening, read-only requests, then write paths.

1. Passive ISO-TP capture (from Phase 3, step 3), including multi-frame ISO-TP on a real bus (Phase 5). Settles item 14, address mapping. Needs a vehicle and a known ECU address.
2. Read-only UDS or KWP requests to a known ECU (all of Phase 4). Settles items 12 and 19.
3. `scan` and `read-did` against a real driver, on the bench adapter and then on a vehicle (Phase 8 exit condition). The bench approval draft is `plans/2026-12-02-phase-8-bench-approval-scan-read-did.md`, unapproved.
4. ELM327 vehicle read, step 7 (Phase 9).
5. CAN receive on hardware, and any vehicle or ECU result (Phase 10). The bench run so far saw 0 frames with no vehicle.
6. Android milestone 6 on a named vehicle, including the DTC read and the ELM327 resync (Phase 11).
7. Phase 7 Part B: pin control and programming voltage on the transport, then write services, each behind preflight and tested as not callable without it. Needs the seven-item written approval.
8. Desktop GUI on a real machine (from Phase 12, step 9): run the packaged exe, then the OpenDIAG x64 J2534 driver and the bench adapter, then a named vehicle for the read-only screens. Checklist and stages: [desktop-bench-checklist.md](desktop-bench-checklist.md). Stage 1 needs no adapter and no approval beyond running the program; installing the x64 driver changes the registry and the later stages put traffic on a bus, so each needs your approval.

Each run records the vehicle, the adapter, the evidence label (vehicle), and what was sent. Exit: each item has a recorded result, or is dropped by decision.

Status (2026-12-09, corrects the 2026-12-03 line that follows): the Android app has run read-only requests on one vehicle, under OD-14 approval the user gave in chat for each session, with the adapter on the OBD-II connector and a Pixel 8 Pro over USB. **Vehicle** evidence, from the app's debug log, the monitor logs and screenshots (`plans/2026-12-07-opencardev-diag-bug-list.md` has the detail): 2026-12-08, engine running: Find ECUs and Read DID failed on `ATCRA` (B1), mode 03 and 07 reads failed on an odd-length reply (B2, fixed), and a 30 s CAN capture lost frames (B3, fixed by firmware rev 4 batching). 2026-12-09, ignition on and engine off, app 0.1.10, adapter `v1.0.5-15-g6d9c516`: Find ECUs `7E0:7E8` got the ECU's answer (negative response 0x12 to `3E00`), modes 03 and 07 read `no codes`, Read DID `22 F190` got negative response 0x31, and a 60 s listen-only capture recorded 36,535 frames with no loss marker. This covers items 2 and 5 only in part (one ECU, read-only requests, Android app, ELM327 over USB, one capture with and one without the engine on different firmware images) and step 7 of Phase 9 in part. Not covered: the CLI and the desktop window on a vehicle, J2534 requests on a vehicle, a second vehicle or ECU, multi-frame ISO-TP, mode 0A (it gave UNABLE TO CONNECT), the DTC screen with codes present, writes of any kind (none exist). Status (2026-12-03, historical): nothing had run on a vehicle, and no item was approved.

Status (2026-12-10, no vehicle, no adapter on the PC): the v0.1.14 release was installed and run. Android release APK on the Pixel 8 Pro: starts, no 16 KB dialog, version 0.1.14, British strings shown. Windows CLI (x64 and x86) and the Linux CLI (WSL Debian): `--version`, `--help` and `adapters` work with no adapter; nothing was sent to one. Windows desktop window (x64): starts and renders with all text from its strings object. Linux desktop window: not run (WebKitGTK missing in WSL). The messages and their translation support are in `docs/translation.md`. Item 8 (the desktop window) has been run on the bench without a vehicle: stage 1 and parts of stages 2 and 3 are done on user reports (see [desktop-bench-checklist.md](desktop-bench-checklist.md)); stage 4 (a named vehicle) has not run and needs its own written approval. The adapter's firmware was flashed on 2026-12-03 for the failed-search fix; that change is in `opendiag-firmware` pull request 5.

## Decisions needed

Each one blocks the phase named beside it. The stated default applies until the decision is recorded.

| ID | Decision | Default | Blocks |
| --- | --- | --- | --- |
| OD-1 | Licence | **Settled 2026-11-21:** GPL-3.0-only, the same as `opendiag-cli`. `LICENSE` at the repo root, `license` in the workspace manifest. | first public release (done) |
| OD-2 | Android minSdk | **Settled 2026-11-21:** 26, the default. | Phase 11 |
| OD-4 | Desktop GUI framework, and whether it loads J2534 | **Settled 2026-11-21:** the GUI drives only the OpenDIAG adapter, through the OpenDIAG driver built for x64. It does not load third-party drivers. The framework is still open (Phase 12). The i686 WebView2 question no longer applies to the GUI. The firmware x64 patch is not upstream, so until the firmware owner takes it, the GUI uses a local x64 build from a pinned firmware commit, as for OD-11. **Attempt 2026-11-21:** an x86_64 OpenDIAG J2534 driver builds from a scratch copy of `j2534_driver/`, with four changes: the `_WIN64` `#error` guard in `j2534_types.h` is removed, `-march=i686` is dropped, the toolchain check looks for `__x86_64__`, and undecorated `.def` files are added. The firmware repo is unchanged. Compile and link only, not run. The DLLs import only system libraries. An x64 OpenDIAG driver can register in the native registry view, so an x64 GUI can load it. Existing third-party 32-bit drivers are registered under `WOW6432Node`, which an x64 process does not read (AD-11). Evidence: the Tactrix Openport driver source (james-portman/j2534) builds for x64 and registers natively (`extras/j2534_x64.reg`, 04.04). Source only, not run. | Phase 12 |
| OD-5 | J2534 scope | **Settled 2026-11-21:** v05.00 only. The transport does not load the 04.04 library. | none |
| OD-6 | ELM327 capability matrix | **Settled 2026-11-21:** measure three adapters: the OpenDIAG adapter over both its ELM327 front-ends, USB CDC (serial) and BLE, a clone ELM327 v1.5 over classic Bluetooth, and a serial ELM327 v1.3. The OpenDIAG adapter is measured once per transport, so the matrix has four rows for the three devices. Measuring needs hardware authorization for each run. **Progress:** the OpenDIAG USB CDC row is measured (identity and voltage, 2026-11-21) in `docs/elm327-capability-matrix.md`. **Update 2026-11-22:** the OpenDIAG BLE row is parked: the Windows client never gets a link the adapter registers, while the phone app works over BLE. The USB row is the measured OpenDIAG result. **Decided 2026-11-28 (user):** the clone ELM327 v1.5 and the serial v1.3 are parked. Only the OpenDIAG adapter is measured for now, so the matrix is the OpenDIAG USB CDC row, which is already measured. No new hardware run is needed for OD-6. | Phase 9 (OpenDIAG USB only) |
| OD-7 | Android SDK and NDK versions | **Settled 2026-11-21:** latest stable, one version each: compileSdk 37.1, Build-Tools 37.0.0, NDK r30 LTS (30.0.16248370). Pins are in the spine. Confirmed 2026-11-22: `sdkmanager --list` in `docker/android.Dockerfile` shows `platforms;android-37.1`, `build-tools;37.0.0` and `ndk;30.0.16248370` installed. Still open: AGP 9.5 documents API 37 as its maximum while Compose needs 37.1, and the first app build shows whether AGP accepts it. | Phase 11 |
| OD-8 | Kotlin, Gradle, AGP, and Compose versions | **Settled 2026-11-21:** Kotlin 2.4.21, Gradle 9.9.2, AGP 9.5.1, Compose BOM 2026.11.01 (Compose 1.13.0). Compatible per AGP and Compose release notes. Compose 1.12.1 from the earlier spine was stale. | Phase 11 |
| OD-9 | Firmware CAN 50k and 1M, K-Line range | **Settled 2026-11-21:** not a firmware bug. The rates are a deliberate whitelist (50k, 125k, 250k, 500k, 1M, `main/j2534.c:1011-1013`, `main/can_bus.c:493-503`). K-Line 1200 to 15625 is deliberate (`main/kline_codec.h:267,277`). Neither is recorded as an extension in the firmware docs, which is a documentation gap for the firmware owner (review item F5). The profile keeps them declared, with a note that they are firmware extensions beyond SAE 05.00. Not verified without hardware: bit timing at 50k and 1M, and K-Line at 12500 and 15625. | none (review items 1, 2) |
| OD-10 | Five-baud init range, narrower than declared (review item 20) | **Settled 2026-11-19:** five-baud init is refused outside 1128 to 11024 bit/s before any API call. The connect range stays 1200 to 15625 (fast init and plain connect). Tests pin the top boundary. | Phase 3 (done) |
| OD-11 | Where Linux users get `libopendiag.so` (the driver is a runtime dependency, not built here, AD-12) | **Interim 2026-11-21:** the firmware's next release will ship the Linux library. Until then, use a `libopendiag.so` built locally from the pinned firmware commit, passed with `--driver`. Switch to the release asset when it ships. | Phase 8 |
| OD-12 | OpenDIAG firmware route: through the J2534 driver, or the firmware RPC directly | **Settled 2026-11-21:** through the J2534 driver (the default). | Phase 10 |
| OD-13 | ISO 15765 padding error as a frame flag (review item 16) | **Settled 2026-11-21:** `Frame.padding_error` carries the RxStatus bit (0x10). The ISO-TP link refuses a frame with the flag set, with `CoreError::Protocol`, and discards any partial message. K-Line and J1850 ignore it. Host gate passes with 299 tests (simulated only). | Phase 5 (done) |
| OD-15 | Loopback echo: the adapter echoes our own transmissions, so `Frame.echo` can be true | **Settled 2026-11-21:** add echo support, for raw CAN first (`BUS_P_LOOPBACK` through SET_CONFIG, declared as a capability). **Done 2026-11-21, host and loopback only:** `J2534Transport::set_echo(bool)` (default off) sends one SET_CONFIG (ECHO_PHYSICAL_CHANNEL_TX = 1, `j2534.h:127`, `:141`) after connect. Echo is declared for raw CAN only; other buses are refused before any API call. Host gate passes with 309 tests. The firmware peer shows the echo case (`echo == true`). Not run on hardware. | Phase 4 |
| OD-14 | Which hardware actions are authorized, and in what order | **Settled 2026-11-19:** read-only UDS and OBD on a named vehicle and ECU: session control, tester present, read DID, read DTCs (UDS 0x10, 0x3E, 0x22, 0x19; OBD 01, 03, 07, 09, 0A). No mode 04, 06 or KWP reads, no write services, no pin or voltage control, no programming. Order: adapter voltage read, then receive-only listening, then read-only requests. Phase 7 needs a separate approval. | Phases 3 and 4 |

OD-3 is resolved: the transports crate builds for `i686-pc-windows-gnu` in Docker. It has not been run against a
real 32-bit driver.

## Firmware-owner items

These are for the firmware and driver owner, not for this repository to fix. The full text is in
`docs/j2534-review-notes.md`.

- Review 3: driver accepts one or two pins for any protocol (`driver/api.cpp:397`).
- Review 4: two early returns in `PassThruReadMsgs` still drop messages (`driver/api.cpp:667`, `:670`).
- Review 5: legacy FIVE_BAUD destination capacity (`legacy/legacy.cpp:1610`).
- Review 9: commit or remove `j2534_driver/docs/`, and correct the spec draft (item 6 is wrong).
- Review 20: five-baud sync range (`main/kline_codec.c:18-54`).

## Risks

- Most of the twenty review items are still open. Each one cites a line that was checked against the committed code
  on 2026-11-17. None has been checked on hardware.
- The Linux armhf and arm64 libraries are link checks only. They have not been run.
- The spec draft has at least one wrong citation (review item 6). Citing it again would repeat the error.
- Loopback echo is available for raw CAN (`set_echo`, default off, OD-15). It is tested only against the firmware
  fake bus, not on hardware, and not for non-CAN buses.
- Compose has not been verified in this WSL distro.
