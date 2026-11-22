# OpenDIAG Android app

A minimal single-activity Compose app (application id `org.opendiag.app`). It shows the title
"OpenDIAG" and a status card reading "No adapter connected" and "The native driver is not wired
yet."

It does not link the Rust core (Phase 11: UniFFI and cargo-ndk come later), and it has no USB,
Bluetooth or driver code. It claims no adapter identity. A debug build only: it has not been run
on a device or an emulator.

Pins: Kotlin 2.4.21, Gradle 9.9.2, AGP 9.5.1, compileSdk 37.1, build-tools 37.0.0, minSdk 26,
Compose BOM 2026.11.01. All are in `gradle/libs.versions.toml` or `app/build.gradle.kts`.

## Build

From the repo root, with the `opencardev-android` image built (`docker/android.Dockerfile`):

```sh
docker run --rm --init --platform linux/amd64 -e LANG=C.UTF-8 -e LC_ALL=C.UTF-8 -e TZ=UTC \
  -v "$PWD":/project -v opencardev-gradle-cache:/root/.gradle -w /project/android \
  opencardev-android ./gradlew --no-daemon assembleDebug
```

On Windows, run this inside WSL (`wsl -d Debian`).

The APK lands at `android/app/build/outputs/apk/debug/app-debug.apk`. It is not committed.
