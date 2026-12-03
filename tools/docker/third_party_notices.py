#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Lists the crates a desktop build links, with the licence each declares, for the package.

Usage: third_party_notices.py <rust-target> <manifest-dir> [<package> [<label>]]

Reads `cargo metadata --locked` for the target, so only the crates that target resolves are
listed. The SPDX expressions are the ones the crates declare in their manifests; nothing here
reads the source files, so a crate whose manifest and files disagree is not caught. The program's
own crates (opencardev-*) are GPL-3.0-only and are named at the top, not listed as third party.
"""
import json
import subprocess
import sys


def main() -> int:
    target, manifest_dir = sys.argv[1], sys.argv[2]
    # With a package name, only that package's build and normal dependencies are listed (the CLI
    # lives in the root workspace, which holds more than it links). The label names the product.
    only = sys.argv[3] if len(sys.argv) > 3 else None
    label = sys.argv[4] if len(sys.argv) > 4 else "desktop"
    raw = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
        cwd=manifest_dir,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    meta = json.loads(raw)
    nodes = {node["id"]: node for node in meta["resolve"]["nodes"]}
    resolved = set(nodes)
    if only:
        root = next(package["id"] for package in meta["packages"] if package["name"] == only)
        resolved, pending = set(), [root]
        while pending:
            current = pending.pop()
            if current in resolved:
                continue
            resolved.add(current)
            for dep in nodes[current]["deps"]:
                # A dev-only dependency is not linked into the program.
                if any(kind["kind"] != "dev" for kind in dep["dep_kinds"]):
                    pending.append(dep["pkg"])
    ours = []
    others = []
    for package in meta["packages"]:
        if package["id"] not in resolved:
            continue
        if package["name"].startswith("opencardev-"):
            ours.append(package)
        else:
            others.append(package)
    others.sort(key=lambda package: (package["name"], package["version"]))

    print(f"OpenCarDev-Diag {label}: third-party crates for", target)
    print()
    print("OpenCarDev-Diag's own crates are GPL-3.0-only (see LICENSE):")
    for package in sorted(ours, key=lambda package: package["name"]):
        print(f"  {package['name']} {package['version']}")
    print()
    print("Third-party crates, with the licence each one declares in its manifest:")
    missing = 0
    for package in others:
        licence = package.get("license") or "NOT DECLARED"
        if licence == "NOT DECLARED":
            missing += 1
        print(f"  {package['name']} {package['version']}: {licence}")
    print()
    print(f"{len(others)} third-party crates; {missing} without a declared licence.")
    print("MPL-2.0 files stay under MPL-2.0; their source is available from the crates' own")
    print("repositories, named in each crate's manifest.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
