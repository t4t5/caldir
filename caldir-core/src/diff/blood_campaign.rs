use std::fmt::Write;

use chrono::{Duration, TimeZone};

use super::*;
use crate::test_utils::test_calendar;
use crate::{EventTime, Recurrence};

const MASTER_STATES: usize = 8;
const OVERRIDE_STATES: usize = 10;

#[test]
fn export_recurrence_oracle() {
    let Some(path) = std::env::var_os("CALDIR_BLOOD_ORACLE") else {
        return;
    };
    let mut source = format!(
        "namespace caldir\n\nconst MASTERS: u64 = {MASTER_STATES}\nconst OVERRIDES: u64 = {OVERRIDE_STATES}\n\nfn recurrence_oracle(index: u64) -> str {{\n    match index {{\n",
    );
    let mut index = 0;
    for past in [false, true] {
        for master in 0..MASTER_STATES {
            for exception in 0..OVERRIDE_STATES {
                let encoded = serde_json::to_string(&row(past, master, exception).to_string())
                    .unwrap()
                    .replace('$', "$$");
                writeln!(source, "        {index} => {encoded},").unwrap();
                index += 1;
            }
        }
    }
    source.push_str("        _ => \"\",\n    }\n}\n");
    std::fs::write(path, source).unwrap();
}

fn row(past: bool, master_mode: usize, override_mode: usize) -> Value {
    let (_tmp, calendar) = test_calendar();
    let from = Utc.with_ymd_and_hms(2026, 1, 10, 0, 0, 0).unwrap();
    let time = from + Duration::days(if past { -4 } else { 0 });
    let range = DateRange {
        from: Some(from),
        to: Some(from + Duration::days(7)),
    };
    let mut master = Event::new("Series", EventTime::DateTimeUtc(time));
    master.uid = EventUid::new("series@example.test");
    master.recurrence = Some(Recurrence::new("FREQ=DAILY;COUNT=2"));
    master.last_modified = Some(from);
    let mut exception = master.occurrence_at(EventTime::DateTimeUtc(time + Duration::days(1)));
    exception.summary = Some("Moved occurrence".into());
    // A detached occurrence may remain in range even when its original series expired.
    exception.start = EventTime::DateTimeUtc(from + Duration::days(2));
    exception.last_modified = Some(from);
    let mut local = Vec::new();
    let mut remote = Vec::new();
    let mut bases = SyncBases::new();

    let local_master = matches!(master_mode, 1 | 3 | 6 | 7);
    if local_master {
        local.push(calendar.create_event(master.clone()).unwrap());
    }
    if matches!(master_mode, 0 | 1 | 2 | 5 | 6) {
        let mut e = master.clone();
        if master_mode == 5 {
            e.status = Status::Cancelled;
        }
        if master_mode == 6 {
            e.summary = Some("Remote series edit".into());
        }
        remote.push(RemoteEvent::new(e));
    }
    if matches!(master_mode, 2..=4) {
        bases.insert_known_event_id(master.event_instance_id());
    } else if matches!(master_mode, 6 | 7) {
        bases.insert_event_base(master.event_instance_id(), master.clone());
    }

    if matches!(override_mode, 2 | 3 | 4 | 6 | 7 | 8 | 9) {
        let mut e = exception.clone();
        if matches!(override_mode, 7..=9) {
            e.summary = Some("Local override edit".into());
        }
        local.push(calendar.create_event(e).unwrap());
    }
    if matches!(override_mode, 0 | 1 | 3 | 4 | 5 | 6 | 7 | 8 | 9) {
        let mut e = exception.clone();
        if matches!(override_mode, 0 | 3) {
            e.status = Status::Cancelled;
        }
        if matches!(override_mode, 4 | 6 | 8 | 9) {
            e.visibility = Some(Visibility::Private);
        }
        if matches!(override_mode, 6 | 9) {
            e.summary = Some("Remote override edit".into());
        }
        if override_mode == 9 {
            e.last_modified = None;
            e.sequence = 2;
        }
        remote.push(RemoteEvent::new(e));
    }
    if override_mode == 5 {
        bases.insert_known_event_id(exception.event_instance_id());
    } else if matches!(override_mode, 6..=9) {
        bases.insert_event_base(exception.event_instance_id(), exception);
    }

    let input = snapshot(&local, &remote, &bases, &range);
    let local_ids: Vec<_> = local
        .iter()
        .map(|e| e.event().event_instance_id())
        .collect();
    let remote_ids: Vec<_> = remote
        .iter()
        .map(|e| e.event().event_instance_id())
        .collect();
    let expected = CalendarDiff::compute(local, remote, &bases, &range);
    let encode = |changes: &[EventChange]| {
        changes
            .iter()
            .map(|change| {
                let (action, event) = match change {
                    EventChange::Create(e) => ("create", e),
                    EventChange::Delete(e) => ("delete", e),
                    EventChange::Update { to, .. } => ("update", to),
                };
                let id = event.event_instance_id();
                json!({
                    "action": action,
                    "local": local_ids.iter().position(|candidate| *candidate == id),
                    "remote": remote_ids.iter().position(|candidate| *candidate == id),
                    "visibility": event.visibility,
                })
            })
            .collect::<Vec<_>>()
    };
    json!({
        "input": input,
        "expected": { "incoming": encode(expected.incoming()), "outgoing": encode(expected.outgoing()) },
    })
}
