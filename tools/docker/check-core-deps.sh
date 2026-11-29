#!/usr/bin/env bash
# Enforces AD-1: no platform or UI crate may appear in the dependency graph of
# the platform-free core, which includes the ELM327 framing crate. Fails if one does,
# if the graph comes back empty, or if a named core crate is missing from the graph.
set -euo pipefail

core_names=(opencardev-core opencardev-link opencardev-services opencardev-elm327)
core_packages=()
for name in "${core_names[@]}"; do
    core_packages+=(-p "$name")
done
forbidden='^(serialport|btleplug|nusb|rusb|libloading|winreg|jni|ndk|android|uniffi|tauri|gtk|egui|slint)$'

tree=$(cargo tree --locked "${core_packages[@]}" --edges normal --prefix none --format '{p}')
names=$(awk '{print $1}' <<< "$tree" | sort -u)
if [[ $(wc -l <<< "$names") -lt 3 ]]; then
    echo "Dependency graph looks empty; cargo tree did not resolve the core crates." >&2
    exit 1
fi

# A rename or a dropped workspace member must not turn this check into a vacuous pass.
for name in "${core_names[@]}"; do
    if ! grep -qxF "$name" <<< "$names"; then
        echo "Core crate $name is missing from the dependency graph; the check would not cover it." >&2
        exit 1
    fi
done

violations=$(grep -E "$forbidden" <<< "$names" || true)
if [[ -n "$violations" ]]; then
    echo "AD-1 violation: platform or UI crates in the core graph:" >&2
    echo "$violations" >&2
    exit 1
fi
echo "AD-1 holds: $(wc -l <<< "$names") crates in the core graph, none platform-specific."
