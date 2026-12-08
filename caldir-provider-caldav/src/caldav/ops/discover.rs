//! CalDAV endpoint discovery (principal + calendar home).

use anyhow::{Context, Result, ensure};
use http::Uri;
use libdav::caldav::FindCalendarHomeSet;

use crate::caldav::client::is_trusted_discovered_url;
use crate::caldav::{
    CalDavClient_, absolute_url, create_caldav_client, find_well_known_context_url,
};

/// Discovered CalDAV endpoints from the connect flow.
pub struct DiscoveredEndpoints {
    pub principal_url: String,
    pub calendar_home_url: String,
}

/// Discover CalDAV principal and calendar-home URLs.
///
/// Performs PROPFIND requests to find the current user principal and calendar home set.
pub async fn discover_endpoints(
    base_url: &str,
    username: &str,
    password: &str,
) -> Result<DiscoveredEndpoints> {
    let mut caldav = create_caldav_client(base_url, username, password)?;
    let mut principal = find_principal(&caldav).await;

    // Servers like Fastmail serve nothing at the URL they hand users, nor at the root,
    // and only advertise their context path through the well-known URI (RFC 6764).
    if !matches!(principal, Ok(Some(_)))
        && let Ok(Some(context_url)) =
            find_well_known_context_url(base_url, username, password).await
    {
        ensure!(
            is_trusted_discovered_url(base_url, &context_url),
            "Refusing to follow untrusted CalDAV context URL"
        );
        caldav = create_caldav_client(&context_url, username, password)?;
        principal = find_principal(&caldav).await;
    }

    // If current-user-principal was absent/unsupported, check if the URL directly
    // exposes calendar-home-set (e.g. a user-supplied principal URL).
    if !matches!(principal, Ok(Some(_))) {
        let direct_url = caldav.base_url().to_string();
        let direct_path = caldav.base_url().path().to_string();
        if let Ok(home_set) = caldav.request(FindCalendarHomeSet::new(&direct_path)).await
            && let Some(calendar_home) = home_set.home_sets.into_iter().next()
        {
            let calendar_home_url = absolute_url(&caldav, &calendar_home.to_string());
            ensure!(
                is_trusted_discovered_url(&direct_url, &calendar_home_url),
                "Refusing to follow untrusted CalDAV calendar home URL"
            );
            return Ok(DiscoveredEndpoints {
                principal_url: direct_url,
                calendar_home_url,
            });
        }
    }

    let principal_uri = principal?.ok_or_else(|| {
        anyhow::anyhow!("Authentication failed. Check your username and password.")
    })?;

    let principal_url = absolute_url(&caldav, &principal_uri.to_string());
    let client_base = caldav.base_url().to_string();
    ensure!(
        is_trusted_discovered_url(&client_base, &principal_url),
        "Refusing to follow untrusted CalDAV principal URL"
    );
    let home_client = create_caldav_client(&principal_url, username, password)?;
    let home_query_path = principal_uri.path().to_string();

    let home_set_response = home_client
        .request(FindCalendarHomeSet::new(&home_query_path))
        .await
        .context("Failed to find calendar home set")?;

    let calendar_home = home_set_response
        .home_sets
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("No calendar home set found for this account"))?;

    let calendar_home_url = absolute_url(&home_client, &calendar_home.to_string());
    ensure!(
        is_trusted_discovered_url(&principal_url, &calendar_home_url),
        "Refusing to follow untrusted CalDAV calendar home URL"
    );

    Ok(DiscoveredEndpoints {
        principal_url,
        calendar_home_url,
    })
}

async fn find_principal(caldav: &CalDavClient_) -> Result<Option<Uri>> {
    caldav
        .find_current_user_principal()
        .await
        .context("Failed to find current user principal")
}
