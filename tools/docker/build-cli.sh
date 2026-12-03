#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds the opencardev CLI for one Rust target and exports it to /output.
# Usage: build-cli.sh <rust-target>, e.g. x86_64-unknown-linux-gnu or
# i686-pc-windows-gnu (the 32-bit target J2534 drivers need, AD-11).
set -euo pipefail

target=${1:?usage: build-cli.sh <rust-target>}
output_dir=${OPENCARDEV_OUTPUT_DIR:-/output}

if [[ ! -d "$output_dir" || ! -w "$output_dir" ]]; then
    echo "Create the output directory first: mkdir -p build/docker" >&2
    exit 1
fi

cargo build --locked --release -p opencardev-cli --target "$target"

binary=opencardev
if [[ $target == *windows* ]]; then
    binary=opencardev.exe
fi
mkdir -p "$output_dir/$target"
cp "target/$target/release/$binary" "$output_dir/$target/$binary"
echo "Exported $output_dir/$target/$binary"
