#!/usr/bin/env python3
"""Real-model CLI/action integration, with isolated files and a loopback webhook.

Usage: python tools/smoke-inference.py BINARY MODEL_DIRECTORY
Uses the model's test_wavs/0.wav. No microphone or desktop service is touched.
"""
import http.server
import json
import os
from pathlib import Path
import queue
import struct
import subprocess
import sys
import tempfile
import threading
import time
import wave

binary = str(Path(sys.argv[1]).resolve())
models = Path(sys.argv[2]).resolve()
requests = queue.Queue()


class Webhook(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        requests.put((self.path, self.headers["X-Phrase"], self.headers.get_all("Content-Type"), body))
        self.send_response(503 if self.path == "/failure" else 200)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *_):
        pass


def check_live(root, env, config, pcm):
    """Feed the test recording through a fake PulseAudio recorder on Linux."""
    fake_tools = root / "bin"
    fake_tools.mkdir()
    stream = root / "capture.f32le"
    stream.write_bytes(b"".join(struct.pack("<f", sample / 32768) for sample, in struct.iter_unpack("<h", pcm)))
    recorder = fake_tools / "parec"
    recorder.write_text('#!/bin/sh\n/bin/cat "$TEST_PCM"\nwhile kill -0 "$PPID" 2>/dev/null; do /bin/sleep 1; done\n')
    recorder.chmod(0o755)
    # Exclude the system recorder so a broken test cannot open a real microphone.
    live_env = dict(env, PATH=str(fake_tools), TEST_PCM=str(stream))
    output = root / "live.jsonl"
    errors = root / "live.log"

    def run_until(args, destination, marker):
        with output.open("wb") as out, errors.open("wb") as err:
            process = subprocess.Popen([binary, *args], cwd=root, env=live_env, stdout=out, stderr=err)
            try:
                deadline = time.monotonic() + 60
                while process.poll() is None and time.monotonic() < deadline:
                    if destination.exists() and marker in destination.read_bytes():
                        break
                    time.sleep(.05)
                else:
                    raise AssertionError(f"Missing {marker!r} in {destination}: {errors.read_text()}")
                process.terminate()
                assert process.wait(timeout=10) == 0, errors.read_text()
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=10)

    run_until(["test", "--config", str(config), "--json"], output, b"\n")
    events = [json.loads(line) for line in output.read_text().splitlines()]
    assert len(events) == 1 and events[0]["phrase"] == "Light up", events
    assert not events[0]["suppressed"] and events[0]["tokens"], events

    daemon_config = root / "live.json"
    settings = json.loads(config.read_text())
    settings["phrases"][0]["actions"] = [{"command": "echo action-error >&2; exit 23", "background": False}]
    daemon_config.write_text(json.dumps(settings))
    log = root / "live-daemon.log"
    run_until(["run", "-v", "-c", daemon_config.name, "--log-file", log.name], log,
              b"exited with code 23: action-error")
    messages = log.read_text()
    assert "[debug] Opening pulse" in messages and "Stopped" in messages, messages


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Webhook)
thread = threading.Thread(target=server.serve_forever)
thread.start()
try:
    with tempfile.TemporaryDirectory(prefix="phrasehook-actions-") as temp:
        root = Path(temp)
        runtime = root / "runtime"
        runtime.mkdir(mode=0o700)
        env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(root / "config"),
                   XDG_DATA_HOME=str(root / "data"), APPDATA=str(root / "config"),
                   LOCALAPPDATA=str(root / "data"), PHRASEHOOK_MODELS=str(root / "models"))
        env.pop("PHRASEHOOK_CONFIG", None)
        subprocess.run([binary, "init", "--no-download", "-c", "starter.toml"],
                       env=env, cwd=root, check=True, timeout=15)
        assert (root / "starter.toml").is_file()
        (root / "broken.json").write_text("{ broken JSON")
        failed = subprocess.run([binary, "run", "--log-file", "daemon.log", "-c", "broken.json"],
                                env=env, cwd=root, text=True, capture_output=True, timeout=15)
        assert failed.returncode == 1 and "Invalid configuration" in failed.stderr, failed
        assert "Invalid configuration" in (root / "daemon.log").read_text()
        output = root / "commands.jsonl"
        writer = root / "write.py"
        writer.write_text(
            "import json,os,sys\n"
            "with open(sys.argv[1], 'a') as out:\n"
            " out.write(json.dumps({'arg':sys.argv[2], 'phrase':os.environ['PHRASEHOOK_PHRASE'],"
            " 'custom':os.environ['CUSTOM'], 'cwd':os.getcwd()})+'\\n')\n"
        )
        base = f"http://127.0.0.1:{server.server_port}"
        command = {"args": [sys.executable, str(writer), str(output), "{{phrase}}; $(literal)"],
                   "cwd": str(root), "env": {"CUSTOM": "{{var.label}}"}, "background": False}
        timeout_marker = root / "timed-out"
        timeout = {"args": [sys.executable, "-c",
                            "import pathlib,sys,time; time.sleep(2); pathlib.Path(sys.argv[1]).touch()",
                            str(timeout_marker)], "background": False, "timeout": 0.1}
        webhook = {"type": "webhook", "url": base + "/success",
                   "headers": {"X-Phrase": "{{phrase}}"},
                   "payload": {"heard": "{{phrase}}", "label": "{{var.label}}", "nested": ["{{matched}}"]}}
        text = dict(webhook, url=base + "/text", payload="Heard {{phrase}}")
        custom = dict(text, url=base + "/custom", headers={**text["headers"], "Content-Type": "application/custom"})
        after_failure = dict(command, args=command["args"][:-1] + ["after-failure"])
        config = root / "config.json"
        config.write_text(json.dumps({
            "engine": {"model": str(models)}, "vad": {"enabled": False},
            "audio": {"backend": "pulse" if sys.platform == "linux" else "auto"},
            "vars": {"label": 'literal "value"'},
            "phrases": [{"phrase": "Light up", "actions": [
                command, webhook, dict(webhook, url=base + "/failure"), text, custom, timeout, after_failure,
            ]}],
        }))

        recording = models / "test_wavs/0.wav"

        def run(execute, wav=recording):
            args = [binary, "test", "--config", str(config), "--wav", str(wav), "--json"]
            if execute:
                args.append("--execute")
            result = subprocess.run(args, env=env, text=True, capture_output=True, timeout=180)
            assert result.returncode == 0, (result.returncode, result.stdout, result.stderr)
            events = [json.loads(line) for line in result.stdout.splitlines()]
            assert len(events) == 1 and events[0]["phrase"] == "Light up", events
            assert not events[0]["suppressed"] and events[0]["tokens"], events
            return result

        with wave.open(str(recording), "rb") as source:
            assert (source.getnchannels(), source.getsampwidth(), source.getframerate()) == (1, 2, 16000)
            pcm = source.readframes(source.getnframes())
        high_rate = root / "96k.wav"
        with wave.open(str(high_rate), "wb") as dest:
            dest.setparams((1, 2, 96000, 0, "NONE", "not compressed"))
            dest.writeframes(b"".join(pcm[i:i + 2] * 6 for i in range(0, len(pcm), 2)))
        preview = run(False, high_rate)
        assert "Light up; $(literal)" in preview.stderr and "POST " + base + "/text" in preview.stderr, preview.stderr
        if sys.platform == "linux":
            check_live(root, env, config, pcm)
        assert not output.exists() and requests.empty()
        result = run(True)
        records = [json.loads(line) for line in output.read_text().splitlines()]
        assert [row["arg"] for row in records] == ["Light up; $(literal)", "after-failure"], records
        assert all(row["phrase"] == "Light up" and row["custom"] == 'literal "value"'
                   and Path(row["cwd"]).resolve() == root for row in records), records
        for path in ["/success", "/failure"]:
            route, header, types, body = requests.get(timeout=5)
            assert route == path and header == "Light up" and types == ["application/json"]
            payload = json.loads(body)
            assert payload == {"heard": "Light up", "label": 'literal "value"', "nested": ["Light up"]}, payload
        for path, mime in [("/text", "text/plain; charset=utf-8"), ("/custom", "application/custom")]:
            route, header, types, body = requests.get(timeout=5)
            assert (route, header, types, body) == (path, "Light up", [mime], b"Heard Light up")
        assert requests.empty()
        assert "HTTP 503" in result.stderr and "timed out" in result.stderr.lower(), result.stderr
        assert not timeout_marker.exists()
finally:
    server.shutdown()
    server.server_close()
    thread.join()
print("Real-model detection, 96 kHz input, previews, commands, webhook types, failures and timeouts passed")
