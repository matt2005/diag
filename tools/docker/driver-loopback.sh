#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Phase 2, 5, 8 and 10: runs the transport, the ISO-TP link and the CLI against the real Linux J2534
# driver and a loopback peer. Host only; no adapter is touched.
#
# Inputs:
#   OPENCARDEV_J2534_DRIVER   path to the x86_64 libopendiag.so (from Dockerfile.unix)
#   OPENCARDEV_FIRMWARE_DIR   root of an opendiag-firmware checkout (read only)
#   OPENCARDEV_LOOPBACK_PEER  "mock" (default): the driver's mock_peer.py, which loops
#                             frames back. "firmware": the firmware J2534 core built from
#                             test/host, with the bus faked by the contract library.
#
# The driver config and the peer's TCP port are created per run, so two runs on one
# machine do not share an endpoint lease.
set -euo pipefail

: "${OPENCARDEV_J2534_DRIVER:?set OPENCARDEV_J2534_DRIVER to libopendiag.so}"
: "${OPENCARDEV_FIRMWARE_DIR:?set OPENCARDEV_FIRMWARE_DIR to an opendiag-firmware checkout}"
peer_kind="${OPENCARDEV_LOOPBACK_PEER:-mock}"
firmware_dir="$OPENCARDEV_FIRMWARE_DIR"
tests_dir="$firmware_dir/j2534_driver/tests"
proto_dir="${OPENDIAG_TEST_PROTO_DIR:-$firmware_dir/protocol}"
repo_tools="$(cd "$(dirname "$0")" && pwd)"

work="$(mktemp -d)"
peer_pid=""
cleanup() {
    if [ -n "$peer_pid" ]; then kill "$peer_pid" 2>/dev/null || true; fi
    rm -rf "$work"
}
trap cleanup EXIT

export OPENDIAG_TEST_PROTO_DIR="$proto_dir"

case "$peer_kind" in
mock)
    port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
    python3 -u "$tests_dir/mock_peer.py" --host 127.0.0.1 --port "$port" > "$work/peer.log" 2>&1 &
    peer_pid=$!
    ready="listening"
    ;;
firmware)
    # Built out of tree, so the firmware checkout stays read only.
    cmake -S "$firmware_dir/test/host" -B "$work/host-build" > "$work/cmake.log" 2>&1 \
        || { cat "$work/cmake.log" >&2; exit 1; }
    cmake --build "$work/host-build" --target j2534_contract_firmware -j"$(nproc)" > "$work/build.log" 2>&1 \
        || { cat "$work/build.log" >&2; exit 1; }
    python3 -u "$repo_tools/firmware_peer_server.py" "$tests_dir" \
        "$work/host-build/libj2534_contract_firmware.so" "$proto_dir" > "$work/peer.log" 2>&1 &
    peer_pid=$!
    ready="Firmware peer listening on 127.0.0.1:"
    ;;
*)
    echo "OPENCARDEV_LOOPBACK_PEER must be mock or firmware, not '$peer_kind'" >&2
    exit 2
    ;;
esac

for _ in $(seq 300); do
    if grep -q "$ready" "$work/peer.log" 2>/dev/null; then break; fi
    if ! kill -0 "$peer_pid" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "$ready" "$work/peer.log"; then
    echo "loopback peer did not start:" >&2
    cat "$work/peer.log" >&2
    exit 1
fi

if [ "$peer_kind" = "mock" ]; then
    port_line="$port"
else
    port_line="$(sed -n 's/.*listening on 127\.0\.0\.1:\([0-9]*\).*/\1/p' "$work/peer.log" | head -1)"
fi

mkdir -p "$work/home" "$work/state"
printf '[device]\nName=OpenDIAG\nTransport=tcp\nHost=127.0.0.1\nPort=%s\nRpcTimeout=1000\n[logging]\nEnabled=0\nMaxFileKB=64\n' \
    "$port_line" > "$work/opendiag.ini"

export OPENDIAG_DRIVER_CONFIG="$work/opendiag.ini"
export HOME="$work/home"
export XDG_STATE_HOME="$work/state"
export OPENCARDEV_LOOPBACK_PEER="$peer_kind"

show_peer_log() {
    echo "peer log:" >&2
    cat "$work/peer.log" >&2
}

# Phase 10 step 3: opendiag_fw::open against this peer, one connection. It runs before any
# test sends a frame: the firmware peer prints its whole fake bus transmit log at every close,
# so the log must hold no FIRMWARE_CAN_TX line after this connection. The mock peer never
# prints FIRMWARE_CAN_TX and does not log a CAN connect or send, so for it the driver's own
# API trace is the evidence: it is turned on for this run only, in its own state directory.
trace_state="$work/trace-state"
mkdir -p "$trace_state"
sed 's/^Enabled=0$/Enabled=1/' "$work/opendiag.ini" > "$work/opendiag-trace.ini"
startups_before="$(grep -c "^Startup: AT VIF PASSTHRU$" "$work/peer.log" || true)"
status=0
OPENDIAG_DRIVER_CONFIG="$work/opendiag-trace.ini" XDG_STATE_HOME="$trace_state" \
    cargo test --locked -p opencardev-transports --features driver-loopback --test opendiag_fw_loopback -- --nocapture --test-threads=1 \
    || status=$?
if [ "$status" -ne 0 ]; then
    show_peer_log
    exit "$status"
fi
# One file, read by grep directly: grep -q on a pipe can fail the pipe under pipefail.
trace="$work/trace.log"
cat "$trace_state"/opendiag/opendiag-*.log > "$trace" 2>/dev/null || true
trace_fail() {
    echo "opendiag_fw_loopback: $1; driver trace:" >&2
    cat "$trace" >&2
    show_peer_log
    exit 1
}
# Without these the absence checks below would prove nothing.
for call in PassThruOpen PassThruReadVersion; do
    grep -q " $call " "$trace" || trace_fail "the driver trace has no $call"
done
startups_after="$(grep -c "^Startup: AT VIF PASSTHRU$" "$work/peer.log" || true)"
if [ "$startups_after" -le "$startups_before" ]; then
    trace_fail "the peer saw no new link startup, so the test did not reach this peer"
fi
# No test in this file sends, so no message may reach the driver for either peer.
if grep -q " PassThruQueueMsgs " "$trace"; then
    trace_fail "a message was queued to the driver"
fi
if [ "$peer_kind" = "mock" ]; then
    # Unidentified: the connect must be refused before the driver is called (AD-7, D3).
    if grep -q " PassThruConnect " "$trace"; then
        trace_fail "the unidentified mock peer reached PassThruConnect"
    fi
else
    if ! grep -q " PassThruConnect " "$trace"; then
        trace_fail "the identified firmware peer never reached PassThruConnect"
    fi
    for _ in $(seq 300); do
        if grep -q "FIRMWARE_CONNECTION_CLOSED" "$work/peer.log"; then break; fi
        sleep 0.1
    done
    grep -q "FIRMWARE_CONNECTION_CLOSED" "$work/peer.log" \
        || trace_fail "the firmware peer did not close the step 3 connection"
fi
if grep -q "^FIRMWARE_CAN_TX " "$work/peer.log"; then
    trace_fail "the peer's fake bus transmitted a CAN frame during opendiag_fw_loopback"
fi
echo "opendiag_fw_loopback: $peer_kind peer, driver trace and peer log checks passed"
echo "opendiag_fw_loopback: driver calls traced (BEGIN lines):"
sed -n 's/.* \(PassThru[A-Za-z]*\) BEGIN.*/\1/p' "$trace" | sort | uniq -c

# Each test is one connection to the peer, so the firmware peer logs one close per test.
cargo test --locked -p opencardev-transports --features driver-loopback --test driver_loopback -- --nocapture \
    || status=$?
if [ "$status" -eq 0 ]; then
    cargo test --locked -p opencardev-link --features driver-loopback --test driver_loopback_isotp -- --nocapture --test-threads=1 \
        || status=$?
fi
# Phase 8 and Phase 10 step 2: the opencardev binary itself, against both peers. The firmware
# peer is identified, so the commands run on its faked bus. The mock peer's version text has no
# wire revision, so it is unidentified and every command must be refused before any connect (D3).
if [ "$status" -eq 0 ]; then
    cargo test --locked -p opencardev-cli --features cli-loopback --test cli_loopback -- --nocapture --test-threads=1 \
        || status=$?
fi
if [ "$status" -ne 0 ]; then
    echo "peer log:" >&2
    cat "$work/peer.log" >&2
    exit "$status"
fi

# The firmware peer's receive check cannot tell a sent frame from no send. Its fake bus
# log can, so each frame must appear there after its connection closes.
if [ "$peer_kind" = "firmware" ]; then
    for _ in $(seq 300); do
        closed="$(grep -c "FIRMWARE_CONNECTION_CLOSED" "$work/peer.log" || true)"
        # At least 4 for the tests after opendiag_fw_loopback, plus its 1.
        if [ "$closed" -ge 5 ]; then break; fi
        sleep 0.1
    done
    if ! grep -q "^FIRMWARE_CAN_TX 000007e00100$" "$work/peer.log"; then
        echo "firmware core did not transmit the raw CAN test frame; peer log:" >&2
        cat "$work/peer.log" >&2
        exit 1
    fi
    if ! grep -q "^FIRMWARE_CAN_TX 000007e00200$" "$work/peer.log"; then
        echo "firmware core did not transmit the echo-enabled CAN frame; peer log:" >&2
        cat "$work/peer.log" >&2
        exit 1
    fi
    if ! grep -q "^FIRMWARE_CAN_TX 000007e0023e00" "$work/peer.log"; then
        echo "firmware core did not transmit the ISO-TP single frame; peer log:" >&2
        cat "$work/peer.log" >&2
        exit 1
    fi
    # The first frame of the multi-frame test: PCI 0x10 with length 10 (0x0a).
    if ! grep -q "^FIRMWARE_CAN_TX 000007e0100a" "$work/peer.log"; then
        echo "firmware core did not transmit the ISO-TP first frame; peer log:" >&2
        cat "$work/peer.log" >&2
        exit 1
    fi
fi
