"""Run identical raw ICS histories through the Blood CLI and the Rust test oracle."""
import argparse
import copy
from datetime import date, datetime, timedelta, timezone
import json
import os
from pathlib import Path
import random
import subprocess
import shutil
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BLOOD = ROOT / "target/caldir-blood-release"


def execute(argv, payload=b"", tz="UTC"):
    result = subprocess.run(argv, cwd=ROOT, input=payload, stdout=subprocess.PIPE,
                            env=dict(os.environ, TZ=tz), timeout=120, check=True)
    return result.stdout


def compile_oracle():
    messages = execute(["cargo", "test", "--locked", "-p", "caldir-core", "--lib",
                        "--no-run", "--message-format=json"])
    return next(msg["executable"] for msg in map(json.loads, messages.splitlines())
                if msg.get("executable") and msg["target"]["name"] == "caldir_core")


def diff(binary, cases, tz="UTC"):
    payload = json.dumps(cases).encode()
    if binary == BLOOD:
        return json.loads(execute([binary, "raw-diff"], payload))
    output = execute([binary, "blood_parity::campaign::raw_oracle", "--ignored", "--nocapture"], payload, tz)
    return json.loads(output.split(b"RAW_ORACLE=", 1)[1].splitlines()[0])


def unix(text):
    return int(datetime.fromisoformat(text).replace(tzinfo=timezone.utc).timestamp())


def ics(uid, fields):
    body = ("BEGIN:VCALENDAR\nVERSION:2.0\nPRODID:-//Caldir//Test//EN\nBEGIN:VEVENT\n"
            f"UID:{uid}\nDTSTAMP:20260101T000000Z\n{fields}\nEND:VEVENT\nEND:VCALENDAR\n")
    return body.replace("\n", "\r\n")


def file(event, modified=1767225600):
    return {"ics": event, "modified": {"seconds": modified, "nanos": 0}}


def snapshot(start, end):
    return {"local": [], "remote": [], "known": [], "bases": [],
            "window": {"from": unix(start), "to": unix(end)}}


def golden():
    dates = [
        "DTSTART;VALUE=DATE:20260110",
        "DTSTART:20260111T000000Z",
        "DTSTART:20260110T000000",
        "DTSTART:20260109T230000Z\nDTEND:20260110T003000Z",
        "DTSTART:20260109T230000Z\nDURATION:PT90M",
        "DTSTART:20260109T230000Z\nDTEND:20260110T000000Z",
        "DTSTART:20260101T090000Z\nRRULE:FREQ=DAILY;COUNT=9",
        "DTSTART:20260101T090000Z\nRRULE:FREQ=DAILY;UNTIL=20260110T090000Z",
        "DTSTART:20260101T090000Z\nRRULE:FREQ=DAILY;COUNT=11\nEXDATE:20260110T090000Z",
        "DTSTART:20260101T090000Z\nRRULE:FREQ=DAILY;COUNT=2\nRDATE:20260110T090000Z",
        "DTSTART:20260103T090000Z\nRRULE:FREQ=WEEKLY;BYDAY=SA,SU",
        "DTSTART:20251213T090000Z\nRRULE:FREQ=MONTHLY;BYDAY=2SA",
        "DTSTART:20250110T090000Z\nRRULE:FREQ=YEARLY;BYMONTH=1;BYMONTHDAY=10",
        "DTSTART:20260110T090000Z\nRECURRENCE-ID:20260101T090000Z",
    ]
    for fields in dates:
        event = ics("a", fields)
        for history in ("new", "known", "base"):
            case = snapshot("2026-01-10", "2026-01-11")
            case["local"] = [file(event)]
            if history == "known":
                rid = "20260101T090000Z" if "RECURRENCE-ID" in fields else None
                case["known"] = [{"uid": "a", "recurrence_id": rid}]
            elif history == "base":
                case["bases"] = [event]
            yield case
    for zone, local, utc in [
        ("Europe/Stockholm", "20260329T023000", "20260329T013000Z"),
        ("Europe/Stockholm", "20261025T023000", "20261025T003000Z"),
        ("America/New_York", "20261101T013000", "20261101T053000Z"),
        ("Australia/Lord_Howe", "20261004T021500", "20261003T154500Z"),
        ("Eastern Standard Time", "20261101T013000", "20261101T053000Z"),
        ("GMT+0530", "20260110T143000", "20260110T090000Z"),
        ("W. Europe Standard Time", "20261025T023000", "20261025T003000Z"),
        ("/mozilla.org/20070129_1/Europe/Stockholm", "20260329T023000", "20260329T013000Z"),
    ]:
        case = snapshot("2026-01-01", "2027-01-01")
        prefix = "DTSTART:20260110T090000Z\nRECURRENCE-ID"
        case["local"] = [file(ics("a", f"{prefix};TZID={zone}:{local}"))]
        case["remote"] = [ics("a", f"{prefix}:{utc}")]
        yield case
        case = snapshot("2026-01-01", "2027-01-01")
        case["known"] = [{"uid": "a", "recurrence_id": f"TZID={zone}:{local}"}]
        case["remote"] = [ics("a", f"{prefix}:{utc}")]
        yield case
    for left, right in [
        ("PRIORITY:1", "PRIORITY:0"),
        ("CATEGORIES:Sales", "CATEGORIES:Meeting"),
        ("X-CUSTOM;VENDOR=1:detail", "X-CUSTOM:detail"),
        ("ATTENDEE;ROLE=REQ-PARTICIPANT;CN=Lee:mailto:lee@example.test",
         "ATTENDEE;CN=Lee;ROLE=REQ-PARTICIPANT:mailto:lee@example.test"),
        ("ATTENDEE;PARTSTAT=DECLINED:mailto:lee@example.test",
         "ATTENDEE;PARTSTAT=ACCEPTED:mailto:lee@example.test"),
        ("ORGANIZER;CN=Sam:MAILTO:sam@example.test", "ORGANIZER;CN=Sam:mailto:sam@example.test"),
        ("BEGIN:VALARM\nTRIGGER:-PT10M\nACTION:DISPLAY\nDESCRIPTION:Reminder\nEND:VALARM",
         "BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT10M\nDESCRIPTION:Reminder\nEND:VALARM"),
        ("BEGIN:VALARM\nTRIGGER:-PT10M\nACTION:AUDIO\nEND:VALARM",
         "BEGIN:VALARM\nTRIGGER:-PT15M\nACTION:AUDIO\nEND:VALARM"),
        ("DTEND:20260110T100000Z", "DTEND;TZID=Europe/Stockholm:20260110T110000"),
        ("SUMMARY:\nDESCRIPTION:\nLOCATION:", "STATUS:CONFIRMED"),
        ("SUMMARY:First\\nSecond", "SUMMARY:First\\NSecond"),
        ("DURATION:PT90M", "DTEND:20260110T103000Z"),
        ("ATTACH;SIZE=12:https://example.test/file", "ATTACH:https://example.test/file"),
        ("ATTACH;VALUE=BINARY;ENCODING=BASE64:SGVsbG8=", "TRANSP:OPAQUE"),
        ("RRULE:FREQ=DAILY\nEXDATE:20260112T090000Z,20260111T090000Z",
         "RRULE:FREQ=DAILY\nEXDATE:20260111T090000Z\nEXDATE:20260112T090000Z"),
    ]:
        case = snapshot("2026-01-01", "2027-01-01")
        prefix = "DTSTART:20260110T090000Z\n"
        case["local"] = [file(ics("a", prefix + left))]
        case["remote"] = [ics("a", prefix + right)]
        yield case
    for day, hour in [("2026-03-29", 7), ("2026-03-29", 8), ("2026-10-25", 8)]:
        case = snapshot(f"{day}T0{hour}:00", f"{day}T0{hour}:30")
        case["local"] = [file(ics("z", "DTSTART;TZID=Europe/Stockholm:20260101T090000\nRRULE:FREQ=DAILY"))]
        yield case


def recurrence_sweep(oracle):
    patterns = [
        ("2024-01-01", "DAILY;INTERVAL=3;COUNT=60"),
        ("2024-01-01", "DAILY;BYDAY=MO,WE,FR;UNTIL=20240401T090000Z"),
        ("2024-01-01", "WEEKLY;INTERVAL=2;BYDAY=MO,SU;WKST=SU"),
        ("2024-01-01", "WEEKLY;INTERVAL=2;BYDAY=MO,SU;WKST=MO"),
        ("2024-01-31", "MONTHLY;COUNT=5"),
        ("2024-01-26", "MONTHLY;BYDAY=-1FR"),
        ("2024-01-09", "MONTHLY;INTERVAL=2;BYDAY=2TU"),
        ("2024-01-31", "MONTHLY;BYMONTHDAY=-1"),
        ("2024-01-01", "YEARLY;BYMONTH=1,3,6;BYMONTHDAY=1"),
        ("2024-02-29", "YEARLY;BYMONTH=2;BYMONTHDAY=-1"),
        ("2024-01-01", "HOURLY;INTERVAL=26;COUNT=227"),
        ("2024-01-01", "HOURLY;BYHOUR=9,12;BYMINUTE=0,45;BYSETPOS=-1;COUNT=150"),
        ("2024-01-01", "DAILY;INTERVAL=7;BYHOUR=9,12;BYMINUTE=0,15;BYSECOND=0,30;COUNT=85"),
        ("2024-01-01", "WEEKLY;BYDAY=MO,WE,FR;BYSETPOS=1,-1"),
        ("2024-01-31", "MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1"),
        ("2024-01-31", "MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=1,-1"),
        ("2024-01-01", "YEARLY;BYYEARDAY=1,59,60,-2,-1"),
        ("2024-01-01", "YEARLY;BYWEEKNO=1,2,-1;BYDAY=MO,WE"),
        ("2024-01-01", "YEARLY;BYDAY=1MO,20FR,-1SU"),
        ("2024-01-01", "MINUTELY;COUNT=20"),
        ("2024-01-01", "SECONDLY;COUNT=20"),
    ]
    for start, rule in patterns:
        event = ics("sweep", f"DTSTART:{start.replace('-', '')}T090000Z\nRRULE:FREQ={rule}")
        cases = []
        for offset in range(366):
            day = date(2024, 1, 1) + timedelta(days=offset)
            case = snapshot(day.isoformat(), (day + timedelta(days=1)).isoformat())
            case["local"] = [file(event)]
            cases.append(case)
        compare(oracle, cases)
    print(f"{len(patterns) * 366} leap-year recurrence windows matched Rust")


def local_day(zone):
    for hour in (22, 23):
        case = snapshot(f"2026-10-25T{hour}:00", f"2026-10-25T{hour}:30")
        case["window"]["local_zone"] = zone
        case["local"] = [file(ics("a", "DTSTART;VALUE=DATE:20261024\nRRULE:FREQ=DAILY;COUNT=2"))]
        yield case
    for start, end in [("2026-03-28T23:00", "2026-03-28T23:01"),
                       ("2026-03-29T22:00", "2026-03-29T22:01"),
                       ("2026-03-29T07:00", "2026-03-29T07:01")]:
        for fields in ["DTSTART;VALUE=DATE:20260329", "DTSTART:20260329T090000",
                       "DTSTART;VALUE=DATE:20260328\nRRULE:FREQ=DAILY;UNTIL=20260329"]:
            case = snapshot(start, end)
            case["window"]["local_zone"] = zone
            case["local"] = [file(ics("a", fields))]
            yield case


def transitions(oracle):
    total = 0
    for zone, day in [("Europe/Stockholm", "2026-03-29"), ("Europe/Stockholm", "2026-10-25"),
                      ("America/New_York", "2026-03-08"), ("America/New_York", "2026-11-01"),
                      ("Australia/Lord_Howe", "2026-04-05"), ("Australia/Lord_Howe", "2026-10-04"),
                      ("Pacific/Apia", "2011-12-30")]:
        origin = date.fromisoformat(day) - timedelta(days=1)
        patterns = [
            f"DTSTART;VALUE=DATE:{origin:%Y%m%d}\nRRULE:FREQ=DAILY;COUNT=4",
            f"DTSTART:{origin:%Y%m%d}T023000\nRRULE:FREQ=DAILY;COUNT=4\nDURATION:PT45M",
            f"DTSTART:{origin:%Y%m%d}T014500\nRRULE:FREQ=DAILY;COUNT=4\nDURATION:PT10M",
            f"DTSTART:{origin:%Y%m%d}T021500\nRRULE:FREQ=DAILY;COUNT=4\nDURATION:PT10M",
            f"DTSTART;TZID={zone}:{origin:%Y%m%d}T013000\nRRULE:FREQ=DAILY;COUNT=4\nDURATION:PT45M",
            f"DTSTART;TZID={zone}:{origin:%Y%m%d}T003000\nRRULE:FREQ=HOURLY;COUNT=80\nDURATION:PT10M",
            f"DTSTART;TZID={zone}:{origin:%Y%m%d}T020000\nRRULE:FREQ=DAILY;COUNT=4\nDURATION:P1D",
        ]
        cases = []
        for minutes in range(-14 * 60, 17 * 60, 15):
            case = snapshot(day, (date.fromisoformat(day) + timedelta(days=1)).isoformat())
            case["window"].update(local_zone=zone, to=case["window"]["from"] + minutes * 60 + 60)
            case["window"]["from"] += minutes * 60
            case["local"] = [file(ics(str(i), fields)) for i, fields in enumerate(patterns)]
            cases.append(case)
        compare(oracle, cases, zone)
        total += len(cases)
    print(f"{total} transition windows matched Rust")


def compare(oracle, cases, tz="UTC"):
    expected = diff(oracle, cases, tz)
    actual = diff(BLOOD, cases)
    for index, (case, rust, blood) in enumerate(zip(cases, expected, actual, strict=True)):
        if rust != blood:
            raise AssertionError(f"case {index}\n{case}\nRust {rust}\nBlood {blood}")


def edit(state, rng, step):
    # The two calendars are indexed by UID for singles and by UID + slot for the series.
    uid = rng.choice(["a", "b", "c", "series", "override"])
    side = rng.choice(["local", "remote"])
    if rng.randrange(4) == 0:
        state[side].pop(uid, None)
        return
    fields = ["DTSTART:20260110T090000Z"]
    if uid == "series":
        fields.append("RRULE:FREQ=DAILY;COUNT=3")
    if uid == "override":
        fields.append("RECURRENCE-ID:20260111T090000Z")
    if rng.randrange(6) == 0:
        fields.append("STATUS:CANCELLED")
    if rng.randrange(3) == 0:
        fields.append("CLASS:PRIVATE")
    fields.append(f"SUMMARY:{side} revision {step}")
    fields.append(f"LAST-MODIFIED:20260101T0000{step:02}Z")
    event = ics("series" if uid == "override" else uid, "\n".join(fields))
    state[side][uid] = file(event, 1767225600 + step) if side == "local" else event


def request(state, dormant):
    case = snapshot("2026-02-01", "2026-02-02") if dormant else snapshot("2026-01-01", "2026-02-01")
    case["local"] = list(state["local"].values())
    if not dormant:
        case["remote"] = list(state["remote"].values())
    case["bases"] = list(state["bases"].values())
    return case


def apply(state, plan, budget):
    keys = {side: list(state[side]) for side in ("local", "remote")}
    for direction, source, dest in (("incoming", "remote", "local"), ("outgoing", "local", "remote")):
        for change in plan[direction]:
            if budget == 0:
                return
            budget -= 1
            if change["action"] == "delete":
                uid = keys[dest][change[dest]]
                del state[dest][uid]
                continue
            uid = keys[source][change[source]]
            event = state[source][uid]
            if source == "local":
                event = event["ics"]
                if change["visibility"] and "\r\nCLASS:" not in event:
                    line = f"CLASS:{change['visibility'].upper()}\r\n"
                    event = event.replace("END:VEVENT", line + "END:VEVENT")
            state[dest][uid] = file(event) if dest == "local" else event
            state["bases"][uid] = event


def simulate(oracle, seeds):
    generators = [random.Random(seed) for seed in range(seeds)]
    states = [{"local": {}, "remote": {}, "bases": {}} for _ in generators]
    replicas = copy.deepcopy(states)
    for step in range(1, 37):
        requests, replay, budgets = [], [], []
        for i, rng in enumerate(generators):
            for _ in range(rng.randrange(1, 5) if step <= 32 else 0):
                before = rng.getstate()
                edit(states[i], rng, step)
                rng.setstate(before)
                edit(replicas[i], rng, step)
            dormant = step <= 32 and rng.randrange(7) == 0
            requests.append(request(states[i], dormant))
            replay.append(request(replicas[i], dormant))
            budgets.append(rng.choice([0, 1, 2, 100, 100]) if step <= 32 else 100)
        expected = diff(oracle, requests)
        actual = diff(BLOOD, replay)
        for seed, (rust, blood) in enumerate(zip(expected, actual, strict=True)):
            if rust != blood or (step == 36 and (blood["incoming"] or blood["outgoing"])):
                raise AssertionError(f"seed={seed} step={step} input={replay[seed]} Rust={rust} Blood={blood}")
            apply(states[seed], rust, budgets[seed])
            apply(replicas[seed], blood, budgets[seed])
            if states[seed] != replicas[seed]:
                raise AssertionError(f"state diverged for seed {seed} at step {step}")
    print(f"{seeds} histories, {36 * seeds} rounds matched and reached idle diffs")


def conformance():
    reference = ROOT / "target/release/caldir-evaluation"
    documents = [path.read_bytes() for path in sorted((ROOT / "blood/fixtures").glob("*.ics"))]
    documents.extend([
        ics("rfc-weekly", "DTSTART:19970805T090000Z\nRRULE:FREQ=WEEKLY;COUNT=4;INTERVAL=2;BYDAY=TU,SU;WKST=SU").encode(),
        ics("multivalue", 'DTSTART:20260701T000000Z\nATTENDEE;MEMBER="mailto:a@example.test","mailto:b@example.test":mailto:c@example.test').encode(),
        ics("mix", "DTSTART:20260701T000000Z\nSUMMARY:Crème\n brûlée").replace("Crème\r\n", "Crème\n").encode(),
    ])
    for document in documents:
        wire = execute([BLOOD, "roundtrip"], document)
        if execute([BLOOD, "roundtrip"], wire) != wire:
            raise AssertionError(f"unstable serialization: {wire}")
        if max(map(len, wire.split(b"\r\n"))) > 75:
            raise AssertionError("physical line exceeded 75 octets")
        before = execute([reference, "structure"], document)
        after = execute([reference, "structure"], wire)
        if before == b"REJECTED\n":
            if b"UID:multivalue" not in document or b'MEMBER="mailto:a@example.test","mailto:b@example.test"' not in wire:
                raise AssertionError(f"unexpected Rust parser rejection: {document}")
            print("RFC 5545 3.2.11 multi-value MEMBER preserved by Blood, rejected by Rust icalendar")
        if before != after:
            raise AssertionError(f"round trip changed Rust's parsed tree: {before!r} vs {after!r}")
    invalid = [b"", b"END:VCALENDAR", b" BEGIN:VCALENDAR", b"BEGIN:VCALENDAR\nEND:VEVENT",
               b"BEGIN:VCALENDAR\nP;FLAG:value\nEND:VCALENDAR",
               b'BEGIN:VCALENDAR\nP;CN="unclosed:x\nEND:VCALENDAR',
               b"BEGIN:VCALENDAR\nP:\xff\nEND:VCALENDAR", b"BEGIN:X\n" * 65 + b"END:X\n" * 65]
    for data in invalid:
        result = subprocess.run([BLOOD, "roundtrip"], input=data, capture_output=True, timeout=3)
        if result.returncode <= 0 or result.stdout:
            raise AssertionError(f"bad rejection: {data!r} {result!r}")
    print(f"{len(documents)} structure round trips, {len(invalid)} malformed inputs passed")


def rejected_snapshots():
    normal = ics("single", "DTSTART:20260110T090000Z")
    fields = [
        "DTSTART:20260110T090000Z\nDTEND:20260109T090000Z",
        "DTSTART:20260110T090000Z\nDTEND:20260110T093000Z\nDURATION:PT30M",
        "DTSTART:20260110T090000Z\nRRULE:FREQ=DAILY\nRRULE:FREQ=HOURLY",
        "DTSTART;TZID=UTC:20260110T090000Z",
        "DTSTART;TZID=../bad:20260110T090000",
        "DTSTART:20260110T090000Z\nUID:second",
        "DTSTART:20260110T090000Z\nDURATION:-P1D",
        "DTSTART:20260230T090000Z",
    ]
    cases = [{"local": [file(ics("event", value))]} for value in fields]
    cases.extend([
        {"known": [{"uid": "one", "recurrence_id": "TZID=Missing"}]},
        {"local": [file(normal), file(normal)]},
        {"remote": [normal, normal]},
        {"bases": [normal, normal]},
        {"window": {"from": 1, "to": 1}},
        {"local": [{"ics": normal, "modified": {"seconds": 0, "nanos": 1000000000}}]},
    ])
    valid = snapshot("2026-01-01", "2026-02-01")
    for changes in cases:
        payload = json.dumps([valid, valid | changes]).encode()
        result = subprocess.run([BLOOD, "raw-diff"], input=payload, capture_output=True, timeout=3)
        if result.returncode != 1 or result.stdout or not result.stderr.startswith(b"caldir-blood: "):
            raise AssertionError(f"invalid batch produced partial results or crashed: {changes} {result}")
    print(f"{len(cases)} invalid snapshot batches rejected without partial output")


def provider_errors():
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        env = {"HOME": folder, "XDG_CONFIG_HOME": folder, "PATH": folder}
        stub = root / "caldir-provider-blood-fixture"
        shell = shutil.which("sh")
        for program, expected in [
            ("exit 7", b"Provider exited"),
            ("""echo '{"status":"error","error":"access denied"}'""", b"access denied"),
            ("""echo '{"status":"success"}'""", b"Missing provider data"),
            ("""echo '{"status":"success","data":[]}{}'""", b"Invalid JSON"),
            ("""echo '{"status":"success","data":["bad"]}'""", b"Line 1"),
            (f"exec {shutil.which('sleep')} 30", b"timed out"),
        ]:
            stub.write_text(f"#!{shell}\nread -r request\n{program}\n")
            stub.chmod(0o700)
            result = subprocess.run([BLOOD, "preview"], env=env, capture_output=True, timeout=9)
            if result.returncode != 1 or result.stdout or expected not in result.stderr:
                raise AssertionError(f"{program}: {result}")
        print("provider exit, RPC, malformed payload and timeout checks passed")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seeds", type=int, default=256)
    args = parser.parse_args()
    if args.seeds <= 0:
        parser.error("seeds must be positive")
    conformance()
    rejected_snapshots()
    provider_errors()
    oracle = compile_oracle()
    cases = list(golden())
    if len({json.dumps(case, sort_keys=True) for case in cases}) != len(cases):
        raise AssertionError("duplicate golden snapshot")
    compare(oracle, cases)
    zone = "Europe/Stockholm"
    local_cases = list(local_day(zone))
    compare(oracle, local_cases, zone)
    print(f"{len(cases) + len(local_cases)} raw diff cases passed")
    recurrence_sweep(oracle)
    transitions(oracle)
    simulate(oracle, args.seeds)


if __name__ == "__main__":
    main()
