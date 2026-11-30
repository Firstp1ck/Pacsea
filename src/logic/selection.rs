//! Selection movement and detail coordination during navigation.

use tokio::sync::mpsc;

use crate::state::{AppState, PackageItem};

/// What: Move the selection by `delta` and coordinate detail loading policies.
///
/// Inputs:
/// - `app`: Mutable application state (results, selection, caches, scroll heuristics).
/// - `delta`: Signed offset to apply to the current selection index.
/// - `details_tx`: Channel used to request lazy loading of package details.
/// - `comments_tx`: Channel used to request AUR package comments.
///
/// Output:
/// - Updates selection-related state, potentially sends detail requests, and adjusts gating flags.
///
/// # Panics
/// - Panics if `abs_delta_usize` exceeds `u32::MAX` when converting to `u32`
/// - May panic if `app.list_state.select` is called with an invalid index (depends on the list state implementation)
///
/// Details:
/// - Clamps the selection to valid bounds, refreshes placeholder metadata, and reuses cached entries.
/// - Schedules PKGBUILD reloads when necessary and tracks scroll velocity to throttle prefetching.
/// - Updates comments when package changes and comments are visible (only for AUR packages).
/// - Switches between selected-only gating during fast scrolls and wide ring prefetch for slower navigation.
pub fn move_sel_cached(
    app: &mut AppState,
    delta: isize,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    comments_tx: &mpsc::UnboundedSender<String>,
) {
    if app.results.is_empty() {
        return;
    }
    let len = isize::try_from(app.results.len()).unwrap_or(isize::MAX);
    let mut idx = isize::try_from(app.selected).unwrap_or(0) + delta;
    if idx < 0 {
        idx = 0;
    }
    if idx >= len {
        idx = len - 1;
    }
    app.selected = usize::try_from(idx).unwrap_or(0);
    app.list_state.select(Some(app.selected));
    if let Some(item) = app.results.get(app.selected).cloned() {
        // Focus details on the currently selected item only
        app.details_focus = Some(item.name.clone());
        crate::logic::clear_stale_pkgbuild_checks_for_selection(app, item.name.as_str());

        // Update details pane immediately with a placeholder reflecting the selection
        show_details_placeholder(app, &item);

        if let Some(cached) = cached_details_for(app, &item) {
            app.details = cached;
        } else {
            let _ = details_tx.send(item.clone());
        }

        // Auto-reload PKGBUILD if visible and for a different package (with debounce)
        if app.pkgb_visible {
            let needs_reload = app.pkgb_package_name.as_deref() != Some(item.name.as_str());
            if needs_reload {
                // Instead of immediately loading, schedule a debounced reload
                app.pkgb_reload_requested_at = Some(std::time::Instant::now());
                app.pkgb_reload_requested_for = Some(item.name.clone());
                app.pkgb_text = None; // Clear old PKGBUILD while loading
                // Drop the last-successful package id so we never treat "same name as before" as
                // "already showing this row" when `pkgb_text` is still empty because a stale
                // in-flight response was ignored (e.g. official fetch completes after the user
                // moved back to an AUR row).
                app.pkgb_package_name = None;
            }
        }

        // Auto-update comments if visible and for a different package (only for AUR packages)
        if app.comments_visible && matches!(item.source, crate::state::Source::Aur) {
            let needs_update = app
                .comments_package_name
                .as_deref()
                .is_none_or(|cached_name| cached_name != item.name.as_str());
            if needs_update {
                // Check if we have cached comments for this package
                if app
                    .comments_package_name
                    .as_ref()
                    .is_some_and(|cached_name| {
                        cached_name == &item.name && !app.comments.is_empty()
                    })
                {
                    // Use cached comments, just reset scroll
                    app.comments_scroll = 0;
                } else {
                    // Request new comments
                    app.comments.clear();
                    app.comments_package_name = None;
                    app.comments_fetched_at = None;
                    app.comments_scroll = 0;
                    app.comments_loading = true;
                    app.comments_error = None;
                    let _ = comments_tx.send(item.name.clone());
                }
            }
        }
    }

    // Debounce ring prefetch when scrolling fast (>5 items cumulatively)
    let abs_delta_usize: usize = if delta < 0 {
        usize::try_from(-delta).unwrap_or(0)
    } else {
        usize::try_from(delta).unwrap_or(0)
    };
    if abs_delta_usize > 0 {
        let add = u32::try_from(abs_delta_usize.min(u32::MAX as usize))
            .expect("value is bounded by u32::MAX");
        app.scroll_moves = app.scroll_moves.saturating_add(add);
    }
    if app.need_ring_prefetch {
        // tighten allowed set to only current selection during fast scroll
        crate::logic::set_allowed_only_selected(app);
        app.ring_resume_at =
            Some(std::time::Instant::now() + std::time::Duration::from_millis(200));
        return;
    }
    if app.scroll_moves > 5 {
        app.need_ring_prefetch = true;
        crate::logic::set_allowed_only_selected(app);
        app.ring_resume_at =
            Some(std::time::Instant::now() + std::time::Duration::from_millis(200));
        return;
    }

    // For small/slow scrolls, allow ring and prefetch immediately
    crate::logic::set_allowed_ring(app, 30);
    crate::logic::ring_prefetch_from_selected(app, details_tx);
}

/// What: Look up cached details for a result row.
///
/// Inputs:
/// - `app`: Application state holding `details_cache`.
/// - `item`: Selected result row.
///
/// Output:
/// - The cached details when they describe this row's repository, otherwise `None`.
///
/// Details:
/// - The cache is keyed by name, and the same name can exist in several repositories (for
///   example a local repo and `core`). An entry from another repository must trigger a fetch
///   instead of showing the wrong package. Entries without a repository are accepted.
#[must_use]
pub fn cached_details_for(
    app: &AppState,
    item: &PackageItem,
) -> Option<crate::state::PackageDetails> {
    let cached = app.details_cache.get(&item.name)?;
    details_belong_to(cached, item).then(|| cached.clone())
}

/// What: Tell whether package details describe a given result row.
///
/// Inputs:
/// - `details`: Package details (fetched or cached).
/// - `item`: Result row.
///
/// Output:
/// - `true` when the names match and the repositories match (official repository name, or
///   `AUR`), compared case-insensitively.
///
/// Details:
/// - The same name can exist in several repositories. An empty repository on either side is
///   accepted, because older cache entries and some rows carry none.
#[must_use]
pub fn details_belong_to(
    details: &crate::state::PackageDetails,
    item: &crate::state::PackageItem,
) -> bool {
    let row_repo = match &item.source {
        crate::state::Source::Official { repo, .. } => repo.as_str(),
        crate::state::Source::Aur => "AUR",
    };
    details.name == item.name
        && (details.repository.is_empty()
            || row_repo.is_empty()
            || details.repository.eq_ignore_ascii_case(row_repo))
}

/// What: Tell whether the details pane shows a same-name package of another repository.
///
/// Inputs:
/// - `shown`: Details currently in the pane (a placeholder or fetched details).
/// - `incoming`: Details that just arrived.
///
/// Output:
/// - `true` when the names match but both repositories are known and differ
///   (case-insensitive).
///
/// Details:
/// - Every pane sets a placeholder naming the selected package's repository before it
///   requests details, so the pane's own state identifies the package it is waiting for.
/// - An unknown repository on either side does not count as a mismatch.
#[must_use]
pub fn shows_other_repository(
    shown: &crate::state::PackageDetails,
    incoming: &crate::state::PackageDetails,
) -> bool {
    shown.name == incoming.name
        && !shown.repository.is_empty()
        && !incoming.repository.is_empty()
        && !shown.repository.eq_ignore_ascii_case(&incoming.repository)
}

/// What: Show a placeholder for a package in the details pane until its details arrive.
///
/// Inputs:
/// - `app`: Application state whose details pane is updated.
/// - `item`: Package the pane now shows.
///
/// Output:
/// - Sets name, version, repository and architecture from `item` and clears the description.
///
/// Details:
/// - AUR packages show repository `AUR` and architecture `any`.
pub fn show_details_placeholder(app: &mut AppState, item: &crate::state::PackageItem) {
    app.details.name.clone_from(&item.name);
    app.details.version.clone_from(&item.version);
    app.details.description.clear();
    match &item.source {
        crate::state::Source::Official { repo, arch } => {
            app.details.repository.clone_from(repo);
            app.details.architecture.clone_from(arch);
        }
        crate::state::Source::Aur => {
            app.details.repository = "AUR".to_string();
            app.details.architecture = "any".to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item_official(name: &str, repo: &str) -> crate::state::PackageItem {
        crate::state::PackageItem {
            name: name.to_string(),
            version: "1.0".to_string(),
            description: format!("{name} desc"),
            source: crate::state::Source::Official {
                repo: repo.to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }
    }

    #[tokio::test]
    /// What: Move selection with bounds, placeholder details, and request flow.
    ///
    /// Inputs:
    /// - `app`: Results list seeded with one AUR and one official package, initial selection at index 0.
    /// - `tx`: Unbounded channel capturing detail fetch requests while deltas of +1, -100, and 0 are applied.
    ///
    /// Output:
    /// - Mutates `app` so indices clamp within bounds, details placeholders reflect the active selection, and a fetch request emits when switching to the official entry.
    ///
    /// Details:
    /// - Uses a timeout on the receiver to assert the async request is produced and verifies placeholder data resets when returning to the AUR result.
    async fn move_sel_cached_clamps_and_requests_details() {
        let mut app = crate::state::AppState {
            results: vec![
                crate::state::PackageItem {
                    name: "aur1".into(),
                    version: "1".into(),
                    description: String::new(),
                    source: crate::state::Source::Aur,
                    popularity: None,
                    out_of_date: None,
                    orphaned: false,
                },
                item_official("pkg2", "core"),
            ],
            selected: 0,
            ..Default::default()
        };

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
        move_sel_cached(&mut app, 1, &tx, &comments_tx);
        assert_eq!(app.selected, 1);
        assert_eq!(app.details.repository.to_lowercase(), "core");
        assert_eq!(app.details.architecture.to_lowercase(), "x86_64");
        let got = tokio::time::timeout(std::time::Duration::from_millis(50), rx.recv())
            .await
            .ok()
            .flatten();
        assert!(got.is_some());
        move_sel_cached(&mut app, -100, &tx, &comments_tx);
        assert_eq!(app.selected, 0);
        move_sel_cached(&mut app, 0, &tx, &comments_tx);
        assert_eq!(app.details.repository, "AUR");
        assert_eq!(app.details.architecture, "any");
    }

    #[tokio::test]
    /// What: When the PKGBUILD pane is open, switching rows clears `pkgb_package_name` so a later
    /// return to the same AUR row still schedules a fetch if prior responses were dropped.
    ///
    /// Inputs:
    /// - `AppState` with two results (AUR then official), PKGBUILD visible and loaded for the AUR row.
    ///
    /// Output:
    /// - After moving to the official row, `pkgb_text` and `pkgb_package_name` are cleared and a
    ///   debounced reload targets the official package name.
    ///
    /// Details:
    /// - Without clearing `pkgb_package_name`, an ignored stale response can leave `pkgb_text`
    ///   empty while the name still matches the AUR row, so `needs_reload` stays false forever.
    async fn move_sel_cached_clears_pkgb_package_name_when_switching_with_viewer_open() {
        let mut app = crate::state::AppState {
            results: vec![
                crate::state::PackageItem {
                    name: "aur1".into(),
                    version: "1".into(),
                    description: String::new(),
                    source: crate::state::Source::Aur,
                    popularity: None,
                    out_of_date: None,
                    orphaned: false,
                },
                item_official("linux", "core"),
            ],
            selected: 0,
            pkgb_visible: true,
            pkgb_text: Some("# pkgbuild\n".into()),
            pkgb_package_name: Some("aur1".into()),
            ..Default::default()
        };
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
        move_sel_cached(&mut app, 1, &tx, &comments_tx);
        assert_eq!(app.selected, 1);
        assert!(app.pkgb_text.is_none());
        assert!(
            app.pkgb_package_name.is_none(),
            "pkgb_package_name must not outlive cleared text; stale ignores would strand loading state"
        );
        assert_eq!(app.pkgb_reload_requested_for.as_deref(), Some("linux"));
    }

    #[tokio::test]
    /// What: Ensure cached details suppress additional fetch requests.
    ///
    /// Inputs:
    /// - Results containing the cached package and an existing entry in `details_cache`.
    ///
    /// Output:
    /// - No message emitted on the channel and `app.details` populated from the cache.
    ///
    /// Details:
    /// - Confirms `move_sel_cached` short-circuits when cache contains the selected package.
    async fn move_sel_cached_uses_details_cache() {
        let mut app = crate::state::AppState::default();
        let pkg = item_official("pkg", "core");
        app.results = vec![pkg.clone()];
        app.details_cache.insert(
            pkg.name.clone(),
            crate::state::PackageDetails {
                repository: "core".into(),
                name: pkg.name.clone(),
                version: pkg.version.clone(),
                architecture: "x86_64".into(),
                ..Default::default()
            },
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
        move_sel_cached(&mut app, 0, &tx, &comments_tx);
        let none = tokio::time::timeout(std::time::Duration::from_millis(30), rx.recv())
            .await
            .ok()
            .flatten();
        assert!(none.is_none());
        assert_eq!(app.details.name, "pkg");
    }

    #[tokio::test]
    /// What: A cached entry for the same name in another repository is not shown.
    ///
    /// Inputs:
    /// - Results `core/nano` and `aalocal/nano`; the details cache holds `core/nano`; the
    ///   selection moves to `aalocal/nano`.
    ///
    /// Output:
    /// - A details request is sent for the `aalocal` row and the pane shows repository
    ///   `aalocal`, not the cached `core` details.
    ///
    /// Details:
    /// - Regression: the cache is keyed by name, so the `aalocal` row showed `core/nano`.
    async fn move_sel_cached_skips_cached_details_from_other_repo() {
        let mut app = crate::state::AppState::default();
        let core = item_official("nano", "core");
        let local = item_official("nano", "aalocal");
        app.results = vec![core.clone(), local];
        app.details_cache.insert(
            core.name.clone(),
            crate::state::PackageDetails {
                repository: "core".into(),
                name: core.name.clone(),
                version: "9.3-1".into(),
                ..Default::default()
            },
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
        move_sel_cached(&mut app, 1, &tx, &comments_tx);
        let sent = tokio::time::timeout(std::time::Duration::from_millis(30), rx.recv())
            .await
            .ok()
            .flatten();
        assert!(
            matches!(
                sent.map(|item| item.source),
                Some(crate::state::Source::Official { ref repo, .. }) if repo == "aalocal"
            ),
            "a details request for the aalocal row must be sent"
        );
        assert_eq!(app.details.repository, "aalocal");
    }

    #[test]
    /// What: Verify fast-scroll gating requests ring prefetch and locks selection.
    ///
    /// Inputs:
    /// - `app`: Populated results list with selection moved near the end to trigger fast-scroll logic.
    ///
    /// Output:
    /// - `need_ring_prefetch` flag set, `ring_resume_at` populated, and allowed set restricted to the
    ///   selected package.
    ///
    /// Details:
    /// - Simulates a large positive index jump and ensures gating functions mark the correct state and
    ///   enforce selection-only access.
    fn fast_scroll_sets_gating_and_defers_ring() {
        let mut app = crate::state::AppState {
            results: vec![
                item_official("a", "core"),
                item_official("b", "extra"),
                item_official("c", "extra"),
                item_official("d", "extra"),
                item_official("e", "extra"),
                item_official("f", "extra"),
                item_official("g", "extra"),
            ],
            ..Default::default()
        };
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<crate::state::PackageItem>();
        let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
        move_sel_cached(&mut app, 6, &tx, &comments_tx);
        assert!(app.need_ring_prefetch);
        assert!(app.ring_resume_at.is_some());
        crate::logic::set_allowed_only_selected(&app);
        assert!(crate::logic::is_allowed(&app.results[app.selected].name));
    }
}
