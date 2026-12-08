use crate::{Event, event::EventInstanceId};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::error::CalendarStateError;
use super::event_bases::{EVENT_BASES_DIR_NAME, EventBases};
use super::known_event_ids::{KNOWN_IDS_FILE_NAME, KnownEventIds};

// If event base file exists -> <EventInstanceId, Some<Event>>
// If no event base file, but known event ID exists -> <EventInstanceId, None>
#[derive(Debug)]
pub(crate) struct SyncBases(HashMap<EventInstanceId, Option<Box<Event>>>);

impl SyncBases {
    pub(crate) fn new() -> Self {
        Self(HashMap::new())
    }

    pub(crate) fn get(&self, id: &EventInstanceId) -> Option<&Option<Box<Event>>> {
        self.0.get(id)
    }

    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&EventInstanceId, &Option<Box<Event>>)> {
        self.0.iter()
    }

    pub(crate) fn load_from_state_dir(state_dir: &Path) -> Result<Self, CalendarStateError> {
        let known_event_ids = Self::load_known_event_ids(state_dir)?;
        let event_bases = Self::load_event_bases(state_dir)?;

        let sync_bases = Self::from_event_bases_and_known_ids(event_bases, known_event_ids);

        Ok(sync_bases)
    }

    // Legacy method:
    pub(crate) fn insert_known_event_id(&mut self, id: EventInstanceId) {
        self.0.entry(id).or_insert(None);
    }

    pub(crate) fn insert_event_base(&mut self, id: EventInstanceId, event: Event) {
        self.0.insert(id, Some(Box::new(event)));
    }

    /// Records new bases and persists them. Only the given events' base files
    /// are written, so a sync touches O(changes) files, not O(history).
    pub(crate) fn record(
        &mut self,
        events: impl IntoIterator<Item = Event>,
        state_dir: &Path,
    ) -> Result<(), CalendarStateError> {
        let events: Vec<Event> = events.into_iter().collect();

        let mut superseded_id_strings = Vec::new();
        let new_id_strings: HashSet<String> = events
            .iter()
            .map(|event| event.event_instance_id().to_string())
            .collect();

        for event in &events {
            let id = event.event_instance_id();
            let new_id_str = id.to_string();
            if let Some(Some(prev)) = self.0.get(&id) {
                let prev_id_str = prev.event_instance_id().to_string();
                if prev_id_str != new_id_str && !new_id_strings.contains(&prev_id_str) {
                    superseded_id_strings.push(prev_id_str);
                }
            }
            self.insert_event_base(id, event.clone());
        }

        // Keep writing the legacy format for clients using an older caldir-core.
        KnownEventIds::write_from(self.0.keys(), &state_dir.join(KNOWN_IDS_FILE_NAME))?;

        // New format with event bases:
        let bases_dir = state_dir.join(EVENT_BASES_DIR_NAME);
        EventBases::write_from(events.iter(), &bases_dir)?;

        // Clean up superseded base files whose RECURRENCE-ID formatting changed
        // (e.g. UTC -> zoned or canonicalized IANA alias) so load can't collide.
        for old_id_str in superseded_id_strings {
            EventBases::remove(&old_id_str, &bases_dir);
        }

        Ok(())
    }

    // Legacy file:
    fn load_known_event_ids(state_dir: &Path) -> Result<KnownEventIds, CalendarStateError> {
        let known_ids_path = state_dir.join(KNOWN_IDS_FILE_NAME);
        KnownEventIds::load(&known_ids_path)
    }

    // New file format with event bases:
    fn load_event_bases(state_dir: &Path) -> Result<EventBases, CalendarStateError> {
        let event_bases_dir = state_dir.join(EVENT_BASES_DIR_NAME);
        let event_bases = EventBases::load(&event_bases_dir)?;
        Ok(event_bases)
    }

    // Use event bases if they exist,
    // Fallback to known event IDs if no event base exists:
    fn from_event_bases_and_known_ids(
        event_bases: EventBases,
        known_event_ids: KnownEventIds,
    ) -> Self {
        let mut sync_bases = Self::new();

        for id in known_event_ids.iter() {
            sync_bases.insert_known_event_id(id.clone());
        }

        for (id, event) in event_bases.into_iter() {
            sync_bases.insert_event_base(id, event);
        }

        sync_bases
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_event;
    use pretty_assertions::assert_eq;

    #[test]
    fn corrupt_base_degrades_to_known_id_entry() {
        let state_dir = tempfile::TempDir::new().unwrap();
        let event = test_event();
        let id = event.event_instance_id();

        let mut sync_bases = SyncBases::new();
        sync_bases.record([event], state_dir.path()).unwrap();

        let bases_dir = state_dir.path().join(EVENT_BASES_DIR_NAME);
        for entry in std::fs::read_dir(&bases_dir).unwrap() {
            std::fs::write(entry.unwrap().path(), "not an ics file").unwrap();
        }

        let loaded = SyncBases::load_from_state_dir(state_dir.path()).unwrap();

        // Base content is lost, but the known-id entry keeps deletion memory.
        assert_eq!(loaded.get(&id), Some(&None));
    }

    #[test]
    fn record_leaves_other_base_files_untouched() {
        let state_dir = tempfile::TempDir::new().unwrap();
        let event_a = test_event();
        let mut event_b = test_event();
        event_b.uid = crate::event::EventUid::new("other@example.com".to_string());

        let mut sync_bases = SyncBases::new();
        sync_bases.record([event_a], state_dir.path()).unwrap();

        // Garble A's base on disk; recording B must not rewrite it.
        let bases_dir = state_dir.path().join(EVENT_BASES_DIR_NAME);
        let a_path = std::fs::read_dir(&bases_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::write(&a_path, "garbled").unwrap();

        sync_bases
            .record([event_b.clone()], state_dir.path())
            .unwrap();

        assert_eq!(std::fs::read_to_string(&a_path).unwrap(), "garbled");

        let loaded = SyncBases::load_from_state_dir(state_dir.path()).unwrap();
        assert_eq!(
            loaded.get(&event_b.event_instance_id()),
            Some(&Some(Box::new(event_b)))
        );
    }

    #[test]
    fn record_removes_superseded_base_when_recurrence_id_format_changes() {
        use crate::{EventTime, RecurrenceId};
        use chrono::{NaiveDate, TimeZone, Utc};

        let state_dir = tempfile::TempDir::new().unwrap();

        let mut old_override = test_event();
        old_override.recurrence_id = Some(RecurrenceId::from_event_time(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 7, 14, 17, 0, 0).unwrap(),
        )));

        let mut new_override = old_override.clone();
        new_override.summary = Some("Moved".to_string());
        new_override.recurrence_id =
            Some(RecurrenceId::from_event_time(EventTime::DateTimeZoned {
                datetime: NaiveDate::from_ymd_opt(2026, 7, 14)
                    .unwrap()
                    .and_hms_opt(19, 0, 0)
                    .unwrap(),
                tzid: "Europe/Stockholm".to_string(),
            }));

        assert_eq!(
            old_override.event_instance_id(),
            new_override.event_instance_id()
        );
        assert_ne!(
            old_override.event_instance_id().to_string(),
            new_override.event_instance_id().to_string()
        );

        let mut sync_bases = SyncBases::new();
        sync_bases.record([old_override], state_dir.path()).unwrap();
        sync_bases
            .record([new_override.clone()], state_dir.path())
            .unwrap();

        let bases_dir = state_dir.path().join(EVENT_BASES_DIR_NAME);
        let file_count = std::fs::read_dir(&bases_dir).unwrap().count();
        assert_eq!(file_count, 1);

        let loaded = SyncBases::load_from_state_dir(state_dir.path()).unwrap();
        assert_eq!(
            loaded.get(&new_override.event_instance_id()),
            Some(&Some(Box::new(new_override)))
        );
    }
}
