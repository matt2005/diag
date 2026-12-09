# Phase 11: Android app plan

Plan written 2026-11-22; status corrected 2026-11-30. Sections 2 and 5 carry the status of what is built.

Current state (2026-12-02): milestones 1 to 5 are done on the host or the emulator. Milestone 5 now includes a read-only DTC screen (modes 03, 07, 0A, with a confirm dialog and no mode 04); its JVM tests pass in the Android gate, and its 3 Compose tests (`DtcSectionTest`) passed on the LDPlayer 14 emulator and on the Pixel 8 Pro (arm64-v8a, over wireless adb) on 2026-12-02 (the whole androidTest set, 6 tests, `OK` on each). The phone run used canned results and no adapter. The ELM327 link now resynchronises after a timeout or lost bytes (a bare CR, wait for `>`), as the desktop transport does, so a late reply is not taken as the next answer. Both are simulated or emulator evidence only. Milestone 6 is built and checked on the bench with no vehicle; its check on a named vehicle has not been run, and no ECU reply has been recorded. The terminal is read-only (commit 744afc8): it sends only the AT queries ATI, AT@1, ATRV, ATDP and ATDPN, and OBD services 01, 02, 03, 07, 09 and 0A. Phase 11 change (committed in 8f0f23c and 391b0fb): the adapter initialise step sends ATE0, ATH1, ATS1, ATAR and ATSH7DF, so it resets the addressing; it keeps the protocol on AUTO and verifies the protocol the adapter found with ATDPN. The Android gate passes on simulated evidence only; nothing has run on a device or an adapter since these changes. Pins are in the architecture spine (Stack section) and in OD-2, OD-7 and OD-8 of `docs/plan-opencardev-diag.md`.

## 1. Goal and scope

The app reads a vehicle over an ELM327-class adapter from a phone and shows the result. Its first useful function is a read-only OBD scan: connect, read supported PIDs, read current data (mode 01), read stored, pending and permanent DTCs (modes 03, 07, 0A), and read the VIN (mode 09).

Out of scope:

- J2534. It is a desktop driver model and does not apply on Android.
- Any vehicle write, DTC clearing (mode 04), UDS write services, pin or voltage control, and programming (OD-14 and the workspace safety rules).
- Preflight and `Authorized<T>` screens, since no write-class service exists.
- Any vehicle coverage claim. The app reports what an ECU answered and infers no identity from labels.

## 2. What already exists

- `android/`: one Compose activity, `org.opendiag.app`, with the core version, a live adapter header, the scan screen, and sections for read data identifier, find ECUs, J2534 read and the read-only terminal. Pins: Kotlin 2.4.21, Gradle 9.9.2, AGP 9.5.1, Compose BOM 2026.11.01, compileSdk 37.1, build-tools 37.0.0, minSdk 26, targetSdk 37. A debug APK builds in Docker. It has run on the LDPlayer emulator and on a Pixel 8 Pro (see section 5). The manifest declares no permissions, only an optional `usb.host` feature.
- `docker/android.Dockerfile`: JDK 17, SDK platform 37.1, build-tools 37.0.0, NDK 30.0.16248370, the four Rust Android targets, cargo-ndk 4.1.2. The cargo-ndk build has run in it (milestone 1).
- `crates/ffi/src/lib.rs`: exports `core_version()`, the mirrored error types (`FfiError`, `TransportReason`, `RefusalReason`), and `functional_current_data`, which reads one PID from every responding ECU and returns one record per ECU. `functional_current_data` is a plain Rust function, not a UniFFI export: UniFFI cannot export the `&mut dyn` link it takes, so no handle or transport interface exists yet. Five tests, scripted only.
- `crates/services/src/obd.rs`: supported PIDs, `current_data`, `functional_current_data` (mode 01 to the functional address, one `EcuReply` per answering ECU 0x7E8 to 0x7EF), DTC reads (including `functional_stored_dtcs`, `functional_pending_dtcs` and `functional_permanent_dtcs`, one `EcuDtcs` per ECU), `vin`, and PID decoders. Tested on the host with simulated links. The DTC reads are reachable from Kotlin through `elm327_read_dtcs`; the rest are not.
- `crates/transports/src/` holds only `j2534`. There is no ELM327 transport. Phase 9 is not started and waits on OD-6; only the OpenDIAG USB CDC row of the capability matrix is measured.

Wired since this section was written: `crates/android` is built by cargo-ndk, the Kotlin bindings are generated and committed, and a byte path runs from the USB pipe to the core (milestones 1 to 6 below).

## 3. The Rust-to-Kotlin boundary

Tools: UniFFI 0.32.0 (locked 0.32.2), cargo-ndk 4.1.2, NDK r30, targets `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`, `i686-linux-android`. Kotlin bindings come from the built library through `uniffi-bindgen` library mode.

Per AD-3, Kotlin connects, disconnects, writes, and pushes received bytes into a bounded queue. Rust pulls with a timeout and owns timing, retries and framing. The boundary needs a UniFFI foreign trait (callback interface) for the Kotlin byte pipe, plus exported scan functions returning plain records.

Crate placement. The Windows i686 build covers `opencardev-cli` and `opencardev-transports` (`tools/docker/build-cli.sh`); `opencardev-ffi` is not in it today, but it is a `cdylib` and `staticlib` that `--workspace` commands also build. I have not checked whether the i686 build survives if ffi grows a callback trait and scan surface.

Proposal: keep `opencardev-ffi` for shared types and errors, and add `crates/android` (`cdylib`, depends on core, link, services and ffi) for the byte-pipe trait, ELM327 handling and scan functions. cargo-ndk builds only that crate, so the i686 and CLI builds never see it. This adds a workspace member, so it is OD-A5 below. AD-1 still holds: no Android crate enters core, link or services (`check-core-deps.sh`).

An ELM327 transport must exist before any scan works. Whether it starts in `opencardev-transports` (Phase 9) or in the Android crate is part of OD-A5.

Threading (recommendation, open as OD-A7). Kotlin calls Rust from one dedicated worker thread, never the main thread. Rust's pull blocks for at most its timeout, so the worker can stop cleanly. The byte queue belongs to the Kotlin transport, has a fixed capacity, and counts what it drops. A dropped run of bytes is reported to Rust as a `Transport` error, not discarded silently, so a scan cannot read a partial reply as complete. No UniFFI call is made from the UI thread.

## 4. Transports on Android

Only ELM327-class adapters are in scope. The OpenDIAG adapter offers an ELM327 front-end over USB CDC and BLE.

BLE GATT:

- Runtime permissions `BLUETOOTH_SCAN` and `BLUETOOTH_CONNECT` (API 31 and up). On API 26 to 30: `BLUETOOTH`, `BLUETOOTH_ADMIN`, and `ACCESS_FINE_LOCATION` for scanning.
- Work: scan, connect GATT, discover the service, enable notifications, negotiate MTU, write, and reassemble ELM327 lines split across notifications.
- GATT layout, from the firmware (`opendiag-firmware`, `main/ble_uart.c`). Not verified against a live adapter:
  - Service: Nordic UART `6E400001-B5A3-F393-E0A9-E50E24DCCA9E`.
  - Write `6E400002`: write and write-without-response, encryption required.
  - Notify `6E400003`: read and notify, encryption required.
  - Control `6E400004`: write and notify, encryption required.
- The characteristics require encryption, so the phone must bond before any read or write. The adapter advertises with an accept list, so an unbonded phone may not be seen.
- The only live BLE evidence is OD-6: a Windows client never got a link the adapter registered, while the phone app works. The Android bonding path is not verified.

USB serial (host API):

- `android.hardware.usb.host` feature, a per-device `UsbManager` permission request, and a device filter for vendor and product IDs.
- The OpenDIAG adapter appears as USB CDC (ACM). Android has no bundled serial driver, so a library (for example usb-serial-for-android) or raw bulk endpoints is needed. That is a dependency decision (OD-A6).
- Needs a phone with USB OTG and a cable. No phone, cable or adapter pairing is verified.

Classic Bluetooth SPP (clone ELM327 v1.5) is deferred past these milestones.

No Android transport has run against any hardware. A run against an adapter or vehicle needs explicit authorization, and only read-only requests are in scope.

## 5. Milestones

Each exit condition can be checked without the next milestone.

1. Boundary builds. cargo-ndk builds the Android crate for all four targets in the android image. Check: four `.so` files exist, exit 0. No device.
   Status: built, build-only evidence. `crates/android` (`opencardev-android`) builds with cargo-ndk 4.1.2 in the android image for all four ABIs; `libopencardev_android.so` exists under `android/app/src/main/jniLibs/<abi>/` (not committed, ignored by `android/.gitignore`). No device or emulator has loaded it.
2. Bindings generated. `uniffi-bindgen` produces Kotlin from the library. Check: it compiles under `assembleDebug`.
   Status: built, build-only evidence. uniffi-bindgen 0.32.2 (library mode, run in the android image) generated Kotlin into `android/app/src/main/java/uniffi/`, which is tracked; `android/tools/generate-bindings.sh` regenerates it. `assembleDebug` compiles with it.
3. One call through the app. The APK packages the libraries and the activity shows `core_version()`. Check: on an x86_64 emulator or a device, the screen shows `0.1.0`. This is the first run of the app anywhere.
   Status: build-level only. `MainActivity` calls `core_version()` on the scan worker thread and shows it. The debug APK packages `libopencardev_android.so` and `libopencardev_ffi.so` for arm64-v8a, armeabi-v7a, x86 and x86_64. On 2026-11-22 the APK was installed on the local LDPlayer 14 emulator (`ldconsole installapp`, then `runapp`), and the screen showed `Core version: 0.1.0`. Evidence: emulator only, not a physical device. The screen also ran the simulated scan (hand-written ELM327 text, no adapter); the run returned two ECUs (0x7E8, 0x7E9). The tap that started the scan was not independently confirmed; the same output appeared before and after the tap.
4. Transport boundary, simulated. The callback trait exists; a Kotlin fake pipe feeds recorded ELM327 text to Rust and a scan returns a PID list. Check: a JVM unit test passes. Simulated evidence only.
   Status: Rust half only, simulated evidence. The `BytePipe` callback trait, the ELM327 framing and `elm327_current_data` exist in `crates/android`, with Rust tests over a scripted pipe carrying hand-written ELM327 text. The Kotlin fake pipe and its JVM test do not exist yet.
   Kotlin half: `QueuedBytePipe` (fixed capacity in bytes, counts drops, `takeDroppedBytes` reports them) is fed by an injected `ByteSource`; Rust calls run on one `ScanWorker` thread. 17 JVM tests passed in the android image at the time (more exist now) (`testDebugUnitTest`), including hand-written ELM327 text through the pipe into `elm327_current_data` returning the PID list, loaded from a host build of the library. Simulated evidence only; the pipe is not wired to any adapter.
5. Scan screen over the fake. PIDs, values and DTCs are listed, and each `FfiError` variant is shown by variant, not message text. Check: a Compose test passes. Overall status (2026-12-02): PIDs, values, per-ECU results and DTCs are listed (DTCs from `DtcSection`, over `elm327_read_dtcs`); no VIN export exists in `crates/android`. androidTests: `ScanScreenTest.kt` and `DtcSectionTest.kt`; both passed on the LDPlayer 14 emulator and on the Pixel 8 Pro on 2026-12-02 (6 tests each). Emulator and real-device evidence, canned results, no adapter.
   Status: screen built over the simulated pipe; the Compose test is not done. The screen lists supported PIDs, decoded values and per-ECU results, and shows each `FfiError` variant by variant. A Compose UI test needs a device or emulator (or Robolectric, not a dependency), so none was added; JVM tests cover the mapping instead. Simulated evidence only.
   Status (Compose test): `android/app/src/androidTest/.../ScanScreenTest.kt` (3 tests) passed on 2026-11-22 on the LDPlayer 14 emulator, `OK (3 tests)`: core version text, the simulated scan showing the ECU 0x7E8 card with `Supported PIDs` and `PID 05 Coolant temperature`, and the simulated-scan label. Emulator evidence only, not a physical device; it runs over the simulated pipe, not an adapter. On 2026-12-02 the whole androidTest set (`ScanScreenTest` and the 3 `DtcSectionTest` tests, 6 in all) passed again on the emulator and on the Pixel 8 Pro, `OK (6 tests)` on each, with no adapter attached.
6. USB serial, read-only. Real permission flow and a CDC pipe. Overall status (2026-11-30): built and checked on the bench without a vehicle; the named-vehicle check below has not been run and no ECU reply is recorded, so the exit condition was not met on that date (corrected 2026-12-09: the app has since run on a vehicle, read-only, under OD-14 approval given in chat: Find ECUs, modes 03 and 07, Read DID and the CAN monitor; see Phase 14 of `plan-opencardev-diag.md`). Check, with authorization: identity and supported-PID read from the OpenDIAG adapter on a named vehicle, recorded in the capability matrix.
   Moved (2026-12-02): the check on a named vehicle, with the DTC read and the ELM327 resync, is in Phase 14 of `docs/plan-opencardev-diag.md`. Milestones 1 to 5 are closed.
   Status: dependency added, build-only. `usb-serial-for-android` 3.11.0 (released 2026-07-18; 3.12.0 from 2026-11-10 is under two weeks old) is pinned in `android/gradle/libs.versions.toml` and wired into `app/build.gradle.kts`, resolved from JitPack. No USB code yet; no device touched.
   Status (code): code written, build-only, not run on a phone. `UsbSerialPipe`, a permission and detach connector, and a "Scan over USB" button (read-only: ATE0, ATH1, ATS1 and mode 01 only) exist, with JVM tests over fake ports. Adapter IDs 0x1209:0xD1A6 come from `opendiag-firmware/main/usb_cdc.c` lines 53-54 (read from source, not seen enumerating). It opens the first CDC port only (115200 8N1 and DTR, conventional: the firmware ignores line coding). No device, adapter or vehicle touched.
   Status (USB on the Pixel 8 Pro, 2026-11-22, bench adapter, no vehicle): permission granted and the port opens. DTR alone gets no reply: the firmware counts the port as open only while DTR and RTS are both set (`opendiag-firmware` `main/usb_cdc.c` lines 139-140), so the app now sets both. With that, the adapter answered `SEARCHING...` then `?`; the parser rejected `?` as "not a header line", so Rust now reports adapter error text as an adapter error. A read-only "Test adapter" button (ATI, AT@1, ATDP, ATDPN, ATRV) was added to check the adapter alone, separate from the bus. Evidence: real adapter on a bench; not yet run on the phone after these changes.
   Status (16 KB page size, 2026-11-22): the debug APK shows the Android 16 KB compatibility warning on the Pixel 8 Pro. Measured with readelf: `libopencardev_ffi.so` passed after `.cargo/config.toml` set `max-page-size=16384` and `separate-code`, but `libopencardev_android.so` did not (corrected 2026-12-09: a program-header dump of the 0.1.7 and 0.1.8 CI APKs and a local build showed its `PT_GNU_RELRO` ending at `0xd5000`, a 4 KB multiple, because LLD rounds the end of RELRO to `common-page-size`, which defaults to 4 KB; `libopencardev_ffi.so` had only passed because its RELRO happened to be `0x4000` long). Adding `-z common-page-size=16384` fixed it: in the local APK built 2026-12-08 every `libopencardev_android.so` and `libopencardev_ffi.so`, in all four ABIs, ends RELRO on a 16 KB boundary (arm64-v8a `0xe0000` and `0x8c000`). `libjnidispatch.so` (JNA 5.12.0, and every JNA release through 5.19.1) and `libandroidx.graphics.path.so` (1.1.0) still fail the RELRO check. The UniFFI Kotlin bindings need JNA, so JNA cannot be dropped. Decision (user, 2026-11-22): accept the warning during development. Before any release, choose between a JNA build with 16 KB link flags and upstream fixes for JNA and AndroidX; AndroidX blocks a clean release either way. Evidence: build and readelf only; the app runs under the warning.
   Status (adapter on the Pixel 8 Pro, 2026-11-22, bench, no vehicle): the "Test adapter" button (read-only: ATI, AT@1, ATDP, ATDPN, ATRV) returned version `ELM327 v2.3`, device `Maximus64 OpenDiag (v1.0.4-36-g2be0495-dirty)`, protocol `AUTO` (number `0`), and battery `0.3V`. The 0.3 V reading is not explained yet; the bench supply is unconfirmed. "Scan over USB" (mode 01 only) ended with `Adapter error: code 0: ?`: the adapter answered `SEARCHING...` then `?`, so the adapter is responding and the `?` is most likely the bus finding no ECU. Not yet confirmed. The `code 0` label is a known display issue; the ELM327 has no numeric codes. Evidence: real adapter on a bench, no vehicle, no ECU identified.
   Status (fixes on the Pixel 8 Pro, 2026-11-22, bench): after a fresh install, approving the USB prompt now lets Scan over USB reach the adapter without a restart. The receiver had dropped the permission result when the broadcast carried no device extra, so the scan waited on "Scanning...". The header is live from USB attach and detach: "Adapter connected" when the adapter is plugged in, "No adapter connected" when it is not. The version appears after a Test adapter reply, and is cleared on unplug. Verified by plugging and unplugging the adapter on the Pixel. A "?" from the adapter now shows as `Adapter error: ?`. Evidence: real adapter on a bench, no vehicle.
7. BLE, read-only. The same scan over GATT, evidence recorded. Order of 6 and 7 follows OD-A1.

## 6. Test strategy

In the Docker image (linux/amd64, no device):

- The existing `tools/docker/test.sh` gate (fmt, clippy, 381 tests after the FFI change on 2026-11-22; 726 since 23d259a).
- The cargo-ndk build and a check that the APK contains the four ABIs.
- Gradle `assembleDebug` and JVM unit tests with fake pipes.

Needs an emulator or device (not covered by the image as written): milestone 3 on screen, permission dialogs, Compose instrumented tests, and all USB and BLE behaviour. Whether an x86_64 emulator can run with KVM in this WSL setup is unchecked.

Every report labels evidence as simulated (fake pipe, recorded text), emulator, real device without a vehicle, or real adapter on a vehicle. Host tests do not show Bluetooth or USB timing. After any change to `crates/ffi` or the workspace manifest, rerun the Windows i686 build and the loopback gates.

## 7. Open decisions for the user

Decided by the user on 2026-11-22 unless marked open.

- OD-A1, transport first. **Decided: USB serial with the OpenDIAG adapter.** BLE second. Milestone 6 is next, and milestone 7 follows it.
- OD-A2, cloud or OBD Vault feature. **Decided: none.** The app stays local, with no account and no network permission.
- OD-A3, minSdk and targetSdk. minSdk 26 is settled (OD-2). **Decided: targetSdk 37 is approved for development.** The release value is still open until Play's target-API requirement is checked, which has not been done.
- OD-A4, test devices. **Decided: LDPlayer, installed locally, as the emulator.** It can run milestone 3 (the screen shows `0.1.0`) and the simulated checks. It is not a substitute for milestones 6 and 7. A Windows emulator does not normally pass a real USB or Bluetooth adapter through to the guest, so the USB and BLE checks still need a real phone with USB OTG and BLE, which has not been chosen. This passthrough is expected, not verified on this machine.
- OD-A5, crate placement. **Decided: a new `crates/android` crate**, with the ELM327 framing in it. This is what was built.
- OD-A6, USB serial library, and acceptance of a third-party dependency. **Decided: usb-serial-for-android, a third-party dependency, accepted.** It is added to the Gradle build (3.11.0, milestone 6).
- OD-A7, threading and queue ownership. **Decided: as recommended.** One dedicated worker thread, a fixed-capacity queue owned by the Kotlin transport, and drops reported to Rust as `Transport` errors. This is what was built.

Decided by the user on 2026-11-30 (Phase 11 review, see `plans/2026-11-29-phase-11-review.md`):

- Terminal (C1, H1). **Decided: a read-only allow-list.** Committed in `744afc8`.
- H3, clearing DTR and RTS on close. **Decided: yes,** before the next J2534 bench run.
- H4, the milestone claim and the stale docs. **Decided: update the docs.** This file, `android-bench-checklist.md` and `android/README.md` are corrected to the present state.
- M7 with H2, what `initialise` sends. **Decided: match the desktop.** Addressing is set with `ATAR` and `ATSH7DF`. The protocol stays on AUTO and is verified with `ATDPN`. An earlier version sent `ATSP6` (committed in `1e26f5c`); it was replaced in `8f0f23c`, because it stores a setting and differs from Phase 9 D4.
- Which items block Phase 11 closing. **Open.** Not yet ruled on.

## 8. Risks and what is not verified

- AGP 9.5.1 documents API 37 as its maximum while the project uses compileSdk 37.1. It built; it has not run on a device, and later changes could break the pairing.
- Google Play policy for diagnostic apps and Bluetooth or USB permissions: not checked. Do not assume the app can be listed.
- The NDK build is set up for linux/amd64 only. The cargo-ndk build has run on linux/amd64; an ARM host is untested.
- BLE behaviour varies by phone and adapter (MTU, write type, notification chunking). None of it is verified.
- The functional OBD read is tested on a simulated bus only. It does not handle response pending (`7F 01 78`).
- The library must match its generated bindings. `core_version()` exists for that check; the activity shows it, but nothing compares it with the bindings.
- The app has no vehicle write path and none is planned in this phase. The terminal is read-only (744afc8): a fixed allow-list of AT queries and OBD services, everything else refused before anything is written. The adapter initialise step sends ATE0, ATH1, ATS1, ATAR and ATSH7DF. These change the adapter's echo, headers, spacing and addressing, and are not vehicle writes. The protocol stays on AUTO, as on the desktop transport (Phase 9 D4). The app then reads the protocol the adapter found with ATDPN and refuses anything other than 6 (ISO 15765-4 CAN 11-bit 500 kbit/s) or A6, so a vehicle on another protocol is refused rather than read. The protocol is not set with ATSP or ATTP, because either would store a setting or force a protocol.
