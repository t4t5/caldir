use anyhow::{Context, Result};
use caldir_core::Event;
use google_calendar::types::Reminders;
use serde_json::{Value, json};

use crate::commands::skip_patch_for_cancelled;
use crate::google_api::GoogleApi;
use crate::google_event::to_google::{
    participation_status_to_google, uses_default_reminders, validate_reminder_offsets,
};

/// Update our response and personal reminders on an invitation.
pub(crate) async fn patch_invite_personal_fields(
    api: &GoogleApi,
    calendar_id: &str,
    event_id: &str,
    event: &Event,
    account_email: &str,
) -> Result<google_calendar::types::Event> {
    // Read the exact instance being patched, preserving Google's reminder methods
    // and refusing to revive a deleted event. Attendees can't un-cancel occurrences.
    let remote = api
        .get_event(calendar_id, event_id)
        .await
        .context("failed to fetch invitation before updating personal fields")?;

    if skip_patch_for_cancelled(&remote, event, false)? {
        return Ok(remote);
    }

    let body = invite_patch_body(event, account_email, remote.reminders.as_ref())?;

    api.patch_event(calendar_id, event_id, &[], &body)
        .await
        .context("failed to update invitation personal fields")
}

fn invite_patch_body(
    event: &Event,
    account_email: &str,
    remote_reminders: Option<&Reminders>,
) -> Result<Value> {
    let attendee = event
        .find_attendee(account_email)
        .ok_or_else(|| anyhow::anyhow!("No attendee matching {account_email} on event"))?;

    let response_status = attendee
        .status
        .map(participation_status_to_google)
        .unwrap_or("needsAction");
    let mut body = json!({
        "attendeesOmitted": true,
        "attendees": [{
            "email": attendee.email,
            "responseStatus": response_status,
        }],
    });
    if let Some(reminders) = changed_reminders(event, remote_reminders)? {
        body["reminders"] = reminders;
    }
    Ok(body)
}

fn changed_reminders(event: &Event, remote: Option<&Reminders>) -> Result<Option<Value>> {
    let offsets = validate_reminder_offsets(event)?;
    let use_default = offsets.is_empty() && uses_default_reminders(event);

    let mut remote_overrides: Vec<_> = remote
        .into_iter()
        .flat_map(|reminders| &reminders.overrides)
        .collect();
    remote_overrides.sort_by_key(|reminder| (reminder.minutes, &reminder.method));
    if use_default == remote.is_some_and(|reminders| reminders.use_default)
        && offsets
            == remote_overrides
                .iter()
                .map(|reminder| reminder.minutes)
                .collect::<Vec<_>>()
    {
        return Ok(None);
    }

    let overrides: Vec<_> = offsets
        .into_iter()
        .map(|minutes| {
            // Consume each match so duplicate offsets retain distinct methods.
            let method = remote_overrides
                .iter()
                .position(|reminder| reminder.minutes == minutes)
                .map(|index| remote_overrides.remove(index).method.as_str())
                .unwrap_or("popup");
            json!({"method": method, "minutes": minutes})
        })
        .collect();
    Ok(Some(
        json!({"useDefault": use_default, "overrides": overrides}),
    ))
}

#[cfg(test)]
mod tests;
