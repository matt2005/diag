#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds and tests the Android app in Docker: the Rust gate for the Android and J2534
# crates, the UniFFI Kotlin bindings, and the Gradle unit tests, debug APK and release APK. Run it
# from WSL (wsl -d Debian -- bash tools/docker/build-android.sh). Nothing is installed
# on a device and nothing is committed.
#
# Options, each stage on by default:
#   --skip-rust      skip the fmt, clippy and cargo test stage
#   --skip-bindings  skip the .so build and the Kotlin bindings regeneration
#   --skip-gradle    skip the Gradle unit tests and the APKs
set -euo pipefail

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
. "$REPO/tools/docker/run-checked.sh"
RUN_RUST=1
RUN_BINDINGS=1
RUN_GRADLE=1
# The shared build version (GitVersion in CI), if the caller set one; passed by name.
version_env=(-e OPENCARDEV_VERSION -e OPENCARDEV_VERSION_CODE)

for arg in "$@"; do
    case "$arg" in
        --skip-rust) RUN_RUST=0 ;;
        --skip-bindings) RUN_BINDINGS=0 ;;
        --skip-gradle) RUN_GRADLE=0 ;;
        *)
            echo "unknown option: $arg" >&2
            exit 2
            ;;
    esac
done

if [ "$RUN_RUST" = 1 ]; then
    echo "== Rust: fmt, clippy and tests for the Android and J2534 crates"
    docker_run_checked --init --platform linux/amd64 "${version_env[@]}" \
        -e LANG=C.UTF-8 -e LC_ALL=C.UTF-8 \
        -v "$REPO":/project -v opencardev-target-gate:/project/target -w /project \
        --entrypoint bash opencardev-test -c "
            cargo fmt -p opencardev-android -p opencardev-j2534-wire -p opencardev-monitor -- --check &&
            cargo clippy -p opencardev-android -p opencardev-j2534-wire -p opencardev-monitor --all-targets --locked -- -D warnings &&
            cargo test -p opencardev-android -p opencardev-j2534-wire -p opencardev-monitor --locked
        "
fi

if [ "$RUN_BINDINGS" = 1 ]; then
    echo "== Bindings: build the native library for every shipped ABI and regenerate the Kotlin bindings"
    docker_run_checked --init --platform linux/amd64 "${version_env[@]}" \
        -v "$REPO":/project -v opencardev-android-target:/project/target -w /project \
        opencardev-android sh -c "
            command -v uniffi-bindgen >/dev/null || cargo install uniffi --version 0.32.2 --features cli --locked
            cargo ndk -t arm64-v8a -t armeabi-v7a -t x86 -t x86_64 -o android/app/src/main/jniLibs build --locked -p opencardev-android --release &&
            sh android/tools/generate-bindings.sh
        "
    echo "Bindings diff (additions and deletions):"
    git -C "$REPO" diff --numstat -- android/app/src/main/java/uniffi/opencardev_android/opencardev_android.kt || true
fi

if [ "$RUN_GRADLE" = 1 ]; then
    echo "== Gradle: unit tests, debug APK and release APK (not installed)"
    # A shared signing key, so a new APK installs over the last one. OPENCARDEV_KEYSTORE is a
    # host path; the passwords are passed by name so they stay out of the command line.
    signing=()
    if [ -n "${OPENCARDEV_KEYSTORE:-}" ]; then
        if [ ! -f "$OPENCARDEV_KEYSTORE" ]; then
            echo "OPENCARDEV_KEYSTORE is not a file: $OPENCARDEV_KEYSTORE" >&2
            exit 2
        fi
        : "${OPENCARDEV_KEYSTORE_PASSWORD:?OPENCARDEV_KEYSTORE needs OPENCARDEV_KEYSTORE_PASSWORD}"
        : "${OPENCARDEV_KEY_ALIAS:?OPENCARDEV_KEYSTORE needs OPENCARDEV_KEY_ALIAS}"
        export OPENCARDEV_KEY_PASSWORD="${OPENCARDEV_KEY_PASSWORD:-$OPENCARDEV_KEYSTORE_PASSWORD}"
        signing=(-v "$OPENCARDEV_KEYSTORE":/signing/opencardev.jks:ro -e OPENCARDEV_KEYSTORE=/signing/opencardev.jks
                 -e OPENCARDEV_KEYSTORE_PASSWORD -e OPENCARDEV_KEY_ALIAS -e OPENCARDEV_KEY_PASSWORD)
        echo "Signing with the key in $OPENCARDEV_KEYSTORE"
    else
        echo "No OPENCARDEV_KEYSTORE: signing with the debug key of this machine"
    fi
    docker_run_checked --init --platform linux/amd64 "${version_env[@]}" \
        ${signing[@]+"${signing[@]}"} \
        -e LANG=C.UTF-8 -e LC_ALL=C.UTF-8 -e TZ=UTC \
        -v "$REPO":/project -v opencardev-gradle-cache:/root/.gradle \
        -v opencardev-android-keys:/root/.android -w /project/android \
        opencardev-android sh /project/tools/docker/gradle-retry.sh --no-daemon testDebugUnitTest assembleDebug assembleRelease
fi

echo "== Android build finished"
