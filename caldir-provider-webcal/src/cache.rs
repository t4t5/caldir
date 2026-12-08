//! Best-effort on-disk HTTP cache for conditional GET (`ETag` / `If-Modified-Since`).

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use caldir_core::provider::ProviderStorage;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::constants::PROVIDER_NAME;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedFeed {
    pub etag: Option<String>,
    pub last_modified_header: Option<String>,
    pub last_modified: Option<DateTime<Utc>>,
    pub body: String,
}

pub struct FeedCache {
    dir: PathBuf,
}

impl FeedCache {
    pub fn default_store() -> Option<Self> {
        ProviderStorage::for_provider(PROVIDER_NAME)
            .ok()
            .map(|storage| Self::new(storage.root().join("cache")))
    }

    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn load(&self, url: &str) -> Option<CachedFeed> {
        let bytes = fs::read(self.entry_path(url)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn save(&self, url: &str, entry: &CachedFeed) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let path = self.entry_path(url);
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = self.dir.join(format!(
            "{}.{}.{seq}.tmp",
            cache_key(url),
            std::process::id()
        ));
        let bytes = serde_json::to_vec(entry).map_err(std::io::Error::other)?;
        fs::write(&tmp, bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(tmp, path)
    }

    pub fn remove(&self, url: &str) {
        let _ = fs::remove_file(self.entry_path(url));
    }

    fn entry_path(&self, url: &str) -> PathBuf {
        self.dir.join(format!("{}.json", cache_key(url)))
    }
}

/// 128-bit FNV-1a hex digest so secret feed paths/tokens never appear in filenames.
fn cache_key(url: &str) -> String {
    const OFFSET_BASIS: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;
    let mut hash = OFFSET_BASIS;
    for byte in url.as_bytes() {
        hash ^= u128::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_cached_feed() {
        let dir = std::env::temp_dir().join(format!("caldir-webcal-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = FeedCache::new(dir.clone());
        let url = "https://example.com/private/secret-token/cal.ics";
        let entry = CachedFeed {
            etag: Some("\"v1\"".to_string()),
            last_modified_header: Some("Mon, 13 Jul 2026 06:00:11 GMT".to_string()),
            last_modified: DateTime::parse_from_rfc3339("2026-07-13T06:00:11Z")
                .ok()
                .map(|dt| dt.with_timezone(&Utc)),
            body: "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".to_string(),
        };

        cache.save(url, &entry).unwrap();
        assert_eq!(cache.load(url), Some(entry));
        assert!(
            !cache
                .entry_path(url)
                .to_string_lossy()
                .contains("secret-token")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
