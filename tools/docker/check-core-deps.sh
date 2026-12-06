#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Enforces AD-1: no platform or UI crate may appear in the dependency graph of
# the platform-free core, which includes the ELM327 framing crate. Fails if one does,
# if the graph comes back empty, or if a named core crate is missing from the graph.
set -euo pipefail

core_names=(opencardev-core opencardev-link opencardev-services opencardev-elm327 opencardev-present opencardev-monitor)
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

# The GUI backend is a leaf in both directions. It may not pull in a UI toolkit or a webview
# (the Tauri shell lives outside this workspace), and no other crate may depend on it, so
# the core and the CLI can never reach the GUI through a dependency.
gui_forbidden='^(tauri|tauri-.*|wry|tao|webview2-com|gtk|gtk-.*|gtk4|webkit2gtk.*|egui|eframe|slint|jni|ndk|android|uniffi)$'
gui_names=$(cargo tree --locked -p opencardev-gui --edges normal --prefix none --format '{p}' | awk '{print $1}' | sort -u)
if ! grep -qxF opencardev-gui <<< "$gui_names"; then
    echo "opencardev-gui is missing from the workspace; the leaf check would be vacuous." >&2
    exit 1
fi
gui_violations=$(grep -E "$gui_forbidden" <<< "$gui_names" || true)
if [[ -n "$gui_violations" ]]; then
    echo "Leaf violation: UI or platform crates in the opencardev-gui graph:" >&2
    echo "$gui_violations" >&2
    exit 1
fi
dependents=$(cargo tree --locked -i opencardev-gui --edges normal --prefix none --format '{p}' | awk '{print $1}' | sort -u | grep -vxF opencardev-gui || true)
if [[ -n "$dependents" ]]; then
    echo "Leaf violation: these crates depend on opencardev-gui:" >&2
    echo "$dependents" >&2
    exit 1
fi
echo "opencardev-gui is a leaf: $(wc -l <<< "$gui_names") crates in its graph, none a UI toolkit, nothing depends on it."
