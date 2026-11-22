#!/usr/bin/env bash
# Enforces AD-1: no platform or UI crate may appear in the dependency graph of
# the platform-free core. Fails if one does, or if the graph comes back empty.
set -euo pipefail

core_packages=(-p opencardev-core -p opencardev-link -p opencardev-services)
forbidden='^(serialport|btleplug|nusb|rusb|libloading|winreg|jni|ndk|android|uniffi|tauri|gtk|egui|slint)$'

tree=$(cargo tree --locked "${core_packages[@]}" --edges normal --prefix none --format '{p}')
names=$(awk '{print $1}' <<< "$tree" | sort -u)
if [[ $(wc -l <<< "$names") -lt 3 ]]; then
    echo "Dependency graph looks empty; cargo tree did not resolve the core crates." >&2
    exit 1
fi

violations=$(grep -E "$forbidden" <<< "$names" || true)
if [[ -n "$violations" ]]; then
    echo "AD-1 violation: platform or UI crates in the core graph:" >&2
    echo "$violations" >&2
    exit 1
fi
echo "AD-1 holds: $(wc -l <<< "$names") crates in the core graph, none platform-specific."
