# OpenDIAG Android app

A single-activity Compose app (application id `org.opendiag.app`). It shows the Rust core's
`core_version()`, a header that reads "Adapter connected" or "No adapter connected" from USB attach
and detach, and a scan screen. It has USB serial code (`UsbSerialPipe`, `UsbAdapterConnector`, over
usb-serial-for-android) for the OpenDIAG adapter, and sections for Test adapter, Scan over USB, read
data identifier, find ECUs, J2534 read and a read-only terminal. The scan can also run over
hand-written ELM327 text (`RecordedElm327`). Bytes pass through `QueuedBytePipe`, a fixed-capacity
byte queue that counts drops. There is no Bluetooth code. All calls into Rust run on one worker
thread (`ScanWorker`), never the main thread.

The terminal is read-only: it sends only the AT queries ATI, AT@1, ATRV, ATDP and ATDPN and OBD
services 01, 02, 03, 07, 09 and 0A, and refuses anything else. A debug build only. It has run on the
LDPlayer emulator and on a Pixel 8 Pro with the bench adapter and no vehicle; it has not been run
against a vehicle or an ECU (`docs/phase-11-android.md`).

Pins: Kotlin 2.4.21, Gradle 9.9.2, AGP 9.5.1, compileSdk 37.1, build-tools 37.0.0, minSdk 26,
Compose BOM 2026.11.01, JNA 5.12.0 (the minimum the UniFFI 0.32 manual names), JUnit 4.13.2. All are
in `gradle/libs.versions.toml` or `app/build.gradle.kts`.

## Rust library and bindings

`app/src/main/jniLibs/<abi>/*.so` is built by cargo-ndk and is not committed. The UniFFI Kotlin
bindings under `app/src/main/java/uniffi/` are generated from that library and are committed;
`tools/generate-bindings.sh` regenerates them (uniffi-bindgen 0.32.2, library mode).

JVM unit tests load a host build of the same crate: the `buildHostCore` Gradle task runs
`cargo build` for it, so they need `cargo` (the android image has it).

## Build

From the repo root, with the `opencardev-android` image built (`docker/android.Dockerfile`):

```sh
docker run --rm --init --platform linux/amd64 -e LANG=C.UTF-8 -e LC_ALL=C.UTF-8 -e TZ=UTC \
  -v "$PWD":/project -v opencardev-gradle-cache:/root/.gradle -w /project/android \
  opencardev-android ./gradlew --no-daemon assembleDebug testDebugUnitTest
```

On Windows, run this inside WSL (`wsl -d Debian`).

The APK lands at `android/app/build/outputs/apk/debug/app-debug.apk`. It is not committed.

The one Compose UI test file, `ScanScreenTest.kt`, is under `androidTest` and needs a device or
emulator (or Robolectric, which is not a dependency here); `testDebugUnitTest` does not run it. The
screen's data mapping is covered by JVM tests.
