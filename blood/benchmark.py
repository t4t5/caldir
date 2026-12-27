"""Process-level parser and recurrence benchmarks. Linux reports ru_maxrss in KiB."""
from pathlib import Path
from statistics import median
from time import perf_counter_ns
import json
import math
import os
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / "target"
ENGINES = {"Rust": TARGET / "release/caldir-evaluation", "Blood": TARGET / "blood-measure"}


def corpus(n, mode):
    if mode == "files":
        return b"\0".join(corpus(1, "read").replace(b"0@fixture", f"{i}@fixture".encode()) for i in range(n))
    lines = ["BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//Caldir//Benchmark//EN"]
    for i in range(n):
        lines.extend(["BEGIN:VEVENT", f"UID:{i}@fixture.test", "DTSTAMP:20260101T000000Z",
                      "DTSTART:20260101T090000Z", f"SUMMARY:Meeting {i}"])
        if mode == "window":
            lines.append(f"RRULE:FREQ=DAILY;COUNT={5 if i % 2 else 12}")
        lines.append("END:VEVENT")
    lines.append("END:VCALENDAR")
    return ("\r\n".join(lines) + "\r\n").encode()


def measure(argv, payload, expected):
    with tempfile.TemporaryFile() as source, tempfile.TemporaryFile() as result:
        source.write(payload)
        source.seek(0)
        start = perf_counter_ns()
        child = subprocess.run(argv, stdin=source, stdout=result, env=dict(os.environ, TZ="UTC"))
        elapsed = (perf_counter_ns() - start) / 1e6
        result.seek(0)
        if child.returncode or int(result.read()) != expected:
            raise RuntimeError(f"wrong result from {argv}")
        return elapsed


def peak_kib(argv, payload):
    proc = subprocess.run(["time", "-f", "%M", *argv], input=payload,
                          stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=True)
    return int(proc.stderr)


def preview():
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder)
        env = {"TZ": "UTC", "HOME": folder, "XDG_CONFIG_HOME": folder,
               "PATH": str(TARGET / "release/examples")}
        data = (ROOT / "blood/fixtures/local.ics").read_text()
        files = []
        for i, event in enumerate(data.split("BEGIN:VEVENT")[1:]):
            file = path / f"{i}.ics"
            event = event.split("END:VEVENT")[0]
            file.write_text(f"BEGIN:VCALENDAR\nVERSION:2.0\nBEGIN:VEVENT{event}END:VEVENT\nEND:VCALENDAR\n")
            files.append(file)
        commands = {"Rust": [TARGET / "release/fixture-preview", path],
                    "Blood": [TARGET / "caldir-blood-release", "preview", *files]}
        trials = {key: [] for key in commands}
        for i in range(52):
            for name in list(commands)[::1 if i % 2 else -1]:
                start = perf_counter_ns()
                result = subprocess.check_output(commands[name], env=env)
                elapsed = (perf_counter_ns() - start) / 1e6
                count = int(result) if name == "Rust" else len(json.loads(result)["incoming"])
                if count != 4:
                    raise AssertionError((name, result))
                if i:
                    trials[name].append(elapsed)
        for name, times in trials.items():
            print("preview", 2, name, round(median(times), 3), round(sorted(times)[48], 3),
                  "-", commands[name][0].stat().st_size, flush=True)


def main():
    print("mode events engine median_ms p95_ms peak_KiB binary_bytes", flush=True)
    preview()
    for mode in ["files", "read", "window"]:
        for n in [0, 100, 1000, 10000]:
            if not n and mode == "files":
                continue
            data = corpus(n, mode)
            counts = n if mode != "window" else n // 2
            trials = {key: [] for key in ENGINES}
            for i in range(12):
                for name in list(ENGINES)[::1 if i % 2 else -1]:
                    sample = measure([ENGINES[name], mode], data, counts)
                    if i:
                        trials[name].append(sample)
            for name, times in trials.items():
                memory = peak_kib([ENGINES[name], mode], data)
                p95 = sorted(times)[math.ceil(0.95 * len(times)) - 1]
                print(mode, n, name, round(median(times), 3), round(p95, 3), memory,
                      ENGINES[name].stat().st_size, flush=True)


if __name__ == "__main__":
    main()
