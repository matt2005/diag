#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds the Tauri desktop shell (desktop/, its own workspace and Cargo.lock) for one Rust target
# and exports it to /output. On the Linux target it also runs the shell's format check, clippy and
# tests first. Nothing is run on a desktop: this proves the shell compiles and links against
# opencardev-gui, and that its allowlist tests pass.
# Usage: build-desktop.sh <rust-target>, e.g. x86_64-unknown-linux-gnu or x86_64-pc-windows-gnu.
set -euo pipefail

target=${1:?usage: build-desktop.sh <rust-target>}
output_dir=${OPENCARDEV_OUTPUT_DIR:-/output}
# Set OPENCARDEV_UNLOCKED=1 only to create or refresh desktop/Cargo.lock on purpose.
locked=--locked
if [[ ${OPENCARDEV_UNLOCKED:-} == 1 ]]; then
    locked=
fi

if [[ ! -d "$output_dir" || ! -w "$output_dir" ]]; then
    echo "Create the output directory first: mkdir -p build/docker" >&2
    exit 1
fi

cd desktop
# The window's own version (the Windows file properties) follows the shared build version; without
# it Tauri uses the version in desktop/Cargo.toml.
if [[ -n ${OPENCARDEV_VERSION:-} ]]; then
    export TAURI_CONFIG="{\"version\":\"$OPENCARDEV_VERSION\"}"
fi
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/project/target-desktop}

if [[ $target == x86_64-unknown-linux-gnu ]]; then
    cargo fmt --check
    cargo clippy $locked --all-targets -- -D warnings
    cargo test $locked
fi

cargo build $locked --release --target "$target"

binary=opencardev-desktop
if [[ $target == *windows* ]]; then
    binary=opencardev-desktop.exe
fi
mkdir -p "$output_dir/$target"
cp "$CARGO_TARGET_DIR/$target/release/$binary" "$output_dir/$target/$binary"
echo "Exported $output_dir/$target/$binary"

# The gnu Windows build loads WebView2Loader.dll at start-up, so the exe does not run without it
# beside it. The build script of webview2-com-sys leaves it in the release directory.
if [[ $target == *windows* ]]; then
    cp "$CARGO_TARGET_DIR/$target/release/WebView2Loader.dll" "$output_dir/$target/WebView2Loader.dll"
    echo "Exported $output_dir/$target/WebView2Loader.dll"
fi
