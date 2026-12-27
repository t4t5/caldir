"""Compare isolated agenda runs on public library fixtures and generated calendars."""
from collections import Counter, defaultdict
from datetime import date, timedelta
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from evaluate import ROOT, compare, compile_oracle, file, ics, snapshot

RUST = ROOT / "target/debug/caldir-utc"
BLOOD = ROOT / "target/blood-cli/caldir"
TIME = ("uid", "start", "end", "all_day", "tzid", "recurrence_id", "instance_id", "recurring", "recurrence")
EVENT = re.compile(rb"^BEGIN:VEVENT[ \t]*\r?\n.*?^END:VEVENT[ \t]*\r?$", re.I | re.S | re.M)
ZONE = re.compile(rb"^BEGIN:VTIMEZONE[ \t]*\r?\n.*?^END:VTIMEZONE[ \t]*\r?$", re.I | re.S | re.M)


def run(binary, home, start, end):
    env = {"HOME": str(home), "XDG_CONFIG_HOME": str(home / ".config"), "TZ": "UTC",
           "PATH": str(home), "CALDIR_PROVIDER_STORAGE_DIR": str(home / "unused")}
    p = subprocess.run([binary, "events", "--json", "--from", str(start), "--to", str(end)],
                       env=env, cwd=home, capture_output=True, timeout=30)
    if p.returncode not in (0, 1):
        raise RuntimeError((binary, p.returncode, p.stderr[:300]))
    if p.returncode:
        return None, p.stderr.decode(errors="replace")[:400]
    return json.loads(p.stdout), ""


def records(rows, keys=None):
    return Counter(json.dumps({k: r[k] for k in keys} if keys else r, sort_keys=True) for r in rows)


class Comparison:
    def __init__(self, name):
        self.name = name
        self.stats = Counter()
        self.failures = []
        self.rejected = []

    def compare(self, label, groups, start, end):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            cal = home / "caldir/work"
            cal.mkdir(parents=True)
            for i, group in enumerate(groups):
                for j, data in enumerate(group):
                    (cal / f"{i}-{j}.ics").write_bytes(data)
            rust, rerr = run(RUST, home, start, end)
            blood, berr = run(BLOOD, home, start, end)
        if (rust is None or blood is None) and len(groups) > 1:
            mid = len(groups) // 2
            self.compare(label + "L", groups[:mid], start, end)
            self.compare(label + "R", groups[mid:], start, end)
            return
        size = sum(map(len, groups))
        self.stats["components"] += size
        if rust is None or blood is None:
            category = "both_reject" if rust is blood else "blood_reject" if blood is None else "rust_reject"
            self.stats[category] += size
            if rust is not blood:
                self.failures.append((label, category, (rerr or berr).replace(str(home), "HOME")))
            else:
                self.rejected.append((label, size))
            return
        self.stats["accepted"] += size
        self.stats["rust_rows"] += len(rust)
        self.stats["blood_rows"] += len(blood)
        for key, columns in [("time", TIME), ("full", None)]:
            left, right = records(rust, columns), records(blood, columns)
            self.stats[key + "_matched"] += (left & right).total()
            if left == right:
                continue
            self.stats[key + "_different"] += (left - right).total() + (right - left).total()
            def sample(diff):
                return json.loads(next(iter(diff), "{}"))

            a, b = sample(left - right), sample(right - left)
            fields = sorted(k for k in a.keys() | b.keys() if a.get(k) != b.get(k))
            self.failures.append((label, key, {k: [a.get(k), b.get(k)] for k in fields}))

    def finish(self):
        print(self.name, dict(self.stats), flush=True)
        report = ROOT / f"target/blood-{self.name}-differences.json"
        report.write_text(json.dumps(self.failures, indent=2) + "\n")
        if self.rejected:
            path = ROOT / f"target/blood-{self.name}-rejected.json"
            path.write_text(json.dumps(self.rejected, indent=2) + "\n")
        if self.failures:
            raise AssertionError(f"{len(self.failures)} differences, see {report}")
        return self.stats


def fixtures(roots):
    result = Comparison("fixtures")
    for root in roots:
        for path in sorted(root.rglob("*.ics")):
            text = path.read_bytes().replace(b"\r\r\n", b"\r\n")
            result.stats["files"] += 1
            zones = b"".join(zone + b"\n" for zone in ZONE.findall(text))
            by_uid = defaultdict(list)
            for i, event in enumerate(EVENT.findall(text)):
                match = re.search(rb"(?im)^UID:(.+)", event)
                by_uid[match[1].strip() if match else i].append(event)
            if not by_uid:
                result.stats["no_event"] += 1
                continue
            by_year = defaultdict(list)
            for group in by_uid.values():
                found = re.search(rb"(?im)^DTSTART[^\n]*?:(\d{4})\d{4}", b"\n".join(group))
                year = int(found[1]) if found else 2024
                if not 1701 <= year <= 2198:
                    year = 2024
                by_year[year].append([b"BEGIN:VCALENDAR\nVERSION:2.0\nPRODID:Corpus\n" +
                                      zones + event + b"\nEND:VCALENDAR\n" for event in group])
            for year, groups in by_year.items():
                for i in range(0, len(groups), 100):
                    result.compare(f"{path.name}/{year}/{i}", groups[i:i+100],
                                   date(year-1, 12, 30), date(year+1, 12, 31))
    return result.finish()


def sync_windows(roots):
    """Compare window membership while isolating the schedule from vendor metadata."""
    oracle = compile_oracle()
    cases = []
    total = 0
    offsets = (-1, 0, 1, 2, 6, 7, 14, 28, 30, 31, 60, 90, 182, 364, 365, 366)
    for root in roots:
        for path in sorted(root.rglob("*.ics")):
            for data in EVENT.findall(path.read_bytes()):
                text = re.sub(rb"\r?\n[ \t]", b"", data).decode(errors="replace")
                lines = [line for line in text.splitlines()
                         if line.startswith(("DTSTART", "RRULE:", "EXDATE", "RDATE"))]
                rules = [line for line in lines if line.startswith("RRULE:")]
                if not rules:
                    continue
                start = next(line for line in lines if line.startswith("DTSTART"))
                origin = date.fromisoformat(start.rsplit(":", 1)[1][:8])
                fields = [start, rules[-1], *(line for line in lines if line.startswith(("EXDATE", "RDATE")))]
                wire = ics(f"schedule-{total}", "\n".join(fields))
                for delta in offsets:
                    day = origin + timedelta(days=delta)
                    case = snapshot(day.isoformat(), (day + timedelta(days=1)).isoformat())
                    case["local"] = [file(wire)]
                    cases.append(case)
                total += 1
                if len(cases) >= 256:
                    compare(oracle, cases)
                    cases.clear()
    if cases:
        compare(oracle, cases)
    if total != 439:
        raise AssertionError(f"Expected 439 schedules, got {total}")
    print(f"{total} fixture schedules, {total * len(offsets)} sync windows matched Rust")


def generated():
    result = Comparison("generated")
    table = (ROOT / "caldir-core/src/event/windows_zones.rs").read_text().split("const IANA_TO_WINDOWS:")[0]
    names = re.findall(r'\(\s*"([^"]+)",\s*"[^"]+",?\s*\)', table)
    names.extend(re.findall(r'=> \.Some\("([^"]+)"\)', (ROOT / "blood/tzid/names.blood").read_text()
                            .split("pub fn from_windows")[0]))
    names += ["europe/stockholm", "UTC+0530", "GMT+0100", "GMT-1300", "GMT+0000", "UTC-03:30",
              "/mozilla.org/20070129_1/America/New_York", "/citadel.org/20211207_1/UTC",
              "Unknown/Custom", "tzone://Microsoft/Custom"]
    for i in range(0, len(names), 50):
        cases = []
        for j, name in enumerate(names[i:i+50], i):
            fields = (f'DTSTART;TZID="{name}":20260101T093000\nDURATION:PT45M\n'
                      'RRULE:FREQ=MONTHLY;COUNT=4;INTERVAL=3')
            cases.append([ics(f"zone{j}", fields).encode()])
        result.compare(f"zones/{i}", cases, "2026-01-01", "2026-12-31")
    rules = [
        "HOURLY;INTERVAL=3;COUNT=64",
        "HOURLY;BYHOUR=1,2,3,9,12;BYMINUTE=15,45;BYSECOND=0,15;COUNT=70",
        "HOURLY;BYMINUTE=0,15,30,45;BYSETPOS=-1;COUNT=48",
        "DAILY;INTERVAL=2;COUNT=32;BYHOUR=8,16;BYMINUTE=0,45;BYSETPOS=1,-1",
        "DAILY;COUNT=10;BYDAY=MO,WE,FR",
        "DAILY;COUNT=6",
        "WEEKLY;INTERVAL=2;BYDAY=MO,WE,SU;WKST=SU;COUNT=36",
        "WEEKLY;BYDAY=FR,SU;BYSETPOS=-1;COUNT=12",
        "MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
        "MONTHLY;BYDAY=MO,WE,FR;BYSETPOS=1,3,-2;BYHOUR=6,18",
        "MONTHLY;BYDAY=-1SU;INTERVAL=2",
        "MONTHLY;BYMONTHDAY=1,-1;BYSETPOS=1,-1",
        "MONTHLY;BYMONTHDAY=29,30,31;BYSETPOS=-1",
        "YEARLY;BYDAY=20MO,-3TU",
        "YEARLY;BYMONTH=2,3;BYDAY=-1MO,2TU",
        "YEARLY;BYYEARDAY=1,59,60,61,-1",
        "YEARLY;BYWEEKNO=1,2,-1;BYDAY=MO,WE",
        "YEARLY;BYMONTH=1,3,8;BYDAY=MO;BYSETPOS=1,-1",
        "YEARLY;BYMONTH=2;BYMONTHDAY=29",
        "MINUTELY;COUNT=3", "SECONDLY;COUNT=5", "YEARLY;INTERVAL=1001",
    ]
    zones = ["UTC", "", "America/New_York", "Europe/Stockholm", "Australia/Lord_Howe", "Pacific/Apia",
             "Eastern Standard Time", "India Standard Time", "Pacific/Chatham", "Africa/Casablanca"]
    starts = ["20240228T013000", "20260307T023000", "20261024T023000", "20261031T013000",
              "20260404T014500", "20261003T021500", "20111229T100000"]
    for dt in starts:
        day = date.fromisoformat(dt[:8])
        for zone in zones:
            prefix = f";TZID={zone}" if zone not in ("UTC", "") else ""
            suffix = "Z" if zone == "UTC" else ""
            fields = f"DTSTART{prefix}:{dt}{suffix}\nDURATION:PT45M\n"
            cases = []
            for j, rule in enumerate(rules):
                cases.append([ics(f"rule{j}", fields + "RRULE:FREQ=" + rule).encode()])
            for n, until in enumerate(["T170000Z", "T024500", ""]):
                end = day + timedelta(days=4)
                add = day + timedelta(days=7)
                field = (f"RRULE:FREQ=DAILY;UNTIL={end:%Y%m%d}{until}\n"
                         f"EXDATE{prefix}:{dt}{suffix}\nRDATE{prefix}:{add:%Y%m%d}T143000{suffix}")
                cases.append([ics(f"set{n}", fields + field).encode()])
            result.compare(f"{dt}/{zone}", cases, day - timedelta(days=2), day + timedelta(days=760))

    # Exercise week 53, leap years and partial first and last weeks across year boundaries.
    cycles = [
        "YEARLY;BYWEEKNO=1",
        "YEARLY;BYWEEKNO=-1",
        "YEARLY;BYWEEKNO=53;BYDAY=MO,SU",
        "YEARLY;BYWEEKNO=1,-1;BYDAY=FR,SA;WKST=SU",
        "YEARLY;BYWEEKNO=-2;BYDAY=TU;WKST=FR",
        "YEARLY;BYMONTHDAY=-3",
        "YEARLY;BYDAY=MO;BYMONTH=3,6;BYSETPOS=-2",
        "YEARLY;BYDAY=1MO,-1SU;BYMONTH=3,6",
        "YEARLY;BYDAY=MO,-1FR;BYMONTH=2",
        "YEARLY;BYDAY=1TU,-1SU",
        "YEARLY;BYYEARDAY=-366,60,366",
        "MONTHLY;BYMONTH=1,4;BYDAY=1MO,-2FR;INTERVAL=2",
        "WEEKLY;BYMONTH=12;BYDAY=MO,TU;BYSETPOS=-1",
        "MONTHLY;BYDAY=MO,-1FR;COUNT=8",
        "HOURLY;BYHOUR=5,8,20;INTERVAL=3;COUNT=10",
        "YEARLY;BYDAY=+5MO",
        "YEARLY;BYWEEKNO=-1;BYDAY=FR;BYSETPOS=-1",
        "YEARLY;BYWEEKNO=1,2,-1;BYDAY=SU;BYSETPOS=1",
        "YEARLY;BYMONTHDAY=-2,-5;BYDAY=MO,WE",
        "YEARLY;BYYEARDAY=15;BYMONTH=1",
        "YEARLY;INTERVAL=3;BYMONTH=1,2;BYDAY=-1MO",
    ]
    groups = [[ics(f"cycle{i}", "DTSTART:19971215T093000Z\nDURATION:PT30M\nRRULE:FREQ=" + rule).encode()]
              for i, rule in enumerate(cycles)]
    result.compare("1997-2032", groups, "1997-01-01", "2032-12-31")
    return result.finish()


if __name__ == "__main__":
    if sys.argv[1:2] == ["--sync"]:
        sync_windows([Path(p) for p in sys.argv[2:]])
        sys.exit(0)
    if len(sys.argv) > 1:
        stats = fixtures([Path(p) for p in sys.argv[1:]])
        expected = {"files": 232, "no_event": 24, "components": 6157, "accepted": 6063,
                    "both_reject": 94, "full_matched": 11992}
    else:
        stats = generated()
        expected = {"components": 2660, "accepted": 2660, "full_matched": 42151}
    for key, count in expected.items():
        if stats[key] != count:
            raise AssertionError(f"Expected {count} {key}, got {stats[key]}")
