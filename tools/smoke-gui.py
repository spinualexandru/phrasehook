#!/usr/bin/env python3
"""Exercise settings and the daemon's tray on Xvfb with a private session bus."""

import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time

import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib
from Xlib import X, display, protocol


def settings_window(process):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        assert process.poll() is None, f"Exited before mapping settings ({process.returncode})"
        for window in screen.screen().root.query_tree().children:
            if window.get_wm_name() == "Phrasehook" and window.get_attributes().map_state == X.IsViewable:
                return window
        time.sleep(0.1)
    raise TimeoutError("Phrasehook never mapped its window")


def close_settings(window):
    window.send_event(protocol.event.ClientMessage(
        window=window, client_type=screen.intern_atom("WM_PROTOCOLS"),
        data=(32, [screen.intern_atom("WM_DELETE_WINDOW"), X.CurrentTime, 0, 0, 0])))
    screen.sync()


class Panel(dbus.service.Object):
    item = None

    @dbus.service.method("org.kde.StatusNotifierWatcher", in_signature="s", out_signature="", sender_keyword="sender")
    def RegisterStatusNotifierItem(self, path, sender):
        self.item = (sender, path)


def test_tray(bus, env, config):
    panel = Panel(bus, "/StatusNotifierWatcher")
    name = "org.kde.StatusNotifierWatcher"
    bus.request_name(name)
    models = root / "models"
    models.mkdir()
    for model in ("encoder", "decoder", "joiner"):
        (models / f"{model}.onnx").touch()
    (models / "tokens.txt").write_text("<blk> 0\nA 1\n")
    (models / "lexicon.txt").write_text("A A\n")
    config.write_text(json.dumps({"engine": {"model": str(models)}, "vad": {"enabled": False},
                                  "audio": {"backend": "pulse"}, "phrases": []}))
    mic = root / "parec"
    mic.write_text("#!/bin/sh\nexec sleep 60\n")
    mic.chmod(0o700)

    def control(command):
        return json.loads(subprocess.check_output([binary, command], env=env, timeout=15))

    def registered():
        deadline = time.monotonic() + 10
        while not panel.item and time.monotonic() < deadline:
            GLib.MainContext.default().iteration(False)
            time.sleep(.02)
        assert panel.item, "Tray did not register"
        return panel.item

    with subprocess.Popen([binary, "run", "--config", config], env=env) as daemon:
        try:
            sender, path = registered()
            item = bus.get_object(sender, path)
            props = item.GetAll("org.kde.StatusNotifierItem", dbus_interface=dbus.PROPERTIES_IFACE)
            assert props["Id"] == "phrasehook"
            w, h, pixels = props["IconPixmap"][0]
            assert (w, h) == (32, 32) and len(pixels) == 4096 and any(pixels)
            menu = dbus.Interface(bus.get_object(sender, props["Menu"]), "com.canonical.dbusmenu")

            def actions(toggle):
                _, (_, _, children) = menu.GetLayout(0, -1, [])
                assert [attrs["label"] for _, attrs, _ in children] == [toggle, "Settings", "Quit"]
                return [child[0] for child in children]

            def click(action):
                menu.Event(action, "clicked", dbus.Int32(0), 0)

            disable, settings, quit_service = actions("Disable")
            assert menu.GetGroupProperties([disable], []) == [(disable, {"label": "Disable"})]
            assert menu.AboutToShowGroup([0]) == ([], [])
            assert menu.EventGroup([(0, "opened", dbus.Int32(0), 0), (disable, "clicked", dbus.Int32(0), 0)]) == []
            assert control("status")["paused"]
            enable, _, _ = actions("Enable")
            click(enable)
            assert not control("status")["paused"]
            control("pause")
            actions("Enable")
            control("resume")
            actions("Disable")
            click(settings)
            close_settings(settings_window(daemon))
            assert control("status")["ok"]
            assert not (root / "phrasehook/config.toml").exists(), "Settings used the default config"
            bus.release_name(name)
            panel.item = None
            bus.request_name(name)
            assert registered() == (sender, path)
            click(quit_service)
            assert daemon.wait(timeout=10) == 0
            assert not bus.name_has_owner(sender)
            assert not (root / "phrasehook/control.sock").exists()
        finally:
            if daemon.poll() is None:
                daemon.terminate()


binary = Path(sys.argv[1]).resolve(strict=True)
screen = display.Display()
with tempfile.TemporaryDirectory(prefix="phrasehook-gui-") as temp, socket.socket(socket.AF_UNIX) as control:
    root = Path(temp)
    config = root / "settings.JSON"
    command = [binary, "gui", "--config", config]
    env = dict(os.environ, HOME=temp, XDG_CONFIG_HOME=temp, XDG_RUNTIME_DIR=temp, XDG_DATA_HOME=temp,
               XDG_CACHE_HOME=temp, PATH=temp + os.pathsep + os.environ["PATH"])
    for key in ("APPIMAGE", "APPDIR", "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "PHRASEHOOK_CONFIG"):
        env.pop(key, None)
    failed = subprocess.run(command, env=env, capture_output=True, timeout=15, text=True)
    assert failed.returncode == 1 and "Could not open the Phrasehook settings window" in failed.stderr, failed
    assert json.loads(config.read_text())["phrases"]

    # Stand in for a running daemon. The first status request should arrive
    # when the window opens, before the five-second periodic timer fires.
    runtime = root / "phrasehook"
    runtime.mkdir(mode=0o700, exist_ok=True)
    control.bind(str(runtime / "control.sock"))
    control.listen()
    env["DISPLAY"] = os.environ["DISPLAY"]
    with subprocess.Popen(command, env=env) as gui:
        try:
            window = settings_window(gui)
            control.settimeout(4)
            peer, _ = control.accept()
            with peer:
                peer.settimeout(2)
                with peer.makefile("rb") as stream:
                    assert json.loads(stream.readline()) == {"command": "status"}
                peer.sendall(b'{"ok":true,"pid":123}\n')
            close_settings(window)
            assert gui.wait(timeout=15) == 0, gui.returncode
        finally:
            if gui.poll() is None:
                gui.kill()
    control.close()
    (runtime / "control.sock").unlink()
    with subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                          stdout=subprocess.PIPE, text=True) as dbus_daemon:
        try:
            DBusGMainLoop(set_as_default=True)
            env["DBUS_SESSION_BUS_ADDRESS"] = dbus_daemon.stdout.readline().strip()
            test_tray(dbus.bus.BusConnection(env["DBUS_SESSION_BUS_ADDRESS"]), env, config)
        finally:
            dbus_daemon.terminate()
print("GUI smoke passed (display failure, settings, initial status, tray menu and service shutdown)")
