use tokio::sync::mpsc;

use crate::state::{AppState, AurSearchStatus, PackageDetails, PackageItem, SearchResults, Source};

/// What: Update the "AUR offline" marker from one search results message.
///
/// Inputs:
/// - `app`: Application state.
/// - `status`: AUR outcome carried by the message.
///
/// Output:
/// - Sets `app.aur_search_offline` for `Unreachable`, clears it for `Answered`, and leaves
///   it unchanged for `NotQueried`.
///
/// Details:
/// - B.13: since A.15 an offline AUR only raises a toast per query, so the AUR filter chip
///   keeps a persistent marker until the AUR answers again.
const fn record_aur_search_status(app: &mut AppState, status: AurSearchStatus) {
    match status {
        AurSearchStatus::Answered => app.aur_search_offline = false,
        AurSearchStatus::Unreachable => app.aur_search_offline = true,
        AurSearchStatus::NotQueried => {}
    }
}

/// What: Whether two package sources are the same repository (or both AUR).
///
/// Inputs:
/// - `a`, `b`: Sources to compare.
///
/// Output:
/// - `true` for the same official repository and architecture, or both AUR.
///
/// Details:
/// - A query can get two result messages (official first, then merged with AUR). Restoring
///   the selection by name alone moved it from `extra/foo` to `core/foo` between them.
fn same_source(a: &Source, b: &Source) -> bool {
    match (a, b) {
        (Source::Official { repo: ra, arch: aa }, Source::Official { repo: rb, arch: ab }) => {
            ra == rb && aa == ab
        }
        (Source::Aur, Source::Aur) => true,
        _ => false,
    }
}

/// What: Handle search results update event.
///
/// Inputs:
/// - `app`: Application state
/// - `new_results`: New search results
/// - `details_req_tx`: Channel sender for detail requests
/// - `index_notify_tx`: Channel sender for index update notifications
///
/// Details:
/// - Filters results based on installed-only mode if enabled
/// - Updates selection to preserve previously selected item
/// - Triggers detail fetch and ring prefetch for selected item
/// - Requests index enrichment for official packages near selection
pub fn handle_search_results(
    app: &mut AppState,
    new_results: SearchResults,
    details_req_tx: &mpsc::UnboundedSender<PackageItem>,
    index_notify_tx: &mpsc::UnboundedSender<()>,
) {
    if new_results.id != app.latest_query_id {
        return;
    }
    record_aur_search_status(app, new_results.aur_status);
    app.displayed_query_id = new_results.id;

    // Always process incoming worker results, even if query text is unchanged.
    // Startup index refresh can produce newer non-empty data for the same empty query.
    let query_text = app.input.trim().to_string();

    let prev_selected = app.results.get(app.selected).cloned();
    // Respect installed-only mode: keep results restricted to explicit installs
    let mut incoming = new_results.items;
    if app.installed_only_mode {
        use std::collections::HashSet;
        let explicit = crate::index::explicit_names();
        if app.input.trim().is_empty() {
            // For empty query, reconstruct full installed list (official + AUR fallbacks)
            let mut items: Vec<PackageItem> = crate::index::all_official()
                .into_iter()
                .filter(|p| explicit.contains(&p.name))
                .collect();
            let official_names: HashSet<String> = items.iter().map(|p| p.name.clone()).collect();
            for name in explicit {
                if !official_names.contains(&name) {
                    let is_eos = name.to_lowercase().contains("eos-");
                    let src = if is_eos {
                        Source::Official {
                            repo: "EOS".to_string(),
                            arch: String::new(),
                        }
                    } else {
                        Source::Aur
                    };
                    items.push(PackageItem {
                        name,
                        version: String::new(),
                        description: String::new(),
                        source: src,
                        popularity: None,
                        out_of_date: None,
                        orphaned: false,
                    });
                }
            }
            incoming = items;
        } else {
            // For non-empty query, just intersect results with explicit installed set
            incoming.retain(|p| explicit.contains(&p.name));
        }
    }
    app.all_results = incoming;
    crate::logic::apply_filters_and_sort_preserve_selection(app);
    let new_sel = prev_selected
        .and_then(|prev| {
            app.results
                .iter()
                .position(|p| p.name == prev.name && same_source(&p.source, &prev.source))
                .or_else(|| app.results.iter().position(|p| p.name == prev.name))
        })
        .unwrap_or(0);
    app.selected = new_sel.min(app.results.len().saturating_sub(1));
    app.list_state.select(if app.results.is_empty() {
        None
    } else {
        Some(app.selected)
    });
    if let Some(item) = app.results.get(app.selected).cloned() {
        app.details_focus = Some(item.name.clone());
        crate::logic::clear_stale_pkgbuild_checks_for_selection(app, item.name.as_str());
        crate::logic::selection::show_details_placeholder(app, &item);
        if let Some(cached) = crate::logic::selection::cached_details_for(app, &item) {
            app.details = cached;
        } else {
            let _ = details_req_tx.send(item);
        }
    }
    crate::events::utils::queue_selected_aur_vote_state_check(app);
    crate::logic::set_allowed_ring(app, 30);
    if app.need_ring_prefetch {
        /* defer */
    } else {
        crate::logic::ring_prefetch_from_selected(app, details_req_tx);
    }
    let len_u = app.results.len();
    let mut enrich_names: Vec<String> = Vec::new();
    if let Some(sel) = app.results.get(app.selected)
        && matches!(sel.source, Source::Official { .. })
    {
        enrich_names.push(sel.name.clone());
    }
    let max_radius: usize = 30;
    let mut step: usize = 1;
    while step <= max_radius {
        if let Some(i) = app.selected.checked_sub(step)
            && let Some(it) = app.results.get(i)
            && matches!(it.source, Source::Official { .. })
        {
            enrich_names.push(it.name.clone());
        }
        let below = app.selected + step;
        if below < len_u
            && let Some(it) = app.results.get(below)
            && matches!(it.source, Source::Official { .. })
        {
            enrich_names.push(it.name.clone());
        }
        step += 1;
    }
    if !enrich_names.is_empty() {
        crate::index::request_enrich_for(
            app.official_index_path.clone(),
            index_notify_tx.clone(),
            enrich_names,
        );
    }

    // Update search cache with current query and results
    app.search_cache_query = Some(query_text);
    app.search_cache_fuzzy = app.fuzzy_search_enabled;
    app.search_cache_results = Some(app.results.clone());
}

/// What: Handle package details update event.
///
/// Inputs:
/// - `app`: Application state
/// - `details`: New package details
/// - `tick_tx`: Channel sender for tick events
///
/// Details:
/// - Updates details cache and current details if focused
/// - Updates the result row of the same name and repository with new information; a row of
///   the same name in another repository is left alone
pub fn handle_details_update(
    app: &mut AppState,
    details: &PackageDetails,
    tick_tx: &mpsc::UnboundedSender<()>,
) {
    let details_clone = details.clone();
    // The pane may show a same-name package of another repository (from any pane) by the time
    // this answer arrives; its placeholder or cached details name that repository.
    if app.details_focus.as_deref() == Some(details.name.as_str())
        && !crate::logic::selection::shows_other_repository(&app.details, details)
    {
        app.details = details_clone.clone();
    }
    app.details_cache
        .insert(details_clone.name.clone(), details_clone.clone());
    app.cache_dirty = true;
    if let Some(pos) = app
        .results
        .iter()
        .position(|p| crate::logic::selection::details_belong_to(details, p))
    {
        app.results[pos].description = details_clone.description;
        if !details_clone.version.is_empty() && app.results[pos].version != details_clone.version {
            app.results[pos].version = details_clone.version;
        }
        if details_clone.popularity.is_some() {
            app.results[pos].popularity = details_clone.popularity;
        }
        if let crate::state::Source::Official { repo, arch } = &mut app.results[pos].source {
            if repo.is_empty() && !details_clone.repository.is_empty() {
                *repo = details_clone.repository;
            }
            if arch.is_empty() && !details_clone.architecture.is_empty() {
                *arch = details_clone.architecture;
            }
        }
    }
    let _ = tick_tx.send(());
}

/// What: Handle preview item event.
///
/// Inputs:
/// - `app`: Application state
/// - `item`: Package item to preview
/// - `details_req_tx`: Channel sender for detail requests
///
/// Details:
/// - Loads details for previewed item (from cache or network)
/// - Adjusts selection if needed
pub fn handle_preview(
    app: &mut AppState,
    item: PackageItem,
    details_req_tx: &mpsc::UnboundedSender<PackageItem>,
) {
    if let Some(cached) = crate::logic::selection::cached_details_for(app, &item) {
        app.details = cached;
    } else {
        let _ = details_req_tx.send(item);
    }
    if !app.results.is_empty() && app.selected >= app.results.len() {
        app.selected = app.results.len() - 1;
        app.list_state.select(Some(app.selected));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What: Provide a baseline `AppState` for handler tests.
    ///
    /// Inputs: None
    /// Output: Fresh `AppState` with default values
    fn new_app() -> AppState {
        AppState::default()
    }

    #[test]
    /// What: The AUR offline marker follows the AUR outcome of current results.
    ///
    /// Inputs:
    /// - Results for the latest query with `Unreachable`, then `NotQueried`, then
    ///   `Answered`; and a stale `Answered` message for an older query.
    ///
    /// Output:
    /// - Marker set by `Unreachable`, kept by `NotQueried` and by the stale message, cleared
    ///   by `Answered`.
    ///
    /// Details:
    /// - B.13: an offline AUR must stay visible after the per-query toast expires.
    fn handle_search_results_tracks_aur_offline_marker() {
        let mut app = new_app();
        app.latest_query_id = 5;
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (index_tx, _index_rx) = mpsc::unbounded_channel();
        let results = |id: u64, aur_status: AurSearchStatus| SearchResults {
            id,
            items: Vec::new(),
            aur_status,
        };

        handle_search_results(
            &mut app,
            results(5, AurSearchStatus::Unreachable),
            &details_tx,
            &index_tx,
        );
        assert!(app.aur_search_offline);
        handle_search_results(
            &mut app,
            results(5, AurSearchStatus::NotQueried),
            &details_tx,
            &index_tx,
        );
        assert!(app.aur_search_offline);
        handle_search_results(
            &mut app,
            results(4, AurSearchStatus::Answered),
            &details_tx,
            &index_tx,
        );
        assert!(
            app.aur_search_offline,
            "stale results must not clear the marker"
        );
        handle_search_results(
            &mut app,
            results(5, AurSearchStatus::Answered),
            &details_tx,
            &index_tx,
        );
        assert!(!app.aur_search_offline);
    }

    #[test]
    /// What: Verify that `handle_search_results` ignores results with mismatched query ID.
    ///
    /// Inputs:
    /// - `AppState` with `latest_query_id` = 1
    /// - `SearchResults` with `id` = 2
    ///
    /// Output:
    /// - Results are ignored, app state unchanged
    ///
    /// Details:
    /// - Tests that stale results are properly filtered
    fn handle_search_results_ignores_stale_results() {
        let mut app = new_app();
        app.latest_query_id = 1;
        app.results = vec![PackageItem {
            name: "old-package".to_string(),
            version: "1.0.0".to_string(),
            description: "Old".to_string(),
            source: Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }];

        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (index_tx, _index_rx) = mpsc::unbounded_channel();

        let stale_results = SearchResults {
            id: 2, // Different from app.latest_query_id
            aur_status: crate::state::AurSearchStatus::NotQueried,
            items: vec![PackageItem {
                name: "new-package".to_string(),
                version: "2.0.0".to_string(),
                description: "New".to_string(),
                source: Source::Aur,
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }],
        };

        handle_search_results(&mut app, stale_results, &details_tx, &index_tx);

        // Results should not be updated
        assert_eq!(app.results.len(), 1);
        assert_eq!(app.results[0].name, "old-package");
    }

    #[test]
    /// What: Verify that `handle_search_results` updates results when query ID matches.
    ///
    /// Inputs:
    /// - `AppState` with `latest_query_id` = 1
    /// - `SearchResults` with `id` = 1 and new items
    ///
    /// Output:
    /// - Results are updated with new items
    /// - Selection is preserved or adjusted
    ///
    /// Details:
    /// - Tests that valid results are properly processed
    fn handle_search_results_updates_when_id_matches() {
        let mut app = new_app();
        app.latest_query_id = 1;
        app.input = "hello".to_string();
        app.results = vec![PackageItem {
            name: "old-package".to_string(),
            version: "1.0.0".to_string(),
            description: "Old".to_string(),
            source: Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }];

        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (index_tx, _index_rx) = mpsc::unbounded_channel();

        let new_results = SearchResults {
            id: 1, // Matches app.latest_query_id
            aur_status: crate::state::AurSearchStatus::NotQueried,
            items: vec![PackageItem {
                name: "new-package".to_string(),
                version: "2.0.0".to_string(),
                description: "New".to_string(),
                source: Source::Aur,
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }],
        };

        handle_search_results(&mut app, new_results, &details_tx, &index_tx);

        // Results should be updated
        assert_eq!(app.results.len(), 1);
        assert_eq!(app.results[0].name, "new-package");
        // The displayed results now belong to the latest query (A.9)
        assert_eq!(app.displayed_query_id, 1);
        // Cache should be updated
        assert_eq!(app.search_cache_query.as_deref(), Some("hello"));
        assert_eq!(app.search_cache_results.as_ref().map(Vec::len), Some(1));
    }

    #[tokio::test]
    /// What: A second result message for the same query keeps the selected repository.
    ///
    /// Inputs:
    /// - `foo` in `core` and `extra`, with the `extra` row selected; then the merged reply
    ///   (same rows plus an AUR row) for the same query id.
    ///
    /// Output:
    /// - The selection stays on `extra/foo`.
    ///
    /// Details:
    /// - Regression test for the Sol review of A.15: selection was restored by name only.
    // Current-thread runtime with no `.await`: the spawned enrichment task never runs, so no
    // pacman query starts.
    async fn second_reply_keeps_selected_repository() {
        let row = |repo: &str| PackageItem {
            name: "foo".to_string(),
            version: "1".to_string(),
            description: String::new(),
            source: Source::Official {
                repo: repo.to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };
        let mut app = new_app();
        app.latest_query_id = 1;
        app.input = "foo".to_string();
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (index_tx, _index_rx) = mpsc::unbounded_channel();
        let official = vec![row("core"), row("extra")];
        handle_search_results(
            &mut app,
            SearchResults {
                id: 1,
                aur_status: crate::state::AurSearchStatus::NotQueried,
                items: official.clone(),
            },
            &details_tx,
            &index_tx,
        );
        let extra = app
            .results
            .iter()
            .position(|p| matches!(&p.source, Source::Official { repo, .. } if repo == "extra"))
            .expect("extra row");
        app.selected = extra;

        let mut merged = official;
        merged.push(PackageItem {
            source: Source::Aur,
            name: "foo-git".to_string(),
            ..row("aur")
        });
        handle_search_results(
            &mut app,
            SearchResults {
                id: 1,
                aur_status: crate::state::AurSearchStatus::NotQueried,
                items: merged,
            },
            &details_tx,
            &index_tx,
        );
        assert!(
            matches!(&app.results[app.selected].source, Source::Official { repo, .. } if repo == "extra"),
            "selection moved to {:?}",
            app.results[app.selected].source
        );
    }

    #[tokio::test]
    /// What: Verify newer results replace stale cached results for identical query text.
    ///
    /// Inputs:
    /// - `AppState` with empty-query cache containing zero results.
    /// - Incoming `SearchResults` for the same query ID/text with one package.
    ///
    /// Output:
    /// - New incoming result is applied and displayed.
    ///
    /// Details:
    /// - Reproduces startup flow where first empty query caches an empty list before index is ready.
    /// - Ensures later index-backed results are not discarded by cache short-circuiting.
    async fn handle_search_results_prefers_fresh_results_over_stale_cache() {
        let mut app = new_app();
        app.latest_query_id = 5;
        app.input.clear();
        app.search_cache_query = Some(String::new());
        app.search_cache_fuzzy = app.fuzzy_search_enabled;
        app.search_cache_results = Some(Vec::new());

        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (index_tx, _index_rx) = mpsc::unbounded_channel();
        let fresh_results = SearchResults {
            id: 5,
            aur_status: crate::state::AurSearchStatus::NotQueried,
            items: vec![PackageItem {
                name: "linux".to_string(),
                version: "6.0".to_string(),
                description: "Kernel".to_string(),
                source: Source::Official {
                    repo: "core".to_string(),
                    arch: "x86_64".to_string(),
                },
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }],
        };

        handle_search_results(&mut app, fresh_results, &details_tx, &index_tx);

        assert_eq!(app.results.len(), 1);
        assert_eq!(app.results[0].name, "linux");
        assert_eq!(app.search_cache_results.as_ref().map(Vec::len), Some(1));
    }

    #[test]
    /// What: Verify that `handle_details_update` updates cache and current details.
    ///
    /// Inputs:
    /// - `AppState` with `details_focus` set
    /// - `PackageDetails` for focused package
    ///
    /// Output:
    /// - Details cache is updated
    /// - Current details are updated if focused
    ///
    /// Details:
    /// - Tests that details are properly cached and displayed
    fn handle_details_update_updates_cache_and_details() {
        let mut app = new_app();
        app.details_focus = Some("test-package".to_string());
        app.details_cache = std::collections::HashMap::new();

        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        let details = PackageDetails {
            name: "test-package".to_string(),
            version: "1.0.0".to_string(),
            description: "Test package".to_string(),
            repository: String::new(),
            architecture: String::new(),
            url: String::new(),
            licenses: Vec::new(),
            groups: Vec::new(),
            provides: Vec::new(),
            depends: Vec::new(),
            opt_depends: Vec::new(),
            required_by: Vec::new(),
            optional_for: Vec::new(),
            conflicts: Vec::new(),
            replaces: Vec::new(),
            download_size: None,
            install_size: None,
            owner: String::new(),
            build_date: String::new(),
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };

        handle_details_update(&mut app, &details, &tick_tx);

        // Cache should be updated
        assert!(app.details_cache.contains_key("test-package"));
        // Current details should be updated if focused
        assert_eq!(app.details.name, "test-package");
        // Cache dirty flag should be set
        assert!(app.cache_dirty);
    }

    #[test]
    /// What: Verify that `handle_preview` loads details from cache when available.
    ///
    /// Inputs:
    /// - `AppState` with cached details
    /// - `PackageItem` to preview
    ///
    /// Output:
    /// - Details are loaded from cache
    /// - No network request is made
    ///
    /// Details:
    /// - Tests that cached details are used when available
    fn handle_preview_uses_cache_when_available() {
        let mut app = new_app();
        let cached_details = PackageDetails {
            name: "test-package".to_string(),
            version: "1.0.0".to_string(),
            description: "Cached".to_string(),
            repository: String::new(),
            architecture: String::new(),
            url: String::new(),
            licenses: Vec::new(),
            groups: Vec::new(),
            provides: Vec::new(),
            depends: Vec::new(),
            opt_depends: Vec::new(),
            required_by: Vec::new(),
            optional_for: Vec::new(),
            conflicts: Vec::new(),
            replaces: Vec::new(),
            download_size: None,
            install_size: None,
            owner: String::new(),
            build_date: String::new(),
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };
        app.details_cache
            .insert("test-package".to_string(), cached_details);

        let (details_tx, mut details_rx) = mpsc::unbounded_channel();

        let item = PackageItem {
            name: "test-package".to_string(),
            version: "1.0.0".to_string(),
            description: "Test".to_string(),
            source: Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };

        handle_preview(&mut app, item, &details_tx);

        // Details should be loaded from cache
        assert_eq!(app.details.name, "test-package");
        // No request should be sent (channel should be empty)
        assert!(details_rx.try_recv().is_err());
    }

    #[test]
    /// What: Fetched details update only the row of their own repository.
    ///
    /// Inputs:
    /// - Results `core/nano 9.3-1` then `aalocal/nano 99.0-1`; the `core` row is selected and
    ///   focused; details for `aalocal/nano` arrive.
    ///
    /// Output:
    /// - The `core` row keeps its version and description, the `aalocal` row takes the new
    ///   description, and the details pane keeps showing the `core` package.
    ///
    /// Details:
    /// - Regression: the update matched rows by name only, so the first `nano` row (another
    ///   repository) took the fetched version, and the focused pane showed the other package.
    fn details_update_matches_row_by_repository() {
        let mut app = new_app();
        let row = |repo: &str, version: &str| PackageItem {
            name: "nano".to_string(),
            version: version.to_string(),
            description: format!("{repo} nano"),
            source: Source::Official {
                repo: repo.to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };
        app.results = vec![row("core", "9.3-1"), row("aalocal", "99.0-1")];
        app.selected = 0;
        app.details_focus = Some("nano".to_string());
        app.details = PackageDetails {
            name: "nano".to_string(),
            repository: "core".to_string(),
            version: "9.3-1".to_string(),
            ..PackageDetails::default()
        };
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        handle_details_update(
            &mut app,
            &PackageDetails {
                name: "nano".to_string(),
                repository: "aalocal".to_string(),
                version: "99.0-1".to_string(),
                description: "fetched local nano".to_string(),
                ..PackageDetails::default()
            },
            &tick_tx,
        );

        assert_eq!(
            (
                app.results[0].version.as_str(),
                app.results[0].description.as_str()
            ),
            ("9.3-1", "core nano")
        );
        assert_eq!(app.results[1].description, "fetched local nano");
        assert_eq!(app.details.repository, "core");
    }

    #[test]
    /// What: Details shown for another pane follow that pane's package, not the search row.
    ///
    /// Inputs:
    /// - Search row `core/nano` selected; the Install pane shows a placeholder for
    ///   `aalocal/nano`; details for `aalocal/nano`, then a late `core/nano` answer, arrive.
    ///
    /// Output:
    /// - The pane takes the `aalocal` details and ignores the late `core` answer.
    ///
    /// Details:
    /// - Regression: the guard compared answers with the selected search row, so the pane
    ///   rejected the package it was showing and accepted the other repository's.
    fn details_update_follows_shown_package_not_search_row() {
        let mut app = new_app();
        app.results = vec![PackageItem {
            name: "nano".to_string(),
            version: "9.3-1".to_string(),
            description: "core nano".to_string(),
            source: Source::Official {
                repo: "core".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }];
        app.selected = 0;
        app.details_focus = Some("nano".to_string());
        app.details = PackageDetails {
            name: "nano".to_string(),
            repository: "aalocal".to_string(),
            version: "99.0-1".to_string(),
            ..PackageDetails::default()
        };
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let answer = |repo: &str, description: &str| PackageDetails {
            name: "nano".to_string(),
            repository: repo.to_string(),
            description: description.to_string(),
            ..PackageDetails::default()
        };

        handle_details_update(&mut app, &answer("aalocal", "local nano"), &tick_tx);
        assert_eq!(
            (
                app.details.repository.as_str(),
                app.details.description.as_str()
            ),
            ("aalocal", "local nano")
        );

        handle_details_update(&mut app, &answer("core", "late core nano"), &tick_tx);
        assert_eq!(
            (
                app.details.repository.as_str(),
                app.details.description.as_str()
            ),
            ("aalocal", "local nano")
        );
    }

    #[test]
    /// What: Returning to Search shows the selected search row's details again.
    ///
    /// Inputs:
    /// - Search row `core/nano` selected; the pane shows fetched `aalocal/nano` details from
    ///   the Install pane (cached); focus returns to Search and `core` details arrive.
    ///
    /// Output:
    /// - A request for `core/nano` is sent and its answer replaces the `aalocal` details.
    ///
    /// Details:
    /// - Regression: `refresh_selected_details` neither refocused nor set a placeholder, so
    ///   the pane still named `aalocal` and the guard rejected the `core` answer.
    fn returning_to_search_accepts_selected_row_details() {
        let mut app = new_app();
        app.results = vec![PackageItem {
            name: "nano".to_string(),
            version: "9.3-1".to_string(),
            description: "core nano".to_string(),
            source: Source::Official {
                repo: "core".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }];
        app.selected = 0;
        let local = PackageDetails {
            name: "nano".to_string(),
            repository: "aalocal".to_string(),
            description: "local nano".to_string(),
            ..PackageDetails::default()
        };
        app.details_cache.insert("nano".to_string(), local.clone());
        app.details = local;
        app.details_focus = Some("nano".to_string());
        let (details_tx, mut details_rx) = mpsc::unbounded_channel();
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        crate::events::utils::refresh_selected_details(&mut app, &details_tx);
        let requested = details_rx.try_recv().expect("core/nano details requested");
        assert_eq!(requested.name, "nano");

        handle_details_update(
            &mut app,
            &PackageDetails {
                name: "nano".to_string(),
                repository: "core".to_string(),
                description: "core nano details".to_string(),
                ..PackageDetails::default()
            },
            &tick_tx,
        );
        assert_eq!(
            (
                app.details.repository.as_str(),
                app.details.description.as_str()
            ),
            ("core", "core nano details")
        );
    }
}
