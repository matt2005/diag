#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Packages one program that build-desktop.sh or build-cli.sh exported for one Rust target into an
# archive in /output: a zip for Windows, a tar.gz for Linux. The archive holds the binary (and the
# WebView2 loader for the desktop on Windows), LICENSE, a README, THIRD-PARTY-NOTICES.txt and
# SHA256SUMS. It is not signed and there is no installer. The archive is reproducible: member
# times come from SOURCE_DATE_EPOCH (default 0), the order is fixed, and the modes are fixed.
# Usage: package.sh <desktop|cli> <rust-target>, run from the repository root after the build.
set -euo pipefail

product=${1:?usage: package.sh <desktop|cli> <rust-target>}
target=${2:?usage: package.sh <desktop|cli> <rust-target>}
output_dir=${OPENCARDEV_OUTPUT_DIR:-/output}
epoch=${SOURCE_DATE_EPOCH:-0}

case $product in
    desktop)
        manifest=desktop/Cargo.toml
        readme=desktop/README-package.txt
        if [[ $target == *windows* ]]; then
            files=(opencardev-desktop.exe WebView2Loader.dll)
            archive_suffix=windows-x64.zip
        else
            files=(opencardev-desktop)
            archive_suffix=linux-x86_64.tar.gz
        fi
        notices=("$target" desktop)
        ;;
    cli)
        manifest=Cargo.toml
        readme=crates/cli/README-package.txt
        if [[ $target == i686-*windows* ]]; then
            files=(opencardev.exe)
            archive_suffix=windows-x86.zip
        elif [[ $target == x86_64-*windows* ]]; then
            files=(opencardev.exe)
            archive_suffix=windows-x64.zip
        elif [[ $target == *windows* ]]; then
            echo "unknown Windows target for the CLI: $target (use i686-pc-windows-gnu or x86_64-pc-windows-gnu)" >&2
            exit 2
        else
            files=(opencardev)
            archive_suffix=linux-x86_64.tar.gz
        fi
        notices=("$target" . opencardev-cli cli)
        ;;
    *)
        echo "unknown product: $product (use desktop or cli)" >&2
        exit 2
        ;;
esac

# GitVersion's version when CI or a release sets it; otherwise the manifest's own.
version=${OPENCARDEV_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$manifest" | head -1)}
archive="opencardev-$product-$version-$archive_suffix"
staging=$(mktemp -d)
trap 'rm -rf "$staging"' EXIT

for file in "${files[@]}"; do
    cp "$output_dir/$target/$file" "$staging/$file"
done
cp LICENSE "$staging/LICENSE"
cp "$readme" "$staging/README.txt"
python3 tools/docker/third_party_notices.py "${notices[@]}" > "$staging/THIRD-PARTY-NOTICES.txt"
(cd "$staging" && sha256sum "${files[@]}" LICENSE README.txt THIRD-PARTY-NOTICES.txt > SHA256SUMS)

python3 - "$staging" "$output_dir/$archive" "$epoch" "${files[@]}" <<'PY'
import os
import sys
import tarfile
import zipfile

staging, archive, epoch, *binaries = sys.argv[1:]
epoch = int(epoch)
names = binaries + ["LICENSE", "README.txt", "THIRD-PARTY-NOTICES.txt", "SHA256SUMS"]
executable = {"opencardev-desktop", "opencardev-desktop.exe", "opencardev", "opencardev.exe"}

if archive.endswith(".zip"):
    stamp = max(epoch, 315532800)  # a zip cannot hold a time before 1980
    gmt = __import__("time").gmtime(stamp)[:6]
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for name in names:
            info = zipfile.ZipInfo(name, gmt)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = (0o755 if name in executable else 0o644) << 16
            with open(os.path.join(staging, name), "rb") as handle:
                zf.writestr(info, handle.read())
else:
    import gzip
    import io
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as tf:
        for name in names:
            info = tarfile.TarInfo(name)
            path = os.path.join(staging, name)
            info.size = os.path.getsize(path)
            info.mtime = epoch
            info.mode = 0o755 if name in executable else 0o644
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            with open(path, "rb") as handle:
                tf.addfile(info, handle)
    with open(archive, "wb") as out:
        with gzip.GzipFile(fileobj=out, mode="wb", mtime=epoch, compresslevel=9) as gz:
            gz.write(raw.getvalue())
PY

(cd "$output_dir" && sha256sum "$archive")
echo "Packaged $output_dir/$archive"
