#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Formatting, lint, and host tests for the whole workspace. Runs inside the
# rust service of compose.yaml; warnings are errors so lint debt cannot build up.
set -euo pipefail

cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
