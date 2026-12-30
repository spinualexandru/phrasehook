#!/usr/bin/env python3
"""Exercise the Linux settings executable under xvfb-run, including initialization failure."""

import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import time

binary = Path(sys.argv[1]).resolve(strict=True)
display = os.environ["DISPLAY"]
with tempfile.TemporaryDirectory(prefix="phrasehook-gui-") as temp, socket.socket(socket.AF_UNIX) as control:
    root = Path(temp)
    config = root / "settings.JSON"
    command = [binary, "gui", "--config", config]
    env = dict(os.environ, HOME=temp, XDG_CONFIG_HOME=temp, XDG_RUNTIME_DIR=temp, XDG_DATA_HOME=temp,
               XDG_CACHE_HOME=temp, PATH=temp + os.pathsep + os.environ["PATH"])
    for key in ("APPIMAGE", "APPDIR", "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "PHRASEHOOK_CONFIG"):
        env.pop(key, None)
    # A private tray helper provides a graceful quit event without a real desktop.
    tray = root / "yad"
    tray.write_text('#!/bin/sh\nwhile [ -d "$HOME" ] && [ ! -e "$HOME/quit" ]; do sleep 0.1; done\necho quit\n')
    tray.chmod(0o700)
    failed = subprocess.run(command, env=env, capture_output=True, timeout=15, text=True)
    assert failed.returncode == 1 and "Could not open the Phrasehook settings window" in failed.stderr, failed
    assert json.loads(config.read_text())["phrases"]

    # Stand in for a running daemon. The first status request should arrive
    # when the window opens, before the five-second periodic timer fires.
    runtime = root / "phrasehook"
    runtime.mkdir(mode=0o700, exist_ok=True)
    control.bind(str(runtime / "control.sock"))
    control.listen()
    env["DISPLAY"] = display
    with subprocess.Popen(command, env=env) as gui:
        try:
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                assert gui.poll() is None, f"GUI quit before mapping the settings window ({gui.returncode})"
                tree = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)
                window = re.search(r'(0x[0-9a-fA-F]+) "Phrasehook"', tree)
                if window:
                    details = subprocess.check_output(["xwininfo", "-id", window[1]], text=True)
                    if "Map State: IsViewable" in details:
                        break
                time.sleep(0.1)
            else:
                raise TimeoutError(f"Phrasehook never mapped its window\n{tree}")
            control.settimeout(4)
            peer, _ = control.accept()
            with peer:
                peer.settimeout(2)
                with peer.makefile("rb") as stream:
                    assert json.loads(stream.readline()) == {"command": "status"}
                peer.sendall(b'{"ok":true,"pid":123}\n')
            (root / "quit").touch()
            assert gui.wait(timeout=15) == 0, gui.returncode
        finally:
            if gui.poll() is None:
                gui.kill()
print("GUI smoke passed (display failure, mapped settings window, initial status, tray quit)")
