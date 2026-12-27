"""Exercise disk state, restart behavior, and real provider RPC in temporary directories."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from evaluate import BLOOD, ROOT, ics

DATES = ["--from", "2026-01-01", "--to", "2026-01-31"]
CONFIG = '[remote]\nprovider = "blood-fixture"\nfixture_id = "writable"\n'


def event(uid, title, extra="", date="20260110"):
    extra = f"\n{extra}" if extra else ""
    return ics(uid, f"DTSTART:{date}T090000Z\nSUMMARY:{title}{extra}")


def tree(root):
    return {p.relative_to(root): (p.stat().st_mtime_ns, p.read_bytes())
            for p in root.rglob("*") if p.is_file()}


class Sync(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.root = self.home / "calendars"
        self.local = self.root / "work"
        self.remote = self.home / "provider/events"
        self.remote.mkdir(parents=True)
        self.state = self.local / ".caldir/state"
        self.config = self.local / ".caldir/config.toml"
        self.config.parent.mkdir(parents=True)
        self.config.write_text(CONFIG)
        settings = self.home / ".config/caldir/config.toml"
        settings.parent.mkdir(parents=True)
        settings.write_text(f'calendar_dir = "{self.root}"\n')
        self.env = {"HOME": str(self.home), "XDG_CONFIG_HOME": str(settings.parent.parent),
                    "TZ": "UTC", "PATH": str(ROOT / "target/debug/examples"),
                    "CALDIR_PROVIDER_STORAGE_DIR": str(self.remote.parent)}

    def cli(self, *args, error=None):
        cmd = os.environ.get("CALDIR_BLOOD_BIN", BLOOD)
        proc = subprocess.run([cmd, *args], env=self.env, cwd=self.home,
                              capture_output=True, timeout=15, text=True)
        if error is not None:
            self.assertEqual(proc.returncode, 1, proc)
            self.assertFalse(proc.stdout, proc)
            self.assertIn(error, proc.stderr)
            return proc.stderr
        self.assertEqual(proc.returncode, 0, proc)
        return json.loads(proc.stdout)

    def sync(self, mode, *flags, error=None):
        return self.cli(mode, self.local, *DATES, *flags, error=error)

    def rust(self, mode):
        proc = subprocess.run([ROOT / "target/debug/caldir", mode, "-c", "work", *DATES],
                              env=self.env, cwd=self.home, capture_output=True, timeout=15, text=True)
        self.assertEqual(proc.returncode, 0, proc)
        return proc.stdout

    def idle(self):
        status = self.sync("status")
        self.assertEqual((status["incoming"], status["outgoing"]), ([], []))
        self.assertFalse(status["pending_push"])

    def base(self, key):
        return self.state / "bases" / (hashlib.sha256(key.encode()).hexdigest() + ".ics")

    def known(self):
        return (self.state / "known_event_ids").read_text().splitlines()

    def test_discovery_and_local_import(self):
        local = self.root / "personal"
        local.mkdir()
        (self.root / ".hidden").mkdir()
        (self.root / "alias").symlink_to(local)
        self.assertEqual([c["provider"] for c in self.cli("calendars", self.root)],
                         [None, "blood-fixture"])
        paths = self.cli("import", local, ROOT / "blood/fixtures/local.ics")
        self.assertEqual(len(paths), 2)
        self.assertEqual(len(self.cli("list", local)), 2)
        self.assertFalse((local / ".caldir").exists())
        self.cli("import", local, ROOT / "blood/fixtures/local.ics", error="Already present")
        self.cli("push", local, error="no remote")
        doc = self.home / "more.ics"
        doc.write_text(event("a", "Duplicate").replace("END:VCALENDAR",
                       "BEGIN:VEVENT\nUID:b\nDTSTART:20260110T090000Z\nSUMMARY:Duplicate\nEND:VEVENT\nEND:VCALENDAR"))
        files = self.cli("import", local, doc)
        self.assertEqual(len(set(files)), 2)
        self.assertEqual(len(self.cli("list", local)), 4)

    def test_push_update_uid_delete_and_provider_metadata(self):
        path = self.local / "one.ics"
        path.write_text(event("assign@fixture.test", "Draft", "CLASS:PRIVATE"))
        before = tree(self.home)
        self.assertEqual(self.sync("push", "--dry-run")["applied"], 0)
        self.assertEqual(tree(self.home), before)
        self.assertEqual(self.sync("push")["applied"], 1)
        uid = "assigned@fixture.test"
        self.assertIn(f"UID:{uid}", path.read_text())
        self.assertIn("X-FIXTURE-ID;REV=1:server", path.read_text())
        self.assertEqual(self.known(), [uid])
        self.assertTrue(self.base(uid).is_file())
        self.assertEqual(self.base(uid).stat().st_mode & 0o077, 0)
        path.write_text(event(uid, "Revision", "X-FIXTURE-ID:server"))
        self.assertEqual(self.sync("push")["applied"], 1)
        for file in [path, self.base(uid), *self.remote.glob("*.ics")]:
            text = file.read_text()
            for field in ["CLASS:PRIVATE", "X-FIXTURE-ID;REV=1:server", "SUMMARY:Revision"]:
                self.assertIn(field, text)
        self.idle()
        path.unlink()
        self.assertEqual(self.sync("push")["applied"], 1)
        self.assertFalse(list(self.remote.glob("*.ics")))
        self.assertEqual(self.known(), [uid])
        self.assertTrue(self.base(uid).exists())
        self.idle()

    def test_three_way_history_shared_with_rust(self):
        other = self.remote / "other.ics"
        other.write_text(event("test", "Original", "LAST-MODIFIED:20260102T000000Z"))
        self.assertEqual(self.sync("pull")["applied"], 1)
        path, = self.local.glob("*.ics")
        self.assertEqual(path.stat().st_mtime_ns, 1767312000000000000)
        self.assertIn("No changes", self.rust("status"))
        path.write_text(event("test", "Local"))
        os.utime(path, (1, 1))
        self.rust("push")
        self.assertIn("SUMMARY:Local", self.base("test").read_text())
        other, = self.remote.glob("*.ics")
        other.write_text(event("test", "Remote", "LAST-MODIFIED:20260103T000000Z"))
        path, = self.local.glob("*.ics")
        os.utime(path, (2000000000, 2000000000))
        self.assertEqual(self.sync("pull")["applied"], 1)
        self.assertIn("SUMMARY:Remote", path.read_text())
        other.unlink()
        self.assertEqual(self.sync("pull")["applied"], 1)
        self.assertFalse(path.exists())
        self.assertEqual(self.known(), ["test"])
        self.idle()

    def test_read_only_window_and_dry_run(self):
        self.config.write_text("read_only = true\n" + CONFIG)
        (self.remote / "r.ics").write_text(event("r", "Read"))
        (self.local / "l.ics").write_text(event("l", "Local"))
        before = tree(self.home)
        self.assertFalse(self.sync("status")["outgoing"])
        self.sync("push", "--force", error="Read-only")
        self.sync("pull", "--dry-run")
        self.assertEqual(tree(self.home), before)
        self.assertEqual(self.sync("pull")["applied"], 1)
        self.assertEqual(self.cli("pull", self.local, "--from", "2026-02-01",
                                  "--to", "2026-02-02")["applied"], 0)
        self.assertEqual(len(list(self.local.glob("*.ics"))), 2)
        zone = self.cli("status", self.local, "--from", "2026-03-29", "--to", "2026-03-29",
                        "--tz", "Europe/Stockholm")
        self.assertEqual(zone["from"], "2026-03-28T23:00:00Z")
        self.assertEqual(zone["to"], "2026-03-29T22:00:00Z")

    def test_legacy_history_and_recurrence(self):
        self.state.mkdir()
        key = "series__name__TZID=Europe/Stockholm:20260110T100000"
        (self.state / "known_event_ids").write_text(key + "\n")
        remote = self.remote / "override.ics"
        remote.write_text(event("series__name", "Moved", "RECURRENCE-ID:20260110T090000Z"))
        self.assertEqual(self.sync("status")["outgoing"][0]["action"], "delete")
        (self.local / "override.ics").write_bytes(remote.read_bytes())
        self.assertEqual(self.sync("pull")["applied"], 0)
        canonical = "series__name__20260110T090000Z"
        self.assertTrue(self.base(canonical).exists())
        self.assertEqual(self.known(), [canonical])
        self.idle()

    def test_windows_recurrence_labels_do_not_turn_legacy_history_into_deletes(self):
        self.state.mkdir()
        old = "series__TZID=Eastern Standard Time:20260110T040000"
        (self.state / "known_event_ids").write_text(old)
        remote = self.remote / "changed.ics"
        remote.write_text(event("series", "Moved", "RECURRENCE-ID:20260110T090000Z"))
        report = self.sync("status")
        self.assertEqual(report["outgoing"], [])
        self.assertEqual(report["incoming"][0]["action"], "create")
        self.assertEqual(self.sync("push")["applied"], 0)
        self.assertTrue(remote.exists())
        self.assertEqual(self.sync("pull")["applied"], 1)
        self.idle()

    def test_recurring_series_and_cancellation(self):
        self.cli("import", self.remote, ROOT / "blood/fixtures/remote.ics")
        self.assertEqual(self.sync("pull")["applied"], 4)
        key = "series@example.test__20260106T120000Z"
        self.assertIn(key, self.known())
        self.assertIn("STATUS:CANCELLED", self.base(key).read_text())
        self.assertEqual(self.sync("pull")["applied"], 0)
        self.idle()
        self.assertIn("No changes", self.rust("status"))

    def test_provider_rejection_keeps_other_successes(self):
        bad = self.local / "b.ics"
        for filename, uid in [("a", "first"), ("b", "reject@fixture.test"), ("c", "last")]:
            (self.local / f"{filename}.ics").write_text(event(uid, filename))
        self.sync("push", error="fixture rejected create")
        self.assertEqual(self.known(), ["first", "last"])
        self.assertEqual(len(list(self.remote.glob("*.ics"))), 2)
        self.assertEqual(len(self.sync("status")["outgoing"]), 1)
        bad.write_text(event("fixed", "b"))
        self.assertEqual(self.sync("push")["applied"], 1)
        self.idle()

    def test_mass_guards(self):
        for i in range(10):
            (self.local / f"{i}.ics").write_text(event(f"event-{i}", f"Event {i}"))
        self.sync("push", error="--force")
        self.assertFalse(list(self.remote.glob("*.ics")))
        self.assertEqual(self.sync("push", "--force")["applied"], 10)
        for path in self.local.glob("*.ics"):
            path.unlink()
        self.sync("push", error="--force")
        self.assertEqual(len(list(self.remote.glob("*.ics"))), 10)
        self.assertEqual(self.sync("push", "--force")["applied"], 10)
        self.assertEqual(len(self.known()), 10)

    def test_refuse_corrupt_inputs_and_busy_lock(self):
        valid = self.local / "file.ics"
        valid.write_text(event("test", "Title"))
        alias = self.local / "alias.ics"
        alias.symlink_to(valid)
        self.sync("push", error="symlink")
        alias.unlink()
        alias.write_bytes(valid.read_bytes())
        self.sync("push", error="Duplicate identity")
        alias.write_text("invalid")
        self.sync("push", error="alias.ics")
        alias.unlink()
        with (self.local / ".caldir/blood.lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.sync("push", error="blood.lock")
            self.cli("import", self.local, ROOT / "blood/fixtures/local.ics", error="blood.lock")
        self.config.write_text('[remote]\nprovider="../test"\n')
        self.sync("push", error="Invalid provider")
        self.config.write_text(CONFIG + 'event="ignored"\n')
        self.sync("push", error="Reserved")
        self.assertFalse(list(self.remote.glob("*.ics")))

    def stub(self, body):
        binary = self.home / "caldir-provider-test"
        binary.write_text(f"#!{os.sys.executable}\nimport json,sys\nfrom pathlib import Path\n"
                          "request=json.loads(sys.stdin.read())\n" + body)
        binary.chmod(0o700)
        self.env["PATH"] = str(self.home)
        self.config.write_text('[remote]\nprovider="test"\naccount="demo"\nnumber=7\n')

    def test_ambiguous_write_is_not_repeated(self):
        self.stub("""p = request['params']
assert p['account']=='demo' and p['number']==7 and 'remote' not in p
if request['command']=='list_events':
    print(json.dumps({'status':'success','data':[]}))
else:
    assert request['command']=='create_event' and 'UID:local' in p['event']
    with open('attempts','a') as log: log.write('1')
    print('malformed')
""")
        path = self.local / "event.ics"
        path.write_text(event("local", "Original"))
        before = path.read_bytes()
        self.assertIn("pending-push.json", self.sync("push", error="Invalid JSON"))
        self.assertEqual((self.state / "pending-push.json").stat().st_mode & 0o077, 0)
        self.assertTrue(self.sync("status")["pending_push"])
        self.sync("push", error="Uncertain previous push")
        self.assertEqual((self.home / "attempts").read_text(), "1")
        self.assertEqual(path.read_bytes(), before)
        self.assertEqual(list((self.state / "bases").iterdir()), [])

    def test_duplicate_remote_identity_blocks_pull(self):
        self.stub(f"print(json.dumps({{'status':'success','data':[{event('dup', 'Test')!r}]*2}}))")
        self.sync("pull", error="Duplicate identity")
        self.assertFalse(self.state.exists())
        self.assertFalse(list(self.local.glob("*.ics")))

    def test_provider_identity_collision_blocks_push(self):
        self.stub(f"""data = [] if request['command']=='list_events' else {event("other", "Oops")!r}
print(json.dumps({{'status':'success','data':data}}))
""")
        for name in ["first", "other"]:
            (self.local / f"{name}.ics").write_text(event(name, name))
        before = [p.read_bytes() for p in self.local.glob("*.ics")]
        self.sync("push", error="conflicting identity")
        self.assertTrue(self.sync("status")["pending_push"])
        self.assertEqual(before, [p.read_bytes() for p in self.local.glob("*.ics")])

    def test_corrupt_state_and_symlink(self):
        self.state.symlink_to(self.remote)
        self.sync("pull", error="symlink")
        self.state.unlink()
        base = self.base("wrong")
        base.parent.mkdir(parents=True)
        base.write_text(event("right", "Original"))
        self.sync("pull", error="Base identity")
        self.assertFalse(list(self.local.glob("*.ics")))

    def test_config_change_blocks_push(self):
        self.stub("""Path("calendars/work/.caldir/config.toml").write_text("read_only = true")
print('{"status":"success","data":[]}')
""")
        (self.local / "event.ics").write_text(event("local", "Original"))
        self.sync("push", error="configuration changed")
        self.assertFalse(self.state.exists())

    def test_provider_metadata_on_repeated_properties(self):
        path = self.local / "repeat.ics"
        path.write_text(event("repeat", "Updated", "X-ID:first\nX-ID;LOCAL=1:second"))
        remote = event("repeat", "Old", 'X-ID;LABEL="one;two":prior\nX-VENDOR:kept')
        self.stub(f"""if request['command']=='list_events':
    data = [{remote!r}]
else:
    assert request['command']=='update_event'
    data = request['params']['event']
print(json.dumps({{'status':'success','data':data}}))
""")
        self.assertEqual(self.sync("push")["applied"], 1)
        text = path.read_text()
        self.assertIn('X-ID;LABEL="one;two":first', text)
        self.assertIn('X-ID;LOCAL=1;LABEL="one;two":second', text)
        self.assertIn("X-VENDOR:kept", text)

    def test_concurrent_edit_during_provider_write(self):
        self.stub("""if request['command']=='list_events':
    data = []
else:
    Path("calendars/work/event.ics").write_text("edited during request")
    data = request['params']['event']
print(json.dumps({'status':'success','data':data}))
""")
        path = self.local / "event.ics"
        path.write_text(event("local", "Original"))
        self.sync("push", error="changed since planning")
        self.assertEqual(path.read_text(), "edited during request")
        self.assertTrue((self.state / "pending-push.json").exists())
        self.assertFalse(self.base("local").exists())

    def test_concurrent_local_edit_blocks_pull(self):
        self.stub("""Path("calendars/work/event.ics").write_text("new edit")
print('{"status":"success","data":[]}')
""")
        path = self.local / "event.ics"
        path.write_text(event("local", "Original"))
        self.state.mkdir()
        (self.state / "known_event_ids").write_text("local")
        self.sync("pull", error="changed since planning")
        self.assertEqual(path.read_text(), "new edit")


if __name__ == "__main__":
    unittest.main(verbosity=2)
