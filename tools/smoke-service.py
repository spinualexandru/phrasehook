#!/usr/bin/env python3
"""Exercise service install and logs using fake tools and a private user tree."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/blood/phrasehook").resolve()
with tempfile.TemporaryDirectory(prefix="phrasehook-service-") as temp:
    root = Path(temp)
    tools = root / "bin"
    tools.mkdir()
    history = root / "calls"
    for name in ("parec", "systemctl", "journalctl"):
        script = tools / name
        script.write_text(f"""#!{sys.executable}
from pathlib import Path
import sys
name = Path(sys.argv[0]).name
with open({str(history)!r}, "a") as out:
    print(name, *sys.argv[1:], file=out)
if name == "journalctl":
    print("sample log line")
    sys.exit(7)
""")
        script.chmod(0o755)
    unrelated = root / "editor.AppImage"
    unrelated.touch()
    env = dict(os.environ, HOME=temp, PATH=str(tools), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "data"), XDG_RUNTIME_DIR=str(root / "runtime"),
               APPDIR=str(root / "editor-mount"), APPIMAGE=str(unrelated))
    env.pop("PHRASEHOOK_CONFIG", None)
    env["PHRASEHOOK_MODELS"] = str(root / "model")

    def call(*args, expected=0):
        result = subprocess.run([binary, "service", *args], env=env, cwd=root,
                                text=True, capture_output=True, timeout=15)
        assert result.returncode == expected, (args, result.returncode, result.stdout, result.stderr)
        return result.stdout

    unit = root / "config/systemd/user/phrasehook.service"
    unit.parent.mkdir(parents=True)
    unit.write_text("existing unit")
    config = root / "settings with spaces.json"
    models = root / "model"
    cfg = {"engine": {"model": str(models)}, "vad": {"enabled": False},
           "audio": {"backend": "pulse"}, "phrases": []}
    install = ["install", "-c", config.name]
    call(*install, expected=1)
    config.write_text("{ broken JSON")
    call(*install, expected=1)
    config.write_text(json.dumps(cfg))
    call(*install, "--no-start", expected=1)  # Missing local model.
    # No keywords need acoustic inference, so these files only exercise model resolution.
    models.mkdir()
    for model in ("encoder", "decoder", "joiner"):
        (models / f"{model}.onnx").write_bytes(b"not used")
    (models / "tokens.txt").write_text("<blk> 0\nA 1\n")
    (models / "lexicon.txt").write_text("A A\n")
    (models / "silero_vad.onnx").write_bytes(bytes(128000))
    config.write_text(json.dumps({**cfg, "vad": {"enabled": True}}))
    call(*install, "--no-start", expected=1)  # Existing but invalid VAD must fail before install.
    config.write_text(json.dumps({**cfg, "audio": {"backend": "alsa"}}))
    call(*install, expected=1)  # No arecord on PATH.
    assert unit.read_text() == "existing unit" and not history.exists()

    config.write_text(json.dumps(cfg))
    call(*install, "--no-enable", "--no-start")
    contents = unit.read_text()
    assert f'ExecStart="{binary}" run --config "{config}"' in contents, contents
    assert history.read_text().splitlines() == ["systemctl --user daemon-reload"]
    call(*install)
    assert history.read_text().splitlines()[1:] == [
        "systemctl --user daemon-reload",
        "systemctl --user enable phrasehook.service",
        "systemctl --user restart phrasehook.service",
    ]
    assert call("logs", "--lines", "7", "--follow", expected=7).strip() == "sample log line"
    assert history.read_text().splitlines()[-1] == "journalctl --user -u phrasehook.service --no-pager -n 7 -f"
print("Service validation, install, restart, log streaming and exit status passed")
