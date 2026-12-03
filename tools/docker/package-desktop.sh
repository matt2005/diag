#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Packages the desktop build that build-desktop.sh exported for one Rust target. The work is done
# by package.sh, which also packages the CLI, so the two cannot differ in what they put in an
# archive. Usage: package-desktop.sh <rust-target>, run from the repository root.
set -euo pipefail

exec bash "$(dirname "$0")/package.sh" desktop "${1:?usage: package-desktop.sh <rust-target>}"
