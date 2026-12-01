use tokio::sync::mpsc;

use crate::app::runtime::handlers::common::{HandlerConfig, handle_result};
use crate::logic::add_to_install_list;
use crate::state::{AppState, PackageItem};

/// What: Handle add to install list event (single item).
///
/// Inputs:
/// - `app`: Application state
/// - `item`: Package item to add
/// - `deps_req_tx`: Channel sender for dependency resolution requests (with action)
/// - `files_req_tx`: Channel sender for file resolution requests (with action)
/// - `services_req_tx`: Channel sender for service resolution requests
/// - `sandbox_req_tx`: Channel sender for sandbox resolution requests
///
/// Details:
/// - Adds item to install list
/// - Triggers background resolution for dependencies, files, services, and sandbox
pub fn handle_add_to_install_list(
    app: &mut AppState,
    item: PackageItem,
    deps_req_tx: &mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    files_req_tx: &mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    services_req_tx: &mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    sandbox_req_tx: &mpsc::UnboundedSender<Vec<PackageItem>>,
) {
    add_to_install_list(app, item);
    // Trigger background dependency resolution for updated install list (Install action)
    if !app.install_list.is_empty() {
        send_dependency_request(
            app,
            deps_req_tx,
            app.install_list.clone(),
            crate::state::modal::PreflightAction::Install,
        );
        // Trigger background file resolution for updated install list (Install action)
        app.files_resolving = true;
        let _ = files_req_tx.send((
            app.install_list.clone(),
            crate::state::modal::PreflightAction::Install,
        ));
        // Trigger background service resolution for updated install list
        app.services_resolving = true;
        let _ = services_req_tx.send((
            app.install_list.clone(),
            crate::state::modal::PreflightAction::Install,
        ));
        // Trigger background sandbox resolution for updated install list
        app.sandbox_resolving = true;
        let _ = sandbox_req_tx.send(app.install_list.clone());
    }
}

/// What: Send a dependency resolution request and count it as in flight.
///
/// Inputs:
/// - `app`: Application state (`deps_resolving`, `deps_requests_in_flight`).
/// - `deps_req_tx`: Channel to the dependency worker.
/// - `items`: Packages to resolve.
/// - `action`: Install (forward dependencies) or Remove (reverse dependencies).
///
/// Output:
/// - `true` when the worker received the request.
///
/// Details:
/// - Every dependency request goes through here, so `handle_dependency_result` can tell when
///   the last outstanding request has been answered. A failed send (worker gone) is not
///   counted, so it cannot keep the flag set.
pub fn send_dependency_request(
    app: &mut AppState,
    deps_req_tx: &mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    items: Vec<PackageItem>,
    action: crate::state::modal::PreflightAction,
) -> bool {
    let sent = deps_req_tx.send((items, action)).is_ok();
    if sent {
        app.deps_requests_in_flight += 1;
        app.deps_resolving = true;
    }
    sent
}

/// What: Handler configuration for dependency results.
struct DependencyHandlerConfig {
    /// Whether the result may replace the open preflight modal's rows; `false` for a removal
    /// modal receiving a result for another request (W11-I-R1-2).
    sync_rows_to_modal: bool,
}

impl HandlerConfig for DependencyHandlerConfig {
    type Result = crate::state::modal::DependencyInfo;

    fn get_resolving(&self, app: &AppState) -> bool {
        app.deps_resolving
    }

    fn set_resolving(&self, app: &mut AppState, value: bool) {
        app.deps_resolving = value; // CRITICAL: Always reset this flag when we receive ANY result
    }

    fn get_preflight_resolving(&self, app: &AppState) -> bool {
        app.preflight_deps_resolving
    }

    fn set_preflight_resolving(&self, app: &mut AppState, value: bool) {
        app.preflight_deps_resolving = value;
    }

    fn stage_name(&self) -> &'static str {
        "dependencies"
    }

    fn update_cache(&self, app: &mut AppState, results: &[Self::Result]) {
        app.install_list_deps = results.to_vec();
    }

    fn set_cache_dirty(&self, app: &mut AppState) {
        app.deps_cache_dirty = true;
    }

    fn clear_preflight_items(&self, app: &mut AppState) {
        // Keep the queue. The trigger takes a request when it sends it, so anything still queued
        // is an unsent request for the open modal; dropping it on an unrelated result left the
        // Deps tab without an answer. Closing or cancelling the modal clears the queue.
        let _ = app;
    }

    fn is_resolution_complete(&self, app: &AppState, _results: &[Self::Result]) -> bool {
        // handle_dependency_result counts this answer before the generic handler runs.
        app.deps_requests_in_flight == 0
    }

    fn sync_to_modal(&self, app: &mut AppState, results: &[Self::Result], was_preflight: bool) {
        if !self.sync_rows_to_modal {
            tracing::debug!(
                "[Runtime] sync_to_modal: result belongs to another request, keeping removal rows"
            );
            return;
        }
        // Sync dependencies to preflight modal if it's open (whether preflight or install list resolution)
        if let crate::state::Modal::Preflight {
            items,
            action,
            dependency_info,
            ..
        } = &mut app.modal
        {
            tracing::info!(
                "[Runtime] sync_to_modal: action={:?}, results={}, items={}, was_preflight={}",
                action,
                results.len(),
                items.len(),
                was_preflight
            );

            // Filter dependencies to only those required by current modal items
            let item_names: std::collections::HashSet<String> =
                items.iter().map(|i| i.name.clone()).collect();

            // Log first few results for debugging
            for (i, dep) in results.iter().take(3).enumerate() {
                tracing::info!(
                    "[Runtime] sync_to_modal: result[{}] name={}, required_by={:?}",
                    i,
                    dep.name,
                    dep.required_by
                );
            }

            let filtered_deps: Vec<_> = results
                .iter()
                .filter(|dep| {
                    let matches = dep
                        .required_by
                        .iter()
                        .any(|req_by| item_names.contains(req_by));
                    if !matches && results.len() <= 10 {
                        tracing::debug!(
                            "[Runtime] sync_to_modal: dep {} required_by={:?} doesn't match items={:?}",
                            dep.name,
                            dep.required_by,
                            item_names
                        );
                    }
                    matches
                })
                .cloned()
                .collect();
            let old_deps_len = dependency_info.len();
            tracing::info!(
                "[Runtime] sync_to_modal: filtered {} deps from {} results (items={:?})",
                filtered_deps.len(),
                results.len(),
                item_names
            );
            if filtered_deps.is_empty() {
                tracing::info!(
                    "[Runtime] No matching dependencies to sync (results={}, items={:?})",
                    results.len(),
                    item_names
                );
                // For Remove action with no matching deps, still update to empty
                // This indicates no reverse dependencies found
                if matches!(action, crate::state::PreflightAction::Remove) {
                    tracing::info!(
                        "[Runtime] Remove action: setting dependency_info to empty (no reverse deps)"
                    );
                    *dependency_info = Vec::new();
                }
            } else {
                tracing::info!(
                    "[Runtime] Syncing {} dependencies to preflight modal (was_preflight={}, modal had {} before)",
                    filtered_deps.len(),
                    was_preflight,
                    old_deps_len
                );
                *dependency_info = filtered_deps;
                tracing::info!(
                    "[Runtime] Modal dependency_info now has {} entries (was {})",
                    dependency_info.len(),
                    old_deps_len
                );
            }
        } else {
            tracing::debug!("[Runtime] sync_to_modal: Modal is not Preflight, skipping sync");
        }
    }

    fn log_flag_clear(&self, app: &AppState, was_preflight: bool, cancelled: bool) {
        tracing::debug!(
            "[Runtime] handle_dependency_result: Clearing flags - was_preflight={}, deps_resolving={}, preflight_deps_resolving={}, cancelled={}",
            was_preflight,
            self.get_resolving(app),
            app.preflight_deps_resolving,
            cancelled
        );
    }
}

/// What: Handle dependency resolution result event.
///
/// Inputs:
/// - `app`: Application state
/// - `result`: Dependency rows plus an optional reverse-analysis error
/// - `tick_tx`: Channel sender for tick events
///
/// Details:
/// - Updates cached dependencies
/// - Syncs dependencies to preflight modal if open; a removal modal only takes rows from a result
///   whose action and targets match it
/// - For a matching result, stores `result.error` in the modal's `deps_error`, so a failed
///   reverse analysis is shown as an error instead of "no dependents" and a successful one
///   clears it, and replaces the reverse-dependency part of a removal summary's risk
/// - For an install, rescores the summary's conflict risk from the modal's rows (A.25)
/// - Respects cancellation flag
pub fn handle_dependency_result(
    app: &mut AppState,
    result: &crate::state::modal::DependencyResolutionResult,
    tick_tx: &mpsc::UnboundedSender<()>,
) {
    let cancelled = app
        .preflight_cancelled
        .load(std::sync::atomic::Ordering::Relaxed);
    app.deps_requests_in_flight = app.deps_requests_in_flight.saturating_sub(1);
    let (matches_modal, sync_rows_to_modal) = match &app.modal {
        crate::state::Modal::Preflight { items, action, .. } => {
            let matches = result.matches_request(*action, items);
            (
                matches,
                matches || *action != crate::state::PreflightAction::Remove,
            )
        }
        _ => (false, true),
    };
    handle_result(
        app,
        &result.dependencies,
        tick_tx,
        &DependencyHandlerConfig { sync_rows_to_modal },
    );
    if cancelled || !matches_modal {
        return;
    }
    if let crate::state::Modal::Preflight {
        action,
        deps_error,
        summary,
        header_chips,
        cached_reverse_deps_report,
        dependency_info,
        ..
    } = &mut app.modal
    {
        deps_error.clone_from(&result.error);
        // This answer is newer than the summary's report; reopening an empty Deps tab must not
        // bring the report's rows back.
        *cached_reverse_deps_report = None;
        if *action == crate::state::PreflightAction::Remove
            && let Some(summary) = summary.as_mut()
        {
            crate::logic::preflight::replace_remove_dependents_risk(
                summary,
                header_chips,
                result.dependencies.len(),
                result.error.is_some(),
            );
        }
        if *action == crate::state::PreflightAction::Install
            && let Some(summary) = summary.as_mut()
        {
            crate::logic::preflight::replace_conflict_risk(
                summary,
                header_chips,
                crate::logic::preflight::conflict_count(dependency_info),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Source;

    /// What: Provide a baseline `AppState` for handler tests.
    ///
    /// Inputs: None
    /// Output: Fresh `AppState` with default values
    fn new_app() -> AppState {
        AppState::default()
    }

    #[test]
    /// What: Verify that `handle_add_to_install_list` adds item and triggers resolutions.
    ///
    /// Inputs:
    /// - App state with empty install list
    /// - `PackageItem` to add
    /// - Channel senders
    ///
    /// Output:
    /// - Item is added to install list
    /// - Resolution flags are set
    /// - Requests are sent to resolution channels
    ///
    /// Details:
    /// - Tests that adding items triggers background resolution
    fn handle_add_to_install_list_adds_and_triggers_resolution() {
        let mut app = new_app();
        app.install_list.clear();

        let (deps_tx, mut deps_rx) =
            mpsc::unbounded_channel::<(Vec<PackageItem>, crate::state::modal::PreflightAction)>();
        let (files_tx, mut files_rx) = mpsc::unbounded_channel();
        let (services_tx, mut services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, mut sandbox_rx) = mpsc::unbounded_channel();

        let item = PackageItem {
            name: "test-package".to_string(),
            version: "1.0.0".to_string(),
            description: "Test".to_string(),
            source: Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };

        handle_add_to_install_list(
            &mut app,
            item,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
        );

        // Item should be added
        assert_eq!(app.install_list.len(), 1);
        assert_eq!(app.install_list[0].name, "test-package");
        // Flags should be set
        assert!(app.deps_resolving);
        assert!(app.files_resolving);
        assert!(app.services_resolving);
        assert!(app.sandbox_resolving);
        // Requests should be sent (with Install action)
        let (items, action) = deps_rx.try_recv().expect("deps request should be sent");
        assert_eq!(items.len(), 1);
        assert!(matches!(
            action,
            crate::state::modal::PreflightAction::Install
        ));
        assert!(files_rx.try_recv().is_ok());
        assert!(services_rx.try_recv().is_ok());
        assert!(sandbox_rx.try_recv().is_ok());
    }

    #[test]
    /// What: Verify that `handle_dependency_result` updates cache and respects cancellation.
    ///
    /// Inputs:
    /// - App state
    /// - Dependency resolution results
    /// - Cancellation flag not set
    ///
    /// Output:
    /// - Dependencies are cached
    /// - Flags are reset
    ///
    /// Details:
    /// - Tests that dependency results are properly processed
    fn handle_dependency_result_updates_cache() {
        let mut app = new_app();
        app.deps_resolving = true;
        app.preflight_deps_resolving = false;
        app.preflight_cancelled
            .store(false, std::sync::atomic::Ordering::Relaxed);

        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        let deps = vec![crate::state::modal::DependencyInfo {
            name: "dep-package".to_string(),
            version: "1.0.0".to_string(),
            status: crate::state::modal::DependencyStatus::ToInstall,
            source: crate::state::modal::DependencySource::Official {
                repo: "extra".to_string(),
            },
            required_by: vec!["test-package".to_string()],
            depends_on: Vec::new(),
            is_core: false,
            is_system: false,
        }];

        handle_dependency_result(
            &mut app,
            &crate::state::modal::DependencyResolutionResult {
                action: crate::state::modal::PreflightAction::Install,
                targets: vec!["test-package".to_string()],
                dependencies: deps,
                error: None,
            },
            &tick_tx,
        );

        // Dependencies should be cached
        assert_eq!(app.install_list_deps.len(), 1);
        // Flags should be reset
        assert!(!app.deps_resolving);
        assert!(!app.preflight_deps_resolving);
        // Cache dirty flag should be set
        assert!(app.deps_cache_dirty);
    }

    #[test]
    /// What: Verify that `handle_dependency_result` ignores results when cancelled.
    ///
    /// Inputs:
    /// - App state with cancellation flag set
    /// - Dependency resolution results
    ///
    /// Output:
    /// - Results are ignored
    /// - Flags are still reset
    ///
    /// Details:
    /// - Tests that cancellation is properly respected
    fn handle_dependency_result_respects_cancellation() {
        let mut app = new_app();
        app.preflight_deps_resolving = true;
        app.preflight_cancelled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        app.install_list_deps = vec![]; // Empty before

        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        let deps = vec![crate::state::modal::DependencyInfo {
            name: "dep-package".to_string(),
            version: "1.0.0".to_string(),
            status: crate::state::modal::DependencyStatus::ToInstall,
            source: crate::state::modal::DependencySource::Official {
                repo: "extra".to_string(),
            },
            required_by: vec!["test-package".to_string()],
            depends_on: Vec::new(),
            is_core: false,
            is_system: false,
        }];

        handle_dependency_result(
            &mut app,
            &crate::state::modal::DependencyResolutionResult {
                action: crate::state::modal::PreflightAction::Install,
                targets: vec!["test-package".to_string()],
                dependencies: deps,
                error: None,
            },
            &tick_tx,
        );

        // Dependencies should not be updated when cancelled
        assert_eq!(app.install_list_deps.len(), 0);
        // Flags should still be reset
        assert!(!app.deps_resolving);
        assert!(!app.preflight_deps_resolving);
    }

    #[test]
    /// What: A failed reverse analysis result reaches the open preflight modal.
    ///
    /// Inputs:
    /// - Open removal preflight modal; result `{ dependencies: [], error: Some("x") }`.
    /// - Then a successful empty result.
    ///
    /// Output:
    /// - `deps_error == Some("x")` after the failure, `None` after the success.
    ///
    /// Details:
    /// - The deps tab renders `deps_error`; before wave 11 it was never set.
    fn handle_dependency_result_stores_error() {
        let mut app = new_app();
        app.modal = crate::state::modal::preflight_modal_for_tests(
            vec![PackageItem {
                name: "foo".to_string(),
                version: "1.0-1".to_string(),
                description: String::new(),
                source: Source::Official {
                    repo: "extra".to_string(),
                    arch: "x86_64".to_string(),
                },
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }],
            crate::state::modal::PreflightAction::Remove,
            crate::state::modal::PreflightTab::Deps,
        );
        app.preflight_deps_resolving = true;
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        handle_dependency_result(
            &mut app,
            &crate::state::modal::DependencyResolutionResult {
                action: crate::state::modal::PreflightAction::Remove,
                targets: vec!["foo".to_string()],
                dependencies: Vec::new(),
                error: Some("x".to_string()),
            },
            &tick_tx,
        );
        let crate::state::Modal::Preflight { deps_error, .. } = &app.modal else {
            panic!("preflight modal should stay open");
        };
        assert_eq!(deps_error.as_deref(), Some("x"));

        handle_dependency_result(
            &mut app,
            &crate::state::modal::DependencyResolutionResult {
                action: crate::state::modal::PreflightAction::Remove,
                targets: vec!["foo".to_string()],
                dependencies: Vec::new(),
                error: None,
            },
            &tick_tx,
        );
        let crate::state::Modal::Preflight { deps_error, .. } = &app.modal else {
            panic!("preflight modal should stay open");
        };
        assert_eq!(*deps_error, None);
    }

    #[test]
    /// What: A finished install resolution with no dependency rows clears the resolving flags.
    ///
    /// Inputs:
    /// - Install preflight for one package; `deps_resolving` and `preflight_deps_resolving` set.
    /// - A matching result with no rows and no error.
    ///
    /// Output:
    /// - Both flags are false afterwards.
    ///
    /// Details:
    /// - Regression: the completeness check treated "no rows for this package" as unfinished,
    ///   so `deps_resolving` stayed true. That blocked every later dependency resolution and
    ///   kept "Resolving dependencies" on screen for packages without dependencies.
    fn handle_dependency_result_clears_flags_for_package_without_dependencies() {
        let mut app = new_app();
        app.modal = crate::state::modal::preflight_modal_for_tests(
            vec![PackageItem {
                name: "solo".to_string(),
                version: "1.0-1".to_string(),
                description: String::new(),
                source: Source::Official {
                    repo: "extra".to_string(),
                    arch: "x86_64".to_string(),
                },
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }],
            crate::state::modal::PreflightAction::Install,
            crate::state::modal::PreflightTab::Summary,
        );
        app.deps_resolving = true;
        app.preflight_deps_resolving = true;
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        handle_dependency_result(
            &mut app,
            &crate::state::modal::DependencyResolutionResult {
                action: crate::state::modal::PreflightAction::Install,
                targets: vec!["solo".to_string()],
                dependencies: Vec::new(),
                error: None,
            },
            &tick_tx,
        );

        assert!(!app.deps_resolving, "deps_resolving stayed set");
        assert!(
            !app.preflight_deps_resolving,
            "preflight_deps_resolving stayed set"
        );
    }

    #[test]
    /// What: An earlier request's result does not end a later request that is still running.
    ///
    /// Inputs:
    /// - `a` added, then `b` added: two install-list requests (`[a]`, `[a, b]`) in flight.
    /// - The `[a]` result arrives first, then the `[a, b]` result.
    ///
    /// Output:
    /// - `deps_resolving` stays set after the `[a]` result and clears after the `[a, b]` result.
    ///
    /// Details:
    /// - Regression: any finished result cleared the flag, so the Deps tab showed complete
    ///   with only `a`'s rows while `[a, b]` was still being resolved.
    fn earlier_result_keeps_later_request_running() {
        let mut app = new_app();
        app.install_list.clear();
        let (deps_tx, _deps_rx) = mpsc::unbounded_channel();
        let (files_tx, _files_rx) = mpsc::unbounded_channel();
        let (services_tx, _services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, _sandbox_rx) = mpsc::unbounded_channel();
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let item = |name: &str| PackageItem {
            name: name.to_string(),
            version: "1.0-1".to_string(),
            description: String::new(),
            source: Source::Official {
                repo: "extra".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };
        for name in ["a", "b"] {
            handle_add_to_install_list(
                &mut app,
                item(name),
                &deps_tx,
                &files_tx,
                &services_tx,
                &sandbox_tx,
            );
        }
        let result = |targets: &[&str]| crate::state::modal::DependencyResolutionResult {
            action: crate::state::modal::PreflightAction::Install,
            targets: targets.iter().map(ToString::to_string).collect(),
            dependencies: Vec::new(),
            error: None,
        };

        handle_dependency_result(&mut app, &result(&["a"]), &tick_tx);
        assert!(app.deps_resolving, "[a, b] is still running");

        handle_dependency_result(&mut app, &result(&["a", "b"]), &tick_tx);
        assert!(!app.deps_resolving);
    }

    /// What: Build an install summary with no risk points.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Summary rated `Low (0)` for one package.
    ///
    /// Details:
    /// - Matches the A.25 capture before the conflict was scored.
    fn low_risk_summary() -> crate::state::modal::PreflightSummaryData {
        crate::state::modal::PreflightSummaryData {
            packages: vec![],
            package_count: 1,
            aur_count: 0,
            download_bytes: 0,
            install_delta_bytes: 0,
            risk_score: 0,
            risk_level: crate::state::modal::RiskLevel::Low,
            risk_reasons: vec![],
            major_bump_packages: vec![],
            core_system_updates: vec![],
            pacnew_candidates: 0,
            pacsave_candidates: 0,
            config_warning_packages: vec![],
            service_restart_units: vec![],
            summary_warnings: vec![],
            summary_notes: vec![],
        }
    }

    /// What: Dependency row for `pipewire-pulse` conflicting with `pulseaudio`.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - One `Conflict` row required by `pulseaudio`.
    ///
    /// Details:
    /// - Mirrors the A.25 report.
    fn pulse_conflict() -> crate::state::modal::DependencyInfo {
        crate::state::modal::DependencyInfo {
            name: "pipewire-pulse".to_string(),
            version: "1.0".to_string(),
            status: crate::state::modal::DependencyStatus::Conflict {
                reason: "Conflicts with pulseaudio".to_string(),
            },
            source: crate::state::modal::DependencySource::Local,
            required_by: vec!["pulseaudio".to_string()],
            depends_on: Vec::new(),
            is_core: false,
            is_system: false,
        }
    }

    /// What: Install preflight for `pulseaudio` with the given summary.
    ///
    /// Inputs:
    /// - `summary`: Summary to place in the modal, if any.
    ///
    /// Output:
    /// - App with the preflight modal open.
    ///
    /// Details:
    /// - Shared by the A.25 tests.
    fn pulse_preflight(summary: Option<crate::state::modal::PreflightSummaryData>) -> AppState {
        let mut app = new_app();
        app.modal = crate::state::modal::preflight_modal_for_tests(
            vec![PackageItem {
                name: "pulseaudio".to_string(),
                version: "17.0-1".to_string(),
                description: String::new(),
                source: Source::Official {
                    repo: "extra".to_string(),
                    arch: "x86_64".to_string(),
                },
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }],
            crate::state::modal::PreflightAction::Install,
            crate::state::modal::PreflightTab::Summary,
        );
        if let crate::state::Modal::Preflight { summary: slot, .. } = &mut app.modal {
            *slot = summary.map(Box::new);
        }
        app
    }

    /// What: Risk level and score shown in the preflight header.
    ///
    /// Inputs:
    /// - `app`: App with the preflight modal open.
    ///
    /// Output:
    /// - `(risk_level, risk_score)` of the header chips.
    ///
    /// Details:
    /// - Panics when the modal is not a preflight.
    fn header_risk(app: &AppState) -> (crate::state::modal::RiskLevel, u8) {
        let crate::state::Modal::Preflight { header_chips, .. } = &app.modal else {
            panic!("preflight modal should stay open");
        };
        (header_chips.risk_level, header_chips.risk_score)
    }

    #[test]
    /// What: A conflict found after the summary raises the risk to High.
    ///
    /// Inputs:
    /// - Install preflight rated `Low (0)`; a matching dependency result with one conflict,
    ///   delivered twice.
    ///
    /// Output:
    /// - Header risk is High after the first result and its score does not grow on the second.
    ///
    /// Details:
    /// - Regression test for A.25: the conflict was listed under Issues but the header said
    ///   `Low (0)`, although pacman refuses the transaction.
    fn conflict_after_summary_raises_risk() {
        let mut app = pulse_preflight(Some(low_risk_summary()));
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let result = crate::state::modal::DependencyResolutionResult {
            action: crate::state::modal::PreflightAction::Install,
            targets: vec!["pulseaudio".to_string()],
            dependencies: vec![pulse_conflict()],
            error: None,
        };
        handle_dependency_result(&mut app, &result, &tick_tx);
        let (level, score) = header_risk(&app);
        assert_eq!(level, crate::state::modal::RiskLevel::High);
        handle_dependency_result(&mut app, &result, &tick_tx);
        assert_eq!(header_risk(&app), (level, score));
    }

    #[test]
    /// What: A summary that arrives after a conflict was found is rated High.
    ///
    /// Inputs:
    /// - Install preflight whose dependency rows already hold a conflict; a `Low (0)` summary.
    ///
    /// Output:
    /// - Header risk is High.
    ///
    /// Details:
    /// - Regression test for A.25 for the other arrival order.
    fn summary_after_conflict_is_high_risk() {
        let mut app = pulse_preflight(None);
        if let crate::state::Modal::Preflight {
            dependency_info, ..
        } = &mut app.modal
        {
            *dependency_info = vec![pulse_conflict()];
        }
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        crate::app::runtime::tick_handler::handle_summary_result(
            &mut app,
            crate::logic::preflight::PreflightSummaryOutcome {
                summary: low_risk_summary(),
                header: crate::state::modal::PreflightHeaderChips::default(),
                reverse_deps_report: None,
                targets: vec!["pulseaudio".to_string()],
                action: crate::state::modal::PreflightAction::Install,
            },
            &tick_tx,
        );
        assert_eq!(header_risk(&app).0, crate::state::modal::RiskLevel::High);
    }
}
