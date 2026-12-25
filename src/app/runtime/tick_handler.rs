use std::fmt::Write;
use std::time::Instant;

use tokio::sync::mpsc;
use tokio::time::Duration;

use crate::logic::{pkgbuild_check_response_matches_selection, send_query};
use crate::state::app_state::PkgbuildCheckStatus;
use crate::state::{AppState, ArchStatusColor, PackageItem, QueryInput};

use super::super::persist::{
    maybe_flush_announcement_read, maybe_flush_aur_vote_state, maybe_flush_cache,
    maybe_flush_config_editor_bookmarks, maybe_flush_config_editor_recent, maybe_flush_deps_cache,
    maybe_flush_files_cache, maybe_flush_install, maybe_flush_news_bookmarks,
    maybe_flush_news_content_cache, maybe_flush_news_read, maybe_flush_news_read_ids,
    maybe_flush_news_recent, maybe_flush_news_seen_aur_comments, maybe_flush_news_seen_versions,
    maybe_flush_pkgbuild_parse_cache, maybe_flush_recent, maybe_flush_sandbox_cache,
    maybe_flush_services_cache,
};
use super::super::recent::{
    maybe_save_config_editor_recent, maybe_save_news_recent, maybe_save_recent,
};
use super::workers::UpdateCheckPayload;
use super::workers::aur_vote::{AurVoteRequest, AurVoteStateRequest};
use crate::install::ExecutorRequest;
use crate::sources::VoteAction;

/// What: Queue AUR update after system update success when pacman + AUR were both selected.
///
/// Inputs:
/// - `app`: Mutable application state
///
/// Output: None
///
/// Details:
/// - When `PreflightExec` shows success, items are empty (system update), and pending AUR command
///   is set, queues the AUR command and updates the modal log. Called from tick to avoid borrow
///   conflict in `event_loop`.
/// - Also continues when the progress window is hidden (B.4).
pub(super) fn maybe_queue_aur_after_system_update_success(app: &mut AppState) {
    let (success_is_true, items_empty) =
        if let Some(crate::state::Modal::PreflightExec { success, items, .. }) =
            app.operation_exec_modal_mut()
        {
            (*success == Some(true), items.is_empty())
        } else {
            (false, false)
        };
    if !success_is_true || !items_empty || app.pending_aur_update_command.is_none() {
        return;
    }
    let aur_cmd = app.pending_aur_update_command.take();
    let password = app.pending_executor_password.take();
    let (Some(aur_cmd), Some(password)) = (aur_cmd, password) else {
        // The official leg ran without a stored password (passwordless sudo or the
        // interactive handoff), so the AUR leg is dropped: nothing follows this run.
        app.close_transaction_window();
        return;
    };
    app.pending_executor_request = Some(ExecutorRequest::Update {
        commands: vec![aur_cmd],
        password: Some(password),
        dry_run: app.dry_run,
        continues_window: true,
    });
    if let Some(crate::state::Modal::PreflightExec {
        log_lines, success, ..
    }) = app.operation_exec_modal_mut()
    {
        log_lines.push(String::new());
        log_lines.push("Running AUR update...".to_string());
        *success = None;
    }
}

/// What: Handle PKGBUILD result event.
///
/// Inputs:
/// - `app`: Application state
/// - `pkgname`: Package name
/// - `text`: PKGBUILD text
/// - `tick_tx`: Channel sender for tick events
///
/// Details:
/// - Updates PKGBUILD text if still focused on the same package
/// - Clears pending reload request
pub fn handle_pkgbuild_result(
    app: &mut AppState,
    pkgname: String,
    text: String,
    tick_tx: &mpsc::UnboundedSender<()>,
) {
    if app.details_focus.as_deref() == Some(pkgname.as_str())
        || app.results.get(app.selected).map(|i| i.name.as_str()) == Some(pkgname.as_str())
    {
        app.pkgb_text = Some(text);
        app.pkgb_package_name = Some(pkgname);
        // Clear any pending debounce request since we've successfully loaded
        app.pkgb_reload_requested_at = None;
        app.pkgb_reload_requested_for = None;
    }
    let _ = tick_tx.send(());
}

/// What: Apply a completed PKGBUILD static-check worker response to the UI when it matches selection.
///
/// Inputs:
/// - `app`: Application state; receives findings, raw output, missing-tool hints, and metadata.
/// - `response`: Parsed check outcome from the details worker.
/// - `tick_tx`: Sender used to request a redraw.
///
/// Output:
/// - Updates check panels and toast, or returns early when the response targets another package.
///
/// Details:
/// - Missing tools are stored only in [`AppState::pkgb_check_missing_tools`]; the PKGBUILD pane
///   renders them under `[missing]` and must not duplicate them as synthetic `ShellCheck` findings.
pub fn handle_pkgbuild_check_result(
    app: &mut AppState,
    response: crate::state::PkgbuildCheckResponse,
    tick_tx: &mpsc::UnboundedSender<()>,
) {
    if !pkgbuild_check_response_matches_selection(app, response.package_name.as_str()) {
        return;
    }
    let warning_count = response
        .findings
        .iter()
        .filter(|finding| {
            matches!(
                finding.severity,
                crate::state::app_state::PkgbuildCheckSeverity::Warning
            )
        })
        .count();
    let error_count = response
        .findings
        .iter()
        .filter(|finding| {
            matches!(
                finding.severity,
                crate::state::app_state::PkgbuildCheckSeverity::Error
            )
        })
        .count();
    app.pkgb_check_status = PkgbuildCheckStatus::Complete;
    app.pkgb_check_last_package_name = Some(response.package_name);
    app.pkgb_check_findings = response.findings;
    app.pkgb_check_raw_results = response.raw_results;
    app.pkgb_check_missing_tools = response.missing_tools;
    app.pkgb_check_last_error = response.last_error;
    app.pkgb_check_last_run_at = Some(Instant::now());
    app.pkgb_check_scroll = 0;
    app.pkgb_check_raw_scroll = 0;
    app.pkgb_check_show_raw_output = true;
    app.toast_message = Some(format!(
        "PKGBUILD checks finished: {error_count} error(s), {warning_count} warning(s)"
    ));
    app.toast_expires_at = Some(Instant::now() + Duration::from_secs(4));
    let _ = tick_tx.send(());
}

/// What: Handle comments result event.
///
/// Inputs:
/// - `app`: Application state
/// - `pkgname`: Package name
/// - `result`: Comments result (Ok with comments or Err with error message)
/// - `tick_tx`: Channel sender for tick events
///
/// Details:
/// - Updates comments if still focused on the same package
/// - Sets loading state to false and error state if applicable
pub fn handle_comments_result(
    app: &mut AppState,
    pkgname: String,
    result: Result<Vec<crate::state::types::AurComment>, String>,
    tick_tx: &mpsc::UnboundedSender<()>,
) {
    if app.details_focus.as_deref() == Some(pkgname.as_str())
        || app.results.get(app.selected).map(|i| i.name.as_str()) == Some(pkgname.as_str())
    {
        app.comments_loading = false;
        match result {
            Ok(comments) => {
                app.comments = comments;
                app.comments_package_name = Some(pkgname);
                app.comments_fetched_at = Some(Instant::now());
                app.comments_error = None;
            }
            Err(error) => {
                app.comments.clear();
                app.comments_package_name = None;
                app.comments_fetched_at = None;
                app.comments_error = Some(error);
            }
        }
    }
    let _ = tick_tx.send(());
}

/// What: Handle preflight summary result event.
///
/// Inputs:
/// - `app`: Application state
/// - `summary_outcome`: Preflight summary computation result
/// - `tick_tx`: Channel sender for tick events
///
/// Details:
/// - Updates preflight modal with computed summary
/// - Applies the outcome only when its action and target names match the open modal; a late
///   summary for another request leaves summary, header, cached report and `deps_error`
///   untouched (W11-I-R2-1)
/// - For an install, adds the conflict risk of dependency rows that arrived first (A.25)
/// - Respects cancellation flag
pub fn handle_summary_result(
    app: &mut AppState,
    summary_outcome: crate::logic::preflight::PreflightSummaryOutcome,
    tick_tx: &mpsc::UnboundedSender<()>,
) {
    // Check if cancelled before updating modal
    let cancelled = app
        .preflight_cancelled
        .load(std::sync::atomic::Ordering::Relaxed);
    if cancelled {
        tracing::debug!("[Runtime] Ignoring summary result (preflight cancelled)");
    } else {
        // Update preflight modal with computed summary
        tracing::info!(
            stage = "summary",
            package_count = summary_outcome.summary.package_count,
            "[Runtime] Preflight summary computation worker completed"
        );
        if let crate::state::Modal::Preflight {
            items,
            action,
            summary,
            header_chips,
            dependency_info,
            cached_reverse_deps_report,
            deps_error,
            ..
        } = &mut app.modal
        {
            if *action != summary_outcome.action
                || !crate::state::modal::same_target_names(&summary_outcome.targets, items)
            {
                // Only one summary runs at a time, so this result ends the running request.
                // Keep the queue: the open modal's request is sent on the next tick.
                tracing::debug!(
                    "[Runtime] Ignoring summary result for a different preflight request"
                );
                app.preflight_summary_resolving = false;
                let _ = tick_tx.send(());
                return;
            }
            let mut new_summary = summary_outcome.summary;
            *header_chips = summary_outcome.header;
            if *action == crate::state::PreflightAction::Install {
                // Dependency rows may have arrived first; the worker never sees conflicts (A.25).
                crate::logic::preflight::replace_conflict_risk(
                    &mut new_summary,
                    header_chips,
                    crate::logic::preflight::conflict_count(dependency_info),
                );
            }
            *summary = Some(Box::new(new_summary));
            if *action == crate::state::PreflightAction::Remove
                && let Some(report) = summary_outcome.reverse_deps_report.as_ref()
            {
                // The summary worker already ran reverse analysis; its failure must reach the
                // Deps tab, which consumes the cached report without re-running the worker.
                deps_error.clone_from(&report.error);
                // The Summary tab reads these rows too; leaving them for the Deps tab made it
                // report "no dependents" until Deps was opened. Rows already loaded stay.
                if dependency_info.is_empty() {
                    dependency_info.clone_from(&report.dependencies);
                }
                app.remove_preflight_summary.clone_from(&report.summaries);
            }
            *cached_reverse_deps_report = summary_outcome.reverse_deps_report;
        }
    }
    app.preflight_summary_resolving = false;
    // Keep the queue: the trigger takes a request when it sends it, so anything queued now is a
    // newer request (for example Shift+R pressed while this summary was computing).
    let _ = tick_tx.send(());
}

/// What: Check and trigger summary resolution if conditions are met.
fn check_and_trigger_summary_resolution(
    app: &mut AppState,
    summary_req_tx: &mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
) {
    if app.preflight_summary_resolving {
        // Keep a queued request until the running one reports back; dropping it here left the
        // newly opened modal without a summary.
        return;
    }
    if let Some((items, action)) = app.preflight_summary_items.take() {
        tracing::debug!(
            "[Runtime] Tick: Triggering summary computation for {} items, action={:?}",
            items.len(),
            action
        );
        app.preflight_summary_resolving = true;
        let _ = summary_req_tx.send((items, action));
    }
}

/// What: Check and trigger dependency resolution if conditions are met.
fn check_and_trigger_deps_resolution(
    app: &mut AppState,
    deps_req_tx: &mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
) {
    let preflight_items_len = app
        .preflight_deps_items
        .as_ref()
        .map_or(0, |(items, _)| items.len());
    let should_log_state =
        (app.preflight_deps_items.is_some() || app.preflight_deps_resolving || app.deps_resolving)
            && (app.last_logged_preflight_deps_state
                != Some((
                    preflight_items_len,
                    app.preflight_deps_resolving,
                    app.deps_resolving,
                )));

    if should_log_state {
        tracing::info!(
            "[Runtime] check_and_trigger_deps_resolution: preflight_deps_items={}, preflight_deps_resolving={}, deps_resolving={}",
            preflight_items_len,
            app.preflight_deps_resolving,
            app.deps_resolving
        );
        app.last_logged_preflight_deps_state = Some((
            preflight_items_len,
            app.preflight_deps_resolving,
            app.deps_resolving,
        ));
    } else if app.preflight_deps_items.is_none()
        && !app.preflight_deps_resolving
        && !app.deps_resolving
    {
        // Reset snapshot once idle so future state transitions log again.
        app.last_logged_preflight_deps_state = None;
    }

    // The worker resolves requests concurrently and every answer is counted, so a queued
    // request is sent at once even while another resolution runs; holding or dropping it left
    // the open modal without an answer.
    if let Some((items, action)) = app.preflight_deps_items.take() {
        tracing::info!(
            "[Runtime] Tick: Triggering dependency resolution for {} preflight items (action={:?}, in_flight={})",
            items.len(),
            action,
            app.deps_requests_in_flight
        );
        app.preflight_deps_resolving = true;
        let sent =
            super::handlers::install::send_dependency_request(app, deps_req_tx, items, action);
        tracing::info!("[Runtime] Tick: dependency request sent: {sent}");
    }
}

/// What: Check and trigger file resolution if conditions are met.
fn check_and_trigger_files_resolution(
    app: &mut AppState,
    files_req_tx: &mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
) {
    if let Some(items) = app.preflight_files_items.take()
        && app.preflight_files_resolving
        && !app.files_resolving
    {
        // Get action from preflight modal state
        let action = if let crate::state::Modal::Preflight { action, .. } = &app.modal {
            *action
        } else {
            // Fallback to Install if modal state is unavailable
            crate::state::modal::PreflightAction::Install
        };
        tracing::debug!(
            "[Runtime] Tick: Triggering file resolution for {} preflight items with action={:?} (preflight_files_resolving={}, files_resolving={})",
            items.len(),
            action,
            app.preflight_files_resolving,
            app.files_resolving
        );
        app.files_resolving = true;
        let _ = files_req_tx.send((items, action));
    } else if app.preflight_files_items.is_some() {
        tracing::debug!(
            "[Runtime] Tick: NOT triggering files - items={}, preflight_files_resolving={}, files_resolving={}",
            app.preflight_files_items.as_ref().map_or(0, Vec::len),
            app.preflight_files_resolving,
            app.files_resolving
        );
    }
}

/// What: Check and trigger service resolution if conditions are met.
fn check_and_trigger_services_resolution(
    app: &mut AppState,
    services_req_tx: &mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
) {
    if let Some(ref items) = app.preflight_services_items
        && app.preflight_services_resolving
        && !app.services_resolving
    {
        // Get action from preflight modal state
        let action = if let crate::state::Modal::Preflight { action, .. } = &app.modal {
            *action
        } else {
            // Fallback to Install if modal state is unavailable
            crate::state::modal::PreflightAction::Install
        };
        app.services_resolving = true;
        let _ = services_req_tx.send((items.clone(), action));
    }
}

/// What: Check and trigger sandbox resolution if conditions are met.
fn check_and_trigger_sandbox_resolution(
    app: &mut AppState,
    sandbox_req_tx: &mpsc::UnboundedSender<Vec<PackageItem>>,
) {
    if let Some(items) = app.preflight_sandbox_items.take()
        && app.preflight_sandbox_resolving
        && !app.sandbox_resolving
    {
        tracing::debug!(
            "[Runtime] Tick: Triggering sandbox resolution for {} preflight items (preflight_sandbox_resolving={}, sandbox_resolving={})",
            items.len(),
            app.preflight_sandbox_resolving,
            app.sandbox_resolving
        );
        app.sandbox_resolving = true;
        let _ = sandbox_req_tx.send(items);
    } else if app.preflight_sandbox_items.is_some() {
        tracing::debug!(
            "[Runtime] Tick: NOT triggering sandbox - items={}, preflight_sandbox_resolving={}, sandbox_resolving={}",
            app.preflight_sandbox_items.as_ref().map_or(0, Vec::len),
            app.preflight_sandbox_resolving,
            app.sandbox_resolving
        );
    }
}

/// What: Handle preflight resolution requests.
///
/// Inputs:
/// - `app`: Application state
/// - `deps_req_tx`: Channel sender for dependency resolution requests
/// - `files_req_tx`: Channel sender for file resolution requests
/// - `services_req_tx`: Channel sender for service resolution requests
/// - `sandbox_req_tx`: Channel sender for sandbox resolution requests
/// - `summary_req_tx`: Channel sender for summary computation requests
///
/// Output: None
///
/// Details:
/// - Clears queues if preflight is cancelled
/// - Otherwise triggers resolution requests for each preflight stage
fn handle_preflight_resolution(
    app: &mut AppState,
    deps_req_tx: &mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    files_req_tx: &mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    services_req_tx: &mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    sandbox_req_tx: &mpsc::UnboundedSender<Vec<PackageItem>>,
    summary_req_tx: &mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
) {
    let cancelled = app
        .preflight_cancelled
        .load(std::sync::atomic::Ordering::Relaxed);
    if cancelled {
        // Clear all queues if cancelled
        app.preflight_summary_items = None;
        app.preflight_deps_items = None;
        app.preflight_files_items = None;
        app.preflight_services_items = None;
        app.preflight_sandbox_items = None;
        return;
    }

    // Check for preflight resolution requests - each stage has its own queue
    check_and_trigger_summary_resolution(app, summary_req_tx);
    check_and_trigger_deps_resolution(app, deps_req_tx);
    check_and_trigger_files_resolution(app, files_req_tx);
    check_and_trigger_services_resolution(app, services_req_tx);
    check_and_trigger_sandbox_resolution(app, sandbox_req_tx);
}

/// What: Handle PKGBUILD reload debouncing.
///
/// Inputs:
/// - `app`: Application state
/// - `pkgb_req_tx`: Channel sender for PKGBUILD requests
///
/// Output: None
///
/// Details:
/// - Checks if debounce delay has elapsed
/// - Sends reload request if still on the same package
/// - Clears pending request after processing
fn handle_pkgbuild_reload_debounce(
    app: &mut AppState,
    pkgb_req_tx: &mpsc::UnboundedSender<PackageItem>,
) {
    const PKGBUILD_DEBOUNCE_MS: u64 = 100; // Reduced from 250ms for faster preview loading
    let (Some(requested_at), Some(requested_for)) =
        (app.pkgb_reload_requested_at, &app.pkgb_reload_requested_for)
    else {
        return;
    };

    let elapsed = requested_at.elapsed();
    if elapsed.as_millis() < u128::from(PKGBUILD_DEBOUNCE_MS) {
        return;
    }

    // Check if the requested package is still the currently selected one
    if let Some(current_item) = app.results.get(app.selected)
        && current_item.name == *requested_for
    {
        // Still on the same package, actually send the request
        let _ = pkgb_req_tx.send(current_item.clone());
    }
    // Clear the pending request
    app.pkgb_reload_requested_at = None;
    app.pkgb_reload_requested_for = None;
}

/// What: Drop just-installed packages from the Install List.
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `installed`: Names of the packages the finished install covered.
///
/// Output:
/// - Removes matching entries; other queued packages stay (A.8).
///
/// Details:
/// - Name matching ignores ASCII case, like `install_list_names`.
/// - Dependency and file caches are cleared because the list changed, and the
///   selection is clamped to the remaining entries.
fn remove_installed_from_install_list(app: &mut AppState, installed: &[String]) {
    let is_installed = |name: &str| installed.iter().any(|n| n.eq_ignore_ascii_case(name));
    app.install_list.retain(|item| !is_installed(&item.name));
    app.install_list_names.retain(|name| !is_installed(name));
    app.install_dirty = true;
    let remaining = app.install_list.len();
    let selected = app
        .install_state
        .selected()
        .filter(|_| remaining > 0)
        .map(|index| index.min(remaining - 1));
    app.install_state.select(selected);
    app.install_list_deps.clear();
    app.install_list_files.clear();
    app.deps_resolving = false;
    app.files_resolving = false;
}

/// What: Handle installed cache polling logic.
///
/// Inputs:
/// - `app`: Application state
/// - `query_tx`: Channel sender for query input
///
/// Output: None
///
/// Details:
/// - Polls installed/explicit caches if within deadline
/// - Checks if pending installs/removals are complete
/// - Clears tracking when operations complete
fn handle_installed_cache_polling(
    app: &mut AppState,
    query_tx: &mpsc::UnboundedSender<QueryInput>,
) {
    let Some(deadline) = app.refresh_installed_until else {
        return;
    };

    let now = Instant::now();
    if now >= deadline {
        app.refresh_installed_until = None;
        app.next_installed_refresh_at = None;
        app.pending_install_names = None;
        return;
    }

    let should_poll = app.next_installed_refresh_at.is_none_or(|t| now >= t);
    if !should_poll {
        return;
    }

    let maybe_pending_installs = app.pending_install_names.clone();
    let maybe_pending_removes = app.pending_remove_names.clone();
    let installed_mode = app.installed_packages_mode;
    tokio::spawn(async move {
        // Refresh caches in background; ignore errors
        crate::index::refresh_installed_cache().await;
        crate::index::refresh_explicit_cache(installed_mode).await;
    });
    // Schedule next poll ~1s later
    app.next_installed_refresh_at = Some(now + Duration::from_secs(1));
    // If installed-only mode, results depend on explicit set; re-run query soon
    send_query(app, query_tx);

    // If we are tracking pending installs, check if all are installed now
    if let Some(pending) = maybe_pending_installs {
        let all_installed = pending.iter().all(|n| crate::index::is_installed(n));
        if all_installed {
            remove_installed_from_install_list(app, &pending);
            app.pending_install_names = None;
            // End polling soon to avoid extra work
            app.refresh_installed_until = Some(now + Duration::from_secs(1));
        }
    }

    // If tracking pending removals, log once all are uninstalled
    if let Some(pending_rm) = maybe_pending_removes {
        let all_removed = pending_rm.iter().all(|n| !crate::index::is_installed(n));
        if all_removed {
            if let Err(e) = crate::install::log_removed(&pending_rm) {
                let _ = e; // ignore logging errors
            }

            // Check for config directories after successful removal
            if let Ok(home) = std::env::var("HOME") {
                let mut found_configs = Vec::new();
                for pkg in &pending_rm {
                    let config_dirs = crate::install::check_config_directories(pkg, &home);
                    for dir in config_dirs {
                        found_configs.push((pkg.clone(), dir));
                    }
                }

                if !found_configs.is_empty() {
                    let mut message = String::from(
                        "Configuration directories were found in your home directory:\n\n",
                    );
                    for (pkg, dir) in &found_configs {
                        let _ = writeln!(message, "  {pkg}: {}", dir.display());
                    }
                    message.push_str("\nYou may want to manually remove these directories if they are no longer needed.");
                    app.modal = crate::state::Modal::Alert { message };
                }
            }

            app.pending_remove_names = None;
            // End polling soon to avoid extra work
            app.refresh_installed_until = Some(now + Duration::from_secs(1));
        }
    }
}

/// What: Queue a file database sync command directly in executor flow.
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `command`: Privileged command string to execute.
///
/// Output:
/// - Sets `PreflightExec` modal and enqueues a `CustomCommand` executor request.
///
/// Details:
/// - Used when auth flow does not require the in-app password modal
///   (e.g., interactive handoff or passwordless-only mode).
fn queue_file_sync_command_without_password(app: &mut AppState, command: String) {
    let header_chips = crate::state::modal::PreflightHeaderChips::default();
    app.modal = crate::state::Modal::PreflightExec {
        items: Vec::new(),
        action: crate::state::PreflightAction::Install,
        tab: crate::state::PreflightTab::Summary,
        verbose: false,
        log_lines: Vec::new(),
        abortable: false,
        header_chips,
        success: None,
    };
    app.pending_executor_request = Some(ExecutorRequest::CustomCommand {
        command,
        password: None,
        dry_run: app.dry_run,
    });
}

/// What: Show a toast when a command could not start for lack of a terminal emulator.
///
/// Inputs:
/// - `app`: Mutable application state.
///
/// Output:
/// - Sets `app.toast_message` when the notice from `crate::install::take_no_terminal_notice` is pending.
///
/// Details:
/// - Terminal spawns often run on worker threads, so the notice is passed through a flag
///   and surfaced on the next tick (A.11).
fn show_no_terminal_notice(app: &mut AppState) {
    if crate::install::take_no_terminal_notice() {
        app.toast_message = Some(crate::i18n::t(app, "app.toasts.no_terminal_found"));
        app.toast_expires_at = Some(Instant::now() + Duration::from_secs(8));
    }
}

/// What: Show a toast when a settings persistence call failed.
///
/// Inputs:
/// - `app`: Mutable application state.
///
/// Output:
/// - Sets `app.toast_message` when no competing toast occupies the slot and
///   `crate::theme::take_settings_save_error_notice` returns a pending error.
///
/// Details:
/// - Runs at the end of `handle_tick` so earlier same-tick notifications (such as
///   file-database sync completion or news timeout) cannot overwrite it before render.
/// - Retains the pending error while a non-loading toast is active so neither notice is dropped.
fn show_settings_save_error_notice(app: &mut AppState) {
    let can_display = app.toast_message.as_ref().is_none_or(|msg| {
        let loading_msg = crate::i18n::t(app, "app.news_button.loading");
        msg == &loading_msg
    });
    if !can_display {
        return;
    }
    if let Some(message) = crate::theme::take_settings_save_error_notice() {
        app.toast_message = Some(message);
        app.toast_expires_at = Some(Instant::now() + Duration::from_secs(8));
    }
}

/// What: Handle tick event (periodic updates).
///
/// Inputs:
/// - `app`: Application state
/// - `query_tx`: Channel sender for query input
/// - `details_req_tx`: Channel sender for detail requests
/// - `pkgb_req_tx`: Channel sender for PKGBUILD requests
/// - `deps_req_tx`: Channel sender for dependency resolution requests
/// - `files_req_tx`: Channel sender for file resolution requests
/// - `services_req_tx`: Channel sender for service resolution requests
/// - `sandbox_req_tx`: Channel sender for sandbox resolution requests
/// - `summary_req_tx`: Channel sender for summary computation requests
///
/// Details:
/// - Flushes caches and persists data
/// - Handles preflight resolution requests
/// - Handles PKGBUILD reload debouncing
/// - Polls installed/explicit caches if needed
/// - Handles ring prefetch, sort menu auto-close, and toast expiration
#[allow(clippy::too_many_arguments)]
// Function is 151 lines, just 1 line over the threshold. Refactoring would require
// significant restructuring of the tick handling logic which would reduce readability.
#[allow(clippy::too_many_lines)]
// Function has 205 lines - handles periodic tasks (cache flushing, faillock checks, news content timeouts, preflight resolution, executor requests) that require sequential processing
#[allow(clippy::cognitive_complexity)] // Tick processing is intentionally centralized to preserve deterministic update ordering across state transitions.
pub fn handle_tick(
    app: &mut AppState,
    query_tx: &mpsc::UnboundedSender<QueryInput>,
    details_req_tx: &mpsc::UnboundedSender<PackageItem>,
    pkgb_req_tx: &mpsc::UnboundedSender<PackageItem>,
    deps_req_tx: &mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    files_req_tx: &mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    services_req_tx: &mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    sandbox_req_tx: &mpsc::UnboundedSender<Vec<PackageItem>>,
    summary_req_tx: &mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    updates_tx: &mpsc::UnboundedSender<UpdateCheckPayload>,
    aur_vote_req_tx: &mpsc::UnboundedSender<AurVoteRequest>,
    aur_vote_state_req_tx: &mpsc::UnboundedSender<AurVoteStateRequest>,
    executor_req_tx: &mpsc::UnboundedSender<crate::install::ExecutorRequest>,
    post_summary_req_tx: &mpsc::UnboundedSender<crate::logic::summary::PostSummaryRequest>,
    news_content_req_tx: &mpsc::UnboundedSender<String>,
) {
    // Check faillock status periodically (every minute via worker, but also check here)
    // We check every tick but only update if enough time has passed
    static LAST_FAILLOCK_CHECK: std::sync::OnceLock<std::sync::Mutex<Instant>> =
        std::sync::OnceLock::new();
    maybe_save_recent(app);
    maybe_save_config_editor_recent(app);
    maybe_flush_aur_vote_state(app);
    maybe_save_news_recent(app);
    maybe_flush_cache(app);
    maybe_flush_recent(app);
    maybe_flush_config_editor_recent(app);
    maybe_flush_config_editor_bookmarks(app);
    maybe_flush_news_recent(app);
    maybe_flush_news_bookmarks(app);
    maybe_flush_news_content_cache(app);
    maybe_flush_news_read(app);
    maybe_flush_news_read_ids(app);
    maybe_flush_news_seen_versions(app);
    maybe_flush_news_seen_aur_comments(app);
    maybe_flush_announcement_read(app);
    maybe_flush_install(app);
    maybe_flush_deps_cache(app);
    maybe_flush_files_cache(app);
    maybe_flush_services_cache(app);
    maybe_flush_sandbox_cache(app);
    maybe_flush_pkgbuild_parse_cache();
    show_no_terminal_notice(app);
    let last_check = LAST_FAILLOCK_CHECK.get_or_init(|| std::sync::Mutex::new(Instant::now()));
    if let Ok(mut last_check_guard) = last_check.lock()
        && last_check_guard.elapsed().as_secs() >= 60
    {
        *last_check_guard = Instant::now();
        drop(last_check_guard);
        // Check faillock status
        let username = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
        let (is_locked, lockout_until, remaining_minutes) =
            crate::logic::faillock::get_lockout_info(&username);

        // If user was locked but is now unlocked, close any lockout alert modal
        if app.faillock_locked && !is_locked {
            // User is no longer locked - close lockout alert if it's showing
            if let crate::state::Modal::Alert { message } = &app.modal
                && (message.contains("locked") || message.contains("lockout"))
            {
                app.modal = crate::state::Modal::None;
            }
        }

        app.faillock_locked = is_locked;
        app.faillock_lockout_until = lockout_until;
        app.faillock_remaining_minutes = remaining_minutes;
    }

    // Timeout guard for news content fetches to avoid stuck "Loading content..."
    // Only check timeout if main news feed is not loading (to avoid showing timeout toast during initial load)
    if app.news_content_loading && !app.news_loading {
        if let Some(started) = app.news_content_loading_since {
            if started.elapsed() > std::time::Duration::from_secs(10) {
                let url = app
                    .news_results
                    .get(app.news_selected)
                    .and_then(|it| it.url.clone());
                tracing::warn!(
                    selected = app.news_selected,
                    url = ?url,
                    elapsed_ms = started.elapsed().as_millis(),
                    "news_content: timed out waiting for response"
                );
                app.news_content_loading = false;
                app.news_content_loading_since = None;
                app.news_content = Some("Failed to load content: timed out after 10s".to_string());
                app.toast_message = Some("News content timed out".to_string());
                app.toast_expires_at = Some(Instant::now() + std::time::Duration::from_secs(3));
            } else {
                tracing::trace!(
                    selected = app.news_selected,
                    elapsed_ms = started.elapsed().as_millis(),
                    "news_content: still loading"
                );
            }
        } else {
            // Ensure we set a start time if missing for safety
            app.news_content_loading_since = Some(Instant::now());
        }
    }

    // Refresh updates list if flag is set (manual refresh via button click)
    if app.refresh_updates {
        app.refresh_updates = false;
        app.updates_loading = true;
        crate::app::runtime::workers::updates::spawn_updates_worker(updates_tx.clone());
    }

    // Request news content if in news mode and content not cached
    crate::events::utils::maybe_request_news_content(app, news_content_req_tx);

    handle_preflight_resolution(
        app,
        deps_req_tx,
        files_req_tx,
        services_req_tx,
        sandbox_req_tx,
        summary_req_tx,
    );

    maybe_queue_aur_after_system_update_success(app);

    // Send pending AUR vote request.
    if let Some((pkgbase, action)) = app.pending_aur_vote_request.take() {
        let settings = crate::theme::settings();
        let request = AurVoteRequest {
            pkgbase,
            action,
            dry_run: app.dry_run,
            ssh_timeout_secs: settings.aur_vote_ssh_timeout_seconds,
            ssh_command: settings.aur_vote_ssh_command,
        };
        if let Err(err) = aur_vote_req_tx.send(request) {
            let action_label = match action {
                VoteAction::Vote => "vote",
                VoteAction::Unvote => "unvote",
            };
            app.modal = crate::state::Modal::Alert {
                message: format!("Failed to queue AUR {action_label} request: {err}"),
            };
        }
    }

    // Send pending AUR vote-state check request.
    if let Some(pkgbase) = app.pending_aur_vote_state_request.take() {
        let settings = crate::theme::settings();
        let request = AurVoteStateRequest {
            pkgbase: pkgbase.clone(),
            ssh_timeout_secs: settings.aur_vote_ssh_timeout_seconds,
            ssh_command: settings.aur_vote_ssh_command,
        };
        if let Err(err) = aur_vote_state_req_tx.send(request) {
            app.modal = crate::state::Modal::Alert {
                message: format!("Failed to queue AUR vote-state request for '{pkgbase}': {err}"),
            };
        }
    }

    send_pending_executor_request(app, executor_req_tx);

    // Send pending post-summary request if Loading modal is active
    if let Some(request) = app.pending_post_summary_items.take()
        && matches!(app.modal, crate::state::Modal::Loading { .. })
        && let Err(e) = post_summary_req_tx.send(request)
    {
        tracing::error!("Failed to send post-summary request: {:?}", e);
    }

    // Check file database sync result from background thread
    if let Some(sync_result_arc) = app.pending_file_sync_result.take()
        && let Ok(mut sync_result) = sync_result_arc.lock()
        && let Some(result) = sync_result.take()
    {
        match result {
            Ok(synced) => {
                // Sync succeeded
                if synced {
                    app.toast_message =
                        Some("File database sync completed successfully".to_string());
                } else {
                    app.toast_message = Some("File database is already fresh".to_string());
                }
                app.toast_expires_at =
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
            }
            Err(_e) => {
                let command = match crate::logic::privilege::active_tool() {
                    Ok(tool) => Some(crate::logic::privilege::build_privilege_command(
                        tool,
                        "pacman -Fy",
                    )),
                    Err(msg) => {
                        app.toast_message = Some(msg);
                        app.toast_expires_at =
                            Some(std::time::Instant::now() + std::time::Duration::from_secs(8));
                        None
                    }
                };
                if let Some(command) = command {
                    let settings = crate::theme::settings();
                    if crate::logic::password::should_use_interactive_auth_handoff(&settings) {
                        match crate::events::try_interactive_auth_handoff() {
                            Ok(true) => {
                                queue_file_sync_command_without_password(app, command);
                            }
                            Ok(false) => {
                                app.modal = crate::state::Modal::Alert {
                                    message: crate::i18n::t(
                                        app,
                                        "app.errors.authentication_failed",
                                    ),
                                };
                            }
                            Err(err) => {
                                app.modal = crate::state::Modal::Alert { message: err };
                            }
                        }
                    } else if crate::logic::password::should_use_passwordless_sudo(&settings) {
                        queue_file_sync_command_without_password(app, command);
                    } else {
                        // Sync failed, show password prompt
                        app.modal = crate::state::Modal::PasswordPrompt {
                            purpose: crate::state::modal::PasswordPurpose::FileSync,
                            items: Vec::new(), // No packages involved in file sync
                            input: crate::state::SecureString::default(),
                            cursor: 0,
                            error: None,
                        };
                        // Store the command to execute after password is provided
                        app.pending_custom_command = Some(command);
                        app.pending_exec_header_chips =
                            Some(crate::state::modal::PreflightHeaderChips::default());
                    }
                }
            }
        }
    }

    // Check background AUR SSH validation result and refresh OptionalDeps row if open.
    if let Some(check_result_arc) = app.pending_aur_ssh_help_check_result.take() {
        if let Ok(mut check_result) = check_result_arc.lock()
            && let Some(is_ready) = check_result.take()
        {
            app.aur_ssh_help_ready = Some(is_ready);
            if let crate::state::Modal::OptionalDeps { rows, .. } = &mut app.modal
                && let Some(row) = rows.iter_mut().find(|row| row.package == "aur-ssh-setup")
            {
                row.installed = is_ready;
                row.selectable = !is_ready;
                row.note = Some(if is_ready {
                    "Validated".to_string()
                } else {
                    "Setup".to_string()
                });
            }
            if let crate::state::Modal::StartupSetupSelector { selected, .. } = &mut app.modal
                && is_ready
            {
                selected.remove(&crate::state::modal::StartupSetupTask::SshAurSetup);
            }
        } else {
            app.pending_aur_ssh_help_check_result = Some(check_result_arc);
        }
    }

    handle_pkgbuild_reload_debounce(app, pkgb_req_tx);

    handle_installed_cache_polling(app, query_tx);

    if app.need_ring_prefetch
        && app
            .ring_resume_at
            .is_some_and(|t| std::time::Instant::now() >= t)
    {
        crate::logic::set_allowed_ring(app, 30);
        crate::logic::ring_prefetch_from_selected(app, details_req_tx);
        app.need_ring_prefetch = false;
        app.scroll_moves = 0;
        app.ring_resume_at = None;
    }

    expire_pi_scan_notices(app, Instant::now());

    // Clear expired toast, but don't clear news loading toast while news are still loading
    if let Some(deadline) = app.toast_expires_at
        && std::time::Instant::now() >= deadline
    {
        // Only prevent clearing if it's the actual news loading toast and news are still loading
        let is_news_loading_toast = app.toast_message.as_ref().is_some_and(|msg| {
            let loading_msg = crate::i18n::t(app, "app.news_button.loading");
            msg == &loading_msg
        });
        if !is_news_loading_toast || !app.news_loading {
            app.toast_message = None;
            app.toast_expires_at = None;
        }
    }

    show_settings_save_error_notice(app);
}

/// Expire transient Pi Scan notices from the central monotonic tick.
fn expire_pi_scan_notices(app: &mut AppState, now: Instant) {
    app.pi_scan.expire_notices_at(now);
}

/// What: Handle news update event.
///
/// Inputs:
/// - `app`: Application state
/// - `items`: List of news feed items
///
/// Details:
/// - Shows toast if no new news
/// - Opens news modal if there are unread items
/// - Clears `news_loading` flag only when news modal is actually shown
pub fn handle_news(app: &mut AppState, items: &[crate::state::types::NewsFeedItem]) {
    tracing::info!(
        items_count = items.len(),
        current_modal = ?app.modal,
        news_loading = app.news_loading,
        "handle_news called"
    );
    // Don't clear news_loading or toast here - the main news feed pane may still be loading.
    // The loading toast and flag will be cleared when handle_news_feed_items receives the aggregated feed.

    if items.is_empty() {
        // No news available - set ready flag to false
        tracing::info!("no news items, marking as not ready");
        app.news_ready = false;
    } else {
        // News are ready - set flag and store items for button click
        tracing::info!("news items available, marking as ready");
        app.news_ready = true;
        // Store news items for later display when button is clicked
        // Convert NewsFeedItem to NewsItem for pending_news (legacy format)
        let legacy_items: Vec<crate::state::NewsItem> = items
            .iter()
            .filter_map(|item| {
                item.url.as_ref().map(|url| crate::state::NewsItem {
                    date: item.date.clone(),
                    title: item.title.clone(),
                    url: url.clone(),
                })
            })
            .collect();
        app.pending_news = Some(legacy_items);
    }
}

/// What: Handle status update event.
///
/// Inputs:
/// - `app`: Application state
/// - `txt`: Status text (in English, will be translated)
/// - `color`: Status color
///
/// Details:
/// - Translates status text to current locale
/// - Updates Arch status text and color
pub fn handle_status(app: &mut AppState, txt: &str, color: ArchStatusColor) {
    use crate::sources::status::translate;
    app.arch_status_text = translate::translate_status_text(app, txt);
    app.arch_status_color = color;
}

/// What: Hand a queued executor request to the executor worker.
///
/// Inputs:
/// - `app`: Application state holding `pending_executor_request`.
/// - `executor_req_tx`: Channel to the executor worker.
///
/// Output:
/// - None; sets `executor_running` when the request is sent.
///
/// Details:
/// - Waits until a `PreflightExec` modal exists, shown or hidden (B.4), so output has
///   somewhere to go; a hidden one covers a follow-up step such as the AUR update.
/// - Refuses a second request while one is still running: the first one holds the pacman
///   lock, and its output would land in the new modal. The user sees an alert that names
///   Pacsea's own operation instead of "another package manager" (A.17).
/// - A request sent from a shown window starts a new operation, so the hidden window of the
///   previous one is dropped.
/// - This is the only place that opens or continues the `pacman.log` transaction window
///   (A.16); see `AppState::begin_transaction_window`. The window is captured before the
///   request is sent and abandoned again if sending fails.
pub(super) fn send_pending_executor_request(
    app: &mut AppState,
    executor_req_tx: &mpsc::UnboundedSender<crate::install::ExecutorRequest>,
) {
    dispatch_pending_executor_request(app, |request| {
        executor_req_tx.send(request).map_err(|e| format!("{e:?}"))
    });
}

/// What: Dispatch the queued executor request through `send`.
///
/// Inputs:
/// - `app`: Application state holding `pending_executor_request`.
/// - `send`: Hands the request to the executor; the production caller uses the mpsc
///   channel, tests can observe the moment of sending.
///
/// Output:
/// - None; see [`send_pending_executor_request`].
///
/// Details:
/// - Shared body of [`send_pending_executor_request`].
pub(super) fn dispatch_pending_executor_request(
    app: &mut AppState,
    send: impl FnOnce(crate::install::ExecutorRequest) -> Result<(), String>,
) {
    let exec_shown = matches!(app.modal, crate::state::Modal::PreflightExec { .. });
    if app.operation_exec_modal_mut().is_none() {
        return;
    }
    let Some(request) = app.pending_executor_request.take() else {
        return;
    };
    if app.executor_running {
        tracing::warn!("Refusing executor request: another operation is still running");
        app.modal = crate::state::Modal::Alert {
            message: crate::i18n::t(app, "app.toasts.operation_already_running"),
        };
        return;
    }
    let sync_retry_eligible = crate::install::sync_retry::is_sync_retry_candidate(&request);
    // The log offset must be recorded before the worker can start pacman, or its first
    // lines fall before the window and the delta is incomplete while looking complete.
    let previous_run_id = app.current_run_transaction_id;
    let transaction_start = request.transaction_start();
    let opens_window = matches!(
        transaction_start,
        crate::install::TransactionStart::Open { .. }
    );
    app.begin_transaction_window(transaction_start);
    match send(request) {
        Ok(()) => {
            app.executor_running = true;
            app.exit_confirm_deadline = None;
            app.executor_install_sync_retry_eligible = sync_retry_eligible;
            app.last_operation_success = None;
            if exec_shown {
                app.discard_hidden_operation_modal();
            }
        }
        Err(e) => {
            tracing::error!("Failed to send executor request: {e}");
            app.abandon_transaction_window(opens_window, previous_run_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::ExecutorRequest;

    #[test]
    /// The central monotonic tick expires transient notices but retains persistent errors.
    fn pi_scan_notice_expiry_runs_from_tick_projection() {
        let mut app = AppState::default();
        let now = Instant::now();
        app.pi_scan.notices.set_foreground_at(
            "temporary",
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
            now,
        );
        app.pi_scan.notices.set_background_at(
            "persistent",
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
            now,
        );

        expire_pi_scan_notices(&mut app, now + std::time::Duration::from_secs(7));

        assert!(app.pi_scan.notices.foreground.is_none());
        assert_eq!(
            app.pi_scan
                .notices
                .background
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("persistent")
        );
    }

    use crate::state::Modal;
    use crate::state::modal::{PreflightAction, PreflightTab};

    /// What: Build an official package item for Install List tests.
    ///
    /// Inputs:
    /// - `name`: Package name.
    ///
    /// Output:
    /// - `PackageItem` from `extra`.
    ///
    /// Details:
    /// - Only the name matters for these tests.
    fn pkg(name: &str) -> crate::state::PackageItem {
        crate::state::PackageItem {
            name: name.into(),
            version: "1".into(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }
    }

    #[test]
    /// What: Installing one package keeps the other queued packages.
    ///
    /// Inputs:
    /// - Install List `jq`, `cowsay` (selected); `cowsay` installed directly.
    ///
    /// Output:
    /// - The list holds only `jq`, its name set matches, and the selection is clamped.
    ///
    /// Details:
    /// - Regression test for A.8: the whole list was cleared and `jq` was lost.
    fn direct_install_keeps_other_queued_packages() {
        let mut app = new_app();
        app.install_list = vec![pkg("jq"), pkg("cowsay")];
        app.install_list_names = ["jq".to_string(), "cowsay".to_string()].into();
        app.install_state.select(Some(1));
        remove_installed_from_install_list(&mut app, &["Cowsay".to_string()]);
        let names: Vec<&str> = app.install_list.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["jq"]);
        assert_eq!(app.install_list_names, ["jq".to_string()].into());
        assert!(app.install_dirty);
        assert_eq!(app.install_state.selected(), Some(0));

        remove_installed_from_install_list(&mut app, &["jq".to_string()]);
        assert!(app.install_list.is_empty());
        assert_eq!(app.install_state.selected(), None);
    }

    /// What: Provide a baseline `AppState` for tick handler tests.
    ///
    /// Inputs: None
    /// Output: Fresh `AppState` with default values
    fn new_app() -> AppState {
        AppState::default()
    }

    /// Populate all persisted cache types with distinguishable nondefault metadata.
    fn seed_cache_payloads(app: &mut AppState) {
        use crate::state::modal::{
            DependencyInfo, DependencySource, DependencyStatus, PackageFileInfo, ServiceImpact,
            ServiceRestartDecision,
        };
        app.install_list = vec![pkg("cache-target")];
        app.install_list_deps = vec![DependencyInfo {
            name: "cache-dependency".into(),
            version: "2.0".into(),
            status: DependencyStatus::ToInstall,
            source: DependencySource::Aur,
            required_by: vec!["cache-target".into()],
            depends_on: Vec::new(),
            is_core: false,
            is_system: false,
        }];
        app.install_list_files = vec![PackageFileInfo {
            name: "cache-target".into(),
            files: Vec::new(),
            total_count: 7,
            new_count: 4,
            changed_count: 3,
            removed_count: 0,
            config_count: 2,
            pacnew_candidates: 1,
            pacsave_candidates: 0,
        }];
        app.install_list_services = vec![ServiceImpact {
            unit_name: "cache.service".into(),
            providers: vec!["cache-target".into()],
            is_active: true,
            needs_restart: true,
            recommended_decision: ServiceRestartDecision::Restart,
            restart_decision: ServiceRestartDecision::Restart,
        }];
        app.install_list_sandbox = vec![crate::logic::sandbox::SandboxInfo {
            package_name: "cache-target".into(),
            depends: vec![crate::logic::sandbox::DependencyDelta {
                name: "cache-dependency>=2".into(),
                is_installed: true,
                installed_version: Some("2.0".into()),
                version_satisfied: true,
            }],
            makedepends: Vec::new(),
            checkdepends: Vec::new(),
            optdepends: Vec::new(),
        }];
    }

    #[test]
    /// Verify a tick persists dirty caches and clears their flags.
    fn handle_tick_processes_cache_flushing() {
        let mut app = new_app();
        seed_cache_payloads(&mut app);
        let dir = tempfile::tempdir().expect("temporary cache directory");
        app.deps_cache_path = dir.path().join("deps.json");
        app.files_cache_path = dir.path().join("files.json");
        app.services_cache_path = dir.path().join("services.json");
        app.sandbox_cache_path = dir.path().join("sandbox.json");
        app.deps_cache_dirty = true;
        app.files_cache_dirty = true;
        app.services_cache_dirty = true;
        app.sandbox_cache_dirty = true;

        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (deps_tx, _deps_rx) = mpsc::unbounded_channel();
        let (files_tx, _files_rx) = mpsc::unbounded_channel();
        let (services_tx, _services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, _sandbox_rx) = mpsc::unbounded_channel();
        let (summary_tx, _summary_rx) = mpsc::unbounded_channel();
        let (updates_tx, _updates_rx) = mpsc::unbounded_channel();
        let (aur_vote_req_tx, _aur_vote_req_rx) = mpsc::unbounded_channel();
        let (aur_vote_state_req_tx, _aur_vote_state_req_rx) = mpsc::unbounded_channel();
        let (executor_req_tx, _executor_req_rx) = mpsc::unbounded_channel();
        let (post_summary_req_tx, _post_summary_req_rx) = mpsc::unbounded_channel();
        let (news_content_req_tx, _news_content_req_rx) = mpsc::unbounded_channel();

        handle_tick(
            &mut app,
            &query_tx,
            &details_tx,
            &pkgb_tx,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
            &summary_tx,
            &updates_tx,
            &aur_vote_req_tx,
            &aur_vote_state_req_tx,
            &executor_req_tx,
            &post_summary_req_tx,
            &news_content_req_tx,
        );
        let deps: crate::app::deps_cache::DependencyCache =
            serde_json::from_slice(&std::fs::read(&app.deps_cache_path).expect("deps cache"))
                .expect("valid deps cache");
        let files: crate::app::files_cache::FileCache =
            serde_json::from_slice(&std::fs::read(&app.files_cache_path).expect("files cache"))
                .expect("valid files cache");
        let services: crate::app::services_cache::ServiceCache = serde_json::from_slice(
            &std::fs::read(&app.services_cache_path).expect("services cache"),
        )
        .expect("valid services cache");
        let sandbox: crate::app::sandbox_cache::SandboxCache =
            serde_json::from_slice(&std::fs::read(&app.sandbox_cache_path).expect("sandbox cache"))
                .expect("valid sandbox cache");
        assert_eq!(deps.dependencies[0].name, "cache-dependency");
        assert_eq!(deps.install_list_signature, ["cache-target"]);
        assert_eq!(files.files[0].total_count, 7);
        assert_eq!(files.files[0].pacnew_candidates, 1);
        assert_eq!(services.services[0].unit_name, "cache.service");
        assert!(services.services[0].needs_restart);
        assert_eq!(
            sandbox.sandbox_info[0].depends[0].name,
            "cache-dependency>=2"
        );
        assert_eq!(
            sandbox.sandbox_info[0].depends[0]
                .installed_version
                .as_deref(),
            Some("2.0")
        );
        assert!(
            !app.deps_cache_dirty
                && !app.files_cache_dirty
                && !app.services_cache_dirty
                && !app.sandbox_cache_dirty
        );
    }

    #[test]
    /// What: Verify that `handle_tick` clears queues when cancelled.
    ///
    /// Inputs:
    /// - `AppState` with cancellation flag set
    /// - Preflight items queued
    ///
    /// Output:
    /// - Queued items are cleared
    ///
    /// Details:
    /// - Tests that cancellation properly clears pending work
    fn handle_tick_clears_queues_when_cancelled() {
        let mut app = new_app();
        app.preflight_cancelled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        app.preflight_summary_items = Some((
            vec![crate::state::PackageItem {
                name: "test".to_string(),
                version: "1.0".to_string(),
                description: String::new(),
                source: crate::state::Source::Aur,
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }],
            crate::state::modal::PreflightAction::Install,
        ));
        app.preflight_deps_items = Some((vec![], crate::state::modal::PreflightAction::Install));
        app.preflight_files_items = Some(vec![]);
        app.preflight_services_items = Some(vec![]);
        app.preflight_sandbox_items = Some(vec![]);

        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (deps_tx, _deps_rx) = mpsc::unbounded_channel::<(
            Vec<crate::state::PackageItem>,
            crate::state::modal::PreflightAction,
        )>();
        let (files_tx, _files_rx) = mpsc::unbounded_channel();
        let (services_tx, _services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, _sandbox_rx) = mpsc::unbounded_channel();
        let (summary_tx, _summary_rx) = mpsc::unbounded_channel();
        let (updates_tx, _updates_rx) = mpsc::unbounded_channel();
        let (aur_vote_req_tx, _aur_vote_req_rx) = mpsc::unbounded_channel();
        let (aur_vote_state_req_tx, _aur_vote_state_req_rx) = mpsc::unbounded_channel();
        let (executor_req_tx, _executor_req_rx) = mpsc::unbounded_channel();
        let (post_summary_req_tx, _post_summary_req_rx) = mpsc::unbounded_channel();
        let (news_content_req_tx, _news_content_req_rx) = mpsc::unbounded_channel();

        handle_tick(
            &mut app,
            &query_tx,
            &details_tx,
            &pkgb_tx,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
            &summary_tx,
            &updates_tx,
            &aur_vote_req_tx,
            &aur_vote_state_req_tx,
            &executor_req_tx,
            &post_summary_req_tx,
            &news_content_req_tx,
        );

        // Queues should be cleared
        assert!(app.preflight_summary_items.is_none());
        assert!(app.preflight_deps_items.is_none());
        assert!(app.preflight_files_items.is_none());
        assert!(app.preflight_services_items.is_none());
        assert!(app.preflight_sandbox_items.is_none());
    }

    #[test]
    /// What: Verify AUR update is queued after system update success when pacman + AUR were selected.
    ///
    /// Inputs:
    /// - `AppState` with `PreflightExec` (success, empty items), `pending_aur_update_command`,
    ///   and `pending_executor_password` set; tick handler called.
    ///
    /// Output:
    /// - `pending_executor_request` is `Some(Update { commands: [aur_cmd], ... })`,
    ///   `pending_aur_update_command` is `None`, modal log contains "Running AUR update...".
    ///
    /// Details:
    /// - Ensures "Update system" with all selections (including AUR) runs AUR after pacman succeeds.
    fn handle_tick_queues_aur_after_system_update_success() {
        let mut app = new_app();
        let aur_cmd = "paru -Sua --noconfirm".to_string();
        app.modal = Modal::PreflightExec {
            items: vec![],
            action: PreflightAction::Install,
            tab: PreflightTab::Summary,
            verbose: false,
            log_lines: vec!["Done.".to_string()],
            abortable: false,
            header_chips: crate::state::modal::PreflightHeaderChips::default(),
            success: Some(true),
        };
        app.pending_aur_update_command = Some(aur_cmd.clone());
        app.pending_executor_password = Some(crate::state::SecureString::from("pass"));

        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (deps_tx, _deps_rx) = mpsc::unbounded_channel();
        let (files_tx, _files_rx) = mpsc::unbounded_channel();
        let (services_tx, _services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, _sandbox_rx) = mpsc::unbounded_channel();
        let (summary_tx, _summary_rx) = mpsc::unbounded_channel();
        let (updates_tx, _updates_rx) = mpsc::unbounded_channel();
        let (aur_vote_req_tx, _aur_vote_req_rx) = mpsc::unbounded_channel();
        let (aur_vote_state_req_tx, _aur_vote_state_req_rx) = mpsc::unbounded_channel();
        let (executor_req_tx, mut executor_req_rx) = mpsc::unbounded_channel();
        let (post_summary_tx, _post_summary_rx) = mpsc::unbounded_channel();
        let (news_content_tx, _news_content_rx) = mpsc::unbounded_channel();

        handle_tick(
            &mut app,
            &query_tx,
            &details_tx,
            &pkgb_tx,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
            &summary_tx,
            &updates_tx,
            &aur_vote_req_tx,
            &aur_vote_state_req_tx,
            &executor_req_tx,
            &post_summary_tx,
            &news_content_tx,
        );

        assert!(
            app.pending_aur_update_command.is_none(),
            "pending_aur_update_command should be taken when AUR is queued"
        );
        let request = executor_req_rx
            .try_recv()
            .expect("executor should receive Update request with AUR command");
        match &request {
            ExecutorRequest::Update {
                commands, password, ..
            } => {
                assert_eq!(commands.len(), 1);
                assert_eq!(commands[0], aur_cmd);
                assert_eq!(password.as_deref(), Some("pass"));
            }
            _ => panic!("expected ExecutorRequest::Update, got {request:?}"),
        }
        if let Modal::PreflightExec {
            log_lines, success, ..
        } = &app.modal
        {
            assert!(
                log_lines.iter().any(|l| l == "Running AUR update..."),
                "modal log should contain 'Running AUR update...'"
            );
            assert!(success.is_none(), "success should be cleared for AUR run");
        } else {
            panic!("modal should still be PreflightExec");
        }
    }

    #[test]
    /// What: Verify that `handle_tick` processes `PKGBUILD` reload debouncing.
    ///
    /// Inputs:
    /// - `AppState` with pending `PKGBUILD` reload request
    /// - Time elapsed beyond debounce threshold
    ///
    /// Output:
    /// - `PKGBUILD` request is sent if still on same package
    ///
    /// Details:
    /// - Tests that debouncing works correctly
    fn handle_tick_processes_pkgbuild_debounce() {
        let mut app = new_app();
        app.pkgb_reload_requested_at = Some(
            Instant::now()
                .checked_sub(Duration::from_millis(300))
                .unwrap_or_else(Instant::now),
        );
        app.pkgb_reload_requested_for = Some("test-package".to_string());
        app.results = vec![crate::state::PackageItem {
            name: "test-package".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            source: crate::state::Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }];
        app.selected = 0;

        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (pkgb_tx, mut pkgb_rx) = mpsc::unbounded_channel();
        let (deps_tx, _deps_rx) = mpsc::unbounded_channel();
        let (files_tx, _files_rx) = mpsc::unbounded_channel();
        let (services_tx, _services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, _sandbox_rx) = mpsc::unbounded_channel();
        let (summary_tx, _summary_rx) = mpsc::unbounded_channel();
        let (updates_tx, _updates_rx) = mpsc::unbounded_channel();
        let (aur_vote_req_tx, _aur_vote_req_rx) = mpsc::unbounded_channel();
        let (aur_vote_state_req_tx, _aur_vote_state_req_rx) = mpsc::unbounded_channel();
        let (executor_req_tx, _executor_req_rx) = mpsc::unbounded_channel();
        let (post_summary_req_tx, _post_summary_req_rx) = mpsc::unbounded_channel();
        let (news_content_req_tx, _news_content_req_rx) = mpsc::unbounded_channel();

        handle_tick(
            &mut app,
            &query_tx,
            &details_tx,
            &pkgb_tx,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
            &summary_tx,
            &updates_tx,
            &aur_vote_req_tx,
            &aur_vote_state_req_tx,
            &executor_req_tx,
            &post_summary_req_tx,
            &news_content_req_tx,
        );

        // Request should be sent
        assert!(pkgb_rx.try_recv().is_ok());
        // Pending request should be cleared
        assert!(app.pkgb_reload_requested_at.is_none());
        assert!(app.pkgb_reload_requested_for.is_none());
    }

    #[test]
    /// What: Verify that `handle_tick` dispatches pending AUR vote-state requests.
    ///
    /// Inputs:
    /// - `AppState` with `pending_aur_vote_state_request` set.
    ///
    /// Output:
    /// - Vote-state request is sent to worker channel and pending request is cleared.
    ///
    /// Details:
    /// - Ensures tick-based runtime dispatch for live vote-state checks.
    fn handle_tick_dispatches_pending_aur_vote_state_request() {
        let mut app = new_app();
        app.pending_aur_vote_state_request = Some("pacsea-bin".to_string());

        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (deps_tx, _deps_rx) = mpsc::unbounded_channel();
        let (files_tx, _files_rx) = mpsc::unbounded_channel();
        let (services_tx, _services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, _sandbox_rx) = mpsc::unbounded_channel();
        let (summary_tx, _summary_rx) = mpsc::unbounded_channel();
        let (updates_tx, _updates_rx) = mpsc::unbounded_channel();
        let (aur_vote_req_tx, _aur_vote_req_rx) = mpsc::unbounded_channel();
        let (aur_vote_state_req_tx, mut aur_vote_state_req_rx) = mpsc::unbounded_channel();
        let (executor_req_tx, _executor_req_rx) = mpsc::unbounded_channel();
        let (post_summary_req_tx, _post_summary_req_rx) = mpsc::unbounded_channel();
        let (news_content_req_tx, _news_content_req_rx) = mpsc::unbounded_channel();

        handle_tick(
            &mut app,
            &query_tx,
            &details_tx,
            &pkgb_tx,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
            &summary_tx,
            &updates_tx,
            &aur_vote_req_tx,
            &aur_vote_state_req_tx,
            &executor_req_tx,
            &post_summary_req_tx,
            &news_content_req_tx,
        );

        assert!(app.pending_aur_vote_state_request.is_none());
        let request = aur_vote_state_req_rx
            .try_recv()
            .expect("vote-state request should be sent");
        assert_eq!(request.pkgbase, "pacsea-bin");
    }

    #[test]
    /// What: Verify that `handle_news` shows toast when no new news.
    ///
    /// Inputs:
    /// - `AppState`
    /// - Empty news list
    ///
    /// Output:
    /// - Toast message is set
    /// - Toast expiration is set
    ///
    /// Details:
    /// - Tests that empty news list shows appropriate message
    fn handle_news_shows_toast_when_empty() {
        let mut app = new_app();
        let news: Vec<crate::state::types::NewsFeedItem> = vec![];

        handle_news(&mut app, &news);

        // News should not be ready
        assert!(!app.news_ready);
        // Toast should be cleared
        assert!(app.toast_message.is_none());
        assert!(app.toast_expires_at.is_none());
    }

    #[test]
    /// What: Verify that `handle_news` sets `news_ready` and stores news for button click.
    ///
    /// Inputs:
    /// - `AppState`
    /// - Non-empty news list
    ///
    /// Output:
    /// - `news_ready` is true
    /// - `pending_news` is set with news items
    /// - Modal is NOT automatically opened (waiting for button click)
    ///
    /// Details:
    /// - Tests that news are marked as ready and stored for later display
    fn handle_news_opens_modal_when_available() {
        let mut app = new_app();
        let news = vec![crate::state::types::NewsFeedItem {
            id: "https://example.com/news".to_string(),
            date: String::new(),
            title: "Test News".to_string(),
            summary: None,
            url: Some("https://example.com/news".to_string()),
            source: crate::state::types::NewsFeedSource::ArchNews,
            severity: None,
            packages: Vec::new(),
        }];

        handle_news(&mut app, &news);

        // News should be ready
        assert!(app.news_ready);
        // Pending news should be set
        assert!(app.pending_news.is_some());
        if let Some(pending) = &app.pending_news {
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].title, "Test News");
        }
        // Modal should NOT be automatically opened (waiting for button click)
        assert!(matches!(app.modal, crate::state::Modal::None));
    }

    #[test]
    /// What: Verify file-sync auth failure uses interactive handoff path when configured.
    ///
    /// Inputs:
    /// - `AppState` containing a failed `pending_file_sync_result`.
    /// - Integration test env with `PACSEA_TEST_AUTH_MODE=interactive`,
    ///   `PACSEA_TEST_PRIVILEGE_AVAILABLE=sudo`, and `PACSEA_TEST_HEADLESS=1`.
    ///
    /// Output:
    /// - Sets `PreflightExec` modal.
    /// - Queues `ExecutorRequest::CustomCommand` with `password: None`.
    ///
    /// Details:
    /// - Regression test for file sync: interactive mode must not force `PasswordPrompt`.
    fn handle_tick_file_sync_failure_interactive_queues_passwordless_custom_command() {
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_AUTH_MODE", "interactive");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "sudo");
            std::env::set_var("PACSEA_TEST_HEADLESS", "1");
        }

        let mut app = new_app();
        app.dry_run = true;
        app.pending_file_sync_result = Some(std::sync::Arc::new(std::sync::Mutex::new(Some(Err(
            "permission denied".to_string(),
        )))));

        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (deps_tx, _deps_rx) = mpsc::unbounded_channel();
        let (files_tx, _files_rx) = mpsc::unbounded_channel();
        let (services_tx, _services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, _sandbox_rx) = mpsc::unbounded_channel();
        let (summary_tx, _summary_rx) = mpsc::unbounded_channel();
        let (updates_tx, _updates_rx) = mpsc::unbounded_channel();
        let (aur_vote_req_tx, _aur_vote_req_rx) = mpsc::unbounded_channel();
        let (aur_vote_state_req_tx, _aur_vote_state_req_rx) = mpsc::unbounded_channel();
        let (executor_req_tx, _executor_req_rx) = mpsc::unbounded_channel();
        let (post_summary_req_tx, _post_summary_req_rx) = mpsc::unbounded_channel();
        let (news_content_req_tx, _news_content_req_rx) = mpsc::unbounded_channel();

        handle_tick(
            &mut app,
            &query_tx,
            &details_tx,
            &pkgb_tx,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
            &summary_tx,
            &updates_tx,
            &aur_vote_req_tx,
            &aur_vote_state_req_tx,
            &executor_req_tx,
            &post_summary_req_tx,
            &news_content_req_tx,
        );

        assert!(
            matches!(app.modal, Modal::PreflightExec { .. }),
            "Interactive mode should queue direct execution for file sync failures"
        );
        match &app.pending_executor_request {
            Some(ExecutorRequest::CustomCommand {
                command, password, ..
            }) => {
                assert!(command.contains("pacman -Fy"));
                assert!(
                    password.is_none(),
                    "Interactive file sync command must not carry a password"
                );
            }
            other => {
                panic!("Expected CustomCommand executor request, got {other:?}");
            }
        }

        unsafe {
            std::env::remove_var("PACSEA_TEST_HEADLESS");
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_TEST_AUTH_MODE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
    }

    #[test]
    /// What: Verify file-sync auth failure bypasses in-app prompt for doas in prompt mode.
    ///
    /// Inputs:
    /// - `AppState` containing a failed `pending_file_sync_result`.
    /// - Integration test env with `PACSEA_TEST_AUTH_MODE=prompt`,
    ///   `PACSEA_TEST_PRIVILEGE_AVAILABLE=doas`, and `PACSEA_TEST_HEADLESS=1`.
    ///
    /// Output:
    /// - Sets `PreflightExec` modal.
    /// - Queues `ExecutorRequest::CustomCommand` with `password: None`.
    ///
    /// Details:
    /// - Regression test: doas cannot validate stdin passwords, so prompt mode must not
    ///   route through `PasswordPrompt`.
    fn handle_tick_file_sync_failure_prompt_doas_queues_tool_managed_auth_command() {
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_AUTH_MODE", "prompt");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "doas");
            std::env::set_var("PACSEA_TEST_HEADLESS", "1");
        }

        let mut app = new_app();
        app.dry_run = true;
        app.pending_file_sync_result = Some(std::sync::Arc::new(std::sync::Mutex::new(Some(Err(
            "permission denied".to_string(),
        )))));

        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (deps_tx, _deps_rx) = mpsc::unbounded_channel();
        let (files_tx, _files_rx) = mpsc::unbounded_channel();
        let (services_tx, _services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, _sandbox_rx) = mpsc::unbounded_channel();
        let (summary_tx, _summary_rx) = mpsc::unbounded_channel();
        let (updates_tx, _updates_rx) = mpsc::unbounded_channel();
        let (aur_vote_req_tx, _aur_vote_req_rx) = mpsc::unbounded_channel();
        let (aur_vote_state_req_tx, _aur_vote_state_req_rx) = mpsc::unbounded_channel();
        let (executor_req_tx, _executor_req_rx) = mpsc::unbounded_channel();
        let (post_summary_req_tx, _post_summary_req_rx) = mpsc::unbounded_channel();
        let (news_content_req_tx, _news_content_req_rx) = mpsc::unbounded_channel();

        handle_tick(
            &mut app,
            &query_tx,
            &details_tx,
            &pkgb_tx,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
            &summary_tx,
            &updates_tx,
            &aur_vote_req_tx,
            &aur_vote_state_req_tx,
            &executor_req_tx,
            &post_summary_req_tx,
            &news_content_req_tx,
        );

        assert!(
            matches!(app.modal, Modal::PreflightExec { .. }),
            "Prompt mode with doas should not open PasswordPrompt"
        );
        match &app.pending_executor_request {
            Some(ExecutorRequest::CustomCommand {
                command, password, ..
            }) => {
                assert!(command.contains("doas pacman -Fy"));
                assert!(
                    password.is_none(),
                    "doas file sync command must not carry a password"
                );
            }
            other => {
                panic!("Expected CustomCommand executor request, got {other:?}");
            }
        }

        unsafe {
            std::env::remove_var("PACSEA_TEST_HEADLESS");
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_TEST_AUTH_MODE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
    }

    #[test]
    /// What: Verify that `handle_status` updates status text and color.
    ///
    /// Inputs:
    /// - `AppState`
    /// - Status text and color
    ///
    /// Output:
    /// - Status text is updated
    /// - Status color is updated
    ///
    /// Details:
    /// - Tests that status updates are properly applied
    fn handle_status_updates_text_and_color() {
        let mut app = new_app();
        let txt = "System is up to date".to_string();
        let color = ArchStatusColor::Operational;

        handle_status(&mut app, &txt, color);

        assert_eq!(app.arch_status_text, txt);
        assert_eq!(app.arch_status_color, color);
    }

    #[test]
    /// What: Verify that `handle_pkgbuild_result` updates text when focused.
    ///
    /// Inputs:
    /// - `AppState` with `details_focus` set
    /// - `PKGBUILD` text
    ///
    /// Output:
    /// - `PKGBUILD` text is updated
    /// - Pending reload request is cleared
    ///
    /// Details:
    /// - Tests that PKGBUILD results are properly handled
    fn handle_pkgbuild_result_updates_when_focused() {
        let mut app = new_app();
        app.details_focus = Some("test-package".to_string());
        app.pkgb_reload_requested_at = Some(Instant::now());
        app.pkgb_reload_requested_for = Some("test-package".to_string());

        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        handle_pkgbuild_result(
            &mut app,
            "test-package".to_string(),
            "pkgbuild content".to_string(),
            &tick_tx,
        );

        // PKGBUILD text should be updated
        assert_eq!(app.pkgb_text, Some("pkgbuild content".to_string()));
        assert_eq!(app.pkgb_package_name, Some("test-package".to_string()));
        // Pending request should be cleared
        assert!(app.pkgb_reload_requested_at.is_none());
        assert!(app.pkgb_reload_requested_for.is_none());
    }

    #[test]
    /// What: Verify PKGBUILD check results are ignored when the user selected another package.
    ///
    /// Inputs:
    /// - `AppState` with results list and selection pointing at `other`, plus prior idle check state.
    /// - A `PkgbuildCheckResponse` whose `package_name` is `stale-pkg`.
    ///
    /// Output:
    /// - Check state stays idle and findings stay empty.
    ///
    /// Details:
    /// - Prevents a late worker completion from repopulating the panel after navigation.
    fn handle_pkgbuild_check_result_ignores_wrong_package() {
        let mut app = new_app();
        app.results = vec![crate::state::PackageItem {
            name: "other".to_string(),
            version: "1".to_string(),
            description: String::new(),
            source: crate::state::Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }];
        app.selected = 0;
        app.details_focus = Some("other".to_string());

        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        handle_pkgbuild_check_result(
            &mut app,
            crate::state::PkgbuildCheckResponse {
                package_name: "stale-pkg".to_string(),
                findings: vec![crate::state::app_state::PkgbuildCheckFinding {
                    tool: crate::state::app_state::PkgbuildCheckTool::Shellcheck,
                    severity: crate::state::app_state::PkgbuildCheckSeverity::Warning,
                    line: Some(2),
                    message: "should not apply".to_string(),
                }],
                raw_results: vec![],
                missing_tools: vec![],
                last_error: None,
            },
            &tick_tx,
        );

        assert_eq!(app.pkgb_check_status, PkgbuildCheckStatus::Idle);
        assert_eq!(
            app.pkgb_check_findings,
            [] as [crate::state::app_state::PkgbuildCheckFinding; 0]
        );
    }

    #[test]
    /// What: Missing checker hints stay out of `pkgb_check_findings` so the pane lists them once.
    ///
    /// Inputs:
    /// - `AppState` with selection matching the response package, empty findings and raw output, and
    ///   non-empty `missing_tools`.
    ///
    /// Output:
    /// - `pkgb_check_findings` remains empty; `pkgb_check_missing_tools` holds the worker strings.
    ///
    /// Details:
    /// - Avoids duplicating `[missing]` lines under the `ShellCheck` findings list with the wrong tool tag.
    fn handle_pkgbuild_check_result_keeps_missing_tools_out_of_findings() {
        let mut app = new_app();
        app.results = vec![crate::state::PackageItem {
            name: "demo".to_string(),
            version: "1".to_string(),
            description: String::new(),
            source: crate::state::Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }];
        app.selected = 0;
        app.details_focus = Some("demo".to_string());

        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let missing = "shellcheck missing: install package `shellcheck`".to_string();
        handle_pkgbuild_check_result(
            &mut app,
            crate::state::PkgbuildCheckResponse {
                package_name: "demo".to_string(),
                findings: vec![],
                raw_results: vec![],
                missing_tools: vec![missing.clone()],
                last_error: None,
            },
            &tick_tx,
        );

        assert_eq!(app.pkgb_check_status, PkgbuildCheckStatus::Complete);
        assert_eq!(
            app.pkgb_check_findings,
            [] as [crate::state::app_state::PkgbuildCheckFinding; 0]
        );
        assert_eq!(app.pkgb_check_missing_tools, vec![missing]);
    }

    #[test]
    /// What: Verify that `handle_summary_result` updates modal when not cancelled.
    ///
    /// Inputs:
    /// - `AppState` with preflight modal open
    /// - Summary outcome
    /// - Cancellation flag not set
    ///
    /// Output:
    /// - Summary is updated in modal
    /// - Flags are reset
    ///
    /// Details:
    /// - Tests that summary results are properly processed
    fn handle_summary_result_updates_modal() {
        let mut app = new_app();
        app.modal = crate::state::Modal::Preflight {
            items: vec![],
            action: crate::state::modal::PreflightAction::Install,
            tab: crate::state::modal::PreflightTab::Summary,
            summary: None,
            summary_scroll: 0,
            header_chips: crate::state::modal::PreflightHeaderChips {
                package_count: 0,
                download_bytes: 0,
                install_delta_bytes: 0,
                aur_count: 0,
                risk_score: 0,
                risk_level: crate::state::modal::RiskLevel::Low,
            },
            dependency_info: vec![],
            dep_selected: 0,
            dep_tree_expanded: std::collections::HashSet::new(),
            deps_error: None,
            file_info: vec![],
            file_selected: 0,
            file_tree_expanded: std::collections::HashSet::new(),
            files_error: None,
            service_info: vec![],
            service_selected: 0,
            services_loaded: false,
            services_error: None,
            sandbox_info: vec![],
            sandbox_selected: 0,
            sandbox_tree_expanded: std::collections::HashSet::new(),
            sandbox_loaded: false,
            sandbox_error: None,
            selected_optdepends: std::collections::HashMap::new(),
            cascade_mode: crate::state::modal::CascadeMode::Basic,
            cached_reverse_deps_report: None,
        };
        app.preflight_summary_resolving = true;
        app.preflight_cancelled
            .store(false, std::sync::atomic::Ordering::Relaxed);

        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();

        let summary_outcome = crate::logic::preflight::PreflightSummaryOutcome {
            summary: crate::state::modal::PreflightSummaryData {
                packages: vec![],
                package_count: 1,
                aur_count: 0,
                download_bytes: 1000,
                install_delta_bytes: 500,
                risk_score: 10,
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
            },
            header: crate::state::modal::PreflightHeaderChips {
                package_count: 1,
                download_bytes: 1000,
                install_delta_bytes: 500,
                aur_count: 0,
                risk_score: 10,
                risk_level: crate::state::modal::RiskLevel::Low,
            },
            reverse_deps_report: None,
            targets: vec![],
            action: crate::state::modal::PreflightAction::Install,
        };

        handle_summary_result(&mut app, summary_outcome, &tick_tx);

        // Summary should be updated
        if let crate::state::Modal::Preflight { summary, .. } = &app.modal {
            assert!(summary.is_some());
            assert_eq!(
                summary
                    .as_ref()
                    .expect("summary should be Some after is_some() check")
                    .package_count,
                1
            );
        } else {
            panic!("Expected Preflight modal");
        }
        // Flags should be reset
        assert!(!app.preflight_summary_resolving);
        assert!(app.preflight_summary_items.is_none());
    }

    /// What: Build an `AppState` with a removal preflight modal for `foo` and en-US texts.
    ///
    /// Inputs:
    /// - `tab`: Initially active preflight tab.
    ///
    /// Output:
    /// - `AppState` with the shipped en-US translations and an idle removal modal.
    ///
    /// Details:
    /// - Shared by the wave 11 reverse-dependency failure tests.
    fn removal_preflight_app(tab: PreflightTab) -> AppState {
        let mut app = new_app();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        let translations =
            crate::i18n::load_locale_file("en-US", &dir).expect("shipped en-US locale loads");
        app.translations.clone_from(&translations);
        app.translations_fallback = translations;
        app.modal = crate::state::modal::preflight_modal_for_tests(
            vec![PackageItem {
                name: "foo".to_string(),
                version: "1.0-1".to_string(),
                description: String::new(),
                source: crate::state::Source::Official {
                    repo: "extra".to_string(),
                    arch: "x86_64".to_string(),
                },
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }],
            PreflightAction::Remove,
            tab,
        );
        app.preflight_cancelled
            .store(false, std::sync::atomic::Ordering::Relaxed);
        app
    }

    /// What: Build a removal summary outcome carrying a reverse-dependency report.
    ///
    /// Inputs:
    /// - `error`: Reverse analysis error, or `None` for a successful empty analysis.
    ///
    /// Output:
    /// - Summary outcome with zero dependents.
    ///
    /// Details:
    /// - Mirrors what `compute_preflight_summary` returns for a removal.
    fn removal_outcome(error: Option<&str>) -> crate::logic::preflight::PreflightSummaryOutcome {
        crate::logic::preflight::PreflightSummaryOutcome {
            summary: crate::state::modal::PreflightSummaryData {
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
            },
            header: crate::state::modal::PreflightHeaderChips::default(),
            reverse_deps_report: Some(crate::logic::deps::ReverseDependencyReport {
                dependencies: vec![],
                summaries: vec![],
                error: error.map(ToString::to_string),
            }),
            targets: vec!["foo".to_string()],
            action: crate::state::modal::PreflightAction::Remove,
        }
    }

    /// What: Send one key press through the real event dispatcher.
    ///
    /// Inputs:
    /// - `app`: Application state.
    /// - `code`: Key code, pressed without modifiers.
    ///
    /// Output: None.
    ///
    /// Details:
    /// - Uses throwaway channels; preflight keys do not use them.
    fn press(app: &mut AppState, code: crossterm::event::KeyCode) {
        press_with(app, code, crossterm::event::KeyModifiers::NONE);
    }

    /// What: Send one key press with modifiers through the real event dispatcher.
    ///
    /// Inputs:
    /// - `app`: Application state.
    /// - `code`: Key code.
    /// - `modifiers`: Modifier keys held during the press.
    ///
    /// Output: None.
    ///
    /// Details:
    /// - Uses throwaway channels; preflight keys do not use them.
    fn press_with(
        app: &mut AppState,
        code: crossterm::event::KeyCode,
        modifiers: crossterm::event::KeyModifiers,
    ) {
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<QueryInput>();
        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (preview_tx, _preview_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let (check_tx, _check_rx) = mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();
        let event = crossterm::event::Event::Key(crossterm::event::KeyEvent::new(code, modifiers));
        crate::events::handle_event(
            &event,
            app,
            &query_tx,
            &details_tx,
            &preview_tx,
            &add_tx,
            &pkgb_tx,
            &comments_tx,
            &check_tx,
        );
    }

    /// What: Render the full UI into a test backend and return the screen text.
    ///
    /// Inputs:
    /// - `app`: Application state with the preflight modal open.
    ///
    /// Output:
    /// - Screen rows joined with newlines.
    ///
    /// Details:
    /// - Wide enough that the dependents line is not truncated before its first words.
    fn render_screen(app: &mut AppState) -> String {
        use ratatui::{Terminal, backend::TestBackend};
        let mut term = Terminal::new(TestBackend::new(200, 60)).expect("test terminal");
        term.draw(|f| crate::ui::ui(f, app))
            .expect("draw test frame");
        let buffer = term.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// What: Read the open preflight modal's tab and `deps_error`.
    ///
    /// Inputs:
    /// - `app`: Application state.
    ///
    /// Output:
    /// - `(tab, deps_error)`.
    ///
    /// Details:
    /// - Panics when the preflight modal is not open.
    fn preflight_tab_and_error(app: &AppState) -> (PreflightTab, Option<String>) {
        let Modal::Preflight {
            tab, deps_error, ..
        } = &app.modal
        else {
            panic!("preflight modal should be open");
        };
        (*tab, deps_error.clone())
    }

    #[test]
    /// What: A summary-computed reverse-dependency failure reaches the modal and the Deps tab.
    ///
    /// Inputs:
    /// - Removal modal on Summary; summary result with `error: Some("x")`; then a Right key
    ///   press to the Deps tab and one tick dispatch. Control: a successful empty report.
    ///
    /// Output:
    /// - `deps_error == Some("x")`, the summary shows the "could not determine" text, the Deps
    ///   switch keeps the error and queues no worker request. The control shows "no dependents".
    ///
    /// Details:
    /// - On the normal path only the summary worker runs reverse analysis (W11-R1-1).
    fn summary_failure_reaches_modal_and_deps_tab() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let (deps_req_tx, mut deps_req_rx) = mpsc::unbounded_channel();

        let mut app = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(&mut app, removal_outcome(Some("x")), &tick_tx);
        assert_eq!(
            preflight_tab_and_error(&app),
            (PreflightTab::Summary, Some("x".to_string()))
        );
        let screen = render_screen(&mut app);
        assert!(screen.contains("Could not determine which"), "{screen}");
        assert!(!screen.contains("No installed packages depend"), "{screen}");

        press(&mut app, crossterm::event::KeyCode::Right);
        assert_eq!(
            preflight_tab_and_error(&app),
            (PreflightTab::Deps, Some("x".to_string()))
        );
        assert!(app.preflight_deps_items.is_none());
        check_and_trigger_deps_resolution(&mut app, &deps_req_tx);
        assert!(deps_req_rx.try_recv().is_err());

        let mut control = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(&mut control, removal_outcome(None), &tick_tx);
        assert_eq!(
            preflight_tab_and_error(&control),
            (PreflightTab::Summary, None)
        );
        let control_screen = render_screen(&mut control);
        assert!(
            control_screen.contains("No installed packages depend"),
            "{control_screen}"
        );
    }

    #[test]
    /// What: `r` on the Deps tab retries reverse analysis for a removal.
    ///
    /// Inputs:
    /// - Idle removal modal on Deps with `deps_error: Some("x")`; `r` pressed; real tick dispatch;
    ///   then a successful worker response.
    ///
    /// Output:
    /// - Exactly one `(items, Remove)` request; `deps_error` stays `Some("x")` until the response
    ///   arrives and then clears.
    ///
    /// Details:
    /// - The Deps error view tells the user to press `r` (W11-R1-6, W11-R2-1).
    fn r_key_retries_removal_analysis() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let (deps_req_tx, mut deps_req_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Deps);
        if let Modal::Preflight { deps_error, .. } = &mut app.modal {
            *deps_error = Some("x".to_string());
        }

        press(&mut app, crossterm::event::KeyCode::Char('r'));
        check_and_trigger_deps_resolution(&mut app, &deps_req_tx);

        let (items, action) = deps_req_rx
            .try_recv()
            .expect("r must queue one reverse analysis request");
        assert_eq!(
            items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
            ["foo"]
        );
        assert_eq!(action, PreflightAction::Remove);
        assert!(deps_req_rx.try_recv().is_err());
        assert_eq!(preflight_tab_and_error(&app).1, Some("x".to_string()));

        super::super::handlers::handle_dependency_result(
            &mut app,
            &removal_result(Vec::new(), None),
            &tick_tx,
        );
        assert_eq!(preflight_tab_and_error(&app).1, None);
    }

    /// What: Build an installed reverse-dependency row that requires `foo`.
    ///
    /// Inputs:
    /// - `name`: Dependent package name.
    ///
    /// Output:
    /// - `DependencyInfo` row as the reverse analysis reports it for the removal of `foo`.
    ///
    /// Details:
    /// - Shared by the wave 11 round-1 fix tests.
    fn dependent_row(name: &str) -> crate::state::modal::DependencyInfo {
        crate::state::modal::DependencyInfo {
            name: name.to_string(),
            version: "1.0-1".to_string(),
            status: crate::state::modal::DependencyStatus::Installed {
                version: "1.0-1".to_string(),
            },
            source: crate::state::modal::DependencySource::Official {
                repo: "extra".to_string(),
            },
            required_by: vec!["foo".to_string()],
            depends_on: Vec::new(),
            is_core: false,
            is_system: false,
        }
    }

    /// What: Build a dependency worker result for a removal of `foo`.
    ///
    /// Inputs:
    /// - `dependencies`: Reverse-dependency rows.
    /// - `error`: Analysis error, or `None` on success.
    ///
    /// Output:
    /// - Result carrying the `Remove` action and the `foo` target.
    ///
    /// Details:
    /// - Matches the modal built by `removal_preflight_app`.
    fn removal_result(
        dependencies: Vec<crate::state::modal::DependencyInfo>,
        error: Option<&str>,
    ) -> crate::state::modal::DependencyResolutionResult {
        crate::state::modal::DependencyResolutionResult {
            action: PreflightAction::Remove,
            targets: vec!["foo".to_string()],
            dependencies,
            error: error.map(ToString::to_string),
        }
    }

    /// What: Build a removal summary outcome with explicit rows and risk reasons.
    ///
    /// Inputs:
    /// - `dependencies`: Reverse-dependency rows of the report.
    /// - `error`: Reverse analysis error, or `None` on success.
    /// - `reasons`: Risk reasons as `(text, points)` the summary worker computed.
    ///
    /// Output:
    /// - Outcome for target `foo` whose summary and header scores equal the sum of `points`.
    ///
    /// Details:
    /// - Reasons are copied into `summary_warnings`, as `build_summary_data` does.
    fn removal_outcome_with(
        dependencies: Vec<crate::state::modal::DependencyInfo>,
        error: Option<&str>,
        reasons: &[(&str, u8)],
    ) -> crate::logic::preflight::PreflightSummaryOutcome {
        let score = reasons.iter().map(|(_, points)| *points).sum::<u8>();
        let level = crate::logic::preflight::risk_level_for_score(score);
        let texts: Vec<String> = reasons
            .iter()
            .map(|(text, _)| (*text).to_string())
            .collect();
        let mut outcome = removal_outcome(error);
        outcome.summary.risk_score = score;
        outcome.summary.risk_level = level;
        outcome.summary.risk_reasons.clone_from(&texts);
        outcome.summary.summary_warnings = texts;
        outcome.header.risk_score = score;
        outcome.header.risk_level = level;
        if let Some(report) = outcome.reverse_deps_report.as_mut() {
            report.dependencies = dependencies;
        }
        outcome
    }

    /// What: Read the open modal's summary risk, header risk and rows.
    ///
    /// Inputs:
    /// - `app`: Application state with the preflight modal open and a summary loaded.
    ///
    /// Output:
    /// - `(risk_reasons, summary_warnings, summary score, header score, header level, row count)`.
    ///
    /// Details:
    /// - Panics when the modal or its summary is missing.
    fn removal_risk_state(
        app: &AppState,
    ) -> (
        Vec<String>,
        Vec<String>,
        u8,
        u8,
        crate::state::modal::RiskLevel,
        usize,
    ) {
        let Modal::Preflight {
            summary,
            header_chips,
            dependency_info,
            ..
        } = &app.modal
        else {
            panic!("preflight modal should be open");
        };
        let summary = summary.as_ref().expect("summary should be loaded");
        assert_eq!(summary.risk_level, header_chips.risk_level);
        (
            summary.risk_reasons.clone(),
            summary.summary_warnings.clone(),
            summary.risk_score,
            header_chips.risk_score,
            header_chips.risk_level,
            dependency_info.len(),
        )
    }

    #[test]
    /// What: Refreshing a successful analysis with dependents never shows "no dependents".
    ///
    /// Inputs:
    /// - Removal summary reporting one dependent `bar`; Right to Deps; `r`; Left to Summary
    ///   before the worker response arrives.
    ///
    /// Output:
    /// - The Summary keeps the dependent row and its "block removal" line; the green
    ///   "No installed packages depend" text is absent.
    ///
    /// Details:
    /// - Regression for W11-I-R1-1: the retry used to clear the rows while `deps_error` stayed
    ///   `None`.
    fn refresh_keeps_known_dependents_in_summary() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let (deps_req_tx, mut deps_req_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(
            &mut app,
            removal_outcome_with(
                vec![dependent_row("bar")],
                None,
                &[("Removing packages with 1 dependent package(s) (+1)", 1)],
            ),
            &tick_tx,
        );
        press(&mut app, crossterm::event::KeyCode::Right);
        assert_eq!(removal_risk_state(&app).5, 1);

        press(&mut app, crossterm::event::KeyCode::Char('r'));
        check_and_trigger_deps_resolution(&mut app, &deps_req_tx);
        assert!(deps_req_rx.try_recv().is_ok(), "r must queue a retry");
        press(&mut app, crossterm::event::KeyCode::Left);
        assert_eq!(preflight_tab_and_error(&app), (PreflightTab::Summary, None));

        assert_eq!(removal_risk_state(&app).5, 1, "rows must survive the retry");
        let screen = render_screen(&mut app);
        assert!(!screen.contains("No installed packages depend"), "{screen}");
        assert!(screen.contains("currently block removal"), "{screen}");
    }

    #[test]
    /// What: An install-list result does not clear a failed removal analysis.
    ///
    /// Inputs:
    /// - Failed removal summary (`deps_error: Some("x")`); then an `Install` dependency result
    ///   for `foo` with `error: None` and no rows.
    ///
    /// Output:
    /// - `deps_error` stays `Some("x")` and the Summary still shows "could not determine".
    ///
    /// Details:
    /// - Regression for W11-I-R1-2: install-list requests share the dependency result channel.
    fn install_result_keeps_removal_error() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(&mut app, removal_outcome(Some("x")), &tick_tx);

        super::super::handlers::handle_dependency_result(
            &mut app,
            &crate::state::modal::DependencyResolutionResult {
                action: PreflightAction::Install,
                ..removal_result(Vec::new(), None)
            },
            &tick_tx,
        );

        assert_eq!(preflight_tab_and_error(&app).1, Some("x".to_string()));
        let screen = render_screen(&mut app);
        assert!(screen.contains("Could not determine which"), "{screen}");
        assert!(!screen.contains("No installed packages depend"), "{screen}");
    }

    #[test]
    /// What: Responses for other targets leave the open removal modal untouched.
    ///
    /// Inputs:
    /// - Modal for `foo` with a known dependent row and no error; a removal dependency result
    ///   for `other` with an error; a removal summary for `other` with an error.
    /// - Modal for `foo` with `deps_error: Some("x")`; a successful result for `other`.
    ///
    /// Output:
    /// - Rows and errors keep their values in both cases.
    ///
    /// Details:
    /// - Models a late response after the modal was closed and reopened for other packages
    ///   (W11-I-R1-2).
    fn other_targets_response_leaves_modal_untouched() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let other = |result: crate::state::modal::DependencyResolutionResult| {
            crate::state::modal::DependencyResolutionResult {
                targets: vec!["other".to_string()],
                ..result
            }
        };

        let mut app = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(
            &mut app,
            removal_outcome_with(
                vec![dependent_row("bar")],
                None,
                &[("Removing packages with 1 dependent package(s) (+1)", 1)],
            ),
            &tick_tx,
        );
        press(&mut app, crossterm::event::KeyCode::Right);
        super::super::handlers::handle_dependency_result(
            &mut app,
            &other(removal_result(Vec::new(), Some("y"))),
            &tick_tx,
        );
        let mut stale_summary = removal_outcome(Some("y"));
        stale_summary.targets = vec!["other".to_string()];
        handle_summary_result(&mut app, stale_summary, &tick_tx);
        assert_eq!(preflight_tab_and_error(&app).1, None);
        assert_eq!(removal_risk_state(&app).5, 1);

        let mut failed = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(&mut failed, removal_outcome(Some("x")), &tick_tx);
        super::super::handlers::handle_dependency_result(
            &mut failed,
            &other(removal_result(vec![dependent_row("bar")], None)),
            &tick_tx,
        );
        assert_eq!(preflight_tab_and_error(&failed).1, Some("x".to_string()));
        assert_eq!(removal_risk_state(&failed).5, 0);
    }

    #[test]
    /// What: A failed retry adds the unknown-dependents risk exactly once.
    ///
    /// Inputs:
    /// - Successful removal summary with no dependents (score 0); then two failed matching
    ///   removal results.
    ///
    /// Output:
    /// - After each failure: one "could not be determined (+3)" reason, score 3, Medium, in the
    ///   summary and the header.
    ///
    /// Details:
    /// - Regression for W11-I-R1-3; also checks that repeated failures do not accumulate.
    fn failed_retry_sets_unknown_risk_once() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(&mut app, removal_outcome_with(vec![], None, &[]), &tick_tx);
        let unknown = vec!["Reverse dependencies could not be determined (+3)".to_string()];
        let expected = (
            unknown.clone(),
            unknown,
            3,
            3,
            crate::state::modal::RiskLevel::Medium,
            0,
        );

        for _ in 0..2 {
            super::super::handlers::handle_dependency_result(
                &mut app,
                &removal_result(Vec::new(), Some("x")),
                &tick_tx,
            );
            assert_eq!(preflight_tab_and_error(&app).1, Some("x".to_string()));
            assert_eq!(removal_risk_state(&app), expected);
        }
    }

    #[test]
    /// What: A successful retry replaces the unknown-dependents risk with the dependents tier.
    ///
    /// Inputs:
    /// - Failed removal summary with a core reason (+3) and the unknown reason (+3, total 6);
    ///   then a matching successful result with two dependents.
    ///
    /// Output:
    /// - `deps_error` clears; reasons are the core reason plus "2 dependent package(s) (+2)";
    ///   score 5, High, in the summary and the header; two rows.
    ///
    /// Details:
    /// - Regression for W11-I-R1-3; also the matching-result control for W11-I-R1-2.
    fn successful_retry_replaces_unknown_risk() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(
            &mut app,
            removal_outcome_with(
                vec![],
                Some("x"),
                &[
                    ("Core/system packages involved (+3)", 3),
                    ("Reverse dependencies could not be determined (+3)", 3),
                ],
            ),
            &tick_tx,
        );

        super::super::handlers::handle_dependency_result(
            &mut app,
            &removal_result(vec![dependent_row("bar"), dependent_row("baz")], None),
            &tick_tx,
        );

        let reasons = vec![
            "Core/system packages involved (+3)".to_string(),
            "Removing packages with 2 dependent package(s) (+2)".to_string(),
        ];
        assert_eq!(preflight_tab_and_error(&app).1, None);
        assert_eq!(
            removal_risk_state(&app),
            (
                reasons.clone(),
                reasons,
                5,
                5,
                crate::state::modal::RiskLevel::High,
                2,
            )
        );
    }

    /// What: Read the open modal's cached reverse-dependency report rows and error.
    ///
    /// Inputs:
    /// - `app`: Application state with the preflight modal open.
    ///
    /// Output:
    /// - `Some((row names, error))` for a cached report, `None` when nothing is cached.
    ///
    /// Details:
    /// - Panics when the preflight modal is not open.
    fn cached_report_state(app: &AppState) -> Option<(Vec<String>, Option<String>)> {
        let Modal::Preflight {
            cached_reverse_deps_report,
            ..
        } = &app.modal
        else {
            panic!("preflight modal should be open");
        };
        cached_reverse_deps_report.as_ref().map(|report| {
            (
                report
                    .dependencies
                    .iter()
                    .map(|dep| dep.name.clone())
                    .collect(),
                report.error.clone(),
            )
        })
    }

    #[test]
    /// What: A summary for other targets changes nothing in the open removal modal.
    ///
    /// Inputs:
    /// - Removal modal for `foo` with a matching summary (one dependent `bar`, +1 risk), cache
    ///   not yet consumed; then a successful and a failed summary for target `other`, and a
    ///   failed Install summary for `foo`; then Deps.
    ///
    /// Output:
    /// - Summary and header risk, the cached report and `deps_error` keep the `foo` values, and
    ///   the Deps tab shows the `bar` row from the `foo` report.
    ///
    /// Details:
    /// - Regression for W11-I-R2-1 (unresolved part of W11-I-R1-2): the summary handler used to
    ///   replace summary, header and cache before checking the targets.
    fn stale_summary_leaves_risk_and_cache_untouched() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(
            &mut app,
            removal_outcome_with(
                vec![dependent_row("bar")],
                None,
                &[("Removing packages with 1 dependent package(s) (+1)", 1)],
            ),
            &tick_tx,
        );
        let risk_before = removal_risk_state(&app);
        let cache_before = cached_report_state(&app);
        assert_eq!(cache_before, Some((vec!["bar".to_string()], None)));

        for error in [None, Some("y")] {
            let mut stale = removal_outcome(error);
            stale.targets = vec!["other".to_string()];
            handle_summary_result(&mut app, stale, &tick_tx);
            assert_eq!(removal_risk_state(&app), risk_before);
            assert_eq!(cached_report_state(&app), cache_before);
            assert_eq!(preflight_tab_and_error(&app).1, None);
        }

        let mut other_action = removal_outcome(Some("z"));
        other_action.action = crate::state::modal::PreflightAction::Install;
        handle_summary_result(&mut app, other_action, &tick_tx);
        assert_eq!(removal_risk_state(&app), risk_before);
        assert_eq!(cached_report_state(&app), cache_before);
        assert_eq!(preflight_tab_and_error(&app).1, None);

        press(&mut app, crossterm::event::KeyCode::Right);
        assert_eq!(preflight_tab_and_error(&app), (PreflightTab::Deps, None));
        assert_eq!(removal_risk_state(&app).5, 1);
    }

    /// What: Run the summary trigger once and return the request it sent, if any.
    ///
    /// Inputs:
    /// - `app`: Application state with the preflight queues.
    ///
    /// Output:
    /// - The `(targets, action)` request sent to the summary worker, or `None`.
    ///
    /// Details:
    /// - Uses the same trigger the tick handler runs every tick.
    fn trigger_summary_once(app: &mut AppState) -> Option<(Vec<String>, PreflightAction)> {
        let (summary_tx, mut summary_rx) = mpsc::unbounded_channel();
        check_and_trigger_summary_resolution(app, &summary_tx);
        summary_rx
            .try_recv()
            .ok()
            .map(|(items, action): (Vec<PackageItem>, _)| {
                (items.into_iter().map(|item| item.name).collect(), action)
            })
    }

    /// What: Return the packages of the open preflight modal.
    ///
    /// Inputs:
    /// - `app`: Application state with a preflight modal.
    ///
    /// Output:
    /// - The modal's items, or an empty list without a preflight modal.
    ///
    /// Details:
    /// - Test helper for queueing requests for the open modal.
    fn modal_items(app: &AppState) -> Vec<PackageItem> {
        match &app.modal {
            Modal::Preflight { items, .. } => items.clone(),
            _ => Vec::new(),
        }
    }

    #[test]
    /// What: A summary request queued while another one runs is sent once that one finishes.
    ///
    /// Inputs:
    /// - Removal modal for `foo`; a summary for `old` still running; a queued request for `foo`.
    ///
    /// Output:
    /// - The trigger keeps the queued request while `old` runs; after the `old` result arrives
    ///   (ignored as stale) the next trigger sends the `foo` request.
    ///
    /// Details:
    /// - Regression: the trigger used to `take()` and drop the queued request while the flag was
    ///   set, and the stale result left the flag set, so the summary never computed.
    fn queued_summary_survives_running_request() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Summary);
        app.preflight_summary_resolving = true;
        app.preflight_summary_items = Some((modal_items(&app), PreflightAction::Remove));

        assert_eq!(trigger_summary_once(&mut app), None);
        assert!(app.preflight_summary_items.is_some());

        let mut stale = removal_outcome(None);
        stale.targets = vec!["old".to_string()];
        handle_summary_result(&mut app, stale, &tick_tx);

        assert_eq!(
            trigger_summary_once(&mut app),
            Some((vec!["foo".to_string()], PreflightAction::Remove))
        );
        assert!(app.preflight_summary_resolving);
    }

    #[test]
    /// What: Shift+R in the preflight modal sends a new summary request.
    ///
    /// Inputs:
    /// - Idle removal modal for `foo`; Shift+R pressed.
    ///
    /// Output:
    /// - The next trigger sends a `foo` removal summary request.
    ///
    /// Details:
    /// - Regression: Shift+R marked the summary as running while only queueing it, so the
    ///   trigger never sent it and the Summary tab stayed on "Computing summary...".
    fn shift_r_sends_summary_request() {
        let mut app = removal_preflight_app(PreflightTab::Summary);
        press_with(
            &mut app,
            crossterm::event::KeyCode::Char('R'),
            crossterm::event::KeyModifiers::SHIFT,
        );
        assert_eq!(
            trigger_summary_once(&mut app),
            Some((vec!["foo".to_string()], PreflightAction::Remove))
        );
    }

    #[test]
    /// What: The removal Summary shows the dependents from the summary report before Deps opens.
    ///
    /// Inputs:
    /// - Removal modal for `foo`; a matching summary whose report lists dependent `bar` and a
    ///   root summary for `foo`; the Deps tab is never opened.
    ///
    /// Output:
    /// - The Summary shows the "block removal" line and the impact overview, and neither the
    ///   green "No installed packages depend" text nor "Calculating reverse dependencies".
    ///
    /// Details:
    /// - Regression: the Summary read only `dependency_info`, which stayed empty until the Deps
    ///   tab consumed the cached report, so it claimed there were no dependents.
    fn removal_summary_shows_report_dependents_before_deps_tab() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Summary);
        let mut outcome = removal_outcome_with(
            vec![dependent_row("bar")],
            None,
            &[("Removing packages with 1 dependent package(s) (+1)", 1)],
        );
        if let Some(report) = outcome.reverse_deps_report.as_mut() {
            report.summaries = vec![crate::state::modal::ReverseRootSummary {
                package: "foo".to_string(),
                direct_dependents: 1,
                transitive_dependents: 0,
                total_dependents: 1,
            }];
        }
        handle_summary_result(&mut app, outcome, &tick_tx);

        let screen = render_screen(&mut app);
        assert!(screen.contains("currently block removal"), "{screen}");
        assert!(screen.contains("Removal impact overview"), "{screen}");
        assert!(!screen.contains("No installed packages depend"), "{screen}");
        assert!(
            !screen.contains("Calculating reverse dependencies"),
            "{screen}"
        );
    }

    /// What: Run the dependency trigger once and return the request it sent, if any.
    ///
    /// Inputs:
    /// - `app`: Application state with the preflight queues.
    ///
    /// Output:
    /// - The `(targets, action)` request sent to the dependency worker, or `None`.
    ///
    /// Details:
    /// - Uses the same trigger the tick handler runs every tick.
    fn trigger_deps_once(app: &mut AppState) -> Option<(Vec<String>, PreflightAction)> {
        let (deps_tx, mut deps_rx) = mpsc::unbounded_channel();
        check_and_trigger_deps_resolution(app, &deps_tx);
        deps_rx
            .try_recv()
            .ok()
            .map(|(items, action): (Vec<PackageItem>, _)| {
                (items.into_iter().map(|item| item.name).collect(), action)
            })
    }

    #[test]
    /// What: A queued preflight dependency request is sent while another resolution runs.
    ///
    /// Inputs:
    /// - Removal modal for `foo` with its dependency request queued; an install-list resolution
    ///   still running; once with no result in between, once after an unrelated result arrived.
    ///
    /// Output:
    /// - The trigger sends the `foo` removal request both times.
    ///
    /// Details:
    /// - Regression: the trigger took the queued request and dropped it while another
    ///   resolution ran, and an unrelated result cleared the queue, so the Deps tab never got
    ///   an answer for the open modal.
    fn queued_deps_request_survives_other_resolution() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        for unrelated_result_first in [false, true] {
            let mut app = removal_preflight_app(PreflightTab::Summary);
            app.deps_resolving = true;
            app.preflight_deps_resolving = true;
            app.preflight_deps_items = Some((modal_items(&app), PreflightAction::Remove));
            if unrelated_result_first {
                super::super::handlers::handle_dependency_result(
                    &mut app,
                    &crate::state::modal::DependencyResolutionResult {
                        action: PreflightAction::Install,
                        targets: vec!["other".to_string()],
                        dependencies: Vec::new(),
                        error: None,
                    },
                    &tick_tx,
                );
            }
            assert_eq!(
                trigger_deps_once(&mut app),
                Some((vec!["foo".to_string()], PreflightAction::Remove)),
                "unrelated_result_first={unrelated_result_first}"
            );
        }
    }

    #[test]
    /// What: A fresh dependency answer replaces the summary's cached reverse-dependency report.
    ///
    /// Inputs:
    /// - Removal modal for `foo`; a summary whose report lists dependent `bar`; Deps opened;
    ///   a retry that finds no dependents; then Summary and Deps opened again.
    ///
    /// Output:
    /// - The Deps tab still has no rows.
    ///
    /// Details:
    /// - Regression: the summary report stayed cached because the Summary had already copied
    ///   its rows, and reopening Deps with empty rows reloaded `bar` from it.
    fn fresh_removal_result_supersedes_cached_report() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Summary);
        handle_summary_result(
            &mut app,
            removal_outcome_with(
                vec![dependent_row("bar")],
                None,
                &[("Removing packages with 1 dependent package(s) (+1)", 1)],
            ),
            &tick_tx,
        );
        press(&mut app, crossterm::event::KeyCode::Right);
        assert_eq!(removal_risk_state(&app).5, 1);

        super::super::handlers::handle_dependency_result(
            &mut app,
            &removal_result(Vec::new(), None),
            &tick_tx,
        );
        press(&mut app, crossterm::event::KeyCode::Left);
        press(&mut app, crossterm::event::KeyCode::Right);

        assert_eq!(preflight_tab_and_error(&app), (PreflightTab::Deps, None));
        assert_eq!(removal_risk_state(&app).5, 0);
    }

    #[test]
    /// What: A refresh queued for the same packages survives the running summary's result.
    ///
    /// Inputs:
    /// - Removal modal for `foo`; a `foo` summary running; Shift+R queued another `foo` request;
    ///   the running summary's result arrives.
    ///
    /// Output:
    /// - The next trigger sends the queued `foo` request.
    ///
    /// Details:
    /// - Regression: the matching result cleared the queue, so Shift+R pressed while the summary
    ///   was computing did nothing.
    fn same_target_refresh_survives_matching_result() {
        let (tick_tx, _tick_rx) = mpsc::unbounded_channel();
        let mut app = removal_preflight_app(PreflightTab::Summary);
        app.preflight_summary_resolving = true;
        app.preflight_summary_items = Some((modal_items(&app), PreflightAction::Remove));

        handle_summary_result(&mut app, removal_outcome(None), &tick_tx);

        assert_eq!(
            trigger_summary_once(&mut app),
            Some((vec!["foo".to_string()], PreflightAction::Remove))
        );
    }

    #[test]
    /// What: A second executor request is refused while one is running.
    ///
    /// Inputs:
    /// - `executor_running = true`, a queued request and the `PreflightExec` modal.
    ///
    /// Output:
    /// - Nothing reaches the executor; an alert names Pacsea's own running operation.
    ///
    /// Details:
    /// - Regression test for A.17: the second install used to blame "another package
    ///   manager" for the lock held by Pacsea's hidden operation.
    fn second_executor_request_refused_while_running() {
        let mut app = AppState {
            executor_running: true,
            pending_executor_request: Some(ExecutorRequest::CustomCommand {
                command: "true".to_string(),
                password: None,
                dry_run: true,
            }),
            modal: Modal::PreflightExec {
                verbose: false,
                log_lines: Vec::new(),
                abortable: false,
                items: Vec::new(),
                action: PreflightAction::Install,
                tab: PreflightTab::Summary,
                success: None,
                header_chips: crate::state::modal::PreflightHeaderChips::default(),
            },
            ..AppState::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        send_pending_executor_request(&mut app, &tx);
        assert!(
            rx.try_recv().is_err(),
            "second request reached the executor"
        );
        assert!(app.pending_executor_request.is_none());
        assert!(matches!(app.modal, Modal::Alert { .. }));
    }

    #[test]
    /// What: Sending a plain official install marks it eligible for the `-Sy` retry (A.6).
    ///
    /// Inputs:
    /// - A real install of one official package, then a dry-run install, each sent with the
    ///   `PreflightExec` modal open.
    ///
    /// Output:
    /// - Eligibility is `true` for the real install and `false` for the dry run.
    ///
    /// Details:
    /// - The request only goes into a test channel; no executor worker runs.
    fn sent_install_records_sync_retry_eligibility() {
        for (dry_run, expected) in [(false, true), (true, false)] {
            let mut app = AppState {
                pending_executor_request: Some(ExecutorRequest::Install {
                    items: vec![crate::state::PackageItem {
                        name: "bat".to_string(),
                        version: String::new(),
                        description: String::new(),
                        source: crate::state::Source::Official {
                            repo: "extra".to_string(),
                            arch: "x86_64".to_string(),
                        },
                        popularity: None,
                        out_of_date: None,
                        orphaned: false,
                    }],
                    password: None,
                    dry_run,
                    refresh_sync_db: false,
                }),
                modal: Modal::PreflightExec {
                    verbose: false,
                    log_lines: Vec::new(),
                    abortable: false,
                    items: Vec::new(),
                    action: PreflightAction::Install,
                    tab: PreflightTab::Summary,
                    success: None,
                    header_chips: crate::state::modal::PreflightHeaderChips::default(),
                },
                ..AppState::default()
            };
            let (tx, mut rx) = mpsc::unbounded_channel();
            send_pending_executor_request(&mut app, &tx);
            assert!(rx.try_recv().is_ok());
            assert_eq!(app.executor_install_sync_retry_eligible, expected);
        }
    }

    /// What: Build a `PreflightExec` modal for the B.4 dispatch tests.
    ///
    /// Inputs:
    /// - `success`: Completion state stored in the modal.
    ///
    /// Output:
    /// - A system-update style modal (no items).
    ///
    /// Details:
    /// - Only the variant and `success` matter to the dispatch logic.
    fn exec_modal(success: Option<bool>) -> Modal {
        Modal::PreflightExec {
            verbose: false,
            log_lines: Vec::new(),
            abortable: false,
            items: Vec::new(),
            action: PreflightAction::Install,
            tab: PreflightTab::Summary,
            success,
            header_chips: crate::state::modal::PreflightHeaderChips::default(),
        }
    }

    #[test]
    /// What: A request queued for a hidden progress window is still sent.
    ///
    /// Inputs:
    /// - No modal shown, a hidden `PreflightExec`, a queued request, executor idle.
    ///
    /// Output:
    /// - The request reaches the executor; the hidden window stays hidden.
    ///
    /// Details:
    /// - B.4: covers follow-up steps such as the AUR update after a hidden system update.
    fn pending_request_sent_while_window_hidden() {
        let mut app = AppState {
            hidden_operation_modal: Some(exec_modal(Some(true))),
            pending_executor_request: Some(ExecutorRequest::CustomCommand {
                command: "true".to_string(),
                password: None,
                dry_run: true,
            }),
            ..AppState::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        send_pending_executor_request(&mut app, &tx);
        assert!(rx.try_recv().is_ok(), "request was not sent");
        assert!(app.executor_running);
        assert!(app.hidden_operation_modal.is_some());
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    /// What: Starting a new operation drops the previous operation's hidden window.
    ///
    /// Inputs:
    /// - A shown `PreflightExec` with a queued request and an older finished, hidden window.
    ///
    /// Output:
    /// - The request is sent and the old hidden window is gone.
    ///
    /// Details:
    /// - B.4: the reopen key must show the current operation, not a stale one.
    fn new_operation_drops_previous_hidden_window() {
        let mut app = AppState {
            modal: exec_modal(None),
            hidden_operation_modal: Some(exec_modal(Some(true))),
            pending_executor_request: Some(ExecutorRequest::CustomCommand {
                command: "true".to_string(),
                password: None,
                dry_run: true,
            }),
            ..AppState::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        send_pending_executor_request(&mut app, &tx);
        assert!(rx.try_recv().is_ok(), "request was not sent");
        assert!(app.hidden_operation_modal.is_none());
    }

    #[test]
    /// What: A hidden system update that succeeds still queues the pending AUR update.
    ///
    /// Inputs:
    /// - Hidden successful system-update window, a pending AUR command and stored password.
    ///
    /// Output:
    /// - An `Update` request is queued and the hidden log notes the AUR step.
    ///
    /// Details:
    /// - B.4: this chain used to need the window to be shown.
    fn hidden_system_update_success_queues_aur_update() {
        let mut app = AppState {
            hidden_operation_modal: Some(exec_modal(Some(true))),
            pending_aur_update_command: Some("paru -Sua".to_string()),
            pending_executor_password: Some("pw".to_string().into()),
            ..AppState::default()
        };
        maybe_queue_aur_after_system_update_success(&mut app);
        assert!(matches!(
            app.pending_executor_request,
            Some(ExecutorRequest::Update { .. })
        ));
        let Some(Modal::PreflightExec {
            log_lines, success, ..
        }) = &app.hidden_operation_modal
        else {
            panic!("hidden window should stay a PreflightExec");
        };
        assert_eq!(*success, None);
        assert_eq!(
            log_lines.last().map(String::as_str),
            Some("Running AUR update...")
        );
    }

    #[test]
    fn failed_settings_save_reaches_toast_on_tick() {
        /// Guard that clears the temporary config-dir override on drop.
        struct OverrideResetGuard;
        impl Drop for OverrideResetGuard {
            fn drop(&mut self) {
                crate::theme::set_config_dir_override(None);
            }
        }

        let _guard = crate::theme::test_mutex()
            .lock()
            .expect("Test mutex poisoned");
        let _ = crate::theme::take_settings_save_error_notice();
        let temp = tempfile::tempdir().expect("temp dir");
        let settings_path = temp.path().join("settings.conf");
        std::fs::write(&settings_path, b"sort_mode = best_matches\n# \xff\xfe\n")
            .expect("write invalid utf-8 settings.conf");
        crate::theme::set_config_dir_override(Some(temp.path().to_path_buf()));
        let _override_guard = OverrideResetGuard;

        crate::theme::save_sort_mode(crate::state::SortMode::RepoThenName);

        let mut app = AppState {
            pending_file_sync_result: Some(std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(
                false,
            ))))),
            ..AppState::default()
        };
        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        let (details_tx, _details_rx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (deps_tx, _deps_rx) = mpsc::unbounded_channel();
        let (files_tx, _files_rx) = mpsc::unbounded_channel();
        let (services_tx, _services_rx) = mpsc::unbounded_channel();
        let (sandbox_tx, _sandbox_rx) = mpsc::unbounded_channel();
        let (summary_tx, _summary_rx) = mpsc::unbounded_channel();
        let (updates_tx, _updates_rx) = mpsc::unbounded_channel();
        let (aur_vote_req_tx, _aur_vote_req_rx) = mpsc::unbounded_channel();
        let (aur_vote_state_req_tx, _aur_vote_state_req_rx) = mpsc::unbounded_channel();
        let (executor_req_tx, _executor_req_rx) = mpsc::unbounded_channel();
        let (post_summary_req_tx, _post_summary_req_rx) = mpsc::unbounded_channel();
        let (news_content_req_tx, _news_content_req_rx) = mpsc::unbounded_channel();

        // Tick 1: competing file-sync toast occupies the slot; save error must be retained.
        handle_tick(
            &mut app,
            &query_tx,
            &details_tx,
            &pkgb_tx,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
            &summary_tx,
            &updates_tx,
            &aur_vote_req_tx,
            &aur_vote_state_req_tx,
            &executor_req_tx,
            &post_summary_req_tx,
            &news_content_req_tx,
        );
        assert_eq!(
            app.toast_message.as_deref(),
            Some("File database is already fresh")
        );

        // Tick 2: once the competing toast expires, the retained save error is displayed.
        app.toast_expires_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("past instant"),
        );
        handle_tick(
            &mut app,
            &query_tx,
            &details_tx,
            &pkgb_tx,
            &deps_tx,
            &files_tx,
            &services_tx,
            &sandbox_tx,
            &summary_tx,
            &updates_tx,
            &aur_vote_req_tx,
            &aur_vote_state_req_tx,
            &executor_req_tx,
            &post_summary_req_tx,
            &news_content_req_tx,
        );
        let toast = app
            .toast_message
            .as_deref()
            .expect("retained settings save error must surface once competing toast clears");
        assert!(
            toast.contains("file unchanged"),
            "unexpected toast: {toast}"
        );
        assert!(
            toast.len() <= 76,
            "toast must fit within 80 columns without clipping: {toast}"
        );
        assert!(app.toast_expires_at.is_some());
        assert!(
            crate::theme::take_settings_save_error_notice().is_none(),
            "notice must be consumed once displayed"
        );
    }
}
