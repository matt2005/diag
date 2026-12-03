#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Regenerates the checked-in UniFFI Kotlin bindings from the built Android library.
# Run in the android image from the repo root after cargo-ndk has produced the .so.
# uniffi-bindgen 0.32.2 comes from: cargo install uniffi --version 0.32.2 --features cli --locked
# The bindings are ABI-independent, so any one jniLibs ABI works.
set -eu
uniffi-bindgen generate \
  --library android/app/src/main/jniLibs/x86_64/libopencardev_android.so \
  --language kotlin --no-format --out-dir android/app/src/main/java
