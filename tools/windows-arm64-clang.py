"""Run the Windows ARM64 build with a compatible Clang resource directory."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def build(directory, command):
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

    # Clang looks for its resources relative to its executable. Keep the
    # installed toolchain intact and retain Blood's package restrictions.
    local = directory / "bin" / Path(compiler).name
    local.parent.mkdir()
    shutil.copy2(compiler, local)
    copied = directory / "lib/clang" / resources.name
    shutil.copytree(resources, copied)
    include = copied / "include"
    (include / "intrin.h").write_bytes(header.replace(nop, b"__builtin_arm_nop();"))
    # Blood checks external includes against the Windows SDK search path.
    # Declare only the copied compiler headers alongside the existing SDK.
    env = dict(os.environ, BLOOD_CC=str(local))
    env["INCLUDE"] = os.pathsep.join(filter(None, (env.get("INCLUDE"), str(include))))
    return subprocess.call(command, env=env)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="phrasehook-clang-") as temp:
        sys.exit(build(Path(temp), sys.argv[1:]))
