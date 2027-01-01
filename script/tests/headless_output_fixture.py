#!/usr/bin/env python3
"""Drive only the private sway IPC socket created by test-wayland-presentation."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time


def main(step, first, second=None):
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    pid = int(os.environ["GPUI_TEST_SWAY_PID"])
    socket = runtime / f"sway-ipc.{os.getuid()}.{pid}.sock"
    if (runtime / "gpui-test-sway.pid").read_text().strip() != str(pid) or not socket.is_socket():
        raise RuntimeError("private test socket not found")

    def ipc(*args):
        return json.loads(subprocess.check_output(
            ["swaymsg", "-s", str(socket), "-r", *args], timeout=3
        ))

    def command(cmd):
        replies = ipc(cmd)
        if not replies or not all(r.get("success") for r in replies):
            raise RuntimeError(f"Sway rejected {cmd}: {replies!r}")

    def active():
        return {o["name"]: o for o in ipc("-t", "get_outputs") if o["active"]}

    def wait(predicate):
        until = time.monotonic() + 4
        while time.monotonic() < until:
            heads = active()
            if predicate(heads):
                return heads
            time.sleep(0.04)
        raise RuntimeError(f"private output setup did not settle: {step}")

    # Sway's private FALLBACK head can consume an ordinal. Discover the new
    # literal name from the compositor instead of assuming HEADLESS-2.
    if not re.fullmatch(r"HEADLESS-\d+", first):
        raise ValueError("unexpected initial headless output")
    if step == "add":
        if active().keys() != {first} or second is not None:
            raise RuntimeError("not the initial single-output fixture")
        command("create_output")
        pair = wait(lambda heads: first in heads and len(heads) == 2)
        second, = pair.keys() - {first}
    if not second or second == first or not re.fullmatch(r"HEADLESS-\d+", second):
        raise ValueError("unexpected second headless output")
    if step == "remove":
        command(f"output {second} disable")
        wait(lambda heads: heads.keys() == {first})
    elif step in ("add", "restore"):
        command(f"output {second} enable scale 2 transform 90")
        wait(lambda heads: heads.keys() == {first, second} and heads[first]["scale"] == 1
             and heads[second]["scale"] == 2 and heads[second]["transform"] == "90")
    else:
        raise ValueError("unknown fixture step")
    print(second)


if __name__ == "__main__":
    main(*sys.argv[1:])
