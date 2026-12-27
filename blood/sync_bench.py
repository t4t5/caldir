"""Compare the two release CLIs against the same local provider and isolated disk state."""
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile
from time import perf_counter_ns

from sync_tests import BLOOD, CONFIG, DATES, ROOT, event

TARGET = ROOT / "target"
RUST = TARGET / "release/caldir"


def locate(directory, uid):
    for path in directory.glob("*.ics"):
        if f"UID:{uid}\n" in path.read_text():
            return path
    raise AssertionError(f"Missing {uid} in {directory}")


def trial(home, binary, size):
    local = home / "calendars/work"
    remote = home / "provider/events"
    remote.mkdir(parents=True)
    settings = home / ".config/caldir/config.toml"
    settings.parent.mkdir(parents=True)
    settings.write_text(f'calendar_dir = "{local.parent}"\n')
    (local / ".caldir").mkdir(parents=True)
    (local / ".caldir/config.toml").write_text(CONFIG)
    env = {"TZ": "UTC", "HOME": str(home), "XDG_CONFIG_HOME": str(home / ".config"),
           "CALDIR_PROVIDER_STORAGE_DIR": str(remote.parent), "PATH": str(TARGET / "release/examples")}
    for i in range(size):
        (remote / f"{i}.ics").write_text(event(f"{i}@fixture.test", f"Meeting {i}"))

    def run(mode):
        args = [local] if binary == BLOOD else ["-c", "work"]
        start = perf_counter_ns()
        result = subprocess.check_output([binary, mode, *args, *DATES], cwd=home, env=env, timeout=120)
        elapsed = (perf_counter_ns() - start) / 1e6
        if mode == "status":
            if binary == BLOOD:
                report = json.loads(result)
                assert not (report["incoming"] or report["outgoing"] or report["pending_push"])
            else:
                assert b"No changes" in result, result[:256]
        return elapsed

    initial = run("pull")
    assert len(list(local.glob("*.ics"))) == size
    assert len(list((local / ".caldir/state/bases").glob("*.ics"))) == size
    idle = run("status")
    uid = "0@fixture.test"
    locate(local, uid).write_text(event(uid, "Changed locally"))
    push = run("push")
    other = locate(remote, uid)
    assert "SUMMARY:Changed locally" in other.read_text()
    other.write_text(event(uid, "Changed remotely"))
    pull = run("pull")
    assert "SUMMARY:Changed remotely" in locate(local, uid).read_text()
    run("status")
    return initial, idle, push, pull


if __name__ == "__main__":
    candidate = TARGET / "blood-cli/caldir" if "--cli" in sys.argv else BLOOD
    print("events engine initial_pull_ms idle_ms push_one_ms pull_one_ms", flush=True)
    for size in (100, 1000):
        times = {RUST: [], candidate: []}
        for i in range(8):
            for binary in list(times)[::1 if i % 2 else -1]:
                with tempfile.TemporaryDirectory(dir=TARGET) as scratch:
                    row = trial(Path(scratch), binary, size)
                    if i:
                        times[binary].append(row)
        for binary, samples in times.items():
            print(size, binary.relative_to(TARGET), *(round(median(column), 2) for column in zip(*samples)), flush=True)
