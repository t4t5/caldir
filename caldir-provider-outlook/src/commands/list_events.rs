use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail};
use caldir_core::Event;
use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::ListEvents;
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt, TryStreamExt};

use crate::app_config::AppConfigStore;
use crate::constants::PROVIDER_NAME;
use crate::graph_api::client::{GraphClient, encode_path_segment};
use crate::graph_api::types::{GraphEvent, SeriesMasterIndexRow};
use crate::outlook_event::from_outlook::from_outlook;
use crate::remote_config::OutlookRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(cmd: ListEvents) -> Result<Vec<Event>> {
    let config = OutlookRemoteConfig::try_from(&cmd.remote)?;

    let storage = ProviderStorage::for_provider(PROVIDER_NAME)?;
    let session_store = SessionStore::new(storage.clone());
    let app_config_store = AppConfigStore::new(storage);

    let session = session_store
        .load_valid(&config.outlook_account, &app_config_store)
        .await?;
    let graph = GraphClient::new(session.access_token());

    let from = normalize_window_bound(&cmd.from)
        .with_context(|| format!("Invalid `from` timestamp: {}", cmd.from))?;
    let to = normalize_window_bound(&cmd.to)
        .with_context(|| format!("Invalid `to` timestamp: {}", cmd.to))?;

    let (window, indexed_master_ids) = tokio::try_join!(
        discover_window_events(&graph, &config.outlook_calendar_id, &from, &to),
        discover_series_master_ids(&graph, &config.outlook_calendar_id),
    )?;
    let master_ids_to_fetch = merge_ids(&window.master_ids, &indexed_master_ids);

    // Fetch only series masters individually (Graph only returns `cancelledOccurrences`
    // on single-event GETs). Standalone events are already complete from `calendarView`.
    let master_events: Vec<GraphEvent> = stream::iter(master_ids_to_fetch.into_iter().map(|id| {
        let graph = &graph;
        async move { fetch_event(graph, &id).await }
    }))
    .buffered(4)
    .try_collect()
    .await?;

    let mut all_events = Vec::new();

    for single in window.singles {
        if let Ok(event) = from_outlook(single, &config.outlook_account) {
            all_events.push(event);
        }
    }

    // Map Outlook master id -> iCalUId so each exception's synthetic iCalUId
    // can be rewritten to match its master (RFC 5545 `(uid, recurrence_id)`).
    let mut master_uids = HashMap::new();

    for graph_event in master_events {
        let outlook_id = graph_event.id.clone();
        let master_uid = graph_event.i_cal_uid.clone();

        if graph_event.event_type != "seriesMaster" {
            bail!("Expected event {outlook_id} to be a series master");
        }

        let event = from_outlook(graph_event, &config.outlook_account)
            .with_context(|| format!("Failed to convert expected series master {outlook_id}"))?;
        master_uids.insert(outlook_id, master_uid);
        all_events.push(event);
    }

    let window_masters: Vec<(String, String)> = window
        .master_ids
        .iter()
        .map(|master_id| {
            let master_uid = master_uids.get(master_id).with_context(|| {
                format!("Window series master {master_id} was not fetched successfully")
            })?;
            Ok((master_id.clone(), master_uid.clone()))
        })
        .collect::<Result<_>>()?;

    let exception_sets: Vec<Vec<GraphEvent>> =
        stream::iter(window_masters.into_iter().map(|(master_id, master_uid)| {
            let graph = &graph;
            let from = &from;
            let to = &to;
            async move { fetch_exceptions(graph, &master_id, &master_uid, from, to).await }
        }))
        .buffered(4)
        .try_collect()
        .await?;

    for exceptions in exception_sets {
        for exception in exceptions {
            if let Ok(event) = from_outlook(exception, &config.outlook_account) {
                all_events.push(event);
            }
        }
    }

    Ok(all_events)
}

const EVENT_LIST_SELECT: &str = "id,iCalUId,subject,body,start,end,originalStartTimeZone,originalEndTimeZone,location,isAllDay,isCancelled,recurrence,attendees,organizer,reminderMinutesBeforeStart,isReminderOn,showAs,sensitivity,lastModifiedDateTime,onlineMeeting,originalStart,responseStatus,type";
const CALENDAR_VIEW_SELECT: &str = "id,iCalUId,subject,body,start,end,originalStartTimeZone,originalEndTimeZone,location,isAllDay,isCancelled,recurrence,attendees,organizer,reminderMinutesBeforeStart,isReminderOn,showAs,sensitivity,lastModifiedDateTime,onlineMeeting,originalStart,responseStatus,type,seriesMasterId";
const EVENT_SELECT: &str = "id,iCalUId,subject,body,start,end,originalStartTimeZone,originalEndTimeZone,location,isAllDay,isCancelled,recurrence,attendees,organizer,reminderMinutesBeforeStart,isReminderOn,showAs,sensitivity,lastModifiedDateTime,onlineMeeting,originalStart,responseStatus,type,cancelledOccurrences";

#[derive(Debug)]
struct WindowDiscovery {
    singles: Vec<GraphEvent>,
    master_ids: Vec<String>,
}

async fn discover_window_events(
    graph: &GraphClient,
    calendar_id: &str,
    from: &str,
    to: &str,
) -> Result<WindowDiscovery> {
    let encoded_cal = encode_path_segment(calendar_id)?;
    let path = format!(
        "/me/calendars/{encoded_cal}/calendarView?startDateTime={from}&endDateTime={to}&$select={CALENDAR_VIEW_SELECT}&$top=999"
    );
    let rows: Vec<GraphEvent> = graph
        .get_paged(&path)
        .await
        .context("Failed to discover events in calendar window")?;
    collect_window_events(rows)
}

fn collect_window_events(rows: Vec<GraphEvent>) -> Result<WindowDiscovery> {
    let mut singles = Vec::new();
    let mut seen_singles = HashSet::new();
    let mut master_ids = Vec::new();
    let mut seen_masters = HashSet::new();

    for row in rows {
        match row.event_type.as_str() {
            "singleInstance" => {
                if seen_singles.insert(row.id.clone()) {
                    singles.push(row);
                }
            }
            "seriesMaster" => {
                if seen_masters.insert(row.id.clone()) {
                    master_ids.push(row.id);
                }
            }
            "occurrence" | "exception" => {
                let master_id = row.series_master_id.with_context(|| {
                    format!(
                        "Calendar view {} {} is missing seriesMasterId",
                        row.event_type, row.id
                    )
                })?;
                if seen_masters.insert(master_id.clone()) {
                    master_ids.push(master_id);
                }
            }
            event_type => bail!("Unknown calendar view event type `{event_type}`"),
        }
    }

    Ok(WindowDiscovery {
        singles,
        master_ids,
    })
}

async fn discover_series_master_ids(graph: &GraphClient, calendar_id: &str) -> Result<Vec<String>> {
    let encoded_cal = encode_path_segment(calendar_id)?;
    let path = format!(
        "/me/calendars/{encoded_cal}/events?$select=id,type&$filter=type%20eq%20%27seriesMaster%27&$top=999"
    );
    let rows = graph
        .get_paged(&path)
        .await
        .context("Failed to discover Outlook series masters")?;
    collect_series_master_ids(rows)
}

fn collect_series_master_ids(rows: Vec<SeriesMasterIndexRow>) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();

    for row in rows {
        match row.event_type.as_str() {
            "seriesMaster" if seen.insert(row.id.clone()) => ids.push(row.id),
            "seriesMaster" | "singleInstance" | "occurrence" | "exception" => {}
            event_type => bail!("Unknown event index type `{event_type}`"),
        }
    }

    Ok(ids)
}

fn merge_ids(first: &[String], second: &[String]) -> Vec<String> {
    let mut ids = Vec::with_capacity(first.len() + second.len());
    let mut seen = HashSet::new();

    for id in first.iter().chain(second) {
        if seen.insert(id.as_str()) {
            ids.push(id.clone());
        }
    }

    ids
}

pub(crate) async fn fetch_event(graph: &GraphClient, event_id: &str) -> Result<GraphEvent> {
    let encoded_id = encode_path_segment(event_id)?;
    let path = format!("/me/events/{encoded_id}?$select={EVENT_SELECT}");
    graph
        .get(&path)
        .await?
        .json()
        .await
        .with_context(|| format!("Failed to parse event {event_id}"))
}

/// Reformat an RFC3339 timestamp as `YYYY-MM-DDTHH:MM:SSZ` for embedding in
/// a Graph URL query string. The raw RFC3339 form contains `+` for the UTC
/// offset, which a URL decoder reads as a space and Graph rejects.
fn normalize_window_bound(s: &str) -> Result<String> {
    let dt: DateTime<Utc> = DateTime::parse_from_rfc3339(s)?.with_timezone(&Utc);
    Ok(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// Pull `type=exception` instances for a single series master in the given
/// window. Exceptions get their `iCalUId` rewritten to the master's so the
/// resulting `Event.uid` matches the master's `Event.uid`.
async fn fetch_exceptions(
    graph: &GraphClient,
    master_id: &str,
    master_uid: &str,
    from: &str,
    to: &str,
) -> Result<Vec<GraphEvent>> {
    let encoded_master = encode_path_segment(master_id)?;
    let path = format!(
        "/me/events/{encoded_master}/instances?$top=999&startDateTime={from}&endDateTime={to}&$select={EVENT_LIST_SELECT}"
    );

    let instances: Vec<GraphEvent> = graph
        .get_paged(&path)
        .await
        .with_context(|| format!("Failed to fetch instances of master {master_id}"))?;

    Ok(instances
        .into_iter()
        .filter_map(|mut instance| {
            if instance.event_type == "exception" {
                instance.i_cal_uid = master_uid.to_string();
                Some(instance)
            } else {
                None
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, event_type: &str, series_master_id: Option<&str>) -> GraphEvent {
        GraphEvent {
            id: id.to_string(),
            i_cal_uid: format!("{id}@outlook.com"),
            subject: Some("Test".to_string()),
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
            original_start: None,
            response_status: None,
            event_type: event_type.to_string(),
            series_master_id: series_master_id.map(str::to_string),
            cancelled_occurrences: Vec::new(),
        }
    }

    fn index_row(id: &str, event_type: &str) -> SeriesMasterIndexRow {
        SeriesMasterIndexRow {
            id: id.to_string(),
            event_type: event_type.to_string(),
        }
    }

    #[test]
    fn master_index_schedules_master_when_window_is_empty() {
        let window = collect_window_events(Vec::new()).unwrap();
        let masters = collect_series_master_ids(vec![index_row("master", "seriesMaster")]).unwrap();

        assert_eq!(merge_ids(&window.master_ids, &masters), vec!["master"]);
    }

    #[test]
    fn master_referenced_by_multiple_occurrences_is_fetched_once() {
        let rows = vec![
            row("occurrence-1", "occurrence", Some("recurring")),
            row("occurrence-2", "occurrence", Some("recurring")),
            row("exception", "exception", Some("recurring")),
        ];

        let window = collect_window_events(rows).unwrap();

        assert!(window.singles.is_empty());
        assert_eq!(window.master_ids, vec!["recurring"]);
    }

    #[test]
    fn master_present_in_both_sources_is_fetched_once() {
        let window = collect_window_events(vec![row("master", "seriesMaster", None)]).unwrap();
        let masters = collect_series_master_ids(vec![index_row("master", "seriesMaster")]).unwrap();

        assert_eq!(merge_ids(&window.master_ids, &masters), vec!["master"]);
    }

    #[test]
    fn standalone_events_stay_in_window_singles_without_refetch() {
        let window = collect_window_events(vec![
            row("single-1", "singleInstance", None),
            row("single-1", "singleInstance", None),
            row("occurrence", "occurrence", Some("master-1")),
        ])
        .unwrap();

        let single_ids: Vec<&str> = window.singles.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(single_ids, vec!["single-1"]);
        assert_eq!(window.master_ids, vec!["master-1"]);
    }

    #[test]
    fn standalone_index_rows_are_not_scheduled() {
        let window = collect_window_events(Vec::new()).unwrap();
        let masters =
            collect_series_master_ids(vec![index_row("single", "singleInstance")]).unwrap();

        assert!(merge_ids(&window.master_ids, &masters).is_empty());
    }

    #[test]
    fn only_window_masters_are_selected_for_exception_fetching() {
        let window = collect_window_events(vec![
            row("single", "singleInstance", None),
            row("occurrence", "occurrence", Some("window-master")),
        ])
        .unwrap();
        let masters = collect_series_master_ids(vec![
            index_row("window-master", "seriesMaster"),
            index_row("historical-master", "seriesMaster"),
        ])
        .unwrap();

        assert_eq!(window.master_ids, vec!["window-master"]);
        assert_eq!(
            merge_ids(&window.master_ids, &masters),
            vec!["window-master", "historical-master"]
        );
    }

    #[test]
    fn rejects_recurring_instance_without_master_id() {
        for event_type in ["occurrence", "exception"] {
            let error = collect_window_events(vec![row("instance", event_type, None)]).unwrap_err();

            assert!(error.to_string().contains("missing seriesMasterId"));
        }
    }

    #[test]
    fn rejects_unknown_event_type() {
        let error = collect_window_events(vec![row("event", "futureType", None)]).unwrap_err();

        assert_eq!(
            error.to_string(),
            "Unknown calendar view event type `futureType`"
        );
    }

    #[test]
    fn rejects_unknown_master_index_type() {
        let error = collect_series_master_ids(vec![index_row("event", "futureType")]).unwrap_err();

        assert_eq!(error.to_string(), "Unknown event index type `futureType`");
    }

    #[test]
    fn event_projection_includes_reminder_state() {
        assert!(EVENT_SELECT.split(',').any(|field| field == "isReminderOn"));
        assert!(
            EVENT_LIST_SELECT
                .split(',')
                .any(|field| field == "isReminderOn")
        );
        assert!(
            CALENDAR_VIEW_SELECT
                .split(',')
                .any(|field| field == "seriesMasterId")
        );
        assert!(
            !EVENT_LIST_SELECT
                .split(',')
                .any(|field| field == "cancelledOccurrences")
        );
    }
}
