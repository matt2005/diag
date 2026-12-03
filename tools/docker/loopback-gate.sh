#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Loopback gate: runs tools/docker/driver-loopback.sh against both peers (mock, then firmware)
# in the opencardev-driver-loopback image and fails if either run fails. Run from a WSL shell.
# Host only and simulated; no adapter is touched. The firmware peer is a fake bus, not hardware.
#
# tools/docker/test.sh does not run these tests (the driver-loopback and cli-loopback features
# are off there). What the two runs cover:
#   mock      transports driver_loopback and link driver_loopback_isotp against the driver's
#             mock_peer.py, which loops frames back. Shows the driver ABI and the ReadMsgs path.
#             Then the CLI's cli_loopback (cli-loopback feature): the mock peer is not identified
#             as OpenDIAG firmware, so voltage, scan and read-did must be refused (D3).
#   firmware  the same three against the firmware J2534 core with the bus faked by the contract
#             library; it is identified, so the CLI commands run. The script also checks the
#             peer's fake bus log for the CAN frames the tests sent.
# Both runs first run transports opendiag_fw_loopback (Phase 10 step 3): the firmware peer is
# identified at wire 3 with the full profile; the mock peer gets the empty set and its raw CAN
# connect is refused. The driver's API trace and the peer log must show no frame queued or sent.
# Neither run shows electrical timing, programming compatibility, or real ECU behaviour.
#
# Inputs:
#   OPENCARDEV_FIRMWARE_DIR  root of an opendiag-firmware checkout (read only), mounted at
#                            /firmware. Default: /mnt/c/Users/matth/install/repos/opendiag/opendiag-firmware
#   OPENCARDEV_J2534_DRIVER  path of libopendiag.so inside the container, under /firmware.
#                            Default: /firmware/j2534_driver/build/linux/release/libopendiag.so
set -euo pipefail

firmware_dir="${OPENCARDEV_FIRMWARE_DIR:-/mnt/c/Users/matth/install/repos/opendiag/opendiag-firmware}"
driver="${OPENCARDEV_J2534_DRIVER:-/firmware/j2534_driver/build/linux/release/libopendiag.so}"
repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
image="opencardev-driver-loopback"
target_volume="opencardev-target-loop"

case "$driver" in
/firmware/*) host_driver="$firmware_dir/${driver#/firmware/}" ;;
*)
    echo "OPENCARDEV_J2534_DRIVER must be a path under /firmware, not '$driver'" >&2
    exit 2
    ;;
esac
if [ ! -f "$host_driver" ]; then
    echo "driver library not found: $host_driver" >&2
    echo "build the x86_64 libopendiag.so (Dockerfile.unix in opendiag-firmware) or set OPENCARDEV_J2534_DRIVER" >&2
    exit 1
fi

docker build --platform linux/amd64 -f "$repo_root/docker/driver-loopback.Dockerfile" \
    -t "$image" "$repo_root"

. "$repo_root/tools/docker/run-checked.sh"

# docker_run_checked returns the peer run's own exit code. The docker CLI status alone is
# not trusted (see run-checked.sh).
run_peer() {
    docker_run_checked --init --platform linux/amd64 \
        -e LANG=C.UTF-8 -e LC_ALL=C.UTF-8 -e TZ=UTC \
        -e OPENCARDEV_J2534_DRIVER="$driver" \
        -e OPENCARDEV_FIRMWARE_DIR=/firmware \
        -e OPENCARDEV_LOOPBACK_PEER="$1" \
        -v "$repo_root:/project" \
        -v "$firmware_dir:/firmware:ro" \
        -v "$target_volume:/project/target" \
        -w /project \
        "$image" bash tools/docker/driver-loopback.sh
}

failed=0
for peer in mock firmware; do
    status=0
    run_peer "$peer" || status=$?
    if [ "$status" -eq 0 ]; then
        echo "loopback gate: $peer peer passed (simulated, exit 0)"
    else
        echo "loopback gate: $peer peer FAILED (simulated, exit $status)" >&2
        failed=1
    fi
done

exit "$failed"
