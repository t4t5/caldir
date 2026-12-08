use anyhow::{Context, Result, anyhow};
use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::CreateEvent;
use caldir_core::{Event, EventTime};
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};

use crate::app_config::AppConfigStore;
use crate::constants::{OUTLOOK_EVENT_ID_PROPERTY, PROVIDER_NAME};
use crate::graph_api::client::{GraphClient, encode_path_segment};
use crate::graph_api::types::GraphEvent;
use crate::outlook_event::from_outlook::{
    all_day_date, from_outlook, is_utc_zone, parse_graph_datetime, resolve_non_utc_tz,
};
use crate::outlook_event::to_outlook::to_outlook;
use crate::remote_config::OutlookRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(cmd: CreateEvent) -> Result<Event> {
    let config = OutlookRemoteConfig::try_from(&cmd.remote)?;

    let storage = ProviderStorage::for_provider(PROVIDER_NAME)?;
    let session_store = SessionStore::new(storage.clone());
    let app_config_store = AppConfigStore::new(storage);

    let session = session_store
        .load_valid(&config.outlook_account, &app_config_store)
        .await?;
    let graph = GraphClient::new(session.access_token());

    // Recurring instance overrides share the master's iCalUId, so POSTing one
    // to /events would create an unrelated standalone event (Graph has no
    // "create exception" affordance on that endpoint). Look up the
    // auto-expanded instance and PATCH it instead — Graph attaches the
    // override to the series and assigns it a fresh per-instance id.
    if let Some(rid) = cmd.event.recurrence_id.as_ref() {
        let master_id = cmd
            .event
            .x_property(OUTLOOK_EVENT_ID_PROPERTY)
            .ok_or_else(|| {
                anyhow!(
                    "Cannot create recurring instance override without master's \
                     {OUTLOOK_EVENT_ID_PROPERTY}"
                )
            })?;

        let rid_time = rid.as_event_time();
        let instance_id = find_instance_id(&graph, master_id, rid_time)
            .await?
            .ok_or_else(|| {
                anyhow!(
                    "No Outlook instance found for recurrence_id={rid_time:?} on master={master_id}"
                )
            })?;

        let body = to_outlook(&cmd.event);
        let encoded_id = encode_path_segment(&instance_id)?;
        let path = format!("/me/events/{encoded_id}");
        let response = graph.patch(&path, &body).await.with_context(|| {
            format!(
                "Failed to patch recurring instance: {}",
                cmd.event.summary.as_deref().unwrap_or("")
            )
        })?;

        let updated: GraphEvent = response
            .json()
            .await
            .context("Failed to parse patched instance response")?;

        let mut event = from_outlook(updated, &config.outlook_account)?;
        // Graph's PATCH-instance response carries the exception's per-instance
        // iCalUId and omits originalStart, so from_outlook would produce a
        // standalone-looking event. Restore the master's UID and the sent
        // recurrence_id so the override file has a stable (uid, recurrence_id)
        // key matching what list_events emits on subsequent pulls.
        event.uid = cmd.event.uid.clone();
        event.recurrence_id = cmd.event.recurrence_id.clone();
        return Ok(event);
    }

    let body = to_outlook(&cmd.event);

    let calendar_id = encode_path_segment(&config.outlook_calendar_id)?;
    let path = format!("/me/calendars/{calendar_id}/events");
    let response = graph.post(&path, &body).await.with_context(|| {
        format!(
            "Failed to create event: {}",
            cmd.event.summary.as_deref().unwrap_or("")
        )
    })?;

    let created: GraphEvent = response
        .json()
        .await
        .context("Failed to parse created event response")?;

    from_outlook(created, &config.outlook_account)
}

/// Find the Outlook instance id whose `originalStart` matches the override's
/// `recurrence_id`. We query a padded window around the recurrence_id so
/// timezone skew doesn't push the instance out of range.
pub(crate) async fn find_instance_id(
    graph: &GraphClient,
    master_id: &str,
    recurrence_id: &EventTime,
) -> Result<Option<String>> {
    let (start, end) = match recurrence_id {
        EventTime::Date(d) => {
            let anchor = d.and_hms_opt(0, 0, 0).expect("valid midnight").and_utc();
            (
                (anchor - Duration::days(2)).format("%Y-%m-%dT%H:%M:%SZ"),
                (anchor + Duration::days(2)).format("%Y-%m-%dT%H:%M:%SZ"),
            )
        }
        _ => {
            let rid_utc = recurrence_id.to_utc();
            (
                (rid_utc - Duration::days(1)).format("%Y-%m-%dT%H:%M:%SZ"),
                (rid_utc + Duration::days(1)).format("%Y-%m-%dT%H:%M:%SZ"),
            )
        }
    };

    let encoded_master = encode_path_segment(master_id)?;
    let path = format!(
        "/me/events/{encoded_master}/instances?startDateTime={start}&endDateTime={end}&$top=999"
    );
    let instances: Vec<GraphEvent> = graph
        .get_paged(&path)
        .await
        .with_context(|| format!("Failed to list instances of master {}", master_id))?;

    Ok(find_matching_instance(&instances, recurrence_id).map(|instance| instance.id.clone()))
}

/// Pick the instance whose scheduled start lines up with `recurrence_id`.
/// Prefers `originalStart` (RFC3339 UTC) when present and falls back to the
/// instance's `start` for parity with non-modified occurrences.
fn find_matching_instance<'a>(
    instances: &'a [GraphEvent],
    recurrence_id: &EventTime,
) -> Option<&'a GraphEvent> {
    if let EventTime::Date(target_date) = recurrence_id {
        return instances
            .iter()
            .find(|inst| instance_original_date(inst) == Some(*target_date));
    }

    let target = recurrence_id.to_utc();
    instances
        .iter()
        .find(|inst| instance_original_start_utc(inst) == Some(target))
}

fn instance_original_date(instance: &GraphEvent) -> Option<NaiveDate> {
    let orig_tz = instance
        .original_start_time_zone
        .as_deref()
        .and_then(resolve_non_utc_tz);

    if let Some(s) = instance.original_start.as_deref() {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return Some(all_day_date(dt.with_timezone(&Utc).naive_utc(), orig_tz));
        }
        if let Ok(date) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
            return Some(date);
        }
    }

    let dtz = instance.start.as_ref()?;
    if let Ok(dt) = parse_graph_datetime(&dtz.date_time) {
        if is_utc_zone(&dtz.time_zone) {
            return Some(all_day_date(dt, orig_tz));
        }
        return Some(dt.date());
    }
    NaiveDate::parse_from_str(&dtz.date_time, "%Y-%m-%d").ok()
}

fn instance_original_start_utc(instance: &GraphEvent) -> Option<DateTime<Utc>> {
    if let Some(s) = instance.original_start.as_deref()
        && let Ok(dt) = DateTime::parse_from_rfc3339(s)
    {
        return Some(dt.with_timezone(&Utc));
    }
    let dtz = instance.start.as_ref()?;
    let dt = parse_graph_datetime(&dtz.date_time).ok()?;
    if let Some(tz) = resolve_non_utc_tz(&dtz.time_zone) {
        return tz
            .from_local_datetime(&dt)
            .earliest()
            .map(|local| local.with_timezone(&Utc));
    }
    Some(dt.and_utc())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn instance(id: &str, original_start: Option<&str>) -> GraphEvent {
        GraphEvent {
            id: id.to_string(),
            i_cal_uid: String::new(),
            subject: None,
            body: None,
            start: None,
            end: None,
            original_start_time_zone: None,
            original_end_time_zone: None,
            location: None,
            is_all_day: false,
            is_cancelled: false,
            recurrence: None,
            attendees: Vec::new(),
            organizer: None,
            reminder_minutes_before_start: 0,
            is_reminder_on: false,
            show_as: String::new(),
            sensitivity: String::new(),
            last_modified_date_time: None,
            online_meeting: None,
            original_start: original_start.map(|s| s.to_string()),
            response_status: None,
            event_type: String::new(),
            series_master_id: None,
            cancelled_occurrences: Vec::new(),
        }
    }

    #[test]
    fn matches_by_original_start_utc() {
        let instances = vec![
            instance("inst-1", Some("2026-05-06T16:00:00Z")),
            instance("inst-2", Some("2026-05-07T16:00:00Z")),
            instance("inst-3", Some("2026-05-08T16:00:00Z")),
        ];

        let rid = EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 7, 16, 0, 0).unwrap());

        let matched = find_matching_instance(&instances, &rid).expect("should find match");
        assert_eq!(matched.id, "inst-2");
    }

    #[test]
    fn returns_none_when_no_instance_matches() {
        let instances = vec![
            instance("inst-1", Some("2026-05-06T16:00:00Z")),
            instance("inst-3", Some("2026-05-08T16:00:00Z")),
        ];

        let rid = EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 5, 7, 16, 0, 0).unwrap());

        assert!(find_matching_instance(&instances, &rid).is_none());
    }

    #[test]
    fn matches_zoned_recurrence_id_to_utc_original_start() {
        // 18:00 Europe/Stockholm in May (DST active, UTC+2) == 16:00 UTC.
        let instances = vec![instance("inst-zoned", Some("2026-05-07T16:00:00Z"))];

        let rid = EventTime::DateTimeZoned {
            datetime: chrono::NaiveDate::from_ymd_opt(2026, 5, 7)
                .unwrap()
                .and_hms_opt(18, 0, 0)
                .unwrap(),
            tzid: "Europe/Stockholm".to_string(),
        };

        let matched = find_matching_instance(&instances, &rid).expect("should match");
        assert_eq!(matched.id, "inst-zoned");
    }

    #[test]
    fn matches_all_day_instance_in_utc_plus_timezone() {
        let mut inst = instance("inst-allday", Some("2026-05-09T22:00:00Z"));
        inst.is_all_day = true;
        inst.original_start_time_zone = Some("W. Europe Standard Time".to_string());

        let instances = [inst];
        let rid = EventTime::Date(NaiveDate::from_ymd_opt(2026, 5, 10).unwrap());
        let matched = find_matching_instance(&instances, &rid).expect("should match local date");
        assert_eq!(matched.id, "inst-allday");
    }

    #[test]
    fn matches_unshifted_all_day_instance_in_utc_minus_timezone() {
        let mut inst = instance("inst-allday", Some("2026-05-10T00:00:00Z"));
        inst.is_all_day = true;
        inst.original_start_time_zone = Some("Pacific Standard Time".to_string());

        let instances = [inst];
        let rid = EventTime::Date(NaiveDate::from_ymd_opt(2026, 5, 10).unwrap());
        let matched = find_matching_instance(&instances, &rid).expect("should match UTC date");
        assert_eq!(matched.id, "inst-allday");
    }
}
