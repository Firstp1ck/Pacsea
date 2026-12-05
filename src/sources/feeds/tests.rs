//! Tests for news feed functionality.
use crate::state::types::{AdvisorySeverity, AurComment, NewsFeedSource};
use std::collections::HashMap;

use super::cache::{CACHE_TTL_SECONDS, CacheEntry, DiskCacheEntry};
use super::helpers::{
    build_official_update_item, extract_date_from_pkg_json, normalize_pkg_date,
    update_seen_for_comments,
};
use super::*;

#[test]
/// What: Ensure date-descending sorting orders news items by date with newest first.
///
/// Inputs:
/// - News items with different dates.
///
/// Output:
/// - Items ordered by date in descending order (newest first).
///
/// Details:
/// - Verifies `sort_news_items` with `NewsSortMode::DateDesc` correctly sorts items.
fn sort_news_items_orders_by_date_desc() {
    let mut items = vec![
        NewsFeedItem {
            id: "1".into(),
            date: "2024-01-02".into(),
            title: "B".into(),
            summary: None,
            url: None,
            source: NewsFeedSource::ArchNews,
            severity: None,
            packages: vec![],
        },
        NewsFeedItem {
            id: "2".into(),
            date: "2024-01-03".into(),
            title: "A".into(),
            summary: None,
            url: None,
            source: NewsFeedSource::ArchNews,
            severity: None,
            packages: vec![],
        },
    ];
    sort_news_items(&mut items, NewsSortMode::DateDesc);
    assert_eq!(items.first().map(|i| &i.id), Some(&"2".to_string()));
}

#[test]
/// What: Ensure severity-first sorting prioritises higher severities, then recency.
///
/// Inputs:
/// - Mixed severities across advisories with overlapping dates.
///
/// Output:
/// - Items ordered Critical > High > Medium > Low/Unknown/None, with date descending inside ties.
///
/// Details:
/// - Uses titles as a final tiebreaker to keep ordering deterministic.
fn sort_news_items_orders_by_severity_then_date() {
    let mut items = vec![
        NewsFeedItem {
            id: "c-critical".into(),
            date: "2024-01-02".into(),
            title: "crit".into(),
            summary: None,
            url: None,
            source: NewsFeedSource::SecurityAdvisory,
            severity: Some(AdvisorySeverity::Critical),
            packages: vec![],
        },
        NewsFeedItem {
            id: "d-medium".into(),
            date: "2024-01-04".into(),
            title: "med".into(),
            summary: None,
            url: None,
            source: NewsFeedSource::SecurityAdvisory,
            severity: Some(AdvisorySeverity::Medium),
            packages: vec![],
        },
        NewsFeedItem {
            id: "b-high-older".into(),
            date: "2023-12-31".into(),
            title: "high-old".into(),
            summary: None,
            url: None,
            source: NewsFeedSource::SecurityAdvisory,
            severity: Some(AdvisorySeverity::High),
            packages: vec![],
        },
        NewsFeedItem {
            id: "a-high-newer".into(),
            date: "2024-01-03".into(),
            title: "high-new".into(),
            summary: None,
            url: None,
            source: NewsFeedSource::SecurityAdvisory,
            severity: Some(AdvisorySeverity::High),
            packages: vec![],
        },
        NewsFeedItem {
            id: "e-unknown".into(),
            date: "2024-01-05".into(),
            title: "unknown".into(),
            summary: None,
            url: None,
            source: NewsFeedSource::SecurityAdvisory,
            severity: Some(AdvisorySeverity::Unknown),
            packages: vec![],
        },
        NewsFeedItem {
            id: "f-none".into(),
            date: "2024-01-06".into(),
            title: "none".into(),
            summary: None,
            url: None,
            source: NewsFeedSource::ArchNews,
            severity: None,
            packages: vec![],
        },
    ];

    sort_news_items(&mut items, NewsSortMode::SeverityThenDate);
    let ids: Vec<String> = items.into_iter().map(|i| i.id).collect();
    assert_eq!(
        ids,
        vec![
            "c-critical",
            "a-high-newer",
            "b-high-older",
            "d-medium",
            "e-unknown",
            "f-none"
        ]
    );
}

#[test]
fn update_seen_for_comments_emits_on_first_run() {
    let mut seen = HashMap::new();
    let comments = vec![AurComment {
        id: Some("c1".into()),
        author: "a".into(),
        date: "2025-01-01 00:00 (UTC)".into(),
        date_timestamp: Some(0),
        date_url: Some("https://aur.archlinux.org/packages/foo#comment-1".into()),
        content: "hello world".into(),
        pinned: false,
    }];
    let emitted = update_seen_for_comments("foo", &comments, &mut seen, 5, true);
    assert_eq!(emitted.len(), 1, "first run should emit newest comments");
    assert_eq!(emitted[0].id, "aur-comment:foo:c1");
    assert_eq!(seen.get("foo"), Some(&"c1".to_string()));
}

#[test]
fn update_seen_for_comments_emits_until_seen_marker() {
    let mut seen = HashMap::from([("foo".to_string(), "c1".to_string())]);
    let comments = vec![
        AurComment {
            id: Some("c2".into()),
            author: "a".into(),
            date: "2025-01-02 00:00 (UTC)".into(),
            date_timestamp: Some(0),
            date_url: Some("https://aur.archlinux.org/packages/foo#comment-2".into()),
            content: "second".into(),
            pinned: false,
        },
        AurComment {
            id: Some("c1".into()),
            author: "a".into(),
            date: "2025-01-01 00:00 (UTC)".into(),
            date_timestamp: Some(0),
            date_url: Some("https://aur.archlinux.org/packages/foo#comment-1".into()),
            content: "first".into(),
            pinned: false,
        },
    ];
    let emitted = update_seen_for_comments("foo", &comments, &mut seen, 5, false);
    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].id, "aur-comment:foo:c2");
    assert_eq!(seen.get("foo"), Some(&"c2".to_string()));
}

#[test]
fn normalize_pkg_date_handles_rfc3339_and_utc_formats() {
    assert_eq!(
        normalize_pkg_date("2025-12-07T11:09:38Z"),
        Some("2025-12-07".to_string())
    );
    assert_eq!(
        normalize_pkg_date("2025-12-07 11:09 UTC"),
        Some("2025-12-07".to_string())
    );
    // Test format with milliseconds (as returned by archlinux.org JSON API)
    assert_eq!(
        normalize_pkg_date("2025-12-15T19:30:14.422Z"),
        Some("2025-12-15".to_string())
    );
}

#[test]
fn extract_date_from_pkg_json_prefers_last_update() {
    let val = serde_json::json!({
        "pkg": {
            "last_update": "2025-12-07T11:09:38Z",
            "build_date": "2024-01-01T00:00:00Z"
        }
    });
    let Some(pkg) = val.get("pkg") else {
        panic!("pkg key missing");
    };
    let date = extract_date_from_pkg_json(pkg);
    assert_eq!(date, Some("2025-12-07".to_string()));
}

#[test]
fn build_official_update_item_uses_metadata_date_when_available() {
    let pkg = crate::state::PackageItem {
        name: "xterm".into(),
        version: "1".into(),
        description: "term".into(),
        source: crate::state::Source::Official {
            repo: "extra".into(),
            arch: "x86_64".into(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    };
    let item = build_official_update_item(&pkg, None, Some("1"), "2", Some("2025-12-07".into()));
    assert_eq!(item.date, "2025-12-07");
}

#[test]
/// What: Test disk cache loading with valid, expired, and corrupted cache files.
///
/// Inputs:
/// - Valid cache file (recent timestamp)
/// - Expired cache file (old timestamp)
/// - Corrupted cache file (invalid JSON)
///
/// Output:
/// - Valid cache returns data, expired/corrupted return None.
///
/// Details:
/// - Verifies `load_from_disk_cache` handles TTL and corruption gracefully.
fn test_load_from_disk_cache_handles_ttl_and_corruption() {
    let _fixture = CacheFixture::new();
    let data = vec![cache_item("persisted")];
    let path = cache::disk_cache_path("arch_news");
    assert!(cache::load_from_disk_cache("arch_news").is_none());
    cache::save_to_disk_cache("arch_news", &data);
    let loaded = cache::load_from_disk_cache("arch_news").expect("production cache roundtrip");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "persisted");
    let expired = DiskCacheEntry { data, saved_at: 0 };
    std::fs::write(
        &path,
        serde_json::to_vec(&expired).expect("serialize expired fixture"),
    )
    .expect("write expired cache");
    assert!(cache::load_from_disk_cache("arch_news").is_none());
    std::fs::write(&path, b"invalid json{").expect("corrupt cache");
    assert!(cache::load_from_disk_cache("arch_news").is_none());
}

#[tokio::test]
/// What: Test in-memory cache TTL behavior.
///
/// Inputs:
/// - Cache entry with recent timestamp (within TTL)
/// - Cache entry with old timestamp (past TTL)
///
/// Output:
/// - Recent entry returns data, old entry is considered expired.
///
/// Details:
/// - Verifies in-memory cache respects 5-minute TTL.
async fn test_in_memory_cache_ttl() {
    let _fixture = CacheFixture::new();
    let context = crate::integrations::arch_toolkit::ToolkitContext::new().expect("HTTP context");
    cache::save_to_disk_cache("arch_news", &[cache_item("disk")]);
    cache::NEWS_CACHE.lock().expect("cache").insert(
        "arch_news".into(),
        CacheEntry {
            data: vec![cache_item("memory")],
            timestamp: std::time::Instant::now(),
        },
    );
    let recent = news_fetch::append_arch_news(&context, 10, None)
        .await
        .expect("fresh cache");
    assert_eq!(recent[0].id, "memory");
    cache::NEWS_CACHE
        .lock()
        .expect("cache")
        .get_mut("arch_news")
        .expect("entry")
        .timestamp = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(CACHE_TTL_SECONDS + 60))
        .expect("old timestamp");
    let expired = news_fetch::append_arch_news(&context, 10, None)
        .await
        .expect("disk fallback");
    assert_eq!(expired[0].id, "disk");
    assert_eq!(
        cache::NEWS_CACHE.lock().expect("cache")["arch_news"].data[0].id,
        "disk"
    );
}

#[test]
/// What: Test seen maps are updated by `update_seen_for_comments`.
///
/// Inputs:
/// - Comments with IDs, seen map.
///
/// Output:
/// - Seen map updated with latest comment ID.
///
/// Details:
/// - Verifies seen map mutation for deduplication.
fn test_seen_map_updates_for_comments() {
    let mut seen = HashMap::new();
    let comments = vec![
        AurComment {
            id: Some("c2".into()),
            author: "a".into(),
            date: "2025-01-02 00:00 (UTC)".into(),
            date_timestamp: Some(0),
            date_url: Some("https://aur.archlinux.org/packages/foo#comment-2".into()),
            content: "second".into(),
            pinned: false,
        },
        AurComment {
            id: Some("c1".into()),
            author: "a".into(),
            date: "2025-01-01 00:00 (UTC)".into(),
            date_timestamp: Some(0),
            date_url: Some("https://aur.archlinux.org/packages/foo#comment-1".into()),
            content: "first".into(),
            pinned: false,
        },
    ];

    let _emitted = update_seen_for_comments("foo", &comments, &mut seen, 5, false);

    // Should update seen map with latest comment ID
    assert_eq!(seen.get("foo"), Some(&"c2".to_string()));
}

/// What: Preserve feed date normalization and timestamp storage conventions.
///
/// Inputs: Unix epoch, leap day, offset midnight and fractional-second dates.
/// Output: UTC dates for epoch seconds and the source calendar date for offset strings.
/// Details: Expected values are fixed independently of the date implementation.
#[test]
fn feed_dates_preserve_utc_and_source_calendar_dates() {
    assert_eq!(helpers::ts_to_date_string(0).as_deref(), Some("1970-01-01"));
    assert_eq!(
        helpers::ts_to_date_string(1_709_164_800).as_deref(),
        Some("2024-02-29")
    );
    assert_eq!(helpers::ts_to_date_string(i64::MAX), None);
    assert_eq!(
        normalize_pkg_date("2024-03-01T00:30:00.123+14:00").as_deref(),
        Some("2024-03-01")
    );
    assert_eq!(
        normalize_pkg_date("2024-02-29T23:30:00-12:00").as_deref(),
        Some("2024-02-29")
    );
    assert_eq!(normalize_pkg_date("not a date"), None);
}

/// What: Retain startup timestamps written by previous Pacsea releases.
///
/// Inputs: A local civil datetime serialized with the persisted format.
/// Output: The original datetime and the recent-startup feed window.
/// Details: Fixed round-trip checks the format; the current timestamp exercises its real caller.
#[test]
fn startup_timestamp_preserves_persisted_format() {
    let timestamp = "20240229:123456";
    let dt = jiff::civil::DateTime::strptime("%Y%m%d:%H%M%S", timestamp).expect("old format");
    assert_eq!(dt.to_string(), "2024-02-29T12:34:56");
    assert_eq!(dt.strftime("%Y%m%d:%H%M%S").to_string(), timestamp);
    let recent = jiff::ZonedDateTime::now()
        .strftime("%Y%m%d:%H%M%S")
        .to_string();
    assert_eq!(
        optimize_max_age_for_startup(Some(&recent), Some(30)),
        Some(1)
    );
    assert_eq!(
        optimize_max_age_for_startup(Some("invalid"), Some(30)),
        Some(30)
    );
}

/// What: Build a uniquely identified cache row.
/// Inputs: A fixed fixture ID.
/// Output: One news item.
/// Details: Distinct IDs prove which production cache branch supplied the result.
fn cache_item(id: &str) -> NewsFeedItem {
    NewsFeedItem {
        id: id.into(),
        date: "2025-01-01".into(),
        title: id.into(),
        summary: None,
        url: None,
        source: NewsFeedSource::ArchNews,
        severity: None,
        packages: vec![],
    }
}

/// What: Isolate cache paths and process-wide memory entries.
/// Inputs: None.
/// Output: A guard restoring prior state on drop.
/// Details: The suite runs serially, and the guard also restores state after a panic.
struct CacheFixture {
    /// Previous configuration override.
    previous: Option<std::path::PathBuf>,
    /// Prior in-memory cache contents.
    memory: std::collections::HashMap<String, CacheEntry>,
    /// Private cache root kept alive until restoration.
    _root: tempfile::TempDir,
}
impl CacheFixture {
    /// What: Install an empty private cache root.
    /// Inputs: None.
    /// Output: Restoring guard.
    /// Details: No user cache or transport is used.
    fn new() -> Self {
        let root = tempfile::tempdir().expect("cache root");
        let previous = crate::theme::config_dir_override();
        crate::theme::set_config_dir_override(Some(root.path().to_path_buf()));
        let memory = std::mem::take(&mut *cache::NEWS_CACHE.lock().expect("cache lock"));
        Self {
            previous,
            memory,
            _root: root,
        }
    }
}
impl Drop for CacheFixture {
    fn drop(&mut self) {
        crate::theme::set_config_dir_override(self.previous.take());
        *cache::NEWS_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = std::mem::take(&mut self.memory);
    }
}
