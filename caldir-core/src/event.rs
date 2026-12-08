mod attachment;
mod attendee;
mod availability;
mod error;
mod from_icalendar;
pub mod ics_normalize;
mod instance_id;
mod occurrences;
mod organizer;
mod recurrence;
mod reminder;
mod slugify;
mod status;
mod time;
mod to_icalendar;
pub mod tz_normalize;
mod visibility;
mod vtimezone;
mod windows_zones;
mod x_property;

pub use attachment::Attachment;
pub use attendee::{Attendee, ParticipationStatus};
pub use availability::Availability;
use chrono::{DateTime, Utc};
pub use error::EventError;
pub use instance_id::{EventInstanceId, EventUid, RecurrenceId};
pub use occurrences::expand_in_range;
pub use organizer::Organizer;
pub use recurrence::Recurrence;
pub use reminder::Reminder;
pub use status::Status;
pub use time::EventTime;
pub use visibility::Visibility;
pub use x_property::XProperty;

const ICS_PRODID: &str = "CALDIR";
const ICS_VERSION: &str = "2.0";
const ICS_UID_DOMAIN: &str = "caldir";

#[derive(Debug, Clone, Eq, educe::Educe)]
#[educe(PartialEq)]
pub struct Event {
    pub uid: EventUid,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub location: Option<String>,
    pub start: EventTime,
    pub end: Option<EventTime>,
    pub status: Status,
    pub availability: Availability,
    pub visibility: Option<Visibility>,
    pub recurrence: Option<Recurrence>,
    pub recurrence_id: Option<RecurrenceId>,
    pub organizer: Option<Organizer>,
    pub attendees: Vec<Attendee>,
    pub reminders: Vec<Reminder>,
    pub url: Option<String>,

    #[educe(PartialEq(method(attachments_eq)))]
    pub attachments: Vec<Attachment>,

    #[educe(PartialEq(method(x_properties_eq)))]
    pub x_properties: Vec<XProperty>,

    #[educe(PartialEq(ignore))]
    pub last_modified: Option<DateTime<Utc>>,

    #[educe(PartialEq(ignore))]
    pub sequence: i32,
}

impl Event {
    pub fn new(summary: impl Into<String>, start: EventTime) -> Self {
        Event {
            uid: new_uid(),
            summary: Some(summary.into()),
            description: None,
            location: None,
            start,
            end: None,
            status: Status::default(),
            availability: Availability::default(),
            visibility: None,
            recurrence: None,
            recurrence_id: None,
            last_modified: None,
            sequence: 0,
            organizer: None,
            attendees: Vec::new(),
            reminders: Vec::new(),
            url: None,
            attachments: Vec::new(),
            x_properties: Vec::new(),
        }
    }

    /// Parse ICS document to list of events
    pub fn from_ics_str(contents: &str) -> Result<Vec<Result<Self, EventError>>, EventError> {
        let normalized = ics_normalize::normalize(contents);
        let icalendar: icalendar::Calendar = normalized
            .parse()
            .map_err(|err| EventError::InvalidIcs(contents.to_string(), err))?;

        Ok(icalendar.events().map(Event::try_from).collect())
    }

    pub(crate) fn load_single(path: &std::path::Path) -> Result<Self, EventError> {
        let contents =
            std::fs::read_to_string(path).map_err(|err| EventError::Io(path.to_path_buf(), err))?;

        Self::from_single_ics_str(&contents)
    }

    pub(crate) fn from_single_ics_str(contents: &str) -> Result<Self, EventError> {
        let events = Self::from_ics_str(contents)?;

        match <[Result<Self, EventError>; 1]>::try_from(events) {
            Ok([result]) => result,
            Err(events) => Err(EventError::UnexpectedEventCount {
                expected: 1,
                found: events.len(),
            }),
        }
    }

    pub fn to_ics_string(&self) -> String {
        let ical_event: icalendar::Event = self.into();

        let ics = icalendar::Calendar::empty()
            .append_property(icalendar::Property::new("VERSION", ICS_VERSION))
            .append_property(icalendar::Property::new("PRODID", ICS_PRODID))
            .push(ical_event)
            .done()
            .to_string();

        let ics = self.splice_valarms_into_vevent(ics);
        self.splice_vtimezones(ics)
    }

    pub fn occurs_in_range(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> bool {
        let event_start = self.start.to_utc();
        let event_end = match (&self.start, &self.end) {
            (_, Some(end)) => end.to_utc(),
            // RFC 5545 §3.6.1: DATE without DTEND lasts 1 day.
            (EventTime::Date(date), None) => {
                EventTime::Date(*date + chrono::Duration::days(1)).to_utc()
            }
            (_, None) => event_start,
        };

        // Overlap with half-open [from, to); zero-duration events match if start is in [from, to).
        if event_end <= event_start {
            event_start >= from && event_start < to
        } else {
            event_start < to && event_end > from
        }
    }

    /// Like occurs_in_range(), but expands the RRULE for recurring events
    /// so a master with `UNTIL` in the past correctly reports no overlap.
    pub fn has_occurrence_in_range(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> bool {
        if self.recurrence.is_some() {
            occurrences::has_master_occurrence_in_range(self, from, to)
        } else {
            self.occurs_in_range(from, to)
        }
    }

    /// True if no occurrence, including any later in the series, is still ongoing or upcoming.
    pub fn has_ended(&self, now: DateTime<Utc>) -> bool {
        !self.has_occurrence_in_range(now, now + chrono::Duration::days(365 * 100))
    }

    /// True if email is the organizer (case-insensitive)
    pub fn is_organizer(&self, email: &str) -> bool {
        self.organizer
            .as_ref()
            .is_some_and(|o| o.email.eq_ignore_ascii_case(email))
    }

    /// True if email is an attendee, including when it's also the organizer
    pub fn is_attendee(&self, email: &str) -> bool {
        self.find_attendee(email).is_some()
    }

    /// True if email is an attendee but NOT the organizer
    pub fn is_invite_for(&self, email: &str) -> bool {
        self.is_attendee(email) && !self.is_organizer(email)
    }

    /// Get the user's participation status for this event
    pub fn attendee_status(&self, email: &str) -> Option<ParticipationStatus> {
        self.find_attendee(email)?.status
    }

    /// Find the attendee matching the given email (case-insensitive)
    pub fn find_attendee(&self, email: &str) -> Option<&Attendee> {
        self.attendees
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(email))
    }

    pub fn set_attendee_status(
        &mut self,
        email: &str,
        status: ParticipationStatus,
    ) -> Result<(), EventError> {
        let maybe_attendee = self
            .attendees
            .iter_mut()
            .find(|a| a.email.eq_ignore_ascii_case(email));

        match maybe_attendee {
            Some(attendee) => {
                attendee.status = Some(status);
                Ok(())
            }
            None => Err(EventError::AttendeeNotFound {
                email: email.to_string(),
            }),
        }
    }

    pub fn is_pending_invite_for(&self, email: &str) -> bool {
        self.is_invite_for(email)
            && self.attendee_status(email) == Some(ParticipationStatus::NeedsAction)
    }

    /// Return a clone of this event with a fresh UID.
    pub fn with_new_uid(&self) -> Self {
        Event {
            uid: new_uid(),
            ..self.clone()
        }
    }

    /// Find the first x-property value matching the given name.
    pub fn x_property(&self, name: &str) -> Option<&str> {
        self.x_properties
            .iter()
            .find(|x| x.name == name)
            .map(|x| x.value.as_str())
    }

    #[cfg(test)]
    pub(crate) fn add_x_property(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.x_properties
            .push(XProperty::new(name.into(), value.into()));

        self
    }

    /// Parse an ICS document expected to contain exactly one valid event.
    /// Panics on any deviation — for use in tests with known-good fixtures.
    #[cfg(test)]
    pub(crate) fn parse_single_ics(contents: &str) -> Event {
        Self::from_single_ics_str(contents).expect("expected exactly one valid event in ICS")
    }

    // icalendar library adds UID to every VALARM
    // we don't want that, so we construct them with `Reminder::ics_block` instead:
    fn splice_valarms_into_vevent(&self, ics: String) -> String {
        if self.reminders.is_empty() {
            return ics;
        }

        let valarms: String = self.reminders.iter().map(Reminder::ics_block).collect();

        ics.replacen("END:VEVENT\r\n", &format!("{valarms}END:VEVENT\r\n"), 1)
    }

    fn splice_vtimezones(&self, ics: String) -> String {
        let vtimezones = vtimezone::ics_blocks(self);
        if vtimezones.is_empty() {
            return ics;
        }

        ics.replacen(
            "BEGIN:VEVENT\r\n",
            &format!("{vtimezones}BEGIN:VEVENT\r\n"),
            1,
        )
    }

    pub fn event_instance_id(&self) -> EventInstanceId {
        EventInstanceId::new(self.uid.clone(), self.recurrence_id.clone())
    }

    /// Make sure local copy doesn't strip provider-managed metadata from remote
    pub fn with_x_properties_merged_from(mut self, base: &Event) -> Self {
        for local in &mut self.x_properties {
            if let Some(base_prop) = base.x_properties.iter().find(|p| p.name == local.name) {
                for (k, v) in &base_prop.params {
                    if !local.params.iter().any(|(lk, _)| lk == k) {
                        local.params.push((k.clone(), v.clone()));
                    }
                }
            }
        }
        for base_prop in &base.x_properties {
            if !self.x_properties.iter().any(|p| p.name == base_prop.name) {
                self.x_properties.push(base_prop.clone());
            }
        }
        self
    }
}

fn new_uid() -> EventUid {
    let uid = format!("{}@{}", uuid::Uuid::new_v4(), ICS_UID_DOMAIN);
    EventUid::new(uid)
}

// Order-independent compare: BTreeMap-parsed ICS files give alphabetical
// order, but providers (e.g. Google) build x_properties in insertion order.
fn x_properties_eq(a: &[XProperty], b: &[XProperty]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.contains(x))
}

// The URI is the attachment's identity. Compare on it alone (order-independent)
// so adding/removing/changing an attachment registers as a content change,
// while volatile params (SIZE, MANAGED-ID) drifting doesn't cause sync churn.
fn attachments_eq(a: &[Attachment], b: &[Attachment]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.iter().any(|y| y.uri == x.uri))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use pretty_assertions::assert_eq;

    #[test]
    fn new_generates_uid_with_caldir_domain() {
        let event = Event::new(
            "Test",
            time::EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );

        assert!(event.uid.as_str().ends_with("@caldir"));
        let prefix = event.uid.as_str().trim_end_matches("@caldir");
        assert!(uuid::Uuid::parse_str(prefix).is_ok());
    }

    #[test]
    fn new_generates_unique_uids() {
        let start = time::EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
        let a = Event::new("Test", start.clone());
        let b = Event::new("Test", start);

        assert_ne!(a.uid, b.uid);
    }

    #[test]
    fn rejects_invalid_ics() {
        // Missing "END:VCALENDAR"
        let ics = r"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:test-uid@caldir
DTSTART:20240101T120000Z
SUMMARY:Test Event
END:VEVENT"
            .replace('\n', "\r\n");

        let result = Event::from_ics_str(&ics);
        assert!(matches!(result, Err(EventError::InvalidIcs(_, _))));
    }

    #[test]
    fn rejects_event_without_start() {
        let result = Event::try_from(&icalendar::Event::new().done());

        assert!(matches!(result, Err(EventError::MissingStart)));
    }

    #[test]
    fn normalizes_windows_tzid_to_iana_on_parse_and_write() {
        let ics = r"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:test-uid@caldir
DTSTART;TZID=Pacific Standard Time:20240101T120000
SUMMARY:Test
END:VEVENT
END:VCALENDAR"
            .replace('\n', "\r\n");

        let event = Event::parse_single_ics(&ics);

        assert_eq!(
            event.start,
            EventTime::DateTimeZoned {
                datetime: chrono::NaiveDate::from_ymd_opt(2024, 1, 1)
                    .unwrap()
                    .and_hms_opt(12, 0, 0)
                    .unwrap(),
                tzid: "America/Los_Angeles".to_string(),
            }
        );
        assert!(
            event
                .to_ics_string()
                .contains("DTSTART;TZID=America/Los_Angeles:20240101T120000")
        );
    }

    #[test]
    fn normalizes_offset_tzid_preserving_instant_and_round_trip() {
        let ics = r"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:test-uid@caldir
DTSTART;TZID=GMT+0100:20260724T190200
SUMMARY:Trip to Sheffield
END:VEVENT
END:VCALENDAR"
            .replace('\n', "\r\n");

        let event = Event::parse_single_ics(&ics);

        assert_eq!(
            event.start,
            EventTime::DateTimeZoned {
                datetime: chrono::NaiveDate::from_ymd_opt(2026, 7, 24)
                    .unwrap()
                    .and_hms_opt(19, 2, 0)
                    .unwrap(),
                tzid: "Etc/GMT-1".to_string(),
            }
        );
        assert_eq!(
            event.start.to_utc(),
            DateTime::parse_from_rfc3339("2026-07-24T18:02:00Z")
                .unwrap()
                .with_timezone(&Utc)
        );

        let serialized = event.to_ics_string();
        assert!(serialized.contains("DTSTART;TZID=Etc/GMT-1:20260724T190200"));
        assert_eq!(Event::parse_single_ics(&serialized), event);
    }

    #[test]
    fn to_ics_string_sets_calendar_headers() {
        let event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );

        let ics = event.to_ics_string();

        assert!(ics.contains("VERSION:2.0"));
        assert!(ics.contains("PRODID:CALDIR"));
    }

    #[test]
    fn to_ics_string_updates_dtstamp() {
        let original_ics = r"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:test@caldir
DTSTAMP:20200101T000000Z
DTSTART:20260101
SUMMARY:Test
END:VEVENT
END:VCALENDAR
"
        .replace('\n', "\r\n");

        let event = Event::parse_single_ics(&original_ics);
        let serialized = event.to_ics_string();

        assert_ne!(dtstamp_line(&original_ics), dtstamp_line(&serialized));
    }

    #[test]
    fn round_trips_advanced_event_without_data_loss() {
        let original_ics = r"BEGIN:VCALENDAR
VERSION:2.0
PRODID:CALDIR
BEGIN:VTIMEZONE
TZID:Europe/Oslo
BEGIN:DAYLIGHT
DTSTART:20250330T020000
TZOFFSETFROM:+0100
TZOFFSETTO:+0200
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU
TZNAME:CEST
END:DAYLIGHT
BEGIN:STANDARD
DTSTART:20251026T030000
TZOFFSETFROM:+0200
TZOFFSETTO:+0100
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU
TZNAME:CET
END:STANDARD
END:VTIMEZONE
BEGIN:VEVENT
CLASS:CONFIDENTIAL
DTSTAMP:20260502T173914Z
DESCRIPTION:https://docs.example.com/document/d/abc123def456ghijklmnopqrstu
 v/edit?usp=sharing\n
DTEND;TZID=Europe/Oslo:20260515T164500
DTSTART;TZID=Europe/Oslo:20260515T160000
LAST-MODIFIED:20260502T173914Z
LOCATION:Conference Room A
ORGANIZER:mailto:alice@example.com
RECURRENCE-ID;TZID=Europe/Oslo:20260515T160000
RRULE:FREQ=WEEKLY;BYDAY=FR
SEQUENCE:1
SUMMARY:Friday retro
TRANSP:TRANSPARENT
UID:event-uid-123@example.com
URL:https://meet.example.com/abc-defg-hij
X-HOOLI-CONFERENCE:https://meet.example.com/abc-defg-hij
X-HOOLI-EVENT-ID:event-uid-123_20260515T140000Z
ATTENDEE;PARTSTAT=ACCEPTED:mailto:bob@example.com
ATTENDEE;PARTSTAT=DECLINED:mailto:alice@example.com
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:carol@example.com
EXDATE;TZID=Europe/Oslo:20260522T160000
EXDATE;TZID=Europe/Oslo:20260529T160000
BEGIN:VALARM
ACTION:DISPLAY
DESCRIPTION:Reminder
TRIGGER;RELATED=START:-PT1H
END:VALARM
BEGIN:VALARM
ACTION:DISPLAY
DESCRIPTION:Reminder
TRIGGER;RELATED=START:-PT30M
END:VALARM
END:VEVENT
END:VCALENDAR
"
        .replace('\n', "\r\n");

        let event = Event::parse_single_ics(&original_ics);
        let serialized_ics = event.to_ics_string();

        assert_eq!(strip_dtstamp(&original_ics), strip_dtstamp(&serialized_ics));
    }

    #[test]
    fn occurs_in_range_returns_true_for_event_inside_range() {
        let mut event = Event::new(
            "Test",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 15, 12, 0, 0).unwrap()),
        );
        event.end = Some(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 5, 15, 13, 0, 0).unwrap(),
        ));

        let from = Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap();

        assert!(event.occurs_in_range(from, to));
    }

    #[test]
    fn occurs_in_range_returns_false_for_event_before_range() {
        let mut event = Event::new(
            "Test",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 14, 12, 0, 0).unwrap()),
        );
        event.end = Some(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 5, 14, 13, 0, 0).unwrap(),
        ));

        let from = Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap();

        assert!(!event.occurs_in_range(from, to));
    }

    #[test]
    fn occurs_in_range_returns_false_for_event_after_range() {
        let mut event = Event::new(
            "Test",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 17, 12, 0, 0).unwrap()),
        );
        event.end = Some(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 5, 17, 13, 0, 0).unwrap(),
        ));

        let from = Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap();

        assert!(!event.occurs_in_range(from, to));
    }

    #[test]
    fn occurs_in_range_returns_true_for_event_overlapping_range_start() {
        let mut event = Event::new(
            "Test",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 14, 23, 0, 0).unwrap()),
        );
        event.end = Some(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 5, 15, 1, 0, 0).unwrap(),
        ));

        let from = Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap();

        assert!(event.occurs_in_range(from, to));
    }

    #[test]
    fn occurs_in_range_returns_true_for_event_overlapping_range_end() {
        let mut event = Event::new(
            "Test",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 15, 23, 0, 0).unwrap()),
        );
        event.end = Some(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 5, 16, 1, 0, 0).unwrap(),
        ));

        let from = Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap();

        assert!(event.occurs_in_range(from, to));
    }

    #[test]
    fn occurs_in_range_uses_start_as_end_when_end_missing() {
        let event = Event::new(
            "Test",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 15, 12, 0, 0).unwrap()),
        );

        let from = Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap();

        assert!(event.occurs_in_range(from, to));
    }

    #[test]
    fn occurs_in_range_includes_zero_duration_event_at_range_start() {
        let event = Event::new(
            "Point",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap()),
        );

        let from = Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap();

        assert!(event.occurs_in_range(from, to));
        assert!(!event.occurs_in_range(Utc.with_ymd_and_hms(2026, 5, 14, 0, 0, 0).unwrap(), from));
    }

    #[test]
    fn occurs_in_range_defaults_all_day_without_dtend_to_one_day() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 5, 15).unwrap();
        let event = Event::new("All-day", EventTime::Date(date));
        let day_start = EventTime::Date(date).to_utc();
        let day_mid = day_start + chrono::Duration::hours(12);
        let next_day = EventTime::Date(date + chrono::Duration::days(1)).to_utc();

        assert!(event.occurs_in_range(day_start, next_day));
        assert!(event.occurs_in_range(day_mid, next_day));
        assert!(!event.occurs_in_range(next_day, next_day + chrono::Duration::days(1)));
    }

    #[test]
    fn occurs_in_range_excludes_event_ending_exactly_at_range_start() {
        let mut event = Event::new(
            "Test",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 14, 23, 0, 0).unwrap()),
        );
        event.end = Some(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap(),
        ));

        let from = Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap();

        assert!(!event.occurs_in_range(from, to));
    }

    #[test]
    fn occurs_in_range_excludes_event_starting_exactly_at_range_end() {
        let mut event = Event::new(
            "Test",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap()),
        );
        event.end = Some(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 5, 16, 1, 0, 0).unwrap(),
        ));

        let from = Utc.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 5, 16, 0, 0, 0).unwrap();

        assert!(!event.occurs_in_range(from, to));
    }

    #[test]
    fn is_invite_for_returns_true_when_attendee_and_not_organizer() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.organizer = Some(Organizer::new("alice@example.com"));
        event.attendees = vec![Attendee::new("bob@example.com")];

        assert!(event.is_invite_for("bob@example.com"));
    }

    #[test]
    fn is_invite_for_returns_false_when_email_is_organizer() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.organizer = Some(Organizer::new("alice@example.com"));
        event.attendees = vec![Attendee::new("alice@example.com")];

        assert!(!event.is_invite_for("alice@example.com"));
    }

    #[test]
    fn is_invite_for_returns_false_when_email_is_not_an_attendee() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.organizer = Some(Organizer::new("alice@example.com"));
        event.attendees = vec![Attendee::new("bob@example.com")];

        assert!(!event.is_invite_for("carol@example.com"));
    }

    #[test]
    fn is_invite_for_returns_false_when_event_has_no_attendees() {
        let event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );

        assert!(!event.is_invite_for("bob@example.com"));
    }

    #[test]
    fn is_invite_for_returns_true_when_organizer_is_missing() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.attendees = vec![Attendee::new("bob@example.com")];

        assert!(event.is_invite_for("bob@example.com"));
    }

    #[test]
    fn is_invite_for_matches_email_case_insensitively() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.organizer = Some(Organizer::new("alice@example.com"));
        event.attendees = vec![Attendee::new("Bob@Example.com")];

        assert!(event.is_invite_for("bob@example.com"));
        assert!(event.is_invite_for("BOB@EXAMPLE.COM"));
    }

    #[test]
    fn is_invite_for_matches_organizer_email_case_insensitively() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.organizer = Some(Organizer::new("Alice@Example.com"));
        event.attendees = vec![Attendee::new("alice@example.com")];

        assert!(!event.is_invite_for("ALICE@example.com"));
    }

    #[test]
    fn is_attendee_is_true_for_organizer_listed_as_attendee() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.organizer = Some(Organizer::new("alice@example.com"));
        event.attendees = vec![
            Attendee::new("Alice@Example.com"),
            Attendee::new("bob@example.com"),
        ];

        assert!(event.is_attendee("alice@example.com"));
        assert!(event.is_attendee("bob@example.com"));
        assert!(!event.is_invite_for("alice@example.com"));
    }

    #[test]
    fn is_attendee_is_false_for_organizer_not_on_attendee_list() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.organizer = Some(Organizer::new("alice@example.com"));
        event.attendees = vec![Attendee::new("bob@example.com")];

        assert!(!event.is_attendee("alice@example.com"));
    }

    #[test]
    fn attendee_status_returns_status_for_matching_attendee() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.attendees = vec![Attendee {
            email: "bob@example.com".to_string(),
            name: None,
            status: Some(ParticipationStatus::Accepted),
        }];

        assert_eq!(
            event.attendee_status("bob@example.com"),
            Some(ParticipationStatus::Accepted)
        );
    }

    #[test]
    fn attendee_status_returns_none_when_email_is_not_an_attendee() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.attendees = vec![Attendee {
            email: "bob@example.com".to_string(),
            name: None,
            status: Some(ParticipationStatus::Accepted),
        }];

        assert_eq!(event.attendee_status("carol@example.com"), None);
    }

    #[test]
    fn attendee_status_returns_none_when_attendee_has_no_status() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.attendees = vec![Attendee::new("bob@example.com")];

        assert_eq!(event.attendee_status("bob@example.com"), None);
    }

    #[test]
    fn set_attendee_status_updates_matching_attendee() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.attendees = vec![Attendee::new("bob@example.com")];

        let result = event.set_attendee_status("BOB@example.com", ParticipationStatus::Accepted);

        assert!(result.is_ok());
        assert_eq!(
            event.attendee_status("bob@example.com"),
            Some(ParticipationStatus::Accepted)
        );
    }

    #[test]
    fn set_attendee_status_errors_when_email_is_not_an_attendee() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.attendees = vec![Attendee::new("bob@example.com")];

        let result = event.set_attendee_status("carol@example.com", ParticipationStatus::Accepted);

        assert!(matches!(
            result,
            Err(EventError::AttendeeNotFound { email }) if email == "carol@example.com"
        ));
    }

    #[test]
    fn with_new_uid_changes_the_uid() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.uid = EventUid::new("original@caldir");

        let cloned = event.with_new_uid();

        assert_ne!(cloned.uid, event.uid);
    }

    #[test]
    fn with_new_uid_preserves_other_fields() {
        let mut event = Event::new(
            "Annual review",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.description = Some("notes".to_string());
        event.location = Some("HQ".to_string());

        let cloned = event.with_new_uid();

        assert_eq!(cloned.summary, event.summary);
        assert_eq!(cloned.description, event.description);
        assert_eq!(cloned.location, event.location);
        assert_eq!(cloned.start, event.start);
    }

    #[test]
    fn is_pending_invite_for_true_when_attendee_needs_action() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.organizer = Some(Organizer::new("alice@example.com"));
        event.attendees = vec![Attendee {
            email: "bob@example.com".to_string(),
            name: None,
            status: Some(ParticipationStatus::NeedsAction),
        }];

        assert!(event.is_pending_invite_for("bob@example.com"));
    }

    #[test]
    fn is_pending_invite_for_false_when_already_accepted() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.attendees = vec![Attendee {
            email: "bob@example.com".to_string(),
            name: None,
            status: Some(ParticipationStatus::Accepted),
        }];

        assert!(!event.is_pending_invite_for("bob@example.com"));
    }

    #[test]
    fn is_pending_invite_for_false_when_email_is_organizer() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.organizer = Some(Organizer::new("alice@example.com"));
        event.attendees = vec![Attendee {
            email: "alice@example.com".to_string(),
            name: None,
            status: Some(ParticipationStatus::NeedsAction),
        }];

        assert!(!event.is_pending_invite_for("alice@example.com"));
    }

    #[test]
    fn attendee_status_matches_email_case_insensitively() {
        let mut event = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        event.attendees = vec![Attendee {
            email: "Bob@Example.com".to_string(),
            name: None,
            status: Some(ParticipationStatus::Tentative),
        }];

        assert_eq!(
            event.attendee_status("bob@example.com"),
            Some(ParticipationStatus::Tentative)
        );
    }

    #[test]
    fn with_x_properties_merged_from_preserves_base_only_params() {
        // Example of local file written by old parser that stripped X-APPLE-STRUCTURED-LOCATION params.
        // Make sure we don't strip them from the remote
        let mut local = Event::new(
            "Flight",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        local.x_properties = vec![XProperty::new(
            "X-APPLE-STRUCTURED-LOCATION",
            "geo:51.47,-0.45",
        )];

        let mut remote = local.clone();
        remote.x_properties = vec![XProperty {
            name: "X-APPLE-STRUCTURED-LOCATION".to_string(),
            value: "geo:51.47,-0.45".to_string(),
            params: vec![
                ("VALUE".to_string(), "URI".to_string()),
                ("X-TITLE".to_string(), "London Heathrow".to_string()),
            ],
        }];

        let merged = local.with_x_properties_merged_from(&remote);

        assert_eq!(merged.x_properties.len(), 1);
        assert_eq!(
            merged.x_properties[0].params,
            vec![
                ("VALUE".to_string(), "URI".to_string()),
                ("X-TITLE".to_string(), "London Heathrow".to_string()),
            ]
        );
    }

    #[test]
    fn with_x_properties_merged_from_local_params_win_shared_keys() {
        let mut local = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        local.x_properties = vec![XProperty {
            name: "X-APPLE-STRUCTURED-LOCATION".to_string(),
            value: "geo:0,0".to_string(),
            params: vec![("X-TITLE".to_string(), "New title".to_string())],
        }];

        let mut remote = local.clone();
        remote.x_properties = vec![XProperty {
            name: "X-APPLE-STRUCTURED-LOCATION".to_string(),
            value: "geo:0,0".to_string(),
            params: vec![("X-TITLE".to_string(), "Old title".to_string())],
        }];

        let merged = local.with_x_properties_merged_from(&remote);

        assert_eq!(
            merged.x_properties[0].params,
            vec![("X-TITLE".to_string(), "New title".to_string())]
        );
    }

    #[test]
    fn with_x_properties_merged_from_carries_through_base_only_properties() {
        // If local is missing the whole property, preserve it from base.
        let mut local = Event::new(
            "Test",
            EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
        );
        local.x_properties = vec![];

        let mut remote = local.clone();
        remote.x_properties = vec![XProperty::new("X-GOOGLE-EVENT-ID", "abc123")];

        let merged = local.with_x_properties_merged_from(&remote);

        assert_eq!(merged.x_properties.len(), 1);
        assert_eq!(merged.x_properties[0].name, "X-GOOGLE-EVENT-ID");
        assert_eq!(merged.x_properties[0].value, "abc123");
    }

    #[test]
    fn from_ics_str_returns_empty_for_calendar_without_events() {
        let ics = r"BEGIN:VCALENDAR
VERSION:2.0
END:VCALENDAR
"
        .replace('\n', "\r\n");
        let events = Event::from_ics_str(&ics).unwrap();
        assert!(events.is_empty());
    }

    #[test]
    fn from_ics_str_parses_single_event() {
        let ics = r"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:only@caldir
DTSTART:20260301T100000Z
SUMMARY:Only event
END:VEVENT
END:VCALENDAR
"
        .replace('\n', "\r\n");

        let events = Event::from_ics_str(&ics).unwrap();

        assert_eq!(events.len(), 1);
        let event = events.into_iter().next().unwrap().unwrap();
        assert_eq!(event.uid.as_str(), "only@caldir");
        assert_eq!(event.summary.as_deref(), Some("Only event"));
    }

    #[test]
    fn from_ics_str_returns_events_in_document_order() {
        let ics = r"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:first@caldir
DTSTART:20260301T100000Z
SUMMARY:First
END:VEVENT
BEGIN:VEVENT
UID:second@caldir
DTSTART:20260302T100000Z
SUMMARY:Second
END:VEVENT
BEGIN:VEVENT
UID:third@caldir
DTSTART:20260303T100000Z
SUMMARY:Third
END:VEVENT
END:VCALENDAR
"
        .replace('\n', "\r\n");

        let events: Vec<Event> = Event::from_ics_str(&ics)
            .unwrap()
            .into_iter()
            .map(Result::unwrap)
            .collect();

        assert_eq!(events.len(), 3);
        assert_eq!(events[0].uid.as_str(), "first@caldir");
        assert_eq!(events[1].uid.as_str(), "second@caldir");
        assert_eq!(events[2].uid.as_str(), "third@caldir");
    }

    #[test]
    fn from_ics_str_handles_vtimezone_and_tzid_events() {
        let ics = r"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VTIMEZONE
TZID:Europe/Stockholm
BEGIN:STANDARD
DTSTART:19701025T030000
TZOFFSETFROM:+0200
TZOFFSETTO:+0100
RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10
TZNAME:CET
END:STANDARD
BEGIN:DAYLIGHT
DTSTART:19700329T020000
TZOFFSETFROM:+0100
TZOFFSETTO:+0200
RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3
TZNAME:CEST
END:DAYLIGHT
END:VTIMEZONE
BEGIN:VEVENT
UID:zoned@caldir
DTSTART;TZID=Europe/Stockholm:20260615T100000
SUMMARY:Zoned event
END:VEVENT
END:VCALENDAR
"
        .replace('\n', "\r\n");

        let event = Event::parse_single_ics(&ics);

        assert!(matches!(
            event.start,
            EventTime::DateTimeZoned { ref tzid, .. } if tzid == "Europe/Stockholm"
        ));
    }

    #[test]
    fn from_ics_str_rejects_malformed_top_level() {
        // Missing END:VCALENDAR
        let ics = r"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:x@caldir
DTSTART:20260301T100000Z
END:VEVENT
"
        .replace('\n', "\r\n");

        let result = Event::from_ics_str(&ics);

        assert!(matches!(result, Err(EventError::InvalidIcs(_, _))));
    }

    #[test]
    fn from_ics_str_surfaces_per_event_parse_errors() {
        // Second VEVENT is missing UID — surfaces as an inner Err, while the
        // first event still parses. Callers (e.g. webcal) decide whether to
        // skip or fail.
        let ics = r"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:good@caldir
DTSTART:20260301T100000Z
SUMMARY:Good
END:VEVENT
BEGIN:VEVENT
DTSTART:20260302T100000Z
SUMMARY:Missing UID
END:VEVENT
END:VCALENDAR
"
        .replace('\n', "\r\n");

        let events = Event::from_ics_str(&ics).unwrap();

        assert_eq!(events.len(), 2);
        assert_eq!(events[0].as_ref().unwrap().uid.as_str(), "good@caldir");
        assert!(matches!(events[1], Err(EventError::MissingUid)));
    }

    fn utc(year: i32, month: u32, day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, hour, 0, 0).unwrap()
    }

    fn event_at(start: DateTime<Utc>, end: DateTime<Utc>) -> Event {
        let mut event = Event::new("Test", EventTime::DateTimeUtc(start));
        event.end = Some(EventTime::DateTimeUtc(end));
        event
    }

    #[test]
    fn has_ended_after_end_time() {
        let event = event_at(utc(2020, 1, 1, 10), utc(2020, 1, 1, 11));

        assert!(event.has_ended(utc(2026, 1, 1, 0)));
    }

    #[test]
    fn has_not_ended_while_ongoing_or_upcoming() {
        let event = event_at(utc(2026, 1, 1, 10), utc(2026, 1, 1, 11));

        assert!(!event.has_ended(utc(2026, 1, 1, 10)));
        assert!(!event.has_ended(utc(2025, 12, 1, 0)));
    }

    #[test]
    fn bounded_series_has_ended_after_last_occurrence() {
        let mut event = event_at(utc(2020, 1, 1, 10), utc(2020, 1, 1, 11));
        event.recurrence = Some(Recurrence::new("FREQ=WEEKLY;COUNT=10"));

        assert!(event.has_ended(utc(2026, 1, 1, 0)));
    }

    #[test]
    fn unbounded_series_has_not_ended() {
        let mut event = event_at(utc(2020, 1, 1, 10), utc(2020, 1, 1, 11));
        event.recurrence = Some(Recurrence::new("FREQ=YEARLY"));

        assert!(!event.has_ended(utc(2026, 1, 1, 0)));
    }

    fn dtstamp_line(ics: &str) -> &str {
        ics.lines()
            .find(|line| line.starts_with("DTSTAMP:"))
            .expect("DTSTAMP line should be present")
    }

    // DTSTAMP updates every time ICS is written
    // so we need to ignore it when comparing the original and serialized ICS.
    fn strip_dtstamp(ics: &str) -> String {
        ics.lines()
            .filter(|line| !line.starts_with("DTSTAMP:"))
            .collect::<Vec<_>>()
            .join("\r\n")
            + "\r\n"
    }
}
