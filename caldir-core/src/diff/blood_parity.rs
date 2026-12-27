use std::io::Write;
use std::process::{Command, Stdio};

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::*;
use crate::event::{RecurrenceId, Visibility};

#[derive(Default)]
struct Normalizer {
    recurrence_ids: Vec<RecurrenceId>,
    contents: Vec<Event>,
}

impl Normalizer {
    fn identity(&mut self, id: &EventInstanceId) -> Value {
        let recurrence_id = id.recurrence_id().map(|rid| {
            let index = self.recurrence_ids.iter().position(|seen| seen == rid);
            index
                .unwrap_or_else(|| {
                    self.recurrence_ids.push(rid.clone());
                    self.recurrence_ids.len() - 1
                })
                .to_string()
        });
        json!({ "uid": id.uid().as_str(), "recurrence_id": recurrence_id })
    }

    fn event(
        &mut self,
        event: &Event,
        modified: Option<DateTime<Utc>>,
        bounds: (DateTime<Utc>, DateTime<Utc>),
    ) -> Value {
        let mut content = event.clone();
        content.visibility = None;
        let index = self.contents.iter().position(|seen| seen == &content);
        let index = index.unwrap_or_else(|| {
            self.contents.push(content);
            self.contents.len() - 1
        });
        json!({
            "id": self.identity(&event.event_instance_id()),
            "content": index.to_string(),
            "visibility": event.visibility,
            "cancelled": event.status == Status::Cancelled,
            "recurring": event.recurrence.is_some(),
            "in_window": event.has_occurrence_in_range(bounds.0, bounds.1),
            "modified": modified.map(|time| json!({
                "seconds": time.timestamp(), "nanos": time.timestamp_subsec_nanos()
            })),
            "sequence": event.sequence,
        })
    }
}

#[derive(Deserialize)]
struct Change {
    action: String,
    local: Option<usize>,
    remote: Option<usize>,
    visibility: Option<String>,
}

impl Change {
    fn resolve(
        self,
        local: &[CalendarEvent],
        remote: &[RemoteEvent],
        incoming: bool,
    ) -> EventChange {
        let visibility = self.visibility.as_deref().map(|value| {
            Visibility::from_ics_str(&value.to_ascii_uppercase())
                .expect("invalid visibility returned by Blood")
        });
        let left = self.local.map(|i| local[i].event().clone());
        let right = self.remote.map(|i| remote[i].event().clone());
        let (source, destination) = if incoming {
            (right, left)
        } else {
            (left, right)
        };
        match (self.action.as_str(), source, destination) {
            ("create", Some(mut event), None) => {
                event.visibility = visibility;
                EventChange::Create(event)
            }
            ("delete", None, Some(mut event)) => {
                event.visibility = visibility;
                EventChange::Delete(event)
            }
            ("update", Some(mut to), Some(from)) => {
                to.visibility = visibility;
                EventChange::Update { from, to }
            }
            _ => panic!("invalid change returned by Blood"),
        }
    }
}

#[derive(Deserialize)]
struct Diff {
    incoming: Vec<Change>,
    outgoing: Vec<Change>,
}

fn snapshot(
    local: &[CalendarEvent],
    remote: &[RemoteEvent],
    bases: &SyncBases,
    range: &DateRange,
) -> Value {
    let bounds = range.query_bounds();
    let mut normalize = Normalizer::default();
    let locals: Vec<_> = local
        .iter()
        .map(|e| normalize.event(e.event(), e.modified_at(), bounds))
        .collect();
    let remotes: Vec<_> = remote
        .iter()
        .map(|e| normalize.event(e.event(), e.modified_at(), bounds))
        .collect();
    let mut ordered_bases: Vec<_> = bases.iter().collect();
    ordered_bases.sort_by_key(|(id, _)| id.to_string());
    let history: Vec<_> = ordered_bases
        .into_iter()
        .map(|(id, event)| {
            json!({
                "id": normalize.identity(id),
                "event": event.as_deref().map(|e| normalize.event(e, None, bounds))
            })
        })
        .collect();

    json!({ "local": locals, "remote": remotes, "bases": history })
}

#[path = "blood_campaign.rs"]
mod campaign;

pub(super) fn compute(
    local: Vec<CalendarEvent>,
    remote: Vec<RemoteEvent>,
    bases: &SyncBases,
    range: &DateRange,
) -> CalendarDiff {
    let Some(bin) = std::env::var_os("CALDIR_BLOOD_BIN") else {
        return CalendarDiff::compute(local, remote, bases, range);
    };
    let input = snapshot(&local, &remote, bases, range);
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start Blood diff");
    writeln!(child.stdin.take().unwrap(), "{}", json!([input])).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "Blood exited with {}",
        output.status
    );
    let [actual]: [Diff; 1] = serde_json::from_slice(&output.stdout).unwrap();
    let incoming: Vec<_> = actual
        .incoming
        .into_iter()
        .map(|c| c.resolve(&local, &remote, true))
        .collect();
    let outgoing: Vec<_> = actual
        .outgoing
        .into_iter()
        .map(|c| c.resolve(&local, &remote, false))
        .collect();
    let expected = CalendarDiff::compute(local, remote, bases, range);
    pretty_assertions::assert_eq!(incoming, expected.incoming());
    pretty_assertions::assert_eq!(outgoing, expected.outgoing());
    expected
}

#[test]
fn groups_zoned_and_utc_overrides_and_preserves_change_order() {
    use crate::EventTime;
    use crate::test_utils::{test_calendar, test_event};
    use chrono::{NaiveDate, TimeZone};

    let (_tmp, calendar) = test_calendar();
    let mut local = test_event();
    let instant = Utc.with_ymd_and_hms(2026, 7, 14, 17, 0, 0).unwrap();
    local.recurrence_id = Some(RecurrenceId::from_event_time(EventTime::DateTimeUtc(
        instant,
    )));
    local.last_modified = Some(instant);
    let local_file = calendar.create_event(local.clone()).unwrap();
    let mut remote = local.clone();
    remote.recurrence_id = Some(RecurrenceId::from_event_time(EventTime::DateTimeZoned {
        datetime: NaiveDate::from_ymd_opt(2026, 7, 14)
            .unwrap()
            .and_hms_opt(19, 0, 0)
            .unwrap(),
        tzid: "Europe/Stockholm".into(),
    }));
    remote.summary = Some("Remote override".into());
    remote.last_modified = Some(instant + chrono::Duration::seconds(1));
    let mut other = test_event();
    other.uid = EventUid::new("another-event");
    let changes = compute(
        vec![local_file],
        vec![
            RemoteEvent::new(other.clone()),
            RemoteEvent::new(remote.clone()),
        ],
        &SyncBases::new(),
        &DateRange::default(),
    );
    assert_eq!(
        changes.incoming(),
        &[
            EventChange::Update {
                from: local,
                to: remote
            },
            EventChange::Create(other),
        ]
    );
    assert!(changes.outgoing().is_empty());
}
