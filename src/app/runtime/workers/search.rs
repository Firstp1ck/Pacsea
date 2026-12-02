use std::collections::HashSet;
use std::path::Path;
use std::time::Instant;

use tokio::{
    select,
    sync::mpsc,
    time::{Duration, sleep},
};

use crate::index as pkgindex;
use crate::integrations::arch_toolkit::ToolkitContext;
use crate::integrations::arch_toolkit::aur::AurSearchReply;
use crate::sources;
use crate::state::{AurSearchStatus, PackageItem, QueryInput, SearchResults, Source};
use crate::util::{fuzzy_match_rank_with_matcher, match_rank, repo_order};

/// What: Spawn background worker for search queries.
///
/// Inputs:
/// - `query_rx`: Channel receiver for search queries
/// - `search_result_tx`: Channel sender for search results
/// - `net_err_tx`: Channel sender for network errors
/// - `index_path`: Path to official package index
/// - `toolkit`: Shared configured arch-toolkit clients
///
/// Details:
/// - Debounces queries with 250ms window
/// - Enforces minimum 300ms interval between searches
/// - Handles empty queries by returning all official packages
/// - Searches both official and AUR repositories
pub fn spawn_search_worker(
    mut query_rx: mpsc::UnboundedReceiver<QueryInput>,
    search_result_tx: mpsc::UnboundedSender<SearchResults>,
    net_err_tx: &mpsc::UnboundedSender<String>,
    index_path: std::path::PathBuf,
    toolkit: ToolkitContext,
) {
    let net_err_tx_search = net_err_tx.clone();
    tokio::spawn(async move {
        const DEBOUNCE_MS: u64 = 250;
        const MIN_INTERVAL_MS: u64 = 300;
        let mut last_sent = Instant::now()
            .checked_sub(Duration::from_millis(MIN_INTERVAL_MS))
            .unwrap_or_else(Instant::now);
        loop {
            let Some(mut latest) = query_rx.recv().await else {
                break;
            };
            loop {
                select! { Some(new_q) = query_rx.recv() => { latest = new_q; } () = sleep(Duration::from_millis(DEBOUNCE_MS)) => { break; } }
            }
            if latest.text.trim().is_empty() {
                let items = handle_empty_query(&index_path);
                let _ = search_result_tx.send(SearchResults {
                    id: latest.id,
                    items,
                    aur_status: AurSearchStatus::NotQueried,
                });
                continue;
            }
            let elapsed = last_sent.elapsed();
            if elapsed < Duration::from_millis(MIN_INTERVAL_MS) {
                sleep(
                    Duration::from_millis(MIN_INTERVAL_MS)
                        .checked_sub(elapsed)
                        .expect("elapsed should be less than MIN_INTERVAL_MS"),
                )
                .await;
            }
            last_sent = Instant::now();

            let query = latest;
            let tx = search_result_tx.clone();
            let err_tx = net_err_tx_search.clone();
            let ipath = index_path.clone();
            let toolkit = toolkit.clone();
            tokio::spawn(async move {
                let aur = sources::fetch_all_with_context(&toolkit, query.text.clone());
                send_search_results(&query, &ipath, aur, &tx, &err_tx).await;
            });
        }
    });
}

/// What: Handle empty query by returning all official packages.
///
/// Inputs:
/// - `index_path`: Path to official package index
///
/// Output:
/// - Sorted and deduplicated list of all official packages
///
/// Details:
/// - Fetches all official packages
/// - Sorts by repo order (core > extra > others), then by name
/// - Deduplicates by repository and package name (same name may exist in more than one repo)
fn handle_empty_query(index_path: &Path) -> Vec<PackageItem> {
    let mut items = pkgindex::all_official_or_fetch(index_path);
    sort_by_repo_and_name(&mut items);
    deduplicate_items(&mut items);
    items
}

/// What: Send the results for one search query, official rows first.
///
/// Inputs:
/// - `query`: Query being answered (its id tags both result messages)
/// - `index_path`: Path to official package index
/// - `aur`: Future that resolves to the AUR search reply
/// - `tx`: Channel for search results
/// - `err_tx`: Channel for user-facing errors
///
/// Output:
/// - Sends the official matches at once (`aur_status` `NotQueried`), then the merged
///   official + AUR list with the same id and the reply's status once `aur` resolves;
///   AUR errors go to `err_tx`.
///
/// Details:
/// - The AUR request can take up to its timeout (about 10 s) when offline. Official rows
///   come from the local index, so they no longer wait for it (A.15).
///   `handle_search_results` accepts the second message for the same id and keeps the
///   selection by name.
async fn send_search_results<F>(
    query: &QueryInput,
    index_path: &Path,
    aur: F,
    tx: &mpsc::UnboundedSender<SearchResults>,
    err_tx: &mpsc::UnboundedSender<String>,
) where
    F: std::future::Future<Output = AurSearchReply>,
{
    let official = official_search_results(&query.text, query.fuzzy, index_path);
    let _ = tx.send(SearchResults {
        id: query.id,
        items: finalize_results(official.clone(), &query.text, query.fuzzy),
        aur_status: AurSearchStatus::NotQueried,
    });
    let reply = aur.await;
    let aur_status = reply.status();
    let (aur_items, errors) = reply.into_parts();
    for e in errors {
        let _ = err_tx.send(e);
    }
    let mut merged = official;
    score_aur_items(&mut merged, aur_items, &query.text, query.fuzzy);
    let _ = tx.send(SearchResults {
        id: query.id,
        items: finalize_results(merged, &query.text, query.fuzzy),
        aur_status,
    });
}

/// What: Search the local official index.
///
/// Inputs:
/// - `query_text`: Search query text
/// - `fuzzy_mode`: Whether to use fuzzy matching
/// - `index_path`: Path to official package index
///
/// Output:
/// - Matching official packages with their scores
///
/// Details:
/// - Loads the index from disk first if it is not in memory yet.
fn official_search_results(
    query_text: &str,
    fuzzy_mode: bool,
    index_path: &Path,
) -> Vec<(PackageItem, Option<i64>)> {
    if crate::index::all_official().is_empty() {
        let _ = crate::index::all_official_or_fetch(index_path);
    }
    pkgindex::search_official(query_text, fuzzy_mode)
}

/// What: Sort scored rows and drop duplicates.
///
/// Inputs:
/// - `items_with_scores`: Scored rows (official, optionally with AUR)
/// - `query_text`: Search query text
/// - `fuzzy_mode`: Whether to use fuzzy matching
///
/// Output:
/// - Sorted, deduplicated rows
///
/// Details:
/// - Deduplicates by repository/source and name so a binary repo row and an AUR row with the
///   same package name both remain visible
fn finalize_results(
    mut items_with_scores: Vec<(PackageItem, Option<i64>)>,
    query_text: &str,
    fuzzy_mode: bool,
) -> Vec<PackageItem> {
    sort_scored_items(&mut items_with_scores, query_text, fuzzy_mode);
    let mut items: Vec<PackageItem> = items_with_scores
        .into_iter()
        .map(|(item, _)| item)
        .collect();
    deduplicate_items(&mut items);
    items
}

/// What: Score and add AUR items to the results list.
///
/// Inputs:
/// - `items_with_scores`: Mutable vector of (item, score) tuples to extend
/// - `aur_items`: List of AUR package items
/// - `query_text`: Search query text
/// - `fuzzy_mode`: Whether to use fuzzy matching
///
/// Details:
/// - In fuzzy mode: filters and scores AUR items using fuzzy matching
/// - In normal mode: adds all AUR items with placeholder score
#[allow(clippy::ptr_arg)] // Need &mut Vec to extend the vector
fn score_aur_items(
    items_with_scores: &mut Vec<(PackageItem, Option<i64>)>,
    aur_items: Vec<PackageItem>,
    query_text: &str,
    fuzzy_mode: bool,
) {
    if fuzzy_mode {
        let matcher = fuzzy_matcher::skim::SkimMatcherV2::default();
        let aur_scored: Vec<(PackageItem, Option<i64>)> = aur_items
            .into_iter()
            .filter_map(|item| {
                fuzzy_match_rank_with_matcher(&item.name, query_text, &matcher)
                    .map(|score| (item, Some(score)))
            })
            .collect();
        items_with_scores.extend(aur_scored);
    } else {
        let aur_scored: Vec<(PackageItem, Option<i64>)> =
            aur_items.into_iter().map(|item| (item, Some(0))).collect();
        items_with_scores.extend(aur_scored);
    }
}

/// What: Sort items based on fuzzy mode.
///
/// Inputs:
/// - `items_with_scores`: Mutable slice of (item, score) tuples
/// - `query_text`: Search query text
/// - `fuzzy_mode`: Whether to use fuzzy matching
///
/// Details:
/// - In fuzzy mode: sorts by fuzzy score (higher first), then repo order, then name
/// - In normal mode: sorts by match rank, then repo order, then name
fn sort_scored_items(
    items_with_scores: &mut [(PackageItem, Option<i64>)],
    query_text: &str,
    fuzzy_mode: bool,
) {
    if fuzzy_mode {
        sort_items_fuzzy(items_with_scores);
    } else {
        sort_items_normal(items_with_scores, query_text);
    }
}

/// What: Sort items in fuzzy mode by score, repo order, and name.
///
/// Inputs:
/// - `items_with_scores`: Mutable slice of (item, score) tuples
///
/// Details:
/// - Higher fuzzy scores come first
/// - Then sorted by repo order (official before AUR)
/// - Finally sorted by name (case-insensitive)
fn sort_items_fuzzy(items_with_scores: &mut [(PackageItem, Option<i64>)]) {
    items_with_scores.sort_by(|a, b| match (a.1, b.1) {
        (Some(sa), Some(sb)) => match sb.cmp(&sa) {
            std::cmp::Ordering::Equal => compare_by_repo_and_name(&a.0, &b.0),
            other => other,
        },
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => compare_by_repo_and_name(&a.0, &b.0),
    });
}

/// What: Sort items in normal mode by match rank, repo order, and name.
///
/// Inputs:
/// - `items_with_scores`: Mutable slice of (item, score) tuples
/// - `query_text`: Search query text
///
/// Details:
/// - Lower match ranks come first (exact > prefix > substring > no match)
/// - Then sorted by repo order (official before AUR)
/// - Finally sorted by name (case-insensitive)
fn sort_items_normal(items_with_scores: &mut [(PackageItem, Option<i64>)], query_text: &str) {
    let query_lower = query_text.trim().to_lowercase();
    items_with_scores.sort_by(|a, b| {
        let oa = repo_order(&a.0.source);
        let ob = repo_order(&b.0.source);
        if oa != ob {
            return oa.cmp(&ob);
        }
        let ra = match_rank(&a.0.name, &query_lower);
        let rb = match_rank(&b.0.name, &query_lower);
        if ra != rb {
            return ra.cmp(&rb);
        }
        a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase())
    });
}

/// What: Compare two packages by repo order and name.
///
/// Inputs:
/// - `a`: First package item
/// - `b`: Second package item
///
/// Output:
/// - Ordering comparison result
///
/// Details:
/// - First compares by repo order (official before AUR)
/// - Then compares by name (case-insensitive)
fn compare_by_repo_and_name(a: &PackageItem, b: &PackageItem) -> std::cmp::Ordering {
    let oa = repo_order(&a.source);
    let ob = repo_order(&b.source);
    oa.cmp(&ob)
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
}

/// What: Sort items by repo order and name.
///
/// Inputs:
/// - `items`: Mutable slice of package items
///
/// Details:
/// - Sorts by repo order (core > extra > others > AUR)
/// - Then sorts by name (case-insensitive)
fn sort_by_repo_and_name(items: &mut [PackageItem]) {
    items.sort_by(compare_by_repo_and_name);
}

/// What: Build a key so search rows dedupe per origin, not only per package name.
///
/// Inputs:
/// - `item`: Row whose source bucket and name define uniqueness.
///
/// Output:
/// - Lowercase `(source_bucket, package_name)` where `source_bucket` is the pacman repo for
///   [`Source::Official`] or the literal `aur` for [`Source::Aur`].
///
/// Details:
/// - Same package name may appear as a binary in a third-party repo and as an AUR package; both
///   must remain in the combined list after deduplication.
fn item_dedup_key(item: &PackageItem) -> (String, String) {
    match &item.source {
        Source::Official { repo, .. } => (repo.to_lowercase(), item.name.to_lowercase()),
        Source::Aur => ("aur".to_string(), item.name.to_lowercase()),
    }
}

/// What: Deduplicate items by repository/source and package name, keeping first occurrence.
///
/// Inputs:
/// - `items`: Mutable reference to list of package items
///
/// Details:
/// - Removes duplicates that share the same [`item_dedup_key`]
/// - Keeps the first occurrence (preferring earlier entries in sort order)
fn deduplicate_items(items: &mut Vec<PackageItem>) {
    let mut seen = HashSet::new();
    items.retain(|p| seen.insert(item_dedup_key(p)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// What: Ensure AUR and a binary repo can both list the same package name.
    ///
    /// Inputs:
    /// - Two items named `a2ln`, one `chaotic-aur` official and one AUR.
    ///
    /// Output:
    /// - Both rows survive [`deduplicate_items`].
    ///
    /// Details:
    /// - Regression for third-party repos that publish binaries for packages that also exist on
    ///   the AUR (e.g. Chaotic-AUR).
    fn deduplicate_keeps_aur_and_official_same_name() {
        let mut items = vec![
            PackageItem {
                name: "a2ln".into(),
                version: "1-1".into(),
                description: String::new(),
                source: Source::Official {
                    repo: "chaotic-aur".into(),
                    arch: "x86_64".into(),
                },
                popularity: None,
                out_of_date: None,
                orphaned: false,
            },
            PackageItem {
                name: "a2ln".into(),
                version: "1-1".into(),
                description: String::new(),
                source: Source::Aur,
                popularity: Some(0.0),
                out_of_date: None,
                orphaned: false,
            },
        ];
        deduplicate_items(&mut items);
        assert_eq!(items.len(), 2);
    }

    #[test]
    /// What: Ensure identical repo+name rows still collapse to one entry.
    ///
    /// Inputs:
    /// - Two official items with the same repo and name.
    ///
    /// Output:
    /// - One row remains after [`deduplicate_items`].
    ///
    /// Details:
    /// - Protects against duplicate lines in combined search output.
    fn deduplicate_removes_same_repo_and_name() {
        let mut items = vec![
            PackageItem {
                name: "foo".into(),
                version: "1".into(),
                description: String::new(),
                source: Source::Official {
                    repo: "extra".into(),
                    arch: "x86_64".into(),
                },
                popularity: None,
                out_of_date: None,
                orphaned: false,
            },
            PackageItem {
                name: "foo".into(),
                version: "1".into(),
                description: String::new(),
                source: Source::Official {
                    repo: "extra".into(),
                    arch: "x86_64".into(),
                },
                popularity: None,
                out_of_date: None,
                orphaned: false,
            },
        ];
        deduplicate_items(&mut items);
        assert_eq!(items.len(), 1);
    }

    #[tokio::test]
    /// What: Official rows are sent before the AUR request finishes.
    ///
    /// Inputs:
    /// - Query `zz-a15` (id 7) whose AUR future waits on a oneshot that the test
    ///   completes later with one AUR row and one error.
    ///
    /// Output:
    /// - A first message with id 7 arrives while AUR is pending; after AUR completes a
    ///   second message with id 7 holds the AUR row, and the error is forwarded.
    ///
    /// Details:
    /// - Regression test for A.15: offline, results used to wait for the AUR timeout.
    async fn official_results_do_not_wait_for_aur() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (err_tx, mut err_rx) = mpsc::unbounded_channel();
        let (aur_done, aur_wait) = tokio::sync::oneshot::channel::<()>();
        let query = QueryInput {
            id: 7,
            text: "zz-a15".into(),
            fuzzy: false,
        };
        let aur = async move {
            let _ = aur_wait.await;
            AurSearchReply::Rows(vec![PackageItem {
                name: "zz-a15-git".into(),
                version: "1".into(),
                description: String::new(),
                source: Source::Aur,
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }])
        };
        let index_path = std::env::temp_dir().join("pacsea_a15_missing_index.json");
        let task = tokio::spawn(async move {
            send_search_results(&query, &index_path, aur, &tx, &err_tx).await;
        });

        let first = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("official results must not wait for AUR")
            .expect("channel open");
        assert_eq!(first.id, 7);
        assert_eq!(first.aur_status, AurSearchStatus::NotQueried);
        assert!(first.items.iter().all(|p| !matches!(p.source, Source::Aur)));

        let _ = aur_done.send(());
        task.await.expect("search task");
        let second = rx.recv().await.expect("merged results");
        assert_eq!(second.id, 7);
        assert!(second.items.iter().any(|p| p.name == "zz-a15-git"));
        assert_eq!(second.aur_status, AurSearchStatus::Answered);
        assert!(
            err_rx.try_recv().is_err(),
            "rows reply must not report an error"
        );
    }

    #[tokio::test]
    /// What: A failed AUR request forwards its error and marks the merged results unreachable.
    ///
    /// Inputs:
    /// - Query `zz-b13` (id 9) whose AUR reply is `Unreachable`.
    ///
    /// Output:
    /// - Two messages with id 9: official-only (`NotQueried`) then merged (`Unreachable`);
    ///   the error text reaches `err_tx`.
    ///
    /// Details:
    /// - B.13: the event loop uses `aur_status` to show the "AUR offline" chip.
    async fn unreachable_aur_reply_is_reported_in_results() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (err_tx, mut err_rx) = mpsc::unbounded_channel();
        let query = QueryInput {
            id: 9,
            text: "zz-b13".into(),
            fuzzy: false,
        };
        let aur =
            async { AurSearchReply::Unreachable("AUR search unavailable: offline".to_string()) };
        let index_path = std::env::temp_dir().join("pacsea_b13_missing_index.json");
        send_search_results(&query, &index_path, aur, &tx, &err_tx).await;

        let first = rx.recv().await.expect("official results");
        assert_eq!(first.aur_status, AurSearchStatus::NotQueried);
        let second = rx.recv().await.expect("merged results");
        assert_eq!(second.id, 9);
        assert_eq!(second.aur_status, AurSearchStatus::Unreachable);
        assert_eq!(
            err_rx.recv().await.as_deref(),
            Some("AUR search unavailable: offline")
        );
    }
}
