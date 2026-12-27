"""Exercise the installed command surface using isolated calendars and local providers."""
from datetime import datetime, timezone
import hashlib
import io
import json
import os
import platform
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest

from evaluate import ROOT, ics
from sync_tests import CONFIG, DATES, event, tree

TARGET = ROOT / "target"
BIN = Path(os.environ.get("CALDIR_CLI_BIN", TARGET / "blood-cli/caldir"))
RUST = TARGET / "debug/caldir"
UTC = Path(os.environ.get("CALDIR_UTC_REF", RUST))
COMMANDS = ("connect status pull push sync events today week new discard invites rsvp "
            "config calendars doctor update completions").split()


class Cli(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.local = self.home / "cal/work"
        self.remote = self.home / "provider/events"
        self.cfg = self.home / ".config/caldir/config.toml"
        self.metadata = self.local / ".caldir/config.toml"
        self.cfg.parent.mkdir(parents=True)
        self.remote.mkdir(parents=True)
        self.env = {"TZ": "UTC", "HOME": str(self.home), "XDG_CONFIG_HOME": str(self.home / ".config"),
                    "CALDIR_PROVIDER_STORAGE_DIR": str(self.remote.parent),
                    "PATH": str(TARGET / "debug/examples")}

    def setup_cal(self):
        self.metadata.parent.mkdir(parents=True)
        self.metadata.write_text('name = "Work 📅"\ncolor = "#f00"\n' + CONFIG)
        self.cfg.write_text('calendar_dir = "~/cal"\ndefault_calendar="work"\n'
                            'default_reminders=["10m","1h"]\n')

    def cli(self, *args, binary=BIN, stdin="", code=0):
        p = subprocess.run([binary, *args], cwd=self.home, env=self.env,
                           input=stdin, capture_output=True, timeout=15, text=True)
        self.assertEqual(p.returncode, code, (args, p.stdout[:300], p.stderr[:600]))
        return p.stdout, p.stderr

    def compare(self, *args, binary=RUST, code=0):
        actual = self.cli(*args, code=code)
        expected = self.cli(*args, binary=binary, code=code)
        self.assertEqual(actual, expected, args)
        return actual[0]

    def stub(self, name, script):
        path = self.home / name
        path.write_text(f"#!{sys.executable}\nimport json,sys\nfrom pathlib import Path\n" + script)
        path.chmod(0o700)
        self.env["PATH"] = str(self.home)

    def test_surface(self):
        self.compare("--help")
        self.compare("-V")
        for name in COMMANDS:
            self.compare(name, "--help")
            self.compare("help", name)
        for shell in ["bash", "elvish", "fish", "powershell", "zsh"]:
            self.compare("completions", shell)
        self.compare("--timeout", "5s", "completions", "bash")
        self.compare("status", "--json", code=1)
        self.compare("connect", code=1)
        self.compare("connect", "unknown", code=1)
        for args in [["new", "-r", "5m", "--no-reminders"], ["sync", "--bad"], ["--timeout", "bad", "status"]]:
            self.cli(*args, code=2)

    def test_config_and_discovery(self):
        for args in (["config"], ["--json", "config"], ["calendars"], ["calendars", "--json"]):
            self.compare(*args)
        self.compare("events", code=1)
        self.setup_cal()
        (self.home / "cal/personal").mkdir()
        (self.home / "cal/.hidden").mkdir()
        self.compare("calendars")
        self.compare("calendars", "--json")
        self.compare("config")
        self.compare("config", "--json")
        self.compare("doctor")
        self.compare("status", "-c", "personal")
        self.compare("status", "-c", "unknown")

    def test_new_description_reminders_and_doctor(self):
        self.setup_cal()
        (self.home / "cal/personal").mkdir()
        body = "Bring the card, and the form.\nSecond line; with: punctuation"
        args = ["new", "Dentist", "--start", "2026-03-21", "--description", body, "--no-reminders"]
        out, _ = self.cli(*args)
        self.assertIn("~/cal/work/2026-03-21__dentist.ics", out)
        path, = self.local.glob("*.ics")
        self.assertNotIn("VALARM", path.read_text())
        self.cli("new", "Meeting", "-s", "2026-03-22T11:50", "-d", "45m", "-l", "Room A")
        value = self.compare("--json", "events", "--from", "2026-03-01", "--to", "2026-03-31", binary=UTC)
        dentist, meeting = json.loads(value)
        self.assertEqual(dentist["description"], body)
        self.assertEqual(meeting["end"], "2026-03-22T12:35:00+00:00")
        self.assertEqual([e["minutes_before_start"] for e in meeting["reminders"]], [60, 10])
        self.cli("new", "Coffee", "-Cpersonal", "-s", "tomorrow 6pm", "-r10m", "-r", "2h")
        self.assertIn("T1800", next((self.home / "cal/personal").glob("*.ics")).name)
        self.cli("new", "Bad", "-s", "2026-02-30", code=1)
        self.cli("new", "Bad", "-s", "2026-03-22", "-e", "2026-03-23T15:00", code=1)
        (self.local / "copy.ics").write_bytes(path.read_bytes())
        self.compare("doctor")

    def test_agenda(self):
        self.setup_cal()
        other = self.home / "cal/personal"
        other.mkdir()
        series = ics("s", "SUMMARY:Series\nDTSTART;TZID=Europe/Stockholm:20260101T120000\n"
                     "DTEND;TZID=Europe/Stockholm:20260101T124500\nRRULE:FREQ=DAILY;COUNT=4\n"
                     "EXDATE;TZID=Europe/Stockholm:20260102T120000\nRDATE;TZID=Europe/Stockholm:20260105T120000")
        (self.local / "series.ics").write_text(series)
        (self.local / "skip.ics").write_text(event("s", "Cancelled", "STATUS:CANCELLED\nRECURRENCE-ID:20260103T110000Z", "20260103"))
        (self.local / "move.ics").write_text(event("s", "Moved", "RECURRENCE-ID:20260104T110000Z", "20260106"))
        (other / "trip.ics").write_text(ics("trip", "SUMMARY:Trip\nDTSTART;VALUE=DATE:20251228\nDTEND;VALUE=DATE:20260103"))
        (other / "mtg.ics").write_text(event("a", "Meeting", "CLASS:PRIVATE\nSTATUS:TENTATIVE\nTRANSP:TRANSPARENT\n"
                    "ATTACH;FMTTYPE=text/plain:https://example.test/a\nX-FOO;BAR=baz:qux"))
        self.compare("events", *DATES, "-c", "work,personal", binary=UTC)
        value = self.compare("events", *DATES, "--json", "--calendar=work", "-c", "personal", binary=UTC)
        self.assertEqual([v["title"] for v in json.loads(value)], ["Trip", "Series", "Series", "Moved", "Meeting"])

    def test_today_week_invites_rsvp(self):
        self.setup_cal()
        self.metadata.write_text(CONFIG + 'blood-fixture_account="me@example.test"\n')
        day = datetime.now(timezone.utc).strftime("%Y%m%d")
        path = self.local / (datetime.now(timezone.utc).strftime("%Y-%m-%d") + "T0900__plan.ics")
        path.write_text(event("plan", "Plan", "ORGANIZER;CN=Host:mailto:host@example.test\n"
                    "ATTENDEE;CN=Me;PARTSTAT=NEEDS-ACTION:mailto:me@example.test\nSEQUENCE:5", day))
        for cmd in ("today", "week", "invites", "events"):
            self.compare(cmd, binary=UTC)
            self.compare(cmd, "-cwork", "--json", binary=UTC)
        self.assertIn("→ maybe", self.cli("rsvp", path, "m")[0])
        self.assertEqual(self.cli("invites", "--json")[0], "[]\n")
        self.compare("invites", "-a", binary=UTC)
        self.compare("invites", "--all", "--json", binary=UTC)
        self.assertIn("SEQUENCE:5", path.read_text())
        self.assertIn("LAST-MODIFIED:", path.read_text())
        self.cli("rsvp", path, "yes")
        self.assertIn("PARTSTAT=ACCEPTED", path.read_text())

    def test_sync_and_discard(self):
        self.setup_cal()
        (self.remote / "a.ics").write_text(event("a", "From remote"))
        (self.local / "b.ics").write_text(event("b", "Local"))
        self.compare("status", "--timeout", "5s", *DATES)
        report, _ = self.cli("sync", "-cwork", *DATES)
        self.assertIn("Pulled: 1 created", report)
        self.assertIn("Pushed: 1 created", report)
        self.assertIn("No changes", self.compare("status", *DATES))
        self.compare("pull", *DATES)
        self.compare("push", *DATES)
        self.compare("discard", "--force", *DATES)
        next(self.local.glob("*__local.ics")).write_text(event("b", "Changed"))
        next(self.local.glob("*from-remote.ics")).unlink()
        (self.local / "c.ics").write_text(event("c", "Unsent"))
        before = tree(self.home)
        self.cli("discard", *DATES, stdin="n\n")
        self.assertEqual(tree(self.home), before)
        self.assertIn("Discarded 3 changes", self.cli("discard", "--force", *DATES)[0])
        self.assertIn("No changes", self.compare("status", *DATES))

    def test_discard_confirms_all_calendars_once(self):
        self.setup_cal()
        other = self.local.parent / "personal"
        shutil.copytree(self.local, other)
        files = [self.local / "one.ics", other / "two.ics"]
        for path in files:
            path.write_text(event(path.stem, "Unsent"))
        before = tree(self.home)
        self.cli("discard", *DATES, stdin="n\n")
        self.assertEqual(tree(self.home), before)
        out, err = self.cli("discard", *DATES, stdin="y\n")
        self.assertEqual(err.count("Discard 2 changes?"), 1)
        self.assertIn("Discarded 2 changes", out)
        self.assertFalse(any(path.exists() for path in files))

    def test_discard_rejects_changed_history(self):
        self.setup_cal()
        path = self.local / "one.ics"
        path.write_text(event("one", "Unsent"))
        self.stub("caldir-provider-blood-fixture", """assert json.load(sys.stdin)['command']=='list_events'
state=Path('cal/work/.caldir/state')
state.mkdir()
(state/'known_event_ids').write_text('one')
print(json.dumps({'status':'success','data':[]}))
""")
        _, err = self.cli("discard", "--force", *DATES, code=1)
        self.assertIn("Sync history changed", err)
        self.assertTrue(path.exists())

    def test_calendar_failure_and_timeout(self):
        self.setup_cal()
        other = self.home / "cal/personal/.caldir"
        other.mkdir(parents=True)
        (other / "config.toml").write_text(CONFIG)
        (self.home / "cal/personal/missing-uid.ics").write_text(ics("a", "DTSTART:20260101T090000Z").replace("UID:a\r\n", ""))
        for mode in ["status", "sync"]:
            out, err = self.cli(mode, *DATES)
            self.assertFalse(err)
            self.assertIn("missing-uid.ics", out)
            self.assertIn("No changes", out)
        self.stub("caldir-provider-blood-fixture", "import time\ntime.sleep(20)\n")
        out, _ = self.cli("status", "--timeout=100ms", "-cwork")
        self.assertNotIn("No changes", out)

    def test_update_in_temporary_install(self):
        binary = self.home / "caldir"
        shutil.copy2(BIN, binary)
        tar = shutil.which("tar")
        (self.home / "tar").symlink_to(tar)
        (self.home / "gzip").symlink_to(shutil.which("gzip"))
        self.stub("curl", """sys.stdout.buffer.write(Path('release' if sys.argv[-1].endswith('/latest') else 'archive').read_bytes())\n""")
        name = f"caldir-{platform.machine()}-unknown-linux-musl.tar.gz"
        release = self.home / "release"
        version = self.cli("--version")[0].split()[-1]
        release.write_text(json.dumps({"tag_name": "v" + version}))
        self.assertIn("Already up to date", self.cli("update", binary=binary)[0])
        with tarfile.open(self.home / "archive", "w:gz") as tf:
            for leaf in ["caldir", "caldir-provider-unused"]:
                contents = BIN.read_bytes() + b"updated"
                info = tarfile.TarInfo(f"./{leaf}")
                info.size = len(contents)
                tf.addfile(info, io.BytesIO(contents))
        asset = {"name": name, "browser_download_url": "https://github.com/t4t5/caldir/releases/download/v1/" + name,
                 "digest": "sha256:wrong"}
        release.write_text(json.dumps({"tag_name": "v1", "assets": [asset]}))
        self.assertIn("checksum", self.cli("update", binary=binary, code=1)[1])
        self.assertEqual(binary.read_bytes(), BIN.read_bytes())
        asset["digest"] = "sha256:" + hashlib.sha256((self.home / "archive").read_bytes()).hexdigest()
        release.write_text(json.dumps({"tag_name": "v1", "assets": [asset]}))
        self.assertIn("Updated to v1", self.cli("update", binary=binary)[0])
        self.assertEqual(binary.read_bytes(), contents)
        self.assertFalse((self.home / "caldir-provider-unused").exists())

    def test_timezone_and_filename(self):
        self.setup_cal()
        self.env["TZ"] = "Europe/Stockholm"
        title = "Café ☕️ meeting"
        self.cli("new", title, "-s", "July 15 2026 9:30am", "-d45m")
        path = self.local / "2026-07-15T0930__cafe-meeting.ics"
        text = path.read_text()
        self.assertIn("BEGIN:VTIMEZONE", text)
        self.assertIn("RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU", text)
        self.assertIn("TZOFFSETTO:+0200", text)
        report = self.cli("events", "--from", "2026-07-15", "--to", "2026-07-15", "--json")[0]
        self.assertEqual(json.loads(report)[0]["end"], "2026-07-15T10:15:00+02:00")
        self.compare("status", "--from", "2026-07-15", "--to", "2026-07-15")

    def test_change_details(self):
        self.setup_cal()
        extras = ("ATTENDEE;CN=Me;PARTSTAT=NEEDS-ACTION:mailto:me@example.test\n"
                  "X-ID;REV=1:value\nLOCATION:Room B\nCLASS:PRIVATE")
        (self.remote / "one.ics").write_text(event("x", "Original", extras))
        self.cli("pull", *DATES)
        path, = self.local.glob("*.ics")
        path.write_text(event("x", "Revision", extras.replace("NEEDS-ACTION", "ACCEPTED")
                              .replace("REV=1", "REV=2").replace("Room B", "Room C") +
                              "\nBEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT5M\nEND:VALARM"))
        self.compare("status", *DATES, "-v")
        self.cli("push", *DATES)
        self.assertIn("No changes", self.compare("status", *DATES))
        self.assertTrue((self.local / "2026-01-10T0900__revision.ics").exists())

    def test_guarded_sync_still_pulls(self):
        self.setup_cal()
        for index in range(10):
            (self.local / f"{index}.ics").write_text(event(f"id{index}", "Draft"))
        (self.remote / "remote.ics").write_text(event("outside", "Remote"))
        report = self.cli("sync", *DATES)[0]
        self.assertIn("10 new events", report)
        self.assertIn("re-run with --force", report)
        self.assertIn("Pulled: 1 created", report)
        self.assertEqual(len(list(self.remote.glob("*.ics"))), 1)
        self.assertIn("Pushed: 10 created", self.cli("sync", *DATES, "--force")[0])
        self.assertIn("No changes", self.compare("status", *DATES))

    def test_connect_setup_and_listing(self):
        self.stub("caldir-provider-test", """r=json.load(sys.stdin)
p=r['params']
if r['command']=='connect':
    assert not p['options']['hosted']
    if p['data']:
        assert p['data']=={'label':'Local fixture'}
        data={'status':'done','account_identifier':'test@example.test'}
    else:
        data={'status':'needs_input','step':'needs_setup','instructions':'Local fixture',
              'fields':[{'id':'label','field_type':'text','label':'Label'}]}
elif r['command']=='list_calendars':
    assert p=={'account_identifier':'test@example.test'}
    data=[{'name':'Office Hours','read_only':False,'remote':{'provider':'test','test_account':'test@example.test','number':3}},
          {'name':'Other','read_only':True,'remote':{'provider':'test','number':4}}]
else:
    assert r['command']=='list_events' and p['number']==3
    data=[]
print(json.dumps({'status':'success','data':data}))
""")
        self.cfg.write_text('# Keep me\ncalendar_dir="~/cal"\n')
        args = ["connect", "test", "--hosted=false"]
        out, _ = self.cli(*args, stdin="Local fixture\n1\n")
        self.assertIn("office-hours/ (created)", out)
        self.assertIn("No changes", out)
        self.assertIn("# Keep me", self.cfg.read_text())
        self.assertIn("office-hours", self.compare("config", "--json"))
        self.compare("calendars", "--json")
        self.cli(*args, stdin="Local fixture\n0\n")
        self.assertEqual(len(list((self.home / "cal").iterdir())), 1)

    def test_connect_redirect(self):
        self.stub("caldir-provider-test", """import os,subprocess
p=json.load(sys.stdin)['params']
uri=p['options']['redirect_uri']
assert uri.startswith('http://localhost:')
scenario=os.environ['CALLBACK']
hosted=scenario=='hosted'
assert p['options']['hosted']==hosted
if not p['data']:
    code='import urllib.request,sys; urllib.request.urlopen(sys.argv[1],timeout=3).read()'
    query='?access_token=fixtureA&refresh_token=fixtureB&expires_in=3600' if hosted else '?code=fixture%2Bcode&state='+scenario
    subprocess.Popen([sys.executable,'-c',code,uri+query],
                     stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    data={'status':'needs_input'}
    if hosted:
        data.update(step='hosted_o_auth',url='https://example.test')
    else:
        data.update(step='o_auth_redirect',authorization_url='https://example.test',state='fixture')
else:
    if hosted:
        assert p['data']=={'access_token':'fixtureA','refresh_token':'fixtureB','expires_in':'3600'}
    else:
        assert p['data']=={'state':'fixture','code':'fixture+code','redirect_uri':uri}
    data={'status':'done','calendars':[]}
print(json.dumps({'status':'success','data':data}))
""")
        for mode in ["fixture", "hosted", "mismatch"]:
            with self.subTest(mode=mode):
                self.env["CALLBACK"] = mode
                hosted = "true" if mode == "hosted" else "false"
                out, err = self.cli("connect", "test", "--hosted", hosted, code=int(mode == "mismatch"))
                if mode == "mismatch":
                    self.assertIn("state mismatch", err)
                else:
                    self.assertIn("No calendars found", out)
                for value in ["fixture+code", "fixtureA", "fixtureB"]:
                    self.assertNotIn(value, out + err)


if __name__ == "__main__":
    unittest.main(verbosity=2)
