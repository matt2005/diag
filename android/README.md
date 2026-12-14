# OpenCarDev-Diag Android app

A single-activity Compose app (application id `org.opendiag.app`). It shows the Rust core's
`core_version()`, a header that reads "Adapter connected" or "No adapter connected" from USB attach
and detach, and a scan screen. It has USB serial code (`UsbSerialPipe`, `UsbAdapterConnector`, over
usb-serial-for-android) for the OpenDIAG adapter, and sections for Test adapter, Scan over USB, read
data identifier, find ECUs, trouble codes (read-only, modes 03, 07 and 0A), current data (read-only, mode 01,
the same request as the Adapter screen's scan and the desktop's Current data), J2534 read, CAN monitor and a
read-only terminal. The scan can also run over
hand-written ELM327 text (`RecordedElm327`). Bytes pass through `QueuedBytePipe`, a fixed-capacity
byte queue that counts drops. There is no Bluetooth code. All calls into Rust run on one worker
thread (`ScanWorker`), never the main thread.

The terminal is read-only: it sends only the AT queries ATI, AT@1, ATRV, ATDP and ATDPN and OBD
services 01, 02, 03, 07, 09 and 0A, and refuses anything else. CI builds a debug and a release APK. It has run on the
LDPlayer emulator and on a Pixel 8 Pro with the bench adapter, and on one vehicle (2026-12-08 and 2026-12-09, read-only
requests, under OD-14 approval given in chat; `docs/phase-11-android.md` and Phase 14 of the plan).

Pins: Kotlin 2.4.21, Gradle 9.9.2, AGP 9.5.1, compileSdk 37.1, build-tools 37.0.0, minSdk 26,
Compose BOM 2026.11.01, JNA 5.12.0 (the minimum the UniFFI 0.32 manual names), JUnit 4.13.2. All are
in `gradle/libs.versions.toml` or `app/build.gradle.kts`.

## Rust library and bindings

`app/src/main/jniLibs/<abi>/*.so` is built by cargo-ndk and is not committed. The UniFFI Kotlin
bindings under `app/src/main/java/uniffi/` are generated from that library and are committed;
`tools/generate-bindings.sh` regenerates them (uniffi-bindgen 0.32.2, library mode).

JVM unit tests load a host build of the same crate: the `buildHostCore` Gradle task runs
`cargo build` for it, so they need `cargo` (the android image has it).

## What the Kotlin does not do

The app renders state and forwards taps. Parsing, validation, wording and decoding live in Rust
(`crates/present`, exported through `crates/ffi` and `crates/android`), so the CLI and the app
show the same text for the same input:

- failure sentences (`describeFailure`) and the "no codes" and per-ECU DTC lines;
- the ID, DID, timeout and ECU-pair fields (`parseCanId11bit`, `parseDid`, `parseTimeoutMs`,
  `parseEcuPairs11bit`; a rejected field shows Rust's error text) and the confirmation dialog
  sentences (`describeReadDid`, `describeFindEcus`, `describeJ2534Read`);
- the supported-PID bitmap and the PID decoders (`supportedPidNumbers`, `decodePid`);
- the CAN monitor: its form checks and confirmation sentence (`parseMonitorSettings`, `describeMonitor`)
  and every screen and log line of a capture (`canMonitor` hands them to Kotlin, which only shows the
  newest 500 and writes the log file);
- the Find ECUs result (`describeEcuAnswer`, `describeFindSummary`: answered, refused with its
  code, malformed, silent, or not checked), the DID card, J2534 lines, scan card text and the
  adapter-test lines (`describeAdapterInfo`).

The app's own words (buttons, headings, notices) are in `app/src/main/res/values/strings.xml`, with
`values-en-rGB/strings.xml` for the few whose British spelling differs; a JVM test fails on a string
literal in a Compose text call, and another fails when an en-GB entry has no original or a new string
uses an American spelling with no en-GB entry. Every call that words a failure passes
`appLocaleTag()` (the phone's language) to Rust, which words it in that locale
(`docs/translation.md`); regenerate the bindings after changing such a signature.

What stays in Kotlin is platform glue: the USB permission flow, the Compose layout, and
`QueuedBytePipe`, the thread-safe byte queue between the USB callbacks and Rust. The JVM tests for
the moved logic now run in Rust (`cargo test -p opencardev-present`).

## Build

From the repo root, with the `opencardev-android` image built (`docker/android.Dockerfile`):

```sh
docker run --rm --init --platform linux/amd64 -e LANG=C.UTF-8 -e LC_ALL=C.UTF-8 -e TZ=UTC \
  -v "$PWD":/project -v opencardev-gradle-cache:/root/.gradle -w /project/android \
  opencardev-android sh ./gradlew --no-daemon assembleDebug testDebugUnitTest
```

On Windows, run this inside WSL (`wsl -d Debian`).

The APK lands at `android/app/build/outputs/apk/debug/app-debug.apk`. It is not committed. `assembleRelease` builds
`android/app/build/outputs/apk/release/app-release.apk`, not minified and signed like the debug one; CI builds both.

The Compose UI tests, `ScanScreenTest.kt` and `DtcSectionTest.kt`, are under `androidTest` and need
a device or emulator (or Robolectric, which is not a dependency here); `testDebugUnitTest` does not
run them. Build the test APK with `./gradlew assembleDebugAndroidTest`, install it with `adb`, and
run `am instrument`. Both passed on the LDPlayer emulator and a Pixel 8 Pro on 2026-12-02, over
canned results with no adapter. The screens' data mapping is covered by JVM tests.
