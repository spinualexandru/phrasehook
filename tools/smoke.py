#!/usr/bin/env python3
"""Executable-level Unix daemon/control tests using an isolated fake microphone.

No models, microphone, systemd service, or user's configuration are touched.
"""
import fcntl
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time

binary = str(Path(sys.argv[1] if len(sys.argv) > 1 else "target/blood/phrasehook").resolve())
with tempfile.TemporaryDirectory(prefix="phrasehook-smoke-") as temp:
    root = Path(temp)
    runtime = root / "runtime"
    runtime.mkdir(mode=0o700)
    downloads = root / "downloads"
    downloads.mkdir()
    installed = downloads / "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01"
    models = root / "model"
    models.mkdir()
    # No phrases means the daemon needs no neural sessions; these are resolver fixtures.
    for model in ["encoder", "decoder", "joiner"]:
        (models / f"{model}.onnx").write_bytes(b"not used")
    (models / "tokens.txt").write_text("<blk> 0\nA 1\n")
    (models / "lexicon.txt").write_text("A A\n")
    tools = root / "bin"
    tools.mkdir()
    capture = tools / "parec"
    streams = root / "streams"
    frames = root / "frames"
    capture.write_text(f"""#!{sys.executable}
import os, time
with open({str(streams)!r}, "a") as log:
    print(os.getpid(), file=log)
with open({str(frames)!r}, "ab", buffering=0) as ticks:
    while True:
        os.write(1, bytes(4096))
        ticks.write(b".")
        time.sleep(.064)
""")
    capture.chmod(0o755)
    env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(root / "config"),
               DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/no-bus",
               XDG_DATA_HOME=str(root / "data"), PHRASEHOOK_MODELS=str(downloads),
               PATH=str(tools) + os.pathsep + os.environ.get("PATH", ""))
    env.pop("PHRASEHOOK_CONFIG", None)
    config = root / "config.json"
    config.symlink_to(root / "actual.json")
    value = {"engine": {"model": "gigaspeech-en"}, "vad": {"enabled": False},
             "audio": {"backend": "pulse"}, "phrases": []}
    config.write_text(json.dumps(value))

    def call(*args, expected=0):
        result = subprocess.run([binary, *args], env=env, text=True, capture_output=True, timeout=15)
        assert result.returncode == expected, (args, result.returncode, result.stdout, result.stderr)
        return result.stdout

    def control(command, expected=0):
        return json.loads(call(command, expected=expected))

    def eventually(predicate, timeout=10):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                if predicate():
                    return
            except (AssertionError, OSError, json.JSONDecodeError):
                pass
            time.sleep(.05)
        raise AssertionError("Daemon condition did not become true")

    version = call("--version").strip()
    manifest = Path(__file__).resolve().parents[1] / "package.blood"
    assert version and f'version: "{version}"' in manifest.read_text(), version
    # Listing is read-only. Report the speech gate separately and only mark
    # the KWS model installed when its network and tokenizer files are present.
    installed.mkdir()
    (installed / "tokens.txt").touch()
    listing = call("model", "list")
    assert "silero-vad:" in listing and "[installed]" not in listing, listing
    (installed / "tokens.txt").unlink()
    installed.rmdir()
    models.rename(installed)
    vad = downloads / "silero_vad.onnx"
    with vad.open("wb") as file:
        file.truncate(640000)
    listing = call("model", "list").splitlines()
    assert {line.split(":")[0] for line in listing if "[installed]" in line} == {"gigaspeech-en", "silero-vad"}, listing
    vad.unlink()
    installed.rename(models)
    call("init", "--no-download")
    call("init", "--no-download", expected=1)
    call("run", "--unknown", expected=2)
    # Stand in for a concurrent model installer. Only release the lock after a
    # local model fixture has been installed, so these checks run offline.
    lock = (downloads / ".install.lock").open("wb")
    fcntl.flock(lock, fcntl.LOCK_EX)
    logfile = root / "daemon.log"
    logfile.write_bytes(b"x" * 1048576)
    logs = (root / "console.log").open("w+")
    pending = None
    def launch():
        return subprocess.Popen([binary, "run", "--config", str(config), "--dry-run",
                                 "--verbose", "--log-file", str(logfile)], env=env,
                                stdout=logs, stderr=logs, start_new_session=True)

    daemon = launch()
    try:
        # Edit the symlink target after the initial parse but before model loading finishes.
        eventually(lambda: "[debug] Loading " in logfile.read_text())
        assert control("status", expected=1)["error"] == "Loading configuration"
        assert (root / "daemon.log.1").stat().st_size == 1048576
        value["audio"]["device"] = "startup"
        config.write_text(json.dumps(value))
        models.rename(installed)
        fcntl.flock(lock, fcntl.LOCK_UN)

        # AppImage extract-and-run keeps a wrapper parent. The daemon must belong
        # to our isolated session and report the exact config we launched.
        def ours():
            status = control("status")
            return (status["config_path"] == str(config)
                    and os.getsid(status["pid"]) == daemon.pid)

        eventually(ours)
        eventually(lambda: control("status")["audio_device"] == "startup")
        eventually(lambda: len(streams.read_text().splitlines()) == 2)
        call("run", "--config", str(config), expected=3)
        assert control("pause")["paused"]
        assert not control("resume")["paused"]
        assert control("toggle")["paused"]
        assert not control("toggle")["paused"]
        result = control("reload")
        assert result["ok"] and "reloaded" in result["message"], result
        assert len(streams.read_text().splitlines()) == 2
        # A partial/non-reading client must not monopolize the control server.
        sock = socket.socket(socket.AF_UNIX)
        sock.connect(str(runtime / "phrasehook/control.sock"))
        sock.sendall(b'{"command":')
        assert control("status")["ok"]
        sock.close()
        for request in [b"\n", b"  \n", b"\xff\n", b"{}\n"]:
            with socket.socket(socket.AF_UNIX) as sock:
                sock.settimeout(3)
                sock.connect(str(runtime / "phrasehook/control.sock"))
                sock.sendall(request)
                assert not json.loads(sock.makefile().readline())["ok"]
        value["audio"]["device"] = "changed"
        config.write_text(json.dumps(value))
        eventually(lambda: control("status")["audio_device"] == "changed")
        eventually(lambda: len(streams.read_text().splitlines()) == 3)
        config.write_text("{ broken JSON")
        result = control("reload", expected=1)
        assert not result["ok"] and "Invalid configuration" in result["error"], result
        value["audio"]["backend"] = "wasapi"
        config.write_text(json.dumps(value))
        result = control("reload", expected=1)
        assert not result["ok"] and "wasapi" in result["error"], result
        assert control("status")["audio_device"] == "changed"
        value["audio"]["backend"] = "pulse"
        config.write_text(json.dumps(value))
        assert control("reload")["ok"]
        reloads = logfile.read_text().count("[debug] Reloading ")
        time.sleep(.75)
        assert logfile.read_text().count("[debug] Reloading ") == reloads

        # A forced reload waits for the actual result, while status, capture
        # and signals keep working. No audio change means no stream restart.
        fcntl.flock(lock, fcntl.LOCK_EX)
        installed.rename(models)
        pending = subprocess.Popen([binary, "reload"], env=env, text=True, stdout=subprocess.PIPE)
        eventually(lambda: logfile.read_text().count("[debug] Reloading ") > reloads)
        pid = control("status")["pid"]
        os.kill(pid, signal.SIGUSR1)
        eventually(lambda: control("status")["paused"])
        assert not control("resume")["paused"]
        frame = frames.stat().st_size
        eventually(lambda: frames.stat().st_size >= frame + 20)
        assert pending.poll() is None
        models.rename(installed)
        fcntl.flock(lock, fcntl.LOCK_UN)
        response, _ = pending.communicate(timeout=10)
        assert pending.returncode == 0 and json.loads(response)["ok"], response
        assert len(streams.read_text().splitlines()) == 3

        # Stop must cancel a blocked background reload, even under a held lock.
        fcntl.flock(lock, fcntl.LOCK_EX)
        installed.rename(models)
        reloads = logfile.read_text().count("[debug] Reloading ")
        os.kill(pid, signal.SIGHUP)
        eventually(lambda: logfile.read_text().count("[debug] Reloading ") > reloads)
        assert control("stop")["ok"]
        assert daemon.wait(timeout=5) == 0
        assert not (runtime / "phrasehook/control.sock").exists()
        assert "Invalid configuration" in logfile.read_text()
        assert "Stopped" in logfile.read_text()

        # A first model installation should also be interruptible before readiness.
        daemon = launch()
        eventually(lambda: control("status", expected=1)["error"] == "Loading configuration")
        starting = control("status", expected=1)
        assert os.getsid(starting["pid"]) == daemon.pid
        os.kill(starting["pid"], signal.SIGTERM)
        assert daemon.wait(timeout=5) == 0
        assert not (runtime / "phrasehook/control.sock").exists()
        assert "Stopped during startup" in logfile.read_text()
    finally:
        if daemon.poll() is None:
            os.killpg(daemon.pid, signal.SIGTERM)
            try:
                daemon.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(daemon.pid, signal.SIGKILL)
                daemon.wait(timeout=5)
        if pending and pending.poll() is None:
            pending.kill()
            pending.wait(timeout=5)
        lock.close()
        logs.seek(0)
        print(logs.read())
        logs.close()
print("CLI, singleton, control, logging, live reload, cancellation and cleanup passed")
