#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Serves the firmware J2534 core (libj2534_contract_firmware.so) over TCP on 127.0.0.1,
# using the driver tests' firmware_peer.Firmware and mock_peer.Peer wire code.
# Used by tools/docker/driver-loopback.sh. The firmware core is process-global, so one
# process serves one test session.
#
# Usage: python3 -u firmware_peer_server.py <j2534_driver/tests> <libj2534_contract_firmware.so> <protobuf module dir>
# Prints "Firmware peer listening on 127.0.0.1:<port>" once it is ready.
import os
import socket
import sys
import traceback
from pathlib import Path

tests_dir = Path(sys.argv[1]).resolve()
firmware_lib = Path(sys.argv[2]).resolve()
# mock_peer reads this at import time, so it must be set before firmware_peer is imported.
os.environ["OPENDIAG_TEST_PROTO_DIR"] = str(Path(sys.argv[3]).resolve())
sys.path.insert(0, str(tests_dir))

from firmware_peer import Firmware  # imports mock_peer, which imports j2534_pb2

firmware = Firmware(firmware_lib)
FirmwarePeer = firmware.peer_type()

# The frame ID the tests send from, and the ID an ECU answers on.
REQUEST_ID = bytes.fromhex("000007e0")
RESPONSE_ID = bytes.fromhex("000007e8")


class Peer(FirmwarePeer):
    def respond(self, request):
        if request.WhichOneof("command") == "queue":
            message = request.queue.message
            data = message.data
            # An ISO-TP first frame (PCI 0x1x) to the request ID. An ECU answers it with a flow-control
            # frame, block size 0 and STmin 0. The fake bus releases the staged frame after this send.
            if (message.protocol == 5 and data[:4] == REQUEST_ID and len(data) > 4
                    and data[4] >> 4 == 1):
                firmware.stage_response(RESPONSE_ID + bytes([0x30, 0x00, 0x00]) + bytes(5))
        return super().respond(request)

with socket.socket() as listener:
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    print(f"Firmware peer listening on 127.0.0.1:{listener.getsockname()[1]}", flush=True)
    while True:
        connection, _ = listener.accept()
        with connection:
            connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            peer = Peer()
            peer.startup_mode = "elm"  # answer the driver's "AT VIF PASSTHRU" handshake
            try:
                peer.serve(connection)
            except (EOFError, ConnectionError, socket.timeout):
                pass
            except Exception:
                traceback.print_exc()
            # The fake bus's transmit log is the only proof that the firmware core accepted a
            # frame. The Rust test cannot see it, so the script checks these lines after the
            # test ends (protocol 5 is CAN).
            for frame in firmware.sent(protocol=5):
                print(f"FIRMWARE_CAN_TX {frame.hex()}", flush=True)
            print("FIRMWARE_CONNECTION_CLOSED", flush=True)
