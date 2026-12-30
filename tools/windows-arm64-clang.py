"""Run the Windows ARM64 build with a compatible Clang resource directory."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def build(command):
    compiler = shutil.which(os.environ.get("BLOOD_CC") or "clang")
    if not compiler:
        sys.exit("Windows ARM64 builds require Clang on PATH or in BLOOD_CC")
    resources = Path(subprocess.check_output([compiler, "-print-resource-dir"], text=True).strip())
    header = (resources / "include/intrin.h").read_bytes()

    # Blood disables inline assembly in external packages, including the
    # Windows SDK headers pulled in by ui. Clang's ARM intrinsic emits the
    # same instruction as the __nop implementation in its intrin.h.
    nop = b'__asm__ volatile("nop");'
    if nop not in header:
        return subprocess.call(command)

    # Blood 0.0.28 accepts Clang's built-in headers under LLVM/lib/clang
    # on Windows. Stage a separate compiler there, beside the installed
    # version. Clang finds its resources relative to its executable.
    with tempfile.TemporaryDirectory(dir=resources.parent, prefix="phrasehook-") as temp:
        local = Path(temp) / "bin" / Path(compiler).name
        local.parent.mkdir()
        shutil.copy2(compiler, local)
        copied = Path(temp) / "lib/clang" / resources.name
        shutil.copytree(resources, copied)
        (copied / "include/intrin.h").write_bytes(header.replace(nop, b"__builtin_arm_nop();"))
        return subprocess.call(command, env={**os.environ, "BLOOD_CC": str(local)})


if __name__ == "__main__":
    sys.exit(build(sys.argv[1:]))
