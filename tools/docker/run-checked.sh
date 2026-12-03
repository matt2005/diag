# SPDX-License-Identifier: GPL-3.0-only
# Source this file, then call docker_run_checked with the arguments you would pass to
# `docker run`. It returns the container's own exit code.
#
# The docker CLI in the WSL Debian distro returns 0 for a container that exits non-zero,
# even with --rm (checked 2026-11-29, Docker 26.1.5: a container that exits 5 reports 0).
# A gate script that trusts that status passes a failing run. The status is therefore read
# back from the container after it exits, and the container is removed here, not by --rm.
#
# A container that cannot be inspected after the run is reported as 125 (Docker's own
# "could not run" code), never as success.

docker_run_checked() {
    local name="opencardev-$$-$RANDOM"
    local status
    docker run --name "$name" "$@"
    status="$(docker wait "$name" 2>/dev/null)" || status=125
    docker rm "$name" >/dev/null 2>&1 || true
    return "$status"
}
