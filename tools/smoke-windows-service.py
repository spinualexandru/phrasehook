#!/usr/bin/env python3
"""Exercise the packaged Windows supervisor only on a fresh, hosted CI runner."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

if (os.name != "nt" or os.environ.get("GITHUB_ACTIONS") != "true"
        or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted"):
    sys.exit("This test requires a disposable GitHub-hosted Windows runner.")
import winreg

binary = Path(sys.argv[1]).resolve(strict=True)
launcher = binary.with_name("phrasehookw.exe").resolve(strict=True)
run = r"Software\Microsoft\Windows\CurrentVersion\Run"
approved = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"


def registration(path):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, path) as key:
            return winreg.QueryValueEx(key, "phrasehook")[0]
    except FileNotFoundError:
        return None


if registration(run) is not None or registration(approved) is not None:
    sys.exit("Refusing to overwrite an existing Phrasehook registration.")

with tempfile.TemporaryDirectory(prefix="phrasehook service ") as temp:
    root = Path(temp)
    # No real microphone, neural sessions, or downloads are needed.
    models = root / "models"
    models.mkdir()
    for model in ("encoder", "decoder", "joiner"):
        (models / f"{model}.onnx").write_bytes(b"not used")
    (models / "tokens.txt").write_text("<blk> 0\nA 1\n")
    (models / "lexicon.txt").write_text("A A\n")
    cfg = {"engine": {"model": str(models)}, "vad": {"enabled": False}, "phrases": [],
           "audio": {"backend": "wasapi", "device": "{nonexistent}"}}
    first = root / "Réglages 1.json"
    second = root / "Réglages 2.json"
    first.write_text(json.dumps(cfg))
    second.write_text(json.dumps(cfg))
    # A default config would fail to load. Service start must read the Run command.
    env = dict(os.environ, XDG_CONFIG_HOME=str(root / "config"), XDG_DATA_HOME=str(root / "data"),
               PHRASEHOOK_CONFIG=str(root / "missing.json"), PHRASEHOOK_MODELS=str(models),
               PATH=str(Path(os.environ["SystemRoot"]) / "System32"))

    def call(*args, expected=0):
        result = subprocess.run([binary, *args], env=env, cwd=root, encoding="utf-8",
                                errors="replace", capture_output=True, timeout=50)
        assert result.returncode == expected, (args, result.returncode, result.stdout, result.stderr)
        return result.stdout

    def ready(config):
        # No retry here. The CLI must wait until the new daemon is actually ready.
        status = json.loads(call("status"))
        assert status["ok"] and config.samefile(status["config_path"]), status
        return status["pid"]

    call("status", expected=1)
    try:
        call("service", "install", "-c", first.name, "--no-start", "--no-enable")
        line = registration(run)
        assert str(launcher).lower() in line.lower() and first.name in line, line
        assert registration(approved)[0] == 3
        call("service", "start")
        original = ready(first)
        call("service", "install", "-c", "missing.json", expected=1)
        assert registration(run) == line and ready(first) == original

        # A missing or broken installed command must leave the working daemon alone.
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, run, 0, winreg.KEY_SET_VALUE) as key:
            try:
                winreg.DeleteValue(key, "phrasehook")
                call("service", "restart", expected=1)
                assert ready(first) == original
                winreg.SetValueEx(key, "phrasehook", 0, winreg.REG_SZ, line.replace(first.name, "missing.json"))
                call("service", "restart", expected=1)
                assert ready(first) == original
            finally:
                winreg.SetValueEx(key, "phrasehook", 0, winreg.REG_SZ, line)
        call("service", "restart")
        assert ready(first) != original
        call("service", "install", "-c", second.name)
        ready(second)
        assert registration(approved)[0] == 2
        # Setup invokes these two commands around the upgrade with no config flag.
        call("service", "stop")
        call("status", expected=1)
        call("service", "start")
        ready(second)
    finally:
        try:
            call("service", "uninstall")
        finally:
            # Even a failed uninstall must not leave the test's login command behind.
            leftovers = [path for path in (run, approved) if registration(path) is not None]
            for path in leftovers:
                with winreg.OpenKey(winreg.HKEY_CURRENT_USER, path, 0, winreg.KEY_SET_VALUE) as key:
                    winreg.DeleteValue(key, "phrasehook")
            assert not leftovers, f"Uninstall left Phrasehook values under {leftovers}"
    call("status", expected=1)
print("Windows launcher, registration, restart validation, reinstall and readiness passed")
