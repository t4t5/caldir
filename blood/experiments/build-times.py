"""Time clean release builds and edited diff tests without touching the worktree."""
import os
from pathlib import Path
from statistics import median
import subprocess
import shutil
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]


def run(command, cwd, env):
    start = time.perf_counter()
    subprocess.run(command, cwd=cwd, env=env, stdout=subprocess.DEVNULL, check=True)
    return time.perf_counter() - start


def measure(work):
    for path in [*ROOT.glob("caldir-*"), ROOT / "blood"]:
        if path.is_dir():
            shutil.copytree(path, work / path.name, symlinks=True)
    for manifest in ["Cargo.toml", "Cargo.lock"]:
        shutil.copy(ROOT / manifest, work)
    blood = work / "blood"
    env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"), XDG_CACHE_HOME=str(work / "cache"))
    if "BLOOD_CC" in env:
        env["CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER"] = env["BLOOD_CC"]
    run(["blood", "pkg", "fetch", "--frozen"], blood, env)
    release = ["cargo", "build", "--release", "--locked", "--manifest-path",
               "blood/experiments/reference/Cargo.toml", "--bin", "fixture-preview"]
    print("clean Blood seconds", run(["blood", "build", "caldir.main", "--release", "-o", "../demo"], blood, env), flush=True)
    print("clean Rust seconds", run(release, work, env), flush=True)
    tests = [
        ("Blood VM", blood, "caldir/diff.blood", ["blood", "test", "--engine", "vm", "-k", "absence across"]),
        ("Blood native", blood, "caldir/diff.blood", ["blood", "test", "--engine", "native", "-k", "absence across"]),
        ("Rust", work, "caldir-core/src/diff/calendar_diff.rs",
         ["cargo", "test", "--locked", "-p", "caldir-core", "--lib", "new_local_event_becomes_outgoing_create"]),
    ]
    for name, cwd, path, argv in tests:
        source = cwd / path
        original = source.read_text()
        run(argv, cwd, env)
        samples = []
        for i in range(5):
            source.write_text(original.replace("local_is_newer", f"local_is_newer_{i}"))
            samples.append(run(argv, cwd, env))
        source.write_text(original)
        print(name, "edit-test median seconds", median(samples), "samples", samples, flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as scratch:
        measure(Path(scratch))
