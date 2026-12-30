#!/usr/bin/env python3
"""Prepare the pinned onnxrt-blood sources as a library-only workspace member."""

import io
from pathlib import Path
import re
import subprocess
import tarfile

root = Path(__file__).resolve().parents[1]
revision = (root / "vendor/onnxrt.rev").read_text(encoding="ascii").strip()
upstream = "https://github.com/spinualexandru/onnxrt-blood.git"
cache = root / "target/onnxrt.git"
library = root / "target/onnxrt"


def write_if_changed(path, data):
    if not path.is_file() or path.read_bytes() != data:
        path.write_bytes(data)


# The parent repository and onnxrt use different Git object formats. Fetch the
# exact commit in an independent cache so setup also works from a source archive.
if not re.fullmatch(r"[0-9a-f]{40}", revision):
    raise SystemExit("Expected a full onnxrt commit ID in vendor/onnxrt.rev")
if not (cache / "HEAD").is_file():
    subprocess.run(["git", "init", "--quiet", "--bare", "--object-format=sha1", cache], check=True)
git = ["git", "-C", cache]
if subprocess.run([*git, "cat-file", "-e", revision]).returncode:
    subprocess.run([*git, "fetch", "--quiet", "--depth=1", "--no-tags",
                    upstream, f"{revision}:refs/pins/{revision}"], check=True)

fixtures = ["examples/classifier.onnx", "examples/features.pb"]
archive = subprocess.check_output([*git, "archive", "--format=tar", revision,
                                   "package.blood", "src", *fixtures])
with tarfile.open(fileobj=io.BytesIO(archive)) as files:
    sources = {f.name: files.extractfile(f).read() for f in files if f.isfile()}

# Blood rejects a host-providing main in a library dependency.
manifest = sources.pop("package.blood")
entry = b'entry: "onnxrt.main"'
if manifest.count(entry) != 1:
    raise SystemExit("Unexpected onnxrt package layout. Check the pinned version.")
del sources["src/main.blood"]
(library / "src").mkdir(parents=True, exist_ok=True)
(library / "examples").mkdir(exist_ok=True)
write_if_changed(library / "package.blood", manifest.replace(entry, b'src: "src"'))
for name, contents in sources.items():
    if name not in fixtures and not re.fullmatch(r"src/[\w.-]+\.blood", name):
        continue
    if name == "src/session_tests.blood":
        # Workspace tests use Phrasehook's working directory.
        contents = contents.replace(b'"examples/', b'"target/onnxrt/examples/')
    write_if_changed(library / name, contents)
for old in (library / "src").glob("*.blood"):
    if old.relative_to(library).as_posix() not in sources:
        old.unlink()
print(f"onnxrt {revision}: library integration ready")
