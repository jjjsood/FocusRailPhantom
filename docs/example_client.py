#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Shoots a short focus stack through `focusrailphantom-cli serve`.

Homes the rail, moves to each position, lets the rail settle, fires once there
and saves the photo as a PNG file. Needs a running `serve` and nothing but Python 3; the requests are
described in the interface reference, interface.md.
"""

import argparse
import base64
import json
import socket
import sys
import time
from pathlib import Path


def refuse(request, reply):
    sys.exit(f"{request}: {reply['code']}: {reply['detail']}")


class Device:
    """The rail and camera behind one connection, one JSON object per line."""

    def __init__(self, connection):
        self.lines = connection.makefile("rwb")
        self.sent = 0

    def receive(self):
        line = self.lines.readline()
        if not line:
            sys.exit("the program closed the connection")
        return json.loads(line)

    def request(self, kind, **fields):
        """Sends one request and returns its reply."""
        self.sent += 1
        message = {"id": self.sent, "type": kind, **fields}
        self.lines.write(json.dumps(message).encode() + b"\n")
        self.lines.flush()
        return self.receive()

    def ok(self, kind, **fields):
        """The fields of the reply to a request that has to succeed."""
        reply = self.request(kind, **fields)
        if reply.pop("type") != "ok":
            refuse(kind, reply)
        del reply["id"]
        return reply

    def fire(self):
        """Takes a shot, waiting while the camera is not ready for it."""
        for _ in range(20):
            reply = self.request("fire")
            if reply["type"] == "ok":
                return reply["shot"]
            if reply["code"] != "not_ready":
                break
            time.sleep(max(0.0, reply["ready_at_s"] - reply["now_s"]))
        refuse("fire", reply)


def shoot(device, offsets_mm, settle_s, out):
    greeting = device.receive()
    if greeting["type"] != "hello":
        refuse("connect", greeting)
    device.ok("home")
    subject_at = device.ok("position")["subject_at_nm"]
    for number, offset in enumerate(offsets_mm, 1):
        asked = subject_at + round(offset * 1e6)
        reached = device.ok("move_to", position_nm=asked)["position_nm"]
        print(f"move_to {asked} nm: reached {reached} nm")
        time.sleep(settle_s)
        png = base64.b64decode(device.ok("photo", shot=device.fire())["png"])
        out.mkdir(parents=True, exist_ok=True)
        photo = out / f"shot_{number:04}.png"
        photo.write_bytes(png)
        print(f"wrote {photo}")
    for kind in ("camera", "state"):
        print(f"{kind}: {json.dumps(device.ok(kind))}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--port", type=int, default=7878, help="port of `serve`")
    parser.add_argument(
        "--out",
        type=Path,
        default=Path("photos"),
        help="folder for the photos, new or empty (default: photos)",
    )
    parser.add_argument(
        "--at",
        type=float,
        action="append",
        metavar="MM",
        help="a shot's position in mm from the scene's reference position, "
        "positive towards the subject; repeat it for each shot "
        "(default: -0.25 and 0.25)",
    )
    parser.add_argument(
        "--settle",
        type=float,
        default=1.0,
        metavar="S",
        help="wait between the end of a move and the shot, in seconds (default: 1)",
    )
    args = parser.parse_args()
    if not args.settle >= 0:
        parser.error("--settle: needs a number of seconds that is not negative")
    try:
        if args.out.exists() and any(args.out.iterdir()):
            sys.exit(f"--out: {args.out} is not empty")
    except OSError as error:
        sys.exit(f"--out: {error}")
    address = ("127.0.0.1", args.port)
    try:
        # The first photo of a large scene can take a while to compute.
        connection = socket.create_connection(address, timeout=120)
    except OSError as error:
        sys.exit(f"cannot connect to 127.0.0.1:{args.port}: {error}")
    with connection:
        try:
            shoot(Device(connection), args.at or [-0.25, 0.25], args.settle, args.out)
        except OSError as error:
            sys.exit(str(error))


if __name__ == "__main__":
    main()
