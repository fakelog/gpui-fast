#!/usr/bin/env python3
"""Drive only the private sway IPC socket created by test-wayland-presentation."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def main(step):
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    pid = int(os.environ["GPUI_TEST_SWAY_PID"])
    socket = runtime / f"sway-ipc.{os.getuid()}.{pid}.sock"
    if (runtime / "gpui-test-sway.pid").read_text().strip() != str(pid) or not socket.is_socket():
        raise RuntimeError("private test socket not found")

    def ipc(*args):
        return json.loads(subprocess.check_output(
            ["swaymsg", "-s", str(socket), "-r", *args], timeout=3
        ))

    commands = {
        "add": "create_output",
        "remove": "output HEADLESS-2 disable",
        "restore": "output HEADLESS-2 enable",
    }
    replies = ipc(commands[step])
    if not replies or not all(r.get("success") for r in replies):
        raise RuntimeError(f"Sway rejected {step}: {replies!r}")
    # IPC may acknowledge before the requested configuration takes effect. Only
    # use IPC to drive/confirm the fixture, never to populate GPUI's inventory.
    until = time.monotonic() + 4
    while time.monotonic() < until:
        active = {o["name"]: o for o in ipc("-t", "get_outputs") if o["active"]}
        if step == "remove" and active.keys() == {"HEADLESS-1"}:
            return
        if (step != "remove" and active.keys() == {"HEADLESS-1", "HEADLESS-2"}
                and active["HEADLESS-1"]["scale"] == 1
                and active["HEADLESS-2"]["scale"] == 2
                and active["HEADLESS-2"]["transform"] == "90"):
            return
        time.sleep(0.04)
    raise RuntimeError(f"private output setup did not settle: {step}")


if __name__ == "__main__":
    main(sys.argv[1])
