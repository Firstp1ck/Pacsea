use ratatui::Terminal;
use tokio::select;

use crate::i18n;
use crate::state::types::NewsFeedPayload;
use crate::state::{AppState, PackageItem};
use crate::ui::ui;
use crate::util::parse_update_entry;
use tracing::info;

use super::background::Channels;
use super::handlers::{
    handle_add_to_install_list, handle_dependency_result, handle_details_update,
    handle_file_result, handle_preview, handle_sandbox_result, handle_search_results,
    handle_service_result,
};
use super::tick_handler::{
    handle_comments_result, handle_news, handle_pkgbuild_check_result, handle_pkgbuild_result,
    handle_status, handle_summary_result, handle_tick,
};

/// What: Parse updates entries from the `available_updates.txt` file.
///
/// Inputs:
/// - `updates_file`: Path to the updates file
///
/// Output:
/// - Vector of (name, `old_version`, `new_version`) tuples
///
/// Details:
/// - Parses format: "name - `old_version` -> name - `new_version`"
/// - Uses `parse_update_entry` helper function for parsing individual lines
fn parse_updates_file(updates_file: &std::path::Path) -> Vec<(String, String, String)> {
    if updates_file.exists() {
        std::fs::read_to_string(updates_file)
            .ok()
            .map(|content| {
                content
                    .lines()
                    .filter_map(parse_update_entry)
                    .collect::<Vec<(String, String, String)>>()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    }
}

/// What: Handle batch of items added to install list.
///
/// Inputs:
/// - `app`: Application state
/// - `channels`: Communication channels
/// - `first`: First item in the batch
///
/// Output: None (side effect: processes items)
///
/// Details:
/// - Batch-drains imported items arriving close together to avoid repeated redraws
fn handle_add_batch(app: &mut AppState, channels: &mut Channels, first: PackageItem) {
    let mut batch = vec![first];
    while let Ok(it) = channels.add_rx.try_recv() {
        batch.push(it);
    }
    for it in batch {
        handle_add_to_install_list(
            app,
            it,
            &channels.deps_req_tx,
            &channels.files_req_tx,
            &channels.services_req_tx,
            &channels.sandbox_req_tx,
        );
    }
}

/// What: Handle file result with logging.
///
/// Inputs:
/// - `app`: Application state
/// - `channels`: Communication channels
/// - `files`: File resolution results
///
/// Output: None (side effect: processes files)
fn handle_file_result_with_logging(
    app: &mut AppState,
    channels: &Channels,
    files: &[crate::state::modal::PackageFileInfo],
) {
    tracing::debug!(
        "[Runtime] Received file result: {} entries for packages: {:?}",
        files.len(),
        files.iter().map(|f| &f.name).collect::<Vec<_>>()
    );
    for file_info in files {
        tracing::debug!(
            "[Runtime] Package '{}' - total={}, new={}, changed={}, removed={}, config={}",
            file_info.name,
            file_info.total_count,
            file_info.new_count,
            file_info.changed_count,
            file_info.removed_count,
            file_info.config_count
        );
    }
    handle_file_result(app, files, &channels.tick_tx);
}

/// What: Handle remote announcement received from async fetch.
///
/// Inputs:
/// - `app`: Application state to update
/// - `announcement`: Remote announcement fetched from configured URL
///
/// Output: None (modifies app state in place)
///
/// Details:
fn handle_remote_announcement(
    app: &mut AppState,
    announcement: crate::announcements::RemoteAnnouncement,
) {
    const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

    // Check version range
    if !crate::announcements::version_matches(
        CURRENT_VERSION,
        announcement.min_version.as_deref(),
        announcement.max_version.as_deref(),
    ) {
        tracing::debug!(
            id = %announcement.id,
            current_version = CURRENT_VERSION,
            min_version = ?announcement.min_version,
            max_version = ?announcement.max_version,
            "announcement version range mismatch"
        );
        return;
    }

    // Check expiration
    if crate::announcements::is_expired(announcement.expires.as_deref()) {
        tracing::debug!(
            id = %announcement.id,
            expires = ?announcement.expires,
            "announcement expired"
        );
        return;
    }

    // Check if already read
    if app.announcements_read_ids.contains(&announcement.id) {
        tracing::info!(
            id = %announcement.id,
            "remote announcement already marked as read"
        );
        return;
    }

    // Only show if no modal is currently displayed
    if matches!(app.modal, crate::state::Modal::None) {
        app.modal = crate::state::Modal::Announcement {
            title: announcement.title,
            content: announcement.content,
            id: announcement.id,
            scroll: 0,
        };
        tracing::info!("showing remote announcement modal");
    } else {
        // Queue announcement to show after current modal closes
        let announcement_id = announcement.id.clone();
        app.pending_announcements.push(announcement);
        tracing::info!(
            id = %announcement_id,
            queue_size = app.pending_announcements.len(),
            "queued remote announcement (modal already open)"
        );
    }
}

/// What: Handle index notification message.
///
/// Inputs:
/// - `app`: Application state
/// - `channels`: Communication channels
///
/// Output: `false` (continue event loop)
///
/// Details:
/// - Marks index loading as complete and triggers a tick
fn handle_index_notification(app: &mut AppState, channels: &Channels) -> bool {
    app.loading_index = false;
    // Re-run query once the index is ready so first-launch results are populated.
    crate::logic::send_query(app, &channels.query_tx);
    let _ = channels.tick_tx.send(());
    false
}

/// What: Handle updates list received from background worker.
///
/// Inputs:
/// - `app`: Application state
/// - `payload`: Update check result from the background worker
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Updates app state with update count, list, and whether the official-repo probe was authoritative
/// - Shows a transient toast when the check ran in degraded mode (stale DB / sandbox issues)
/// - If pending updates modal is set, opens the updates modal
fn handle_updates_list(
    app: &mut AppState,
    payload: crate::app::runtime::workers::UpdateCheckPayload,
    pi_scan_tx: Option<
        &tokio::sync::mpsc::UnboundedSender<
            crate::app::runtime::workers::pi_scan::PiScanRequestMessage,
        >,
    >,
) {
    if let Some(pi_scan_tx) = pi_scan_tx {
        drop(pi_scan_tx.send(
            crate::app::runtime::workers::pi_scan::PiScanRequestMessage::UpdateCandidates(
                payload.candidates.clone(),
            ),
        ));
    }
    let count = payload.count;
    let list = payload.package_names;
    app.updates_last_check_authoritative = Some(payload.authoritative);
    app.updates_count = Some(count);
    app.updates_list = list;
    app.updates_loading = false;
    if !payload.authoritative {
        app.toast_message = Some(i18n::t(app, "app.toasts.update_check_degraded"));
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(8));
        tracing::info!(
            authoritative = false,
            reasons = %payload.reason_codes.join(","),
            strategy = payload.official_strategy,
            "update check completed in degraded mode for official repositories"
        );
    }
    if app.pending_updates_modal {
        app.pending_updates_modal = false;
        let updates_file = crate::theme::lists_dir().join("available_updates.txt");
        let entries = parse_updates_file(&updates_file);
        let filtered_indices: Vec<usize> = (0..entries.len()).collect();
        app.modal = crate::state::Modal::Updates {
            entries,
            scroll: 0,
            selected: 0,
            filter_active: false,
            filter_query: String::new(),
            filter_caret: 0,
            last_selected_pkg_name: None,
            filtered_indices,
            selected_pkg_names: std::collections::HashSet::new(),
        };
    }
}

/// What: Build the localized toast text for an AUR vote outcome.
///
/// Inputs:
/// - `app`: Application state providing translations.
/// - `outcome`: Vote action, package base, and dry-run flag.
///
/// Output:
/// - Localized outcome message referencing the package base.
///
/// Details:
/// - Chooses dry-run or live wording and vote or unvote wording.
fn aur_vote_outcome_message(app: &AppState, outcome: &crate::sources::AurVoteOutcome) -> String {
    let key = match (outcome.dry_run, outcome.action) {
        (true, crate::sources::VoteAction::Vote) => "app.aur_vote.dry_run_vote",
        (true, crate::sources::VoteAction::Unvote) => "app.aur_vote.dry_run_unvote",
        (false, crate::sources::VoteAction::Vote) => "app.aur_vote.outcome_voted",
        (false, crate::sources::VoteAction::Unvote) => "app.aur_vote.outcome_unvoted",
    };
    crate::i18n::t_fmt1(app, key, &outcome.pkgbase)
}

/// What: Translate a typed AUR vote error into display text.
///
/// Inputs:
/// - `app`: Application state providing translations.
/// - `error`: Typed worker error to describe.
///
/// Output:
/// - Localized error description with its runtime detail when present.
///
/// Details:
/// - Keeps the raw SSH/network detail inside the localized wrapper.
fn aur_vote_error_text(app: &AppState, error: &crate::sources::AurVoteError) -> String {
    use crate::sources::AurVoteError;
    match error {
        AurVoteError::AlreadyVoted(pkgbase) => {
            crate::i18n::t_fmt1(app, "app.aur_vote.errors.already_voted", pkgbase)
        }
        AurVoteError::NotVoted(pkgbase) => {
            crate::i18n::t_fmt1(app, "app.aur_vote.errors.not_voted", pkgbase)
        }
        AurVoteError::NotFound(pkgbase) => {
            crate::i18n::t_fmt1(app, "app.aur_vote.errors.not_found", pkgbase)
        }
        AurVoteError::AuthFailed(detail) => {
            crate::i18n::t_fmt1(app, "app.aur_vote.errors.auth_failed", detail)
        }
        AurVoteError::Maintenance => crate::i18n::t(app, "app.aur_vote.errors.maintenance"),
        AurVoteError::Banned => crate::i18n::t(app, "app.aur_vote.errors.banned"),
        AurVoteError::Timeout(detail) => {
            crate::i18n::t_fmt1(app, "app.aur_vote.errors.timeout", detail)
        }
        AurVoteError::NetworkError(detail) => {
            crate::i18n::t_fmt1(app, "app.aur_vote.errors.network", detail)
        }
        AurVoteError::SshNotFound(command) => {
            crate::i18n::t_fmt1(app, "app.aur_vote.errors.ssh_not_found", command)
        }
        AurVoteError::Unexpected(detail) => {
            crate::i18n::t_fmt1(app, "app.aur_vote.errors.unexpected", detail)
        }
    }
}

/// What: Translate actionable guidance for an AUR vote failure.
///
/// Inputs:
/// - `app`: Application state providing translations.
/// - `error`: Typed worker error to map to a next step.
///
/// Output:
/// - Localized next-step guidance for the alert.
///
/// Details:
/// - Timeout and network failures share the connectivity guidance.
fn aur_vote_error_guidance(app: &AppState, error: &crate::sources::AurVoteError) -> String {
    use crate::sources::AurVoteError;
    let key = match error {
        AurVoteError::NotFound(_) => "app.aur_vote.guidance.not_found",
        AurVoteError::AuthFailed(_) => "app.aur_vote.guidance.auth_failed",
        AurVoteError::Maintenance => "app.aur_vote.guidance.maintenance",
        AurVoteError::Banned => "app.aur_vote.guidance.banned",
        AurVoteError::Timeout(_) | AurVoteError::NetworkError(_) => "app.aur_vote.guidance.network",
        AurVoteError::SshNotFound(_) => "app.aur_vote.guidance.ssh_not_found",
        AurVoteError::Unexpected(_) => "app.aur_vote.guidance.unexpected",
        AurVoteError::AlreadyVoted(_) | AurVoteError::NotVoted(_) => {
            "app.aur_vote.guidance.opposite_action"
        }
    };
    crate::i18n::t(app, key)
}

/// What: Handle AUR vote worker response and update UI feedback.
///
/// Inputs:
/// - `app`: Application state.
/// - `response`: Vote worker response with typed success/failure result.
///
/// Output:
/// - None (modifies app state in place).
///
/// Details:
/// - Success is surfaced as a short-lived toast.
/// - State-aligned failures (`AlreadyVoted`, `NotVoted`) sync local cache and show toast.
/// - Other actionable failures open `Modal::Alert` with guidance.
fn handle_aur_vote_response(
    app: &mut AppState,
    response: crate::app::runtime::workers::aur_vote::AurVoteResponse,
) {
    match response.result {
        Ok(outcome) => {
            let state = match outcome.action {
                crate::sources::VoteAction::Vote => crate::state::app_state::AurVoteStateUi::Voted,
                crate::sources::VoteAction::Unvote => {
                    crate::state::app_state::AurVoteStateUi::NotVoted
                }
            };
            if !outcome.dry_run {
                app.aur_vote_state_by_pkgbase
                    .insert(outcome.pkgbase.clone(), state);
                app.aur_vote_state_dirty = true;
            }
            app.toast_message = Some(aur_vote_outcome_message(app, &outcome));
            app.toast_expires_at =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
        }
        Err(error) => match error {
            crate::sources::AurVoteError::AlreadyVoted(pkgbase) => {
                app.aur_vote_state_by_pkgbase.insert(
                    pkgbase.clone(),
                    crate::state::app_state::AurVoteStateUi::Voted,
                );
                app.aur_vote_state_dirty = true;
                app.toast_message = Some(crate::i18n::t_fmt1(
                    app,
                    "app.aur_vote.already_voted",
                    &pkgbase,
                ));
                app.toast_expires_at =
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
            }
            crate::sources::AurVoteError::NotVoted(pkgbase) => {
                app.aur_vote_state_by_pkgbase.insert(
                    pkgbase.clone(),
                    crate::state::app_state::AurVoteStateUi::NotVoted,
                );
                app.aur_vote_state_dirty = true;
                app.toast_message = Some(crate::i18n::t_fmt1(
                    app,
                    "app.aur_vote.not_voted_synced",
                    &pkgbase,
                ));
                app.toast_expires_at =
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
            }
            other_error => {
                let detail = aur_vote_error_text(app, &other_error);
                let guidance = aur_vote_error_guidance(app, &other_error);
                app.modal = crate::state::Modal::Alert {
                    message: crate::i18n::t_fmt2(app, "app.aur_vote.failed", detail, guidance),
                };
            }
        },
    }
}

/// What: Handle AUR vote-state worker responses and update cached UI state.
///
/// Inputs:
/// - `app`: Application state.
/// - `response`: Vote-state worker response with pkgbase and typed result.
///
/// Output:
/// - None (modifies app state in place).
///
/// Details:
/// - Success updates package cache to `Voted`/`NotVoted`.
/// - Failure stores a short error marker for inline rendering in results/details.
fn handle_aur_vote_state_response(
    app: &mut AppState,
    response: crate::app::runtime::workers::aur_vote::AurVoteStateResponse,
) {
    let pkgbase = response.pkgbase;
    let next_state = match response.result {
        Ok(crate::sources::AurPackageVoteState::Voted) => {
            crate::state::app_state::AurVoteStateUi::Voted
        }
        Ok(crate::sources::AurPackageVoteState::NotVoted) => {
            crate::state::app_state::AurVoteStateUi::NotVoted
        }
        Err(error) => {
            if crate::sources::is_vote_state_unsupported_error(&error) {
                app.aur_vote_state_lookup_supported = false;
                match app.aur_vote_state_by_pkgbase.get(&pkgbase) {
                    Some(crate::state::app_state::AurVoteStateUi::Voted) => {
                        crate::state::app_state::AurVoteStateUi::Voted
                    }
                    Some(crate::state::app_state::AurVoteStateUi::NotVoted) => {
                        crate::state::app_state::AurVoteStateUi::NotVoted
                    }
                    _ => crate::state::app_state::AurVoteStateUi::Unknown,
                }
            } else {
                crate::state::app_state::AurVoteStateUi::Error(aur_vote_error_text(app, &error))
            }
        }
    };
    let should_persist = matches!(
        next_state,
        crate::state::app_state::AurVoteStateUi::Voted
            | crate::state::app_state::AurVoteStateUi::NotVoted
    );
    app.aur_vote_state_by_pkgbase.insert(pkgbase, next_state);
    if should_persist {
        app.aur_vote_state_dirty = true;
    }
}

/// What: Apply filters and sorting to news feed items.
///
/// Inputs:
/// - `app`: Application state containing news feed data and filter flags.
/// - `payload`: News feed payload containing items and metadata.
///
/// Details:
/// - Does not clear `news_loading` flag here - it will be cleared when news modal is shown.
fn handle_news_feed_items(app: &mut AppState, payload: NewsFeedPayload) {
    tracing::info!(
        items_count = payload.items.len(),
        "received aggregated news feed payload in event loop"
    );
    app.news_items = payload.items;
    app.news_seen_pkg_versions = payload.seen_pkg_versions;
    app.news_seen_pkg_versions_dirty = true;
    app.news_seen_aur_comments = payload.seen_aur_comments;
    app.news_seen_aur_comments_dirty = true;
    match serde_json::to_string_pretty(&app.news_items) {
        Ok(serialized) => {
            if let Err(e) = std::fs::write(&app.news_feed_path, serialized) {
                tracing::warn!(error = %e, path = ?app.news_feed_path, "failed to persist news feed cache");
            }
        }
        Err(e) => tracing::warn!(error = %e, "failed to serialize news feed cache"),
    }
    app.refresh_news_results();

    // News feed is now loaded - clear loading flag and toast
    app.news_loading = false;
    app.toast_message = None;
    app.toast_expires_at = None;

    info!(
        fetched = app.news_items.len(),
        visible = app.news_results.len(),
        max_age_days = app.news_max_age_days.map(i64::from),
        installed_only = app.news_filter_installed_only,
        arch_on = app.news_filter_show_arch_news,
        advisories_on = app.news_filter_show_advisories,
        "news feed updated"
    );
    // Check for network errors and show a small toast
    if crate::sources::take_network_error() {
        app.toast_message = Some("Network error: some news sources unreachable".to_string());
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(5));
    }
}

/// What: Handle a single incremental news item from background continuation.
///
/// Inputs:
/// - `app`: Application state
/// - `item`: The news feed item to add
///
/// Details:
/// - Appends the item to `news_items` if not already present (by id).
/// - Refreshes filtered/sorted results.
/// - Persists the updated feed cache to disk.
fn handle_incremental_news_item(app: &mut AppState, item: crate::state::types::NewsFeedItem) {
    // Check if item already exists (by id)
    if app.news_items.iter().any(|existing| existing.id == item.id) {
        tracing::debug!(
            item_id = %item.id,
            "incremental news item already exists, skipping"
        );
        return;
    }

    tracing::info!(
        item_id = %item.id,
        source = ?item.source,
        title = %item.title,
        "received incremental news item"
    );

    // Add the new item
    app.news_items.push(item);

    // Refresh filtered/sorted results
    app.refresh_news_results();

    // Persist to disk
    if let Ok(serialized) = serde_json::to_string_pretty(&app.news_items)
        && let Err(e) = std::fs::write(&app.news_feed_path, serialized)
    {
        tracing::warn!(error = %e, path = ?app.news_feed_path, "failed to persist incremental news feed cache");
    }
}

/// What: Handle news article content response.
///
/// Inputs:
/// - `app`: Application state
/// - `url`: The URL that was fetched
/// - `content`: The article content
fn handle_news_content(app: &mut AppState, url: &str, content: String) {
    // Only cache successful content, not error messages
    // Error messages start with "Failed to load content:" and should not be persisted
    let is_error = content.starts_with("Failed to load content:");
    if is_error {
        tracing::debug!(
            url,
            "news_content: not caching error response to allow retry"
        );
    } else {
        app.news_content_cache
            .insert(url.to_string(), content.clone());
        app.news_content_cache_dirty = true;
    }

    // Update displayed content if this is for the currently selected item
    if let Some(selected_url) = app
        .news_results
        .get(app.news_selected)
        .and_then(|selected| selected.url.as_deref())
        && selected_url == url
    {
        tracing::debug!(
            url,
            len = content.len(),
            selected = app.news_selected,
            "news_content: response matches selection"
        );
        app.news_content_loading = false;
        app.news_content = if content.is_empty() {
            None
        } else {
            Some(content)
        };
    } else {
        // Clear loading flag even if selection changed; a new request will be issued on next tick.
        tracing::debug!(
            url,
            len = content.len(),
            selected = app.news_selected,
            selected_url = ?app
                .news_results
                .get(app.news_selected)
                .and_then(|selected| selected.url.as_deref()),
            "news_content: response does not match current selection"
        );
        app.news_content_loading = false;
    }
    app.news_content_loading_since = None;
}

/// What: Process one iteration of channel message handling.
///
/// Inputs:
/// - `app`: Application state
/// - `channels`: Communication channels for background workers
///
/// Output: `true` if the event loop should exit, `false` to continue
///
/// Details:
/// - Waits for and processes a single message from any channel
/// - Returns `true` when an event handler indicates exit (e.g., quit command)
/// - Uses select! to wait on multiple channels concurrently
#[allow(clippy::cognitive_complexity, clippy::too_many_lines)]
async fn process_channel_messages(app: &mut AppState, channels: &mut Channels) -> bool {
    select! {
        Some(ev) = channels.event_rx.recv() => {
            let should_exit = crate::events::handle_event_with_pkgbuild_checks(
                &ev,
                app,
                &channels.query_tx,
                &channels.details_req_tx,
                &channels.preview_tx,
                &channels.add_tx,
                &channels.pkgb_req_tx,
                &channels.comments_req_tx,
                &channels.pkgb_check_req_tx,
            );
            dispatch_pi_scan_ui_action(app, channels);
            should_exit
        }
        Some(()) = channels.index_notify_rx.recv() => {
            handle_index_notification(app, channels)
        }
        Some(new_results) = channels.results_rx.recv() => {
            handle_search_results(
                app,
                new_results,
                &channels.details_req_tx,
                &channels.index_notify_tx,
            );
            false
        }
        Some(details) = channels.details_res_rx.recv() => {
            handle_details_update(app, &details, &channels.tick_tx);
            false
        }
        Some(item) = channels.preview_rx.recv() => {
            handle_preview(app, item, &channels.details_req_tx);
            false
        }
        Some(first) = channels.add_rx.recv() => {
            handle_add_batch(app, channels, first);
            false
        }
        Some(result) = channels.deps_res_rx.recv() => {
            handle_dependency_result(app, &result, &channels.tick_tx);
            false
        }
        Some(files) = channels.files_res_rx.recv() => {
            handle_file_result_with_logging(app, channels, &files);
            false
        }
        Some(services) = channels.services_res_rx.recv() => {
            handle_service_result(app, &services, &channels.tick_tx);
            false
        }
        Some(sandbox_info) = channels.sandbox_res_rx.recv() => {
            handle_sandbox_result(app, &sandbox_info, &channels.tick_tx);
            false
        }
        Some(summary_outcome) = channels.summary_res_rx.recv() => {
            handle_summary_result(app, summary_outcome, &channels.tick_tx);
            false
        }
        Some((pkgname, text)) = channels.pkgb_res_rx.recv() => {
            handle_pkgbuild_result(app, pkgname, text, &channels.tick_tx);
            false
        }
        Some((pkgname, result)) = channels.comments_res_rx.recv() => {
            handle_comments_result(app, pkgname, result, &channels.tick_tx);
            false
        }
        Some(response) = channels.pkgb_check_res_rx.recv() => {
            handle_pkgbuild_check_result(app, response, &channels.tick_tx);
            false
        }
        Some(feed) = channels.news_feed_rx.recv() => {
            handle_news_feed_items(app, feed);
            false
        }
        Some(item) = channels.news_incremental_rx.recv() => {
            handle_incremental_news_item(app, item);
            false
        }
        Some((url, content)) = channels.news_content_res_rx.recv() => {
            handle_news_content(app, &url, content);
            false
        }
        Some(msg) = channels.net_err_rx.recv() => {
            handle_network_error(app, msg);
            false
        }
        Some(()) = channels.tick_rx.recv() => {
            handle_tick(
                app,
                &channels.query_tx,
                &channels.details_req_tx,
                &channels.pkgb_req_tx,
                &channels.deps_req_tx,
                &channels.files_req_tx,
                &channels.services_req_tx,
                &channels.sandbox_req_tx,
                &channels.summary_req_tx,
                &channels.updates_tx,
                &channels.aur_vote_req_tx,
                &channels.aur_vote_state_req_tx,
                &channels.executor_req_tx,
                &channels.post_summary_req_tx,
                &channels.news_content_req_tx,
            );
            poll_pi_scan_background_acknowledgement(app);
            poll_pi_scan_budget_acknowledgement(app);
            false
        }
        Some(items) = channels.news_rx.recv() => {
            tracing::info!(
                items_count = items.len(),
                news_loading_before = app.news_loading,
                "received news items from channel"
            );
            handle_news(app, &items);
            tracing::info!(
                news_loading_after = app.news_loading,
                modal = ?app.modal,
                "handle_news completed"
            );
            false
        }
        Some(announcement) = channels.announcement_rx.recv() => {
            handle_remote_announcement(app, announcement);
            false
        }
        Some((txt, color)) = channels.status_rx.recv() => {
            handle_status(app, &txt, color);
            false
        }
        Some(payload) = channels.updates_rx.recv() => {
            let pi_scan_tx = channels
                .pi_scan_runtime_enabled
                .then_some(&channels.pi_scan_request_tx);
            handle_updates_list(app, payload, pi_scan_tx);
            false
        }
        Some(aur_vote_response) = channels.aur_vote_res_rx.recv() => { handle_aur_vote_response(app, aur_vote_response); false }
        Some(aur_vote_state_response) = channels.aur_vote_state_res_rx.recv() => { handle_aur_vote_state_response(app, aur_vote_state_response); false }
        Some(executor_output) = channels.executor_res_rx.recv() => {
            handle_executor_output(app, executor_output);
            false
        }
        Some(post_summary_data) = channels.post_summary_res_rx.recv() => {
            handle_post_summary_result(app, post_summary_data);
            false
        }
        Some(event) = channels.pi_scan_setup_event_rx.recv() => {
            apply_pi_scan_setup_event(app, event);
            false
        }
        Some(timeout) = channels.pi_scan_setup_timeout_rx.recv() => {
            apply_pi_scan_setup_timeout(app, timeout);
            false
        }
        Some(transfer) = channels.pi_scan_setup_transfer_rx.recv() => {
            begin_pi_scan_runtime_transfer(app, channels, transfer);
            false
        }
        Some(completion) = channels.pi_scan_transfer_completion_rx.recv() => {
            complete_pi_scan_runtime_transfer_follow_up(app, channels, completion);
            false
        }
        Some(notice) = channels.pi_scan_notice_rx.recv() => {
            apply_pi_scan_runtime_notice(app, notice);
            false
        }
        Some(progress) = channels.pi_scan_progress_rx.recv() => {
            apply_pi_scan_progress(app, Some(&channels.pi_scan_request_tx), progress);
            false
        }
        Some(result) = channels.pi_scan_result_rx.recv() => {
            apply_pi_scan_result(app, channels, result);
            false
        }
        else => false
    }
}

/// Dispatch one isolated wizard action through the always-available setup controller.
fn dispatch_pi_scan_setup_action(app: &mut AppState, channels: &Channels) {
    use crate::state::pi_scan_setup::PiScanSetupDraftAction;

    let (action, candidate, consent, confirmations) = {
        let Some(wizard) = app.pi_scan.wizard.as_mut() else {
            return;
        };
        let Some(action) = wizard.pending_action.take() else {
            return;
        };
        (
            action,
            wizard.candidate.clone(),
            wizard.candidate_consent,
            wizard.confirmations,
        )
    };
    let (correlation_id, apply_action, request) = match action {
        PiScanSetupDraftAction::Probe {
            correlation_id,
            binary,
        } => (
            correlation_id,
            false,
            crate::app::runtime::workers::pi_scan_setup::PiScanSetupRequest::BeginSetupProbe {
                correlation_id,
                binary,
            },
        ),
        PiScanSetupDraftAction::Validate { correlation_id } => (
            correlation_id,
            false,
            crate::app::runtime::workers::pi_scan_setup::PiScanSetupRequest::ValidateSetupCandidate {
                correlation_id,
                candidate,
                consent,
                confirmations,
            },
        ),
        PiScanSetupDraftAction::Apply {
            correlation_id,
            validation_binding,
        } => (
            correlation_id,
            true,
            crate::app::runtime::workers::pi_scan_setup::PiScanSetupRequest::ApplySetupCandidate {
                correlation_id,
                candidate,
                consent,
                confirmations,
                validation_binding,
            },
        ),
    };
    app.pi_scan.last_setup_correlation = correlation_id;
    if let Err(error) = channels.pi_scan_setup_request_tx.send(request) {
        let reason = format!(
            "{}: {error}",
            crate::i18n::t(app, "app.pi_scan.wizard.failure.controller_unavailable")
        );
        let accepted = app.pi_scan.wizard.as_mut().is_some_and(|wizard| {
            wizard.accept_failure(correlation_id, apply_action, reason.clone())
        });
        if !accepted {
            app.pi_scan.set_foreground_notice(
                reason,
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
            );
        }
        if apply_action {
            app.pi_scan.finish_setup_transaction(correlation_id);
        }
    }
}

/// Project one correlated setup-controller event into wizard or workspace state.
fn apply_pi_scan_setup_event(
    app: &mut AppState,
    event: crate::app::runtime::workers::pi_scan_setup::PiScanSetupEvent,
) {
    use crate::app::runtime::workers::pi_scan_setup::{PiScanSetupEvent, PiScanSetupStage};
    match event {
        PiScanSetupEvent::CapabilitiesVerified {
            correlation_id,
            snapshot,
        } => {
            let accepted = app.pi_scan.wizard.as_mut().is_some_and(|wizard| {
                wizard.accept_verified_facts(correlation_id, wizard_facts(*snapshot))
            });
            log_stale_setup_event(accepted, correlation_id, "capabilities");
        }
        PiScanSetupEvent::CandidateValidated {
            correlation_id,
            validation_binding,
        } => {
            let accepted =
                app.pi_scan.wizard.as_mut().is_some_and(|wizard| {
                    wizard.accept_validation(correlation_id, validation_binding)
                });
            log_stale_setup_event(accepted, correlation_id, "validation");
        }
        PiScanSetupEvent::Applied { correlation_id, .. } => {
            let accepted = app.pi_scan.wizard.as_mut().is_some_and(|wizard| {
                wizard.accept_apply_status(
                    correlation_id,
                    crate::state::PiScanSetupApplyStatus::Persisting,
                )
            });
            log_stale_setup_event(
                accepted || app.pi_scan.setup_transaction_matches(correlation_id),
                correlation_id,
                "applied",
            );
        }
        PiScanSetupEvent::Failed {
            correlation_id,
            stage,
            reason,
        } => {
            let stage_key = setup_stage_key(stage);
            let message = format!(
                "{}: {reason}",
                crate::i18n::t(
                    app,
                    &format!("app.pi_scan.wizard.failure_stage.{stage_key}")
                )
            );
            let transaction_matches = app.pi_scan.setup_transaction_matches(correlation_id);
            let current_correlation =
                transaction_matches || app.pi_scan.last_setup_correlation == correlation_id;
            let apply_failure =
                transaction_matches
                    || matches!(
                        stage,
                        PiScanSetupStage::Activation | PiScanSetupStage::Persistence
                    )
                    || app.pi_scan.wizard.as_ref().is_some_and(|wizard| {
                        wizard.step == crate::state::PiScanSetupStep::Activate
                    });
            let accepted = app.pi_scan.wizard.as_mut().is_some_and(|wizard| {
                wizard.accept_failure(correlation_id, apply_failure, message.clone())
            });
            if transaction_matches {
                app.pi_scan.finish_setup_transaction(correlation_id);
            }
            if !accepted && current_correlation {
                app.pi_scan.set_foreground_notice(
                    message,
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
                );
            }
            log_stale_setup_event(accepted || current_correlation, correlation_id, stage_key);
        }
    }
}

/// Project one enforced setup timeout without accepting a stale correlation.
fn apply_pi_scan_setup_timeout(
    app: &mut AppState,
    timeout: crate::app::runtime::workers::pi_scan_setup::PiScanSetupTimeout,
) {
    let stage_key = setup_stage_key(timeout.stage);
    let message = format!(
        "{}: {}s",
        crate::i18n::t(
            app,
            &format!("app.pi_scan.wizard.failure_timeout.{stage_key}")
        ),
        timeout.deadline.as_secs()
    );
    let transaction_matches = app
        .pi_scan
        .setup_transaction_matches(timeout.correlation_id);
    let current_correlation =
        transaction_matches || app.pi_scan.last_setup_correlation == timeout.correlation_id;
    let accepted = app.pi_scan.wizard.as_mut().is_some_and(|wizard| {
        wizard.accept_failure(timeout.correlation_id, transaction_matches, message.clone())
    });
    if transaction_matches {
        app.pi_scan.finish_setup_transaction(timeout.correlation_id);
    }
    if !accepted && current_correlation {
        app.pi_scan.set_foreground_notice(
            message,
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
        );
    }
    log_stale_setup_event(
        accepted || current_correlation,
        timeout.correlation_id,
        "timeout",
    );
}

/// Return the localization suffix for one typed setup stage.
const fn setup_stage_key(
    stage: crate::app::runtime::workers::pi_scan_setup::PiScanSetupStage,
) -> &'static str {
    use crate::app::runtime::workers::pi_scan_setup::PiScanSetupStage;
    match stage {
        PiScanSetupStage::Probe => "probe",
        PiScanSetupStage::CandidateValidation => "validation",
        PiScanSetupStage::Activation => "activation",
        PiScanSetupStage::Persistence => "persistence",
    }
}

/// Debug-log one setup response rejected by the current correlation owner.
fn log_stale_setup_event(accepted: bool, correlation_id: u64, stage: &str) {
    if !accepted {
        tracing::debug!(
            correlation_id,
            stage,
            "ignored stale Pi Scan setup response"
        );
    }
}

/// Convert the runtime setup projection into credential-free wizard display facts.
fn wizard_facts(
    snapshot: crate::pi_scan_orchestrator::SetupSnapshot,
) -> crate::state::PiScanSetupVerifiedFacts {
    crate::state::PiScanSetupVerifiedFacts {
        pi_version: snapshot.pi_version,
        routes: snapshot.available_models,
        route_reservations: snapshot.route_reservations,
        reservation: snapshot.reservation,
        pricing_binding: snapshot.pricing_binding,
        pricing_observed_at_unix_seconds: snapshot.pricing_observed_at_unix_seconds,
        maximum_pricing_age_seconds: snapshot.maximum_pricing_age_seconds,
        pricing_summary: snapshot.pricing_summary,
    }
}

/// Begin one runtime transfer without awaiting its bounded shutdown on the redraw path.
fn begin_pi_scan_runtime_transfer(
    app: &mut AppState,
    channels: &Channels,
    transfer: crate::app::runtime::workers::pi_scan_setup::PiScanRuntimeTransfer,
) {
    let correlation_id = transfer.correlation_id();
    if !app.pi_scan.setup_transaction_matches(correlation_id) {
        tracing::debug!(
            correlation_id,
            "rolling back stale Pi Scan runtime transfer"
        );
        spawn_pi_scan_transfer_rollback(channels, transfer);
        return;
    }
    if setup_abandonment_requested(app, correlation_id) {
        spawn_pi_scan_transfer_rollback(channels, transfer);
        return;
    }
    if let Some(wizard) = app.pi_scan.wizard.as_mut() {
        let _ = wizard.accept_apply_status(
            correlation_id,
            crate::state::PiScanSetupApplyStatus::Persisting,
        );
    }
    let previous_options = channels.pi_scan_runtime_options.clone();
    let shutdown_tx = channels.pi_scan_shutdown_tx.clone();
    let completion_tx = channels.pi_scan_transfer_completion_tx.clone();
    tokio::spawn(async move {
        let result = shutdown_pi_scan_owner(shutdown_tx).await;
        let completion = super::channels::PiScanRuntimeTransferCompletion::OwnerShutdown {
            transfer: Box::new(transfer),
            previous_options: Box::new(previous_options),
            result,
        };
        if let Err(error) = completion_tx.send(completion)
            && let super::channels::PiScanRuntimeTransferCompletion::OwnerShutdown {
                transfer, ..
            } = error.0
        {
            drop(transfer.rollback_with_outcome());
        }
    });
}

/// Complete one typed transfer follow-up while retaining final owner swaps in the event loop.
fn complete_pi_scan_runtime_transfer_follow_up(
    app: &mut AppState,
    channels: &mut Channels,
    completion: super::channels::PiScanRuntimeTransferCompletion,
) {
    match completion {
        super::channels::PiScanRuntimeTransferCompletion::Rollback(report) => {
            project_pi_scan_rollback_report(app, report);
        }
        super::channels::PiScanRuntimeTransferCompletion::OwnerShutdown {
            transfer,
            previous_options,
            result,
        } => complete_pi_scan_owner_shutdown(
            app,
            channels,
            *transfer,
            previous_options.as_ref(),
            result,
        ),
    }
}

/// Finish candidate activation after the previous owner's bounded wait completes.
fn complete_pi_scan_owner_shutdown(
    app: &mut AppState,
    channels: &mut Channels,
    transfer: crate::app::runtime::workers::pi_scan_setup::PiScanRuntimeTransfer,
    previous_options: &crate::app::runtime::workers::pi_scan::PiScanRuntimeOptions,
    result: super::channels::PiScanOwnerShutdownResult,
) {
    let correlation_id = transfer.correlation_id();
    if let Some(failure) = result.failure {
        let restore = failure
            .owner_stopped
            .then(|| restore_pi_scan_owner(channels, previous_options).err())
            .flatten();
        let runtime_connected = failure.owner_stopped && restore.is_none();
        let rollback = transfer.rollback_with_outcome();
        let reason = combine_setup_failures(
            app,
            combine_setup_failures(app, failure.reason, restore),
            Some(rollback_status(app, &rollback)),
        );
        fail_pi_scan_transfer(app, correlation_id, &reason, runtime_connected);
        return;
    }
    if setup_abandonment_requested(app, correlation_id) {
        let restore = restore_pi_scan_owner(channels, previous_options).err();
        let mut report = transfer.rollback_with_outcome();
        if let Some(reason) = restore {
            report.outcome =
                crate::app::runtime::workers::pi_scan_setup::PiScanRollbackOutcome::Failed {
                    reason: combine_setup_failures(
                        app,
                        crate::i18n::t(app, "app.pi_scan.notices.setup_rollback_complete"),
                        Some(reason),
                    ),
                };
        }
        project_pi_scan_rollback_report(app, report);
        return;
    }
    if let Some(wizard) = app.pi_scan.wizard.as_mut() {
        let _ = wizard.accept_apply_status(
            correlation_id,
            crate::state::PiScanSetupApplyStatus::Activating,
        );
    }
    let activated = match transfer.activate() {
        Ok(activated) => activated,
        Err(error) => {
            let restore = restore_pi_scan_owner(channels, previous_options).err();
            let runtime_connected = restore.is_none();
            fail_pi_scan_transfer(
                app,
                correlation_id,
                &combine_setup_failures(app, error.to_string(), restore),
                runtime_connected,
            );
            return;
        }
    };
    let effective = activated.effective().clone();
    let snapshot = activated.snapshot().clone();
    let new_options = super::pi_scan_runtime_options_for_settings(&effective, app.dry_run);
    let runtime = match activated.commit() {
        Ok(runtime) => runtime,
        Err(reason) => {
            let restore = restore_pi_scan_owner(channels, previous_options).err();
            let runtime_connected = restore.is_none();
            fail_pi_scan_transfer(
                app,
                correlation_id,
                &combine_setup_failures(app, reason, restore),
                runtime_connected,
            );
            return;
        }
    };
    install_pi_scan_owner(channels, runtime, new_options);
    complete_pi_scan_transfer(app, correlation_id, effective, snapshot);
}

/// Return whether one matching setup transaction has requested abandonment.
fn setup_abandonment_requested(app: &AppState, correlation_id: u64) -> bool {
    app.pi_scan.setup_transaction.is_some_and(|transaction| {
        transaction.correlation_id == correlation_id
            && transaction.abandonment
                == crate::state::pi_scan_ui::PiScanSetupAbandonment::AbandonRequested
    })
}

/// Explicitly roll back an unactivated transfer away from the redraw path.
fn spawn_pi_scan_transfer_rollback(
    channels: &Channels,
    transfer: crate::app::runtime::workers::pi_scan_setup::PiScanRuntimeTransfer,
) {
    let completion_tx = channels.pi_scan_transfer_completion_tx.clone();
    tokio::task::spawn_blocking(move || {
        let report = transfer.rollback_with_outcome();
        drop(
            completion_tx.send(super::channels::PiScanRuntimeTransferCompletion::Rollback(
                report,
            )),
        );
    });
}

/// Request bounded durability from a cloned runtime endpoint.
async fn shutdown_pi_scan_owner(
    shutdown_tx: tokio::sync::mpsc::UnboundedSender<
        crate::app::runtime::workers::pi_scan::PiScanShutdownMessage,
    >,
) -> super::channels::PiScanOwnerShutdownResult {
    let result = shutdown_pi_scan_owner_inner(shutdown_tx).await;
    super::channels::PiScanOwnerShutdownResult {
        failure: result.err(),
    }
}

/// Await one shutdown acknowledgement without borrowing central Channels ownership.
async fn shutdown_pi_scan_owner_inner(
    shutdown_tx: tokio::sync::mpsc::UnboundedSender<
        crate::app::runtime::workers::pi_scan::PiScanShutdownMessage,
    >,
) -> Result<(), super::channels::PiScanOwnerShutdownFailure> {
    let (acknowledge, receiver) = std::sync::mpsc::sync_channel(1);
    shutdown_tx
        .send(crate::app::runtime::workers::pi_scan::PiScanShutdownMessage { acknowledge })
        .map_err(|error| super::channels::PiScanOwnerShutdownFailure {
            reason: format!("could not stop the previous Pi Scan runtime: {error}"),
            owner_stopped: true,
        })?;
    let acknowledgement = tokio::task::spawn_blocking(move || {
        receiver.recv_timeout(std::time::Duration::from_secs(10))
    })
    .await
    .map_err(|error| super::channels::PiScanOwnerShutdownFailure {
        reason: format!("Pi Scan shutdown wait failed: {error}"),
        owner_stopped: false,
    })?
    .map_err(|error| super::channels::PiScanOwnerShutdownFailure {
        reason: format!("Pi Scan shutdown exceeded its bounded deadline: {error}"),
        owner_stopped: false,
    })?;
    if acknowledgement.persisted {
        Ok(())
    } else {
        Err(super::channels::PiScanOwnerShutdownFailure {
            reason: acknowledgement.warning.unwrap_or_else(|| {
                "previous Pi Scan runtime did not reach its durability boundary".to_string()
            }),
            owner_stopped: true,
        })
    }
}

/// Restore the exact previous runtime options after a failed candidate activation.
fn restore_pi_scan_owner(
    channels: &mut Channels,
    options: &crate::app::runtime::workers::pi_scan::PiScanRuntimeOptions,
) -> Result<(), String> {
    let runtime = spawn_pi_scan_owner(options)?;
    install_pi_scan_owner(channels, runtime, options.clone());
    Ok(())
}

/// Spawn one worker owner from already validated current or rollback options.
fn spawn_pi_scan_owner(
    options: &crate::app::runtime::workers::pi_scan::PiScanRuntimeOptions,
) -> Result<crate::app::runtime::workers::pi_scan::PiScanRuntimeChannels, String> {
    if options.effective_enabled() && options.production.is_some() {
        crate::pi_scan_production::spawn_production_pi_scan_worker(options)
    } else {
        crate::app::runtime::workers::pi_scan::spawn_pi_scan_worker(options.clone())
            .map_err(|error| error.to_string())
    }
}

/// Replace every runtime endpoint together so exactly one owner is addressable.
fn install_pi_scan_owner(
    channels: &mut Channels,
    runtime: crate::app::runtime::workers::pi_scan::PiScanRuntimeChannels,
    options: crate::app::runtime::workers::pi_scan::PiScanRuntimeOptions,
) {
    channels.pi_scan_request_tx = runtime.request_tx;
    channels.pi_scan_user_pause_tx = runtime.user_pause_tx;
    channels.pi_scan_cancel_tx = runtime.cancel_tx;
    channels.pi_scan_session_tx = runtime.session_tx;
    channels.pi_scan_shutdown_tx = runtime.shutdown_tx;
    channels.pi_scan_progress_rx = runtime.progress_rx;
    channels.pi_scan_result_rx = runtime.result_rx;
    channels.pi_scan_notice_rx = runtime.notice_rx;
    channels.pi_scan_runtime_enabled = options.effective_enabled();
    channels.pi_scan_runtime_options = options;
}

/// Project successful runtime ownership only after the non-fallible channel swap.
fn complete_pi_scan_transfer(
    app: &mut AppState,
    correlation_id: u64,
    effective: crate::theme::PiScanSettings,
    snapshot: crate::pi_scan_orchestrator::SetupSnapshot,
) {
    let (draft_consent, confirmations) = app.pi_scan.wizard.as_ref().map_or_else(
        || {
            (
                crate::state::pi_scan::PiScanConsentState::default(),
                crate::state::PiScanSetupConfirmations::default(),
            )
        },
        |wizard| (wizard.candidate_consent, wizard.confirmations),
    );
    app.pi_scan.settings = effective;
    app.pi_scan.runtime.consent = crate::state::pi_scan::PiScanConsentState {
        background_observation: draft_consent.background_observation,
        paid_execution: confirmations.foreground_paid_confirmed,
    };
    app.pi_scan.disclosure_confirmed = confirmations.disclosure_confirmed;
    app.pi_scan.fallback_confirmed = confirmations.fallback_confirmed;
    app.pi_scan.background_paid_execution_confirmed = draft_consent.paid_execution;
    app.pi_scan.readiness_warning_confirmed = confirmations.readiness_warning_confirmed;
    app.pi_scan.verified_pi_version = snapshot.pi_version;
    app.pi_scan.verified_provider = snapshot.selected_provider;
    app.pi_scan.verified_model = snapshot.selected_model;
    app.pi_scan.verified_available_models = snapshot
        .available_models
        .iter()
        .map(|(provider, model)| format!("{provider}/{model}"))
        .collect();
    app.pi_scan.verified_reservation = snapshot.reservation;
    app.pi_scan.verified_pricing_binding = snapshot.pricing_binding;
    app.pi_scan.verified_pricing_summary = snapshot.pricing_summary;
    app.pi_scan.setup_facts_verified = true;
    app.pi_scan.availability = crate::state::PiScanAvailability::RuntimeConnected;
    app.pi_scan.readiness = crate::state::PiScanReadiness::Confirmed;
    if let Some(wizard) = app.pi_scan.wizard.as_mut() {
        let _ = wizard.accept_apply_status(
            correlation_id,
            crate::state::PiScanSetupApplyStatus::Complete,
        );
    }
    app.pi_scan.finish_setup_transaction(correlation_id);
    app.pi_scan.set_foreground_notice(
        crate::i18n::t(app, "app.pi_scan.notices.setup_complete"),
        crate::state::pi_scan_ui::PiScanNoticeSeverity::Success,
    );
}

/// Keep the previous projection authoritative and expose actionable retry guidance.
fn fail_pi_scan_transfer(
    app: &mut AppState,
    correlation_id: u64,
    reason: &str,
    runtime_connected: bool,
) {
    app.pi_scan.availability = if runtime_connected {
        crate::state::PiScanAvailability::RuntimeConnected
    } else {
        crate::state::PiScanAvailability::RuntimeDisconnected
    };
    let accepted = app
        .pi_scan
        .wizard
        .as_mut()
        .is_some_and(|wizard| wizard.accept_failure(correlation_id, true, reason.to_string()));
    let transaction_matches = app.pi_scan.finish_setup_transaction(correlation_id);
    if !accepted && transaction_matches {
        app.pi_scan.set_foreground_notice(
            format!(
                "{}: {reason}",
                crate::i18n::t(app, "app.pi_scan.notices.setup_failed")
            ),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
        );
    }
}

/// Project one explicit rollback outcome and terminalize its matching setup transaction.
fn project_pi_scan_rollback_report(
    app: &mut AppState,
    report: crate::app::runtime::workers::pi_scan_setup::PiScanRollbackReport,
) {
    let transaction_matches = app.pi_scan.finish_setup_transaction(report.correlation_id);
    match report.outcome {
        crate::app::runtime::workers::pi_scan_setup::PiScanRollbackOutcome::Succeeded => {
            if transaction_matches {
                app.pi_scan.set_foreground_notice(
                    crate::i18n::t(app, "app.pi_scan.notices.setup_rollback_complete"),
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Warning,
                );
            } else {
                tracing::debug!(
                    correlation_id = report.correlation_id,
                    "completed rollback for stale Pi Scan transfer"
                );
            }
        }
        crate::app::runtime::workers::pi_scan_setup::PiScanRollbackOutcome::Failed { reason } => {
            let message = format!(
                "{}: {reason}",
                crate::i18n::t(app, "app.pi_scan.notices.setup_rollback_failed")
            );
            if transaction_matches {
                app.pi_scan.set_foreground_notice(
                    message,
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
                );
            } else {
                app.pi_scan.set_background_notice(
                    message,
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
                );
            }
        }
    }
}

/// Return localized explicit rollback status for setup-failure composition.
fn rollback_status(
    app: &AppState,
    report: &crate::app::runtime::workers::pi_scan_setup::PiScanRollbackReport,
) -> String {
    match &report.outcome {
        crate::app::runtime::workers::pi_scan_setup::PiScanRollbackOutcome::Succeeded => {
            crate::i18n::t(app, "app.pi_scan.notices.setup_rollback_complete")
        }
        crate::app::runtime::workers::pi_scan_setup::PiScanRollbackOutcome::Failed { reason } => {
            format!(
                "{}: {reason}",
                crate::i18n::t(app, "app.pi_scan.notices.setup_rollback_failed")
            )
        }
    }
}

/// Append an independently localized rollback/restart outcome without hiding the primary error.
fn combine_setup_failures(app: &AppState, primary: String, secondary: Option<String>) -> String {
    match secondary {
        Some(secondary) => format!(
            "{primary}\n{}: {secondary}",
            crate::i18n::t(app, "app.pi_scan.notices.setup_secondary_outcome")
        ),
        None => primary,
    }
}

/// What: Dispatch one pending Pi Scan workspace action through the typed WS3 channels.
///
/// Inputs:
/// - `app`: Cohesive UI/runtime projection.
/// - `channels`: Runtime senders and effective scanner gate.
///
/// Output:
/// - The pending action is consumed after a send attempt; send failures become a visible notice.
///
/// Details:
/// - Consent is sent independently from paid/background execution. Queue requests carry only
///   validated package-base/full-OID identity and conservative worst-case reservations.
fn dispatch_pi_scan_ui_action(app: &mut AppState, channels: &Channels) {
    use crate::state::PiScanUiAction;

    if app.app_mode != crate::state::types::AppMode::PiScan {
        return;
    }
    dispatch_pi_scan_setup_action(app, channels);
    let Some(action) = app.pi_scan.pending_action.take() else {
        return;
    };
    let probing_setup = action == PiScanUiAction::ProbeSetup;
    if matches!(action, PiScanUiAction::Pause | PiScanUiAction::Resume) {
        let action_key = if action == PiScanUiAction::Pause {
            "pause"
        } else {
            "resume"
        };
        let state_key = if app.pi_scan.runtime.active.is_some() {
            "queued"
        } else {
            "requesting"
        };
        app.pi_scan.set_foreground_notice(
            crate::i18n::t(
                app,
                &format!("app.pi_scan.notices.policy.{action_key}.{state_key}"),
            ),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        );
    }
    let sent = match action {
        PiScanUiAction::ProbeSetup => channels
            .pi_scan_request_tx
            .send(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::ProbeSetup)
            .map_err(|error| error.to_string()),
        PiScanUiAction::UpdateConsent => channels
            .pi_scan_request_tx
            .send(
                crate::app::runtime::workers::pi_scan::PiScanRequestMessage::SetConsentDetails {
                    consent: app.pi_scan.runtime.consent,
                    disclosure_confirmed: app.pi_scan.disclosure_confirmed,
                    fallback_confirmed: app.pi_scan.fallback_confirmed,
                    background_paid_execution_confirmed: app
                        .pi_scan
                        .background_paid_execution_confirmed,
                    readiness_warning_confirmed: app.pi_scan.readiness_warning_confirmed,
                },
            )
            .map_err(|error| error.to_string()),
        PiScanUiAction::SetBackgroundExecution(enabled) => {
            dispatch_pi_scan_background_toggle(app, channels, enabled)
        }
        PiScanUiAction::QueueSelected => send_selected_pi_scan_targets(app, channels, None),
        PiScanUiAction::Retry => {
            let names = app.pi_scan.retry_target_names();
            if names.is_empty() {
                Err(crate::i18n::t(
                    app,
                    "app.pi_scan.notices.select_failed_target",
                ))
            } else {
                send_selected_pi_scan_targets(app, channels, Some(names))
            }
        }
        PiScanUiAction::Pause => channels
            .pi_scan_user_pause_tx
            .send(crate::app::runtime::workers::pi_scan::PiScanUserPauseMessage { paused: true })
            .map_err(|error| error.to_string()),
        PiScanUiAction::Resume => channels
            .pi_scan_user_pause_tx
            .send(crate::app::runtime::workers::pi_scan::PiScanUserPauseMessage { paused: false })
            .map_err(|error| error.to_string()),
        PiScanUiAction::Cancel(correlation_id) => {
            let sent = channels
                .pi_scan_cancel_tx
                .send(crate::app::runtime::workers::pi_scan::PiScanCancelMessage {
                    correlation_id,
                    requested_at_unix: pi_scan_unix_now(),
                })
                .map_err(|error| error.to_string());
            if sent.is_ok() {
                if let Some(active) = app.pi_scan.runtime.active.as_mut()
                    && active.correlation_id == correlation_id
                {
                    active.cancellation_suppressed = true;
                }
                app.pi_scan.set_foreground_notice(
                    crate::i18n::t(app, "app.pi_scan.notices.cancel_requested"),
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Warning,
                );
            }
            sent
        }
        PiScanUiAction::AdjustBudgets(adjustment) => {
            dispatch_pi_scan_budget_adjustment(app, channels, adjustment)
        }
        PiScanUiAction::ContinueSelected => continue_selected_pi_scan_result(app, channels),
        PiScanUiAction::AcceptBaseline => accept_selected_pi_scan_baseline(app, channels),
    };
    if let Err(reason) = sent {
        if probing_setup {
            app.pi_scan.pending_setup_consent = None;
        }
        app.pi_scan.set_foreground_notice(
            reason,
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
        );
    }
}

/// Dispatch one unattended preference request with request-owned acknowledgement ownership.
fn dispatch_pi_scan_background_toggle(
    app: &mut AppState,
    channels: &Channels,
    enabled: bool,
) -> Result<(), String> {
    let (acknowledge, receiver) = tokio::sync::mpsc::unbounded_channel();
    app.pi_scan.background_acknowledgement_rx = Some(receiver);
    let request =
        crate::app::runtime::workers::pi_scan::PiScanRequestMessage::SetBackgroundExecution {
            enabled,
            acknowledge,
        };
    if channels.pi_scan_request_tx.send(request).is_err() {
        app.pi_scan.finish_background_toggle();
        return Err(crate::i18n::t(
            app,
            "app.pi_scan.notices.background_channel_closed",
        ));
    }
    Ok(())
}

/// Poll and project at most one unattended-setting acknowledgement on the redraw tick.
fn poll_pi_scan_background_acknowledgement(app: &mut AppState) {
    let received = app
        .pi_scan
        .background_acknowledgement_rx
        .as_mut()
        .map(tokio::sync::mpsc::UnboundedReceiver::try_recv);
    match received {
        Some(Ok(acknowledgement)) => {
            apply_pi_scan_background_acknowledgement(app, acknowledgement);
        }
        Some(Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)) => {
            app.pi_scan.finish_background_toggle();
            app.pi_scan.set_foreground_notice(
                crate::i18n::t(app, "app.pi_scan.notices.background_channel_closed"),
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
            );
        }
        Some(Err(tokio::sync::mpsc::error::TryRecvError::Empty)) | None => {}
    }
}

/// Project one authoritative unattended-setting acknowledgement into the workspace.
fn apply_pi_scan_background_acknowledgement(
    app: &mut AppState,
    acknowledgement: crate::app::runtime::workers::pi_scan::PiScanBackgroundExecutionAcknowledgement,
) {
    use crate::app::runtime::workers::pi_scan::PiScanBackgroundExecutionAcknowledgement;
    app.pi_scan.finish_background_toggle();
    match acknowledgement {
        PiScanBackgroundExecutionAcknowledgement::Applied { enabled } => {
            app.pi_scan.settings.background_enabled = enabled;
            let key = if enabled {
                "app.pi_scan.notices.background_enabled"
            } else {
                "app.pi_scan.notices.background_disabled"
            };
            app.pi_scan.set_foreground_notice(
                crate::i18n::t(app, key),
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Success,
            );
        }
        PiScanBackgroundExecutionAcknowledgement::DryRunPreview { enabled } => {
            let key = if enabled {
                "app.pi_scan.notices.background_enable_preview"
            } else {
                "app.pi_scan.notices.background_disable_preview"
            };
            app.pi_scan.set_foreground_notice(
                crate::i18n::t(app, key),
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
            );
        }
        PiScanBackgroundExecutionAcknowledgement::NeedsSetup {
            effective_enabled,
            reason,
            ..
        } => {
            app.pi_scan.settings.background_enabled = effective_enabled;
            app.pi_scan.begin_setup_wizard(false);
            app.pi_scan.set_foreground_notice(
                crate::i18n::t_fmt1(app, "app.pi_scan.notices.background_needs_setup", &reason),
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Warning,
            );
        }
        PiScanBackgroundExecutionAcknowledgement::Failed {
            requested_enabled,
            effective_enabled,
            reason,
        } => {
            app.pi_scan.settings.background_enabled = effective_enabled;
            let text = if !requested_enabled && !effective_enabled {
                crate::i18n::t_fmt1(
                    app,
                    "app.pi_scan.notices.background_disable_failed",
                    &reason,
                )
            } else {
                crate::i18n::t_fmt1(app, "app.pi_scan.notices.background_toggle_failed", &reason)
            };
            app.pi_scan
                .set_foreground_notice(text, crate::state::pi_scan_ui::PiScanNoticeSeverity::Error);
        }
    }
}

/// What: Dispatch one budget adjustment with request-owned typed acknowledgement ownership.
///
/// Inputs:
/// - `app`: Submitting focused dialog.
/// - `channels`: Current sequential runtime owner.
/// - `adjustment`: Exact Double or Unlimited selection.
///
/// Output:
/// - Sends [`PiScanRequestMessage::AdjustBudgets`] or retains an actionable rejection.
///
/// Details:
/// - This seam performs no settings or state-file writes and never opens guided setup.
fn dispatch_pi_scan_budget_adjustment(
    app: &mut AppState,
    channels: &Channels,
    adjustment: crate::state::pi_scan::PiScanBudgetAdjustment,
) -> Result<(), String> {
    let (acknowledge, receiver) = tokio::sync::mpsc::unbounded_channel();
    app.pi_scan.budget_acknowledgement_rx = Some(receiver);
    let request = crate::app::runtime::workers::pi_scan::PiScanRequestMessage::AdjustBudgets {
        adjustment,
        now_unix: pi_scan_unix_now(),
        acknowledge,
    };
    if let Err(error) = channels.pi_scan_request_tx.send(request) {
        app.pi_scan.budget_acknowledgement_rx = None;
        if let Some(dialog) = app.pi_scan.budget_dialog.as_mut() {
            dialog.status = crate::state::pi_scan_ui::PiScanBudgetDialogStatus::Rejected;
            dialog.rejection = Some(error.to_string());
        }
        return Err(error.to_string());
    }
    Ok(())
}

/// What: Poll and project at most one terminal budget acknowledgement on the redraw tick.
///
/// Inputs:
/// - `app`: Workspace retaining the request-owned receiver.
///
/// Output:
/// - Applies one acknowledgement, leaves an empty receiver pending, or clears disconnection.
///
/// Details:
/// - Tick polling avoids adding a second receiver owner and keeps central event-loop mutation serialized.
fn poll_pi_scan_budget_acknowledgement(app: &mut AppState) {
    let received = app
        .pi_scan
        .budget_acknowledgement_rx
        .as_mut()
        .map(tokio::sync::mpsc::UnboundedReceiver::try_recv);
    match received {
        Some(Ok(acknowledgement)) => {
            app.pi_scan.budget_acknowledgement_rx = None;
            apply_pi_scan_budget_acknowledgement(app, acknowledgement);
        }
        Some(Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)) => {
            app.pi_scan.budget_acknowledgement_rx = None;
            reject_pi_scan_budget_dialog(
                app,
                "The Pi Scan runtime closed the budget acknowledgement channel; retry the adjustment",
            );
        }
        Some(Err(tokio::sync::mpsc::error::TryRecvError::Empty)) | None => {}
    }
}

/// What: Project one authoritative typed budget acknowledgement into visible workspace state.
///
/// Inputs:
/// - `app`: Runtime/UI projection.
/// - `acknowledgement`: Request-owned terminal response from WS1.
///
/// Output:
/// - Closes successful/stale choices, projects durable limits/pause, or retains rejection.
///
/// Details:
/// - Dry-run previews never mutate limits or pauses. User and Service pauses are untouched.
fn apply_pi_scan_budget_acknowledgement(
    app: &mut AppState,
    acknowledgement: crate::app::runtime::workers::pi_scan::PiScanBudgetAdjustmentAcknowledgement,
) {
    use crate::app::runtime::workers::pi_scan::PiScanBudgetAdjustmentAcknowledgement;
    match acknowledgement {
        PiScanBudgetAdjustmentAcknowledgement::NoLongerBlocked { dry_run, .. } => {
            app.pi_scan.budget_dialog = None;
            app.pi_scan.set_foreground_notice(
                crate::i18n::t(
                    app,
                    if dry_run {
                        "app.pi_scan.notices.budget_no_longer_blocked_preview"
                    } else {
                        "app.pi_scan.notices.budget_no_longer_blocked"
                    },
                ),
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
            );
        }
        PiScanBudgetAdjustmentAcknowledgement::Applied {
            result, dry_run, ..
        } => apply_pi_scan_budget_result(app, &result, dry_run),
        PiScanBudgetAdjustmentAcknowledgement::Rejected { reason, .. } => {
            reject_pi_scan_budget_dialog(app, &reason);
        }
    }
}

/// What: Project an Applied acknowledgement using runtime-owned limits and residual pause truth.
///
/// Inputs:
/// - `app`: Workspace projection.
/// - `result`: Authoritative WS1 adjustment result.
/// - `dry_run`: Whether the result is preview-only.
///
/// Output:
/// - Preview notice without mutation, or current limits plus derived Budget pause.
///
/// Details:
/// - A residual exceeded set is named explicitly; Double is never described as guaranteed resume.
fn apply_pi_scan_budget_result(
    app: &mut AppState,
    result: &crate::state::pi_scan::PiScanBudgetAdjustmentResult,
    dry_run: bool,
) {
    app.pi_scan.budget_dialog = None;
    if dry_run {
        app.pi_scan.set_foreground_notice(
            crate::i18n::t(app, "app.pi_scan.notices.budget_preview"),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        );
        return;
    }
    app.pi_scan.runtime.budget_limits = result.current_limits;
    project_budget_limits_into_settings(&mut app.pi_scan.settings, result.current_limits);
    if result.budget_paused {
        app.pi_scan
            .runtime
            .pause_reasons
            .insert(crate::state::pi_scan::PiScanPauseReason::Budget);
    } else {
        app.pi_scan
            .runtime
            .pause_reasons
            .remove(&crate::state::pi_scan::PiScanPauseReason::Budget);
    }
    let (text, severity) = if result.remaining_exceeded.is_empty() {
        (
            crate::i18n::t(app, "app.pi_scan.notices.budget_applied"),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Success,
        )
    } else {
        let dimensions = result
            .remaining_exceeded
            .iter()
            .map(|dimension| crate::i18n::t(app, budget_dimension_key(*dimension)))
            .collect::<Vec<_>>()
            .join(", ");
        (
            format!(
                "{}: {dimensions}",
                crate::i18n::t(app, "app.pi_scan.notices.budget_applied_residual")
            ),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Warning,
        )
    };
    app.pi_scan.set_foreground_notice(text, severity);
}

/// What: Project authoritative runtime budget limits into the effective UI settings snapshot.
///
/// Inputs:
/// - `settings`: Setup/config and queue-intent projection to synchronize.
/// - `limits`: Authoritative applied starts, token, and micro-USD limits.
///
/// Output:
/// - Replaces all three settings budget fields using exact parser-compatible decimal formatting.
///
/// Details:
/// - Numeric-zero cost remains `0.00`; non-zero values retain up to six exact fractional digits.
fn project_budget_limits_into_settings(
    settings: &mut crate::theme::PiScanSettings,
    limits: crate::state::pi_scan::PiScanBudgetLimits,
) {
    settings.background_starts_per_hour = limits.starts_per_hour;
    settings.background_token_cap_24h = limits.tokens_per_24h;
    settings.background_cost_cap_24h = format_budget_microusd(limits.cost_microusd_per_24h);
}

/// What: Format integer micro-USD as exact parser-compatible decimal dollars.
///
/// Inputs:
/// - `value`: Cost policy in micro-USD.
///
/// Output:
/// - Decimal text with at least two and at most six fractional digits.
///
/// Details:
/// - Trailing zeroes beyond cents are omitted without rounding or floating-point conversion.
fn format_budget_microusd(value: u64) -> String {
    let dollars = value / 1_000_000;
    let mut fraction = format!("{:06}", value % 1_000_000);
    while fraction.len() > 2 && fraction.ends_with('0') {
        fraction.pop();
    }
    format!("{dollars}.{fraction}")
}

/// What: Retain a rejected dialog as a visible and retryable choice.
///
/// Inputs:
/// - `app`: Submitting workspace.
/// - `reason`: Actionable runtime rejection detail.
///
/// Output:
/// - Rejected dialog state and persistent error notice.
///
/// Details:
/// - Selection remains unchanged so Enter retries and focus keys can choose Unlimited.
fn reject_pi_scan_budget_dialog(app: &mut AppState, reason: &str) {
    if let Some(dialog) = app.pi_scan.budget_dialog.as_mut() {
        dialog.status = crate::state::pi_scan_ui::PiScanBudgetDialogStatus::Rejected;
        dialog.rejection = Some(reason.to_string());
    }
    app.pi_scan.set_foreground_notice(
        format!(
            "{}: {reason}",
            crate::i18n::t(app, "app.pi_scan.notices.budget_rejected")
        ),
        crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
    );
}

/// Map one budget dimension to its localized user-facing label.
const fn budget_dimension_key(
    dimension: crate::state::pi_scan::PiScanBudgetDimension,
) -> &'static str {
    match dimension {
        crate::state::pi_scan::PiScanBudgetDimension::Starts => "app.pi_scan.progress.limit_starts",
        crate::state::pi_scan::PiScanBudgetDimension::Tokens => "app.pi_scan.progress.limit_tokens",
        crate::state::pi_scan::PiScanBudgetDimension::Cost => "app.pi_scan.progress.limit_cost",
    }
}

/// What: Send selected immutable targets, or the filtered Retry subset.
///
/// Inputs: Workspace state, runtime channels, and optional retry-only package names.
///
/// Output: Queued request or an actionable dispatch error.
///
/// Details: Retry snapshots only the selected failed subset before identity resolution.
fn send_selected_pi_scan_targets(
    app: &mut AppState,
    channels: &Channels,
    retry_names: Option<Vec<String>>,
) -> Result<(), String> {
    if !channels.pi_scan_runtime_enabled {
        return Err(crate::i18n::t(
            app,
            "app.pi_scan.notices.runtime_disconnected",
        ));
    }
    if let Some(names) = retry_names {
        app.pi_scan.snapshot_queue_intent_for_names(names);
        if let Some(intent) = app.pi_scan.pending_queue_intent.as_mut() {
            intent.exact_targets.retain(|(_, base, oid)| {
                app.pi_scan.targets.iter().any(|target| {
                    target.package_base == *base
                        && target.commit_oid.as_deref() == Some(oid.as_str())
                        && matches!(
                            target.status,
                            crate::state::PiScanTargetStatus::Failed
                                | crate::state::PiScanTargetStatus::Interrupted
                                | crate::state::PiScanTargetStatus::Cancelled
                        )
                })
            });
        }
    } else if app.pi_scan.pending_queue_intent.is_none() {
        app.pi_scan.snapshot_queue_intent();
    }
    let Some(intent) = app.pi_scan.pending_queue_intent.as_ref() else {
        return Err(crate::i18n::t(app, "app.pi_scan.notices.select_target"));
    };
    let unresolved = unresolved_queue_intent_members(intent);
    if !unresolved.is_empty() {
        channels
            .pi_scan_request_tx
            .send(
                crate::app::runtime::workers::pi_scan::PiScanRequestMessage::ManualObservation {
                    package_names: unresolved.clone(),
                },
            )
            .map_err(|error| error.to_string())?;
        app.pi_scan.set_foreground_notice(
            format!(
                "{}: {}",
                crate::i18n::t(app, "app.pi_scan.notices.resolving_queue_intent"),
                unresolved.join(", ")
            ),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        );
        return Ok(());
    }
    enqueue_resolved_queue_intent(app, &channels.pi_scan_request_tx)
}

/// Return selected commit-less names not yet fulfilled by manual observation.
fn unresolved_queue_intent_members(
    intent: &crate::state::pi_scan_ui::PiScanQueueIntentSnapshot,
) -> Vec<String> {
    intent.unresolved_names.clone()
}

/// Consume and enqueue one fully resolved exact queue-intent snapshot.
fn enqueue_resolved_queue_intent(
    app: &mut AppState,
    request_tx: &tokio::sync::mpsc::UnboundedSender<
        crate::app::runtime::workers::pi_scan::PiScanRequestMessage,
    >,
) -> Result<(), String> {
    let Some(intent) = app.pi_scan.pending_queue_intent.as_ref() else {
        return Ok(());
    };
    let reservation = crate::state::pi_scan::PiScanReservation {
        tokens: intent.reservation_tokens,
        cost_microusd: decimal_dollars_to_microusd(&intent.reservation_cost_cap)?,
        per_scan_unlimited: false,
    };
    let mut identities: Vec<_> = intent
        .exact_targets
        .iter()
        .map(|(_, base, oid)| (base.clone(), oid.clone()))
        .collect();
    for package_name in &intent.package_names {
        if intent
            .exact_targets
            .iter()
            .any(|(name, _, _)| name == package_name)
        {
            continue;
        }
        let target = app
            .pi_scan
            .targets
            .iter()
            .rev()
            .find(|target| {
                target.selected
                    && target.package_name == *package_name
                    && target.commit_oid.is_some()
            })
            .ok_or_else(|| {
                format!(
                    "{}: {package_name}",
                    crate::i18n::t(app, "app.pi_scan.notices.queue_intent_unresolved")
                )
            })?;
        identities.push((
            target.package_base.clone(),
            target.commit_oid.clone().unwrap_or_default(),
        ));
    }
    let base_request_id = pi_scan_unix_now();
    for (index, (package_base, commit_oid)) in identities.into_iter().enumerate() {
        let request = crate::state::pi_scan::PiScanJobRequest {
            request_id: base_request_id.saturating_add(index as u64),
            key: crate::state::pi_scan::PiScanQueueKey {
                package_base: crate::logic::pi_scan::identity::PackageBase::new(package_base)
                    .map_err(|error| error.to_string())?,
                commit_oid: crate::logic::pi_scan::identity::CommitOid::new(commit_oid)
                    .map_err(|error| error.to_string())?,
            },
            priority: crate::state::pi_scan::PiScanPriority::Foreground,
            reservation,
            manual_budget_override_confirmed: false,
        };
        request_tx
            .send(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::Enqueue(request))
            .map_err(|error| error.to_string())?;
    }
    app.pi_scan.pending_queue_intent = None;
    app.pi_scan.set_foreground_notice(
        crate::i18n::t(app, "app.pi_scan.notices.queue_intent_submitted"),
        crate::state::pi_scan_ui::PiScanNoticeSeverity::Success,
    );
    Ok(())
}

/// What: Refuse continuation from a result whose scanned commit is not its observed HEAD.
///
/// Inputs:
/// - `result`: Displayed scan result selected for continuation.
///
/// Output:
/// - `Err` with user guidance when the result covers an older commit than HEAD.
///
/// Details:
/// - The HEAD recheck only proves HEAD has not moved since observation. A history scan of an
///   older commit says nothing about the code at HEAD, which is what would be installed.
fn ensure_result_scanned_head(result: &crate::state::PiScanDisplayResult) -> Result<(), String> {
    if result.validated.identity.commit_oid == result.observed_head_oid {
        return Ok(());
    }
    Err(
        "this result covers an older commit, not the current AUR HEAD; continue from the result for the HEAD commit or scan HEAD first"
            .to_string(),
    )
}

/// Request a fresh AUR HEAD recheck for one fully acknowledged linked continuation.
fn continue_selected_pi_scan_result(app: &AppState, channels: &Channels) -> Result<(), String> {
    if !app.pi_scan.selected_result_acknowledged() {
        return Err(crate::i18n::t(app, "app.pi_scan.notices.confirm_required"));
    }
    let result = app
        .pi_scan
        .selected_result()
        .ok_or_else(|| crate::i18n::t(app, "app.pi_scan.notices.select_result_continue"))?;
    ensure_result_scanned_head(result)?;
    let package_base = crate::logic::pi_scan::identity::PackageBase::new(
        result.validated.identity.package_base.clone(),
    )
    .map_err(|error| error.to_string())?;
    let observed_head_oid =
        crate::logic::pi_scan::identity::CommitOid::new(result.observed_head_oid.clone())
            .map_err(|error| error.to_string())?;
    let result_binding = result.binding();
    channels
        .pi_scan_request_tx
        .send(
            crate::app::runtime::workers::pi_scan::PiScanRequestMessage::ValidateContinuation {
                package_base,
                observed_head_oid,
                mutable_sources: result.mutable_sources.clone(),
                result_binding,
            },
        )
        .map_err(|error| format!("could not request Pi continuation recheck: {error}"))
}

/// Request persistence of one explicit complete current-HEAD observation baseline.
fn accept_selected_pi_scan_baseline(app: &AppState, channels: &Channels) -> Result<(), String> {
    if !app.pi_scan.selected_result_acknowledged() {
        return Err(crate::i18n::t(app, "app.pi_scan.notices.confirm_required"));
    }
    let result = app
        .pi_scan
        .selected_result()
        .ok_or_else(|| crate::i18n::t(app, "app.pi_scan.notices.select_result_baseline"))?;
    if result.stale
        || result.validated.coverage != crate::logic::pi_scan::result::Coverage::Complete
        || result.validated.identity.commit_oid != result.observed_head_oid
    {
        return Err(
            "only a complete, current, exact-HEAD result can become the accepted baseline"
                .to_string(),
        );
    }
    let package_base = crate::logic::pi_scan::identity::PackageBase::new(
        result.validated.identity.package_base.clone(),
    )
    .map_err(|error| error.to_string())?;
    let commit_oid = crate::logic::pi_scan::identity::CommitOid::new(
        result.validated.identity.commit_oid.clone(),
    )
    .map_err(|error| error.to_string())?;
    channels
        .pi_scan_request_tx
        .send(
            crate::app::runtime::workers::pi_scan::PiScanRequestMessage::AcceptBaseline {
                package_base,
                commit_oid,
                scan_id: result.validated.identity.scan_id.clone(),
                result_binding: result.binding(),
            },
        )
        .map_err(|error| format!("could not request Pi baseline acceptance: {error}"))
}

/// Convert a validated non-negative decimal dollar amount to integer micro-USD.
fn decimal_dollars_to_microusd(value: &str) -> Result<u64, String> {
    crate::theme::parse_pi_scan_cost_microusd(value)
}

/// Project one provenance-bearing runtime policy acknowledgement into workspace state.
fn apply_pi_scan_runtime_notice(
    app: &mut AppState,
    notice: crate::app::runtime::workers::pi_scan::PiScanRuntimeNotice,
) {
    use crate::app::runtime::workers::pi_scan::{
        PiScanNoticeSource, PiScanPolicyAcknowledgement, PiScanRuntimeAction,
    };
    let action_key = match notice.provenance.action {
        Some(PiScanRuntimeAction::Pause) => "pause",
        Some(PiScanRuntimeAction::Resume) => "resume",
        None => "policy",
    };
    let (state_key, severity) = match &notice.acknowledgement {
        PiScanPolicyAcknowledgement::Queued => (
            "queued",
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        ),
        PiScanPolicyAcknowledgement::Persisted => {
            if notice.user_paused {
                app.pi_scan
                    .runtime
                    .pause_reasons
                    .insert(crate::state::pi_scan::PiScanPauseReason::User);
            } else {
                app.pi_scan
                    .runtime
                    .pause_reasons
                    .remove(&crate::state::pi_scan::PiScanPauseReason::User);
            }
            (
                "persisted",
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Success,
            )
        }
        PiScanPolicyAcknowledgement::Failed { .. } => (
            "failed",
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
        ),
    };
    let mut text = crate::i18n::t(
        app,
        &format!("app.pi_scan.notices.policy.{action_key}.{state_key}"),
    );
    if let PiScanPolicyAcknowledgement::Failed { reason } = notice.acknowledgement {
        text = format!("{text}: {reason}");
    }
    match notice.provenance.source {
        PiScanNoticeSource::Foreground => app.pi_scan.set_foreground_notice(text, severity),
        PiScanNoticeSource::Background | PiScanNoticeSource::System => {
            app.pi_scan.set_background_notice(text, severity);
        }
    }
}

/// Project one typed worker progress message into the cohesive workspace state.
fn apply_pi_scan_progress(
    app: &mut AppState,
    request_tx: Option<
        &tokio::sync::mpsc::UnboundedSender<
            crate::app::runtime::workers::pi_scan::PiScanRequestMessage,
        >,
    >,
    progress: crate::app::runtime::workers::pi_scan::PiScanProgressMessage,
) {
    use crate::app::runtime::workers::pi_scan::PiScanProgressMessage;
    match progress {
        PiScanProgressMessage::SetupVerified(snapshot) => {
            app.pi_scan.pending_setup_consent = None;
            app.pi_scan.verified_pi_version = snapshot.pi_version;
            app.pi_scan.verified_provider = snapshot.selected_provider;
            app.pi_scan.verified_model = snapshot.selected_model;
            app.pi_scan.verified_available_models = snapshot
                .available_models
                .into_iter()
                .map(|(provider, model)| format!("{provider}/{model}"))
                .collect();
            app.pi_scan.verified_reservation = snapshot.reservation;
            app.pi_scan.verified_pricing_binding = snapshot.pricing_binding;
            app.pi_scan.verified_pricing_summary = snapshot.pricing_summary;
            app.pi_scan.setup_facts_verified = true;
            app.pi_scan.readiness = crate::state::PiScanReadiness::Confirmed;
        }
        PiScanProgressMessage::RestoredRuntime(state) => {
            app.pi_scan.active_progress = None;
            apply_restored_pi_scan_runtime(app, *state);
        }
        PiScanProgressMessage::RestoredConsent { consent, setup } => {
            app.pi_scan.runtime.consent = consent;
            app.pi_scan.disclosure_confirmed = setup.disclosure_confirmed;
            app.pi_scan.fallback_confirmed = setup.fallback_confirmed;
            app.pi_scan.background_paid_execution_confirmed = setup.background_paid_execution;
            app.pi_scan.readiness_warning_confirmed = setup.readiness_warning_confirmed;
            app.pi_scan.verified_pi_version = setup.confirmed_pi_version;
            app.pi_scan.verified_pricing_binding = setup.confirmed_pricing_binding;
            app.pi_scan.setup_facts_verified = !app.pi_scan.verified_pi_version.is_empty()
                && !app.pi_scan.verified_pricing_binding.is_empty();
        }
        PiScanProgressMessage::RestoredResults { documents } => {
            for document in documents {
                let stale = document.stale;
                let observed_head_oid = if document.observed_head_oid.is_empty() {
                    document.commit_oid.clone()
                } else {
                    document.observed_head_oid.clone()
                };
                let Ok(validated) = document.to_merged_result() else {
                    continue;
                };
                let restored = crate::state::PiScanDisplayResult {
                    validated,
                    observed_head_oid,
                    stale,
                    mutable_sources: document.mutable_sources,
                };
                let binding = restored.binding();
                if !app
                    .pi_scan
                    .results
                    .iter()
                    .any(|result| result.binding() == binding)
                {
                    app.pi_scan.results.push(restored);
                    app.pi_scan.record_result_inserted();
                }
            }
            refresh_pi_scan_new_version_markers(app);
        }
        PiScanProgressMessage::Observed { targets } => {
            apply_pi_scan_observation(app, request_tx, targets, false);
        }
        PiScanProgressMessage::ManualObserved { targets } => {
            apply_pi_scan_observation(app, request_tx, targets, true);
        }
        PiScanProgressMessage::Queued { request, .. } => {
            apply_pi_scan_queued(app, request);
        }
        PiScanProgressMessage::Started(active) => {
            set_pi_scan_target_key_status(
                app,
                &active.request.key,
                crate::state::PiScanTargetStatus::Running,
            );
            app.pi_scan
                .runtime
                .queue
                .retain(|queued| queued.request_id != active.request.request_id);
            app.pi_scan.active_progress = Some(crate::state::PiScanExecutionProgress {
                correlation_id: active.correlation_id,
                phase: crate::state::PiScanExecutionPhase::Preparing,
            });
            app.pi_scan.runtime.active = Some(active);
        }
        PiScanProgressMessage::BudgetRevalidated(runtime) => {
            app.pi_scan.runtime = *runtime;
        }
        PiScanProgressMessage::PhaseChanged(progress) => {
            if app
                .pi_scan
                .runtime
                .active
                .as_ref()
                .is_some_and(|active| active.correlation_id == progress.correlation_id)
            {
                app.pi_scan.active_progress = Some(progress);
            }
        }
        PiScanProgressMessage::Paused(reason) => {
            if let crate::state::pi_scan::PiScanStartBlock::Paused(pause) = reason {
                app.pi_scan.runtime.pause_reasons.insert(pause);
            }
        }
        PiScanProgressMessage::Cancelling { correlation_id } => {
            if let Some(active) = app.pi_scan.runtime.active.as_mut()
                && active.correlation_id == correlation_id
            {
                active.cancellation_suppressed = true;
            }
        }
        PiScanProgressMessage::Shutdown(_) => {
            app.pi_scan.active_progress = None;
        }
        PiScanProgressMessage::DryRunPreview(_)
        | PiScanProgressMessage::SessionRegistered { .. } => {}
    }
    app.pi_scan.clamp_selection();
}

/// What: Apply a queue projection only if a later Started or terminal event has not won.
///
/// Inputs:
/// - `app`: Live scanner workspace.
/// - `request`: Exact durable queue request.
///
/// Output:
/// - Updates the matching row and runtime queue only for pending work.
///
/// Details:
/// - Execution and observation run on separate tasks; Queued can arrive after Started.
fn apply_pi_scan_queued(app: &mut AppState, request: crate::state::pi_scan::PiScanJobRequest) {
    let active = app
        .pi_scan
        .runtime
        .active
        .as_ref()
        .is_some_and(|active| active.request.request_id == request.request_id);
    let terminal = app
        .pi_scan
        .runtime
        .terminal
        .iter()
        .any(|record| record.request.request_id == request.request_id);
    let completed = app.pi_scan.targets.iter().any(|target| {
        target.package_base == request.key.package_base.as_str()
            && target.commit_oid.as_deref() == Some(request.key.commit_oid.as_str())
            && target.status == crate::state::PiScanTargetStatus::Completed
    });
    if !active && !terminal && !completed {
        set_pi_scan_target_key_status(app, &request.key, crate::state::PiScanTargetStatus::Queued);
        if !app
            .pi_scan
            .runtime
            .queue
            .iter()
            .any(|queued| queued.request_id == request.request_id)
        {
            app.pi_scan.runtime.queue.push_back(request);
        }
    }
}

/// Project exact observed identities and complete only their matching queue intent.
fn apply_pi_scan_observation(
    app: &mut AppState,
    request_tx: Option<
        &tokio::sync::mpsc::UnboundedSender<
            crate::app::runtime::workers::pi_scan::PiScanRequestMessage,
        >,
    >,
    targets: Vec<crate::pi_scan_orchestrator::FrozenScanIdentity>,
    manual_response: bool,
) {
    let observation_matches_intent =
        app.pi_scan
            .pending_queue_intent
            .as_ref()
            .is_some_and(|intent| {
                targets.iter().any(|observed| {
                    intent
                        .package_names
                        .iter()
                        .any(|name| name == &observed.package_name)
                })
            });
    let mut newly_pushed = Vec::new();
    for observed in targets {
        if let Some(new_target) = project_pi_scan_observed_target(app, observed) {
            newly_pushed.push(new_target);
        }
    }
    refresh_pi_scan_new_version_markers(app);
    let mut new_packages = Vec::new();
    for (base, oid, name) in newly_pushed {
        if !new_packages
            .iter()
            .any(|(seen, _): &(String, String)| seen == &base)
            && app.pi_scan.targets.iter().any(|target| {
                target.package_base == base
                    && target.commit_oid.as_deref() == Some(oid.as_str())
                    && target.newer_version_of.is_some()
            })
        {
            new_packages.push((base, name));
        }
    }
    if !new_packages.is_empty() {
        let background_ready = app.pi_scan.settings.background_enabled
            && app.pi_scan.background_toggle_ready()
            && app.pi_scan.availability == crate::state::PiScanAvailability::RuntimeConnected
            && app.pi_scan.runtime.pause_reasons.is_empty();
        let key = match (new_packages.len(), app.dry_run, background_ready) {
            (1, true, _) => "app.pi_scan.notices.new_version_preview",
            (_, true, _) => "app.pi_scan.notices.new_versions_preview",
            (1, false, true) => "app.pi_scan.notices.new_version_queued",
            (1, false, false) => "app.pi_scan.notices.new_version_manual",
            (_, false, true) => "app.pi_scan.notices.new_versions_queued",
            (_, false, false) => "app.pi_scan.notices.new_versions_manual",
        };
        let argument = if new_packages.len() == 1 {
            new_packages[0].1.clone()
        } else {
            new_packages.len().to_string()
        };
        let message = crate::i18n::t_fmt1(app, key, argument);
        app.pi_scan.set_background_notice(
            message.clone(),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        );
        if app.app_mode != crate::state::types::AppMode::PiScan {
            app.toast_message = Some(message);
            app.toast_expires_at =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(6));
        }
    }
    app.pi_scan.readiness = crate::state::PiScanReadiness::Confirmed;
    let (unresolved, already_scanned) = if manual_response {
        resolve_pending_pi_scan_intent_from_history(app)
    } else {
        (Vec::new(), Vec::new())
    };
    if !unresolved.is_empty() {
        app.pi_scan.pending_queue_intent = None;
        app.pi_scan.set_foreground_notice(
            format!(
                "{}: {}",
                crate::i18n::t(app, "app.pi_scan.notices.queue_intent_unresolved"),
                unresolved.join(", ")
            ),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        );
        return;
    }
    if !observation_matches_intent && !manual_response {
        return;
    }
    if app
        .pi_scan
        .pending_queue_intent
        .as_ref()
        .is_some_and(|intent| intent.package_names.is_empty())
    {
        app.pi_scan.pending_queue_intent = None;
    } else if let (Some(request_tx), Some(intent)) =
        (request_tx, app.pi_scan.pending_queue_intent.as_ref())
    {
        let unresolved = unresolved_queue_intent_members(intent);
        if unresolved.is_empty() {
            if let Err(reason) = enqueue_resolved_queue_intent(app, request_tx) {
                app.pi_scan.set_foreground_notice(
                    reason,
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
                );
                return;
            }
        } else {
            app.pi_scan.set_foreground_notice(
                format!(
                    "{}: {}",
                    crate::i18n::t(app, "app.pi_scan.notices.queue_intent_unresolved"),
                    unresolved.join(", ")
                ),
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
            );
            return;
        }
    }
    if !already_scanned.is_empty() {
        app.pi_scan.set_foreground_notice(
            crate::i18n::t_fmt1(
                app,
                "app.pi_scan.notices.already_scanned_current",
                already_scanned.join(", "),
            ),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        );
    }
}

/// What: Resolve selected placeholders from retained history after a manual observation.
///
/// Inputs:
/// - `app`: Ordered targets and pending exact queue intent.
///
/// Output:
/// - Names still unresolved and names whose latest retained identity is already completed.
///
/// Details:
/// - An empty manual observation can mean HEAD was already ledgered, not that the selection
///   should fall back to an older row with the same package name.
fn resolve_pending_pi_scan_intent_from_history(app: &mut AppState) -> (Vec<String>, Vec<String>) {
    let Some(intent) = app.pi_scan.pending_queue_intent.as_ref() else {
        return (Vec::new(), Vec::new());
    };
    let mut unresolved = Vec::new();
    let mut already_scanned = Vec::new();
    for name in intent.unresolved_names.clone() {
        let latest = app.pi_scan.targets.iter().rev().find_map(|target| {
            (target.package_name == name)
                .then(|| {
                    target
                        .commit_oid
                        .as_ref()
                        .map(|oid| (target.package_base.clone(), oid.clone(), target.status))
                })
                .flatten()
        });
        let Some((base, oid, status)) = latest else {
            unresolved.push(name);
            continue;
        };
        if let Some(index) = app.pi_scan.targets.iter().position(|target| {
            target.package_name == name && target.selected && target.commit_oid.is_none()
        }) {
            let placeholder = app.pi_scan.targets.remove(index);
            if let Some(target) = app.pi_scan.targets.iter_mut().rev().find(|target| {
                target.package_base == base && target.commit_oid.as_deref() == Some(oid.as_str())
            }) {
                target.selected |= placeholder.selected;
            }
        }
        if let Some(intent) = app.pi_scan.pending_queue_intent.as_mut() {
            intent
                .unresolved_names
                .retain(|unresolved_name| unresolved_name != &name);
            if status == crate::state::PiScanTargetStatus::Completed {
                intent.package_names.retain(|selected| selected != &name);
                intent
                    .exact_targets
                    .retain(|(selected, _, _)| selected != &name);
                already_scanned.push(name);
            } else if !intent
                .exact_targets
                .iter()
                .any(|(selected, stored_base, stored_oid)| {
                    selected == &name && stored_base == &base && stored_oid == &oid
                })
            {
                intent.exact_targets.push((name, base, oid));
            }
        }
    }
    (unresolved, already_scanned)
}

/// What: Project one observed identity in observation order, preserving selected placeholders.
///
/// Inputs:
/// - `app`: Live targets, runtime queue, and pending intent.
/// - `observed`: Immutable observed scanner identity.
///
/// Output:
/// - Background identity newly appended for notice aggregation, if any.
///
/// Details:
/// - Runtime status may already be Running when Started beats Observed across tasks.
fn project_pi_scan_observed_target(
    app: &mut AppState,
    observed: crate::pi_scan_orchestrator::FrozenScanIdentity,
) -> Option<(String, String, String)> {
    let package_base = observed.package_base.as_str().to_string();
    let commit_oid = observed.commit_oid.as_str().to_string();
    let key_matches = |key: &crate::state::pi_scan::PiScanQueueKey| {
        key.package_base == observed.package_base && key.commit_oid == observed.commit_oid
    };
    let status = if app
        .pi_scan
        .runtime
        .active
        .as_ref()
        .is_some_and(|active| key_matches(&active.request.key))
    {
        crate::state::PiScanTargetStatus::Running
    } else if app
        .pi_scan
        .runtime
        .queue
        .iter()
        .any(|request| key_matches(&request.key))
    {
        crate::state::PiScanTargetStatus::Queued
    } else if let Some(record) = app
        .pi_scan
        .runtime
        .terminal
        .iter()
        .rev()
        .find(|record| key_matches(&record.request.key))
    {
        match record.status {
            crate::state::pi_scan::PiScanTerminalStatus::Completed => {
                crate::state::PiScanTargetStatus::Completed
            }
            crate::state::pi_scan::PiScanTerminalStatus::Failed => {
                crate::state::PiScanTargetStatus::Failed
            }
            crate::state::pi_scan::PiScanTerminalStatus::Cancelled => {
                crate::state::PiScanTargetStatus::Cancelled
            }
            crate::state::pi_scan::PiScanTerminalStatus::Interrupted => {
                crate::state::PiScanTargetStatus::Interrupted
            }
        }
    } else {
        crate::state::PiScanTargetStatus::Unbaselined
    };
    if let Some(index) = app.pi_scan.targets.iter().position(|target| {
        target.package_name == observed.package_name && target.commit_oid.is_none()
    }) {
        let mut target = app.pi_scan.targets.remove(index);
        target.package_base.clone_from(&package_base);
        target.commit_oid = Some(commit_oid.clone());
        target.status = status;
        if let Some(intent) = app.pi_scan.pending_queue_intent.as_mut()
            && intent.unresolved_names.contains(&observed.package_name)
        {
            if target.selected {
                intent.exact_targets.push((
                    observed.package_name.clone(),
                    package_base.clone(),
                    commit_oid.clone(),
                ));
            }
            intent
                .unresolved_names
                .retain(|name| name != &observed.package_name);
        }
        app.pi_scan.targets.push(target);
    } else if !app.pi_scan.targets.iter().any(|target| {
        target.package_base == package_base
            && target.commit_oid.as_deref() == Some(commit_oid.as_str())
    }) {
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: observed.package_name.clone(),
            package_base: package_base.clone(),
            commit_oid: Some(commit_oid.clone()),
            newer_version_of: None,
            selected: false,
            status,
        });
    } else {
        return None;
    }
    (observed.priority == crate::state::pi_scan::PiScanPriority::Background).then_some((
        package_base,
        commit_oid,
        observed.package_name,
    ))
}

/// What: Mark newer frozen commits against completed targets and persisted results.
///
/// Inputs:
/// - `app`: Workspace containing target history and restored results.
///
/// Output:
/// - Updates display-only newer-version markers.
///
/// Details:
/// - Does not change result staleness or acknowledgement state.
fn refresh_pi_scan_new_version_markers(app: &mut AppState) {
    let results: Vec<_> = app
        .pi_scan
        .results
        .iter()
        .map(|result| {
            (
                result.validated.identity.package_base.as_str(),
                result.validated.identity.commit_oid.as_str(),
            )
        })
        .collect();
    for index in 0..app.pi_scan.targets.len() {
        let target = &app.pi_scan.targets[index];
        let prior = if target.status == crate::state::PiScanTargetStatus::Completed {
            None
        } else {
            target.commit_oid.as_deref().and_then(|oid| {
                app.pi_scan.targets[..index]
                    .iter()
                    .rev()
                    .find(|prior| {
                        prior.package_base == target.package_base
                            && prior
                                .commit_oid
                                .as_deref()
                                .is_some_and(|previous| previous != oid)
                            && (prior.status == crate::state::PiScanTargetStatus::Completed
                                || results.iter().any(|(base, previous)| {
                                    *base == prior.package_base
                                        && Some(*previous) == prior.commit_oid.as_deref()
                                }))
                    })
                    .and_then(|prior| prior.commit_oid.clone())
                    .or_else(|| {
                        results
                            .iter()
                            .rev()
                            .find(|(base, previous)| {
                                *base == target.package_base
                                    && *previous != oid
                                    && !app.pi_scan.targets.iter().any(|row| {
                                        row.package_base == *base
                                            && row.commit_oid.as_deref() == Some(*previous)
                                    })
                            })
                            .map(|(_, previous)| (*previous).to_string())
                    })
            })
        };
        app.pi_scan.targets[index].newer_version_of = prior;
    }
}

/// Restore full target identities and queue/terminal state after a production restart.
fn apply_restored_pi_scan_runtime(
    app: &mut AppState,
    state: crate::pi_scan_orchestrator::OrchestrationState,
) {
    for (request_id, target) in &state.targets {
        let key_matches = |key: &crate::state::pi_scan::PiScanQueueKey| {
            key.package_base == target.package_base && key.commit_oid == target.commit_oid
        };
        let status = if state
            .runtime
            .active
            .as_ref()
            .is_some_and(|active| active.request.request_id == *request_id)
        {
            crate::state::PiScanTargetStatus::Running
        } else if state
            .runtime
            .queue
            .iter()
            .any(|request| request.request_id == *request_id || key_matches(&request.key))
        {
            crate::state::PiScanTargetStatus::Queued
        } else if let Some(record) = state.runtime.terminal.iter().rev().find(|record| {
            record.request.request_id == *request_id || key_matches(&record.request.key)
        }) {
            match record.status {
                crate::state::pi_scan::PiScanTerminalStatus::Completed => {
                    crate::state::PiScanTargetStatus::Completed
                }
                crate::state::pi_scan::PiScanTerminalStatus::Cancelled => {
                    crate::state::PiScanTargetStatus::Cancelled
                }
                crate::state::pi_scan::PiScanTerminalStatus::Interrupted => {
                    crate::state::PiScanTargetStatus::Interrupted
                }
                crate::state::pi_scan::PiScanTerminalStatus::Failed => {
                    crate::state::PiScanTargetStatus::Failed
                }
            }
        } else {
            crate::state::PiScanTargetStatus::Unbaselined
        };
        let package_base = target.package_base.as_str().to_string();
        let commit_oid = target.commit_oid.as_str().to_string();
        if let Some(existing) = app.pi_scan.targets.iter_mut().find(|candidate| {
            candidate.package_base == package_base
                && candidate.commit_oid.as_deref() == Some(commit_oid.as_str())
        }) {
            existing.status = status;
        } else {
            app.pi_scan.targets.push(crate::state::PiScanTarget {
                package_name: target.package_name.clone(),
                package_base,
                commit_oid: Some(commit_oid),
                newer_version_of: None,
                selected: false,
                status,
            });
        }
    }
    app.pi_scan.runtime = state.runtime;
    refresh_pi_scan_new_version_markers(app);
    if !app.pi_scan.targets.is_empty() {
        app.pi_scan.readiness = crate::state::PiScanReadiness::Confirmed;
    }
}

/// Project one terminal runtime message without treating it as a validated model result.
fn apply_pi_scan_result(
    app: &mut AppState,
    channels: &Channels,
    result: crate::app::runtime::workers::pi_scan::PiScanResultMessage,
) {
    use crate::app::runtime::workers::pi_scan::PiScanResultMessage;
    match result {
        PiScanResultMessage::DryRunAcquired {
            key,
            status,
            manifest_count,
            coverage_notes,
        } => {
            set_pi_scan_target_key_status(app, &key, crate::state::PiScanTargetStatus::Completed);
            app.pi_scan.set_foreground_notice(
                format!(
                    "{}: {status}; {manifest_count}; {}",
                    crate::i18n::t(app, "app.pi_scan.notices.dry_run_acquired"),
                    coverage_notes.len()
                ),
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Success,
            );
        }
        PiScanResultMessage::Validated { receipt, record } => {
            apply_pi_scan_completed_record(app, record);
            let receipt = *receipt;
            let package_base = receipt.result.identity.package_base.clone();
            set_pi_scan_target_identity_status(
                app,
                package_base.as_str(),
                receipt.result.identity.commit_oid.as_str(),
                crate::state::PiScanTargetStatus::Completed,
            );
            let display = crate::state::PiScanDisplayResult {
                validated: receipt.result,
                observed_head_oid: receipt.observed_head_oid.as_str().to_string(),
                stale: receipt.stale,
                mutable_sources: receipt.mutable_sources,
            };
            let binding = display.binding();
            if !app
                .pi_scan
                .results
                .iter()
                .any(|result| result.binding() == binding)
            {
                app.pi_scan.results.push(display);
                app.pi_scan.record_result_inserted();
                app.pi_scan.set_foreground_notice(
                    format!(
                        "{}: {package_base}",
                        crate::i18n::t(app, "app.pi_scan.notices.validated_complete")
                    ),
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Success,
                );
            }
        }
        PiScanResultMessage::BaselineAccepted { result_binding } => {
            if app
                .pi_scan
                .results
                .iter()
                .any(|result| result.binding() == result_binding)
            {
                app.pi_scan.set_foreground_notice(
                    crate::i18n::t(app, "app.pi_scan.notices.baseline_persisted"),
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Success,
                );
            } else {
                app.pi_scan.set_foreground_notice(
                    crate::i18n::t(app, "app.pi_scan.notices.baseline_binding_changed"),
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Warning,
                );
            }
        }
        PiScanResultMessage::ContinuationValidated {
            package_base,
            result_binding,
            stale,
        } => {
            if let Err(reason) = finish_pi_scan_continuation(
                app,
                channels,
                package_base.as_str(),
                &result_binding,
                stale,
            ) {
                app.pi_scan.set_foreground_notice(
                    reason,
                    crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
                );
            }
        }
        PiScanResultMessage::Completed(record) => {
            apply_pi_scan_completed_record(app, record);
        }
        PiScanResultMessage::Cancelled { record, warning } => {
            apply_pi_scan_cancelled(app, record, warning);
        }
        PiScanResultMessage::Failed { record, reason } => {
            apply_pi_scan_failed(app, record, &reason);
        }
        PiScanResultMessage::Rejected { reason } => {
            tracing::warn!(reason, "Pi scan runtime request rejected");
            app.pi_scan.pending_setup_consent = None;
            app.pi_scan.pending_queue_intent = None;
            app.pi_scan.active_progress = None;
            if let Some(active) = app.pi_scan.runtime.active.take() {
                set_pi_scan_target_key_status(
                    app,
                    &active.request.key,
                    crate::state::PiScanTargetStatus::Failed,
                );
            }
            app.pi_scan.set_foreground_notice(
                format!(
                    "{}: {reason}",
                    crate::i18n::t(app, "app.pi_scan.notices.runtime_rejected")
                ),
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
            );
        }
    }
    refresh_pi_scan_new_version_markers(app);
    app.pi_scan.clamp_selection();
}

/// What: Project one exact successful terminal record into live progress.
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `record`: Exact persisted completion record.
///
/// Output:
/// - Records one completed outcome and clears only its matching active projection.
///
/// Details:
/// - Correlation, request, and queue identity guards prevent a late result from clearing the next
///   package after cross-channel scheduling. Duplicate delivery cannot increment progress twice.
fn apply_pi_scan_completed_record(
    app: &mut AppState,
    record: crate::state::pi_scan::PiScanTerminalRecord,
) {
    if record.status != crate::state::pi_scan::PiScanTerminalStatus::Completed {
        tracing::warn!(
            correlation_id = record.correlation_id,
            "Pi scan completion message carried a non-completed terminal status"
        );
        return;
    }
    set_pi_scan_target_key_status(
        app,
        &record.request.key,
        crate::state::PiScanTargetStatus::Completed,
    );
    let matches_active = app.pi_scan.runtime.active.as_ref().is_some_and(|active| {
        active.correlation_id == record.correlation_id
            && active.request.request_id == record.request.request_id
            && active.request.key == record.request.key
    });
    if matches_active {
        app.pi_scan.runtime.active = None;
        if app
            .pi_scan
            .active_progress
            .is_some_and(|progress| progress.correlation_id == record.correlation_id)
        {
            app.pi_scan.active_progress = None;
        }
    }
    let already_recorded = app.pi_scan.runtime.terminal.iter().any(|existing| {
        existing.correlation_id == record.correlation_id
            && existing.request.request_id == record.request.request_id
            && existing.request.key == record.request.key
    });
    if !already_recorded {
        app.pi_scan.runtime.terminal.push(record);
    }
}

/// What: Project an exact cancellation or shutdown interruption into live UI state.
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `record`: Exact persisted terminal record.
/// - `warning`: Optional abort or reap warning.
///
/// Output:
/// - Clears active progress, records the terminal outcome, and updates user feedback.
///
/// Details:
/// - The exact terminal status controls the target projection; interruption is never flattened
///   into cancellation and does not create a cancellation notice during shutdown.
fn apply_pi_scan_cancelled(
    app: &mut AppState,
    record: crate::state::pi_scan::PiScanTerminalRecord,
    warning: Option<String>,
) {
    let target_status = match record.status {
        crate::state::pi_scan::PiScanTerminalStatus::Interrupted => {
            crate::state::PiScanTargetStatus::Interrupted
        }
        crate::state::pi_scan::PiScanTerminalStatus::Cancelled => {
            crate::state::PiScanTargetStatus::Cancelled
        }
        crate::state::pi_scan::PiScanTerminalStatus::Completed => {
            crate::state::PiScanTargetStatus::Completed
        }
        crate::state::pi_scan::PiScanTerminalStatus::Failed => {
            crate::state::PiScanTargetStatus::Failed
        }
    };
    let interrupted = matches!(
        record.status,
        crate::state::pi_scan::PiScanTerminalStatus::Interrupted
    );
    set_pi_scan_target_key_status(app, &record.request.key, target_status);
    app.pi_scan.runtime.active = None;
    app.pi_scan.active_progress = None;
    app.pi_scan.runtime.terminal.push(record);
    if let Some(warning) = warning {
        app.pi_scan.set_foreground_notice(
            format!(
                "{}: {warning}",
                crate::i18n::t(app, "app.pi_scan.notices.cancelled")
            ),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Warning,
        );
    } else if !interrupted && app.pi_scan.notices.foreground.is_none() {
        app.pi_scan.set_foreground_notice(
            crate::i18n::t(app, "app.pi_scan.notices.cancelled"),
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        );
    }
}

/// What: Project an exact persisted execution failure into live UI state.
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `record`: Exact failed terminal record.
/// - `reason`: Actionable execution failure reason.
///
/// Output:
/// - Clears active progress, increments live failure history, and displays the failure reason.
///
/// Details:
/// - The production owner emits this message only after resolving the exact durable terminal
///   record, so the live count cannot be based on a guessed failure transition.
fn apply_pi_scan_failed(
    app: &mut AppState,
    record: crate::state::pi_scan::PiScanTerminalRecord,
    reason: &str,
) {
    tracing::warn!(reason, "Pi scan execution failed");
    set_pi_scan_target_key_status(
        app,
        &record.request.key,
        crate::state::PiScanTargetStatus::Failed,
    );
    app.pi_scan.runtime.active = None;
    app.pi_scan.active_progress = None;
    app.pi_scan.runtime.terminal.push(record);
    app.pi_scan.set_foreground_notice(
        format!(
            "{}: {reason}",
            crate::i18n::t(app, "app.pi_scan.notices.runtime_rejected")
        ),
        crate::state::pi_scan_ui::PiScanNoticeSeverity::Error,
    );
}

/// Finish a linked continuation only after the exact result remains current and acknowledged.
fn finish_pi_scan_continuation(
    app: &mut AppState,
    channels: &Channels,
    package_base: &str,
    result_binding: &str,
    stale: bool,
) -> Result<(), String> {
    let result_index = app
        .pi_scan
        .results
        .iter()
        .position(|result| result.binding() == result_binding)
        .ok_or_else(|| {
            "the Pi scan result changed while continuation identity was rechecked".to_string()
        })?;
    if stale {
        app.pi_scan.results[result_index].stale = true;
        return Err(
            "AUR HEAD changed after the scan; the result is stale and must be re-acknowledged or rescanned"
                .to_string(),
        );
    }
    let result = &app.pi_scan.results[result_index];
    ensure_result_scanned_head(result)?;
    let binding = result.binding();
    let acknowledged = (!result.needs_finding_acknowledgement()
        || app.pi_scan.finding_acknowledgements.contains(&binding))
        && (!result.stale || app.pi_scan.stale_acknowledgements.contains(&binding));
    if !acknowledged {
        return Err(crate::i18n::t(app, "app.pi_scan.notices.confirm_required"));
    }
    let package_name = app
        .pi_scan
        .targets
        .iter()
        .find(|target| target.package_base == package_base)
        .map(|target| target.package_name.clone())
        .ok_or_else(|| {
            "the validated Pi scan result is no longer linked to a visible package target"
                .to_string()
        })?;
    let item = app
        .results
        .iter()
        .find(|item| item.name == package_name && matches!(item.source, crate::state::Source::Aur))
        .cloned()
        .ok_or_else(|| {
            "reselect the AUR package in Search before continuing to install/update".to_string()
        })?;
    channels
        .add_tx
        .send(item)
        .map_err(|error| format!("could not continue the acknowledged Pi scan result: {error}"))?;
    app.app_mode = crate::state::types::AppMode::Package;
    app.toast_message = Some(format!(
        "{}: {package_name}",
        crate::i18n::t(app, "app.pi_scan.notices.continuation_complete")
    ));
    app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(6));
    Ok(())
}

/// Update one visible target for an exact package-base and commit key.
fn set_pi_scan_target_key_status(
    app: &mut AppState,
    key: &crate::state::pi_scan::PiScanQueueKey,
    status: crate::state::PiScanTargetStatus,
) {
    set_pi_scan_target_identity_status(
        app,
        key.package_base.as_str(),
        key.commit_oid.as_str(),
        status,
    );
}

/// Update one visible target for exact validated identity text.
fn set_pi_scan_target_identity_status(
    app: &mut AppState,
    package_base: &str,
    commit_oid: &str,
    status: crate::state::PiScanTargetStatus,
) {
    for target in &mut app.pi_scan.targets {
        if target.package_base == package_base && target.commit_oid.as_deref() == Some(commit_oid) {
            target.status = status;
        }
    }
    refresh_pi_scan_new_version_markers(app);
}

/// Return current Unix seconds for typed runtime messages.
fn pi_scan_unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// What: Handle post-summary computation result.
///
/// Inputs:
/// - `app`: Application state
/// - `data`: Computed post-summary data
///
/// Details:
/// - Transitions from Loading modal to `PostSummary` modal
fn handle_post_summary_result(app: &mut AppState, data: crate::logic::summary::PostSummaryData) {
    // Only transition if we're in Loading state
    if matches!(app.modal, crate::state::Modal::Loading { .. }) {
        tracing::debug!(
            success = data.success,
            changed_files = data.changed_files,
            pacnew_count = data.pacnew_count,
            pacsave_count = data.pacsave_count,
            services_ok = data.services.is_ok(),
            snapshot_label = ?data.snapshot_label,
            "[EventLoop] Transitioning modal: Loading -> PostSummary"
        );
        app.modal = crate::state::Modal::PostSummary {
            success: data.success,
            changed_files: data.changed_files,
            pacnew_count: data.pacnew_count,
            pacsave_count: data.pacsave_count,
            services: data.services,
            snapshot_label: data.snapshot_label,
            coverage: data.coverage,
        };
    }
}

/// What: Handle successful executor completion for Install action.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `items`: Package items that were installed
///
/// Output:
/// - None (modifies app state in place)
///
/// Details:
/// - Tracks installed packages and triggers refresh of installed packages pane
/// - Only tracks pending install names if items is non-empty (system updates use empty items)
fn handle_install_success(app: &mut AppState, items: &[crate::state::PackageItem]) {
    // Only track pending install names if items is non-empty.
    // System updates use empty items, and setting pending_install_names
    // to empty would cause install_list to be cleared in tick handler
    // due to vacuously true check (all elements of empty set satisfy any predicate).
    if !items.is_empty() {
        let installed_names: Vec<String> = items.iter().map(|p| p.name.clone()).collect();
        // Set pending install names to track installation completion
        app.pending_install_names = Some(installed_names);
    }

    // Trigger refresh of installed packages
    app.refresh_installed_until =
        Some(std::time::Instant::now() + std::time::Duration::from_secs(8));

    // Refresh updates count after installation completes
    app.refresh_updates = true;

    tracing::info!(
        "Install operation completed: triggered refresh of installed packages and updates"
    );
}

/// What: Handle successful executor completion for Remove action.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `items`: Package items that were removed
///
/// Output:
/// - None (modifies app state in place)
///
/// Details:
/// - Clears remove list and triggers refresh of installed packages pane
fn handle_remove_success(app: &mut AppState, items: &[crate::state::PackageItem]) {
    let removed_names: Vec<String> = items.iter().map(|p| p.name.clone()).collect();

    // Clear remove list
    app.remove_list.clear();
    app.remove_list_names.clear();
    app.remove_state.select(None);

    // Set pending remove names to track removal completion
    app.pending_remove_names = Some(removed_names);

    // Trigger refresh of installed packages
    app.refresh_installed_until =
        Some(std::time::Instant::now() + std::time::Duration::from_secs(8));

    // Refresh updates count after removal completes
    app.refresh_updates = true;

    // Keep PreflightExec modal open so user can see completion message
    // User can close it with Esc/q, and refresh happens in background
    tracing::info!("Remove operation completed: cleared remove list and triggered refresh");
}

/// What: Handle successful executor completion for Downgrade action.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `items`: Package items that were downgraded
///
/// Output:
/// - None (modifies app state in place)
///
/// Details:
/// - Clears downgrade list and triggers refresh of installed packages pane
fn handle_downgrade_success(app: &mut AppState, items: &[crate::state::PackageItem]) {
    let downgraded_names: Vec<String> = items.iter().map(|p| p.name.clone()).collect();

    // Clear downgrade list
    app.downgrade_list.clear();
    app.downgrade_list_names.clear();
    app.downgrade_state.select(None);

    // Set pending downgrade names to track downgrade completion
    app.pending_remove_names = Some(downgraded_names);

    // Trigger refresh of installed packages
    app.refresh_installed_until =
        Some(std::time::Instant::now() + std::time::Duration::from_secs(8));

    // Refresh updates count after downgrade completes
    app.refresh_updates = true;

    // Keep PreflightExec modal open so user can see completion message
    // User can close it with Esc/q, and refresh happens in background
    tracing::info!("Downgrade operation completed: cleared downgrade list and triggered refresh");
}

/// Maximum executor output lines kept in the `PreflightExec` modal, bounding memory for long runs.
const PREFLIGHT_EXEC_LOG_LINE_LIMIT: usize = 1000;

/// What: Handle executor output whether the progress window is shown or hidden.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `output`: Executor output to process
///
/// Output:
/// - None (modifies app state in place)
///
/// Details:
/// - B.4: while the `PreflightExec` window is hidden it is swapped into view for the update and
///   hidden again afterwards, so one code path buffers output (same line cap) and runs the
///   completion steps either way.
/// - When completion opens a follow-up dialog (stale-db `-Sy` retry, AUR update prompt) and no
///   other modal is shown, the dialog stays visible, as with a shown window. When the user is
///   in another modal, the dialog is hidden in its place and `keybind_show_operation` shows it.
/// - A window that stays hidden after its operation ended takes the repository follow-up steps
///   with it ([`AppState::park_hidden_operation_repo_follow_ups`]).
pub(super) fn handle_executor_output(app: &mut AppState, output: crate::install::ExecutorOutput) {
    let modal_shown_instead = show_hidden_exec_modal_for_output(app);
    apply_executor_output(app, output);
    if let Some(other_modal) = modal_shown_instead {
        if matches!(other_modal, crate::state::Modal::None)
            && !matches!(app.modal, crate::state::Modal::PreflightExec { .. })
        {
            return;
        }
        app.hidden_operation_modal = Some(std::mem::replace(&mut app.modal, other_modal));
        if !app.executor_running {
            app.park_hidden_operation_repo_follow_ups();
        }
    }
}

/// What: Bring a hidden `PreflightExec` window into `app.modal` so output can update it.
///
/// Inputs:
/// - `app`: Mutable application state.
///
/// Output:
/// - `Some(modal)` that was shown before the swap (to restore afterwards); `None` when no swap
///   happened (the window is already shown, or nothing is hidden).
///
/// Details:
/// - Only a hidden `PreflightExec` is swapped; a hidden follow-up dialog needs no output.
fn show_hidden_exec_modal_for_output(app: &mut AppState) -> Option<crate::state::Modal> {
    if matches!(app.modal, crate::state::Modal::PreflightExec { .. })
        || !matches!(
            app.hidden_operation_modal,
            Some(crate::state::Modal::PreflightExec { .. })
        )
    {
        return None;
    }
    let hidden = app.hidden_operation_modal.take()?;
    Some(std::mem::replace(&mut app.modal, hidden))
}

/// What: Update run state when the executor reports the end of a run.
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `output`: Executor output just received.
///
/// Output:
/// - Whether the finished request may get the `-Sy` retry (A.6); `false` for other output.
///
/// Details:
/// - Runs before the modal check: output arriving while the progress modal is hidden must
///   still end the "operation running" state that gates quitting (A.7).
/// - A.16: the run's `pacman.log` window closes here unless an AUR leg may still follow
///   (queued on the next tick after success, or offered by `ConfirmAurUpdate`). An executor
///   error queues no follow-up.
fn finish_executor_run(app: &mut AppState, output: &crate::install::ExecutorOutput) -> bool {
    let is_error = matches!(output, crate::install::ExecutorOutput::Error(_));
    if !is_error && !matches!(output, crate::install::ExecutorOutput::Finished { .. }) {
        return false;
    }
    app.executor_running = false;
    app.exit_confirm_deadline = None;
    app.last_operation_success = Some(matches!(
        output,
        crate::install::ExecutorOutput::Finished { success: true, .. }
    ));
    if app.pending_aur_update_command.is_none() || is_error {
        app.close_transaction_window();
    }
    std::mem::take(&mut app.executor_install_sync_retry_eligible)
}

/// What: Apply executor output to the shown `PreflightExec` modal and update UI state.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `output`: Executor output to process
///
/// Output:
/// - None (modifies app state in place)
///
/// Details:
/// - Updates `PreflightExec` modal with log lines or completion status
/// - Processes `Line`, `ReplaceLastLine`, `Finished`, and `Error` outputs
/// - Handles success/failure cases for Install, Remove, and Downgrade actions
/// - Shows confirmation popup for AUR update when pacman fails
#[allow(clippy::too_many_lines)] // Function handles multiple executor output types and modal transitions (function has 187 lines)
fn apply_executor_output(app: &mut AppState, output: crate::install::ExecutorOutput) {
    // Log what we received (at trace level to avoid spam)
    match &output {
        crate::install::ExecutorOutput::Line(line) => {
            tracing::trace!(
                "[EventLoop] Received executor line: {}...",
                &line[..line.len().min(50)]
            );
        }
        crate::install::ExecutorOutput::ReplaceLastLine(line) => {
            tracing::trace!(
                "[EventLoop] Received executor replace line: {}...",
                &line[..line.len().min(50)]
            );
        }
        crate::install::ExecutorOutput::Finished {
            success,
            exit_code,
            failed_command: _,
        } => {
            tracing::debug!(
                "[EventLoop] Received executor Finished: success={}, exit_code={:?}",
                success,
                exit_code
            );
        }
        crate::install::ExecutorOutput::Error(err) => {
            tracing::warn!("[EventLoop] Received executor Error: {}", err);
        }
    }
    let sync_retry_eligible = finish_executor_run(app, &output);
    let failed = matches!(
        output,
        crate::install::ExecutorOutput::Finished { success: false, .. }
    );

    if let crate::state::Modal::PreflightExec {
        ref mut log_lines,
        ref mut abortable,
        ref mut success,
        ref items,
        ref action,
        ..
    } = app.modal
    {
        match output {
            crate::install::ExecutorOutput::Line(line) => {
                log_lines.push(line);
                // `drain` instead of `remove(0)`: CodeQL's generated `Vec::remove` model treats the
                // receiver as a log sink and falsely reports this UI buffer as cleartext logging.
                let excess = log_lines
                    .len()
                    .saturating_sub(PREFLIGHT_EXEC_LOG_LINE_LIMIT);
                log_lines.drain(..excess);
                tracing::debug!(
                    "[EventLoop] PreflightExec log_lines count: {}",
                    log_lines.len()
                );
            }
            crate::install::ExecutorOutput::ReplaceLastLine(line) => {
                // Replace the last line (for progress bar updates via \r)
                if log_lines.is_empty() {
                    log_lines.push(line);
                } else {
                    let last_idx = log_lines.len() - 1;
                    log_lines[last_idx] = line;
                }
            }
            crate::install::ExecutorOutput::Finished {
                success: exec_success,
                exit_code,
                failed_command: _,
            } => {
                tracing::info!(
                    "Received Finished: success={exec_success}, exit_code={exit_code:?}"
                );
                *abortable = false;
                if !exec_success {
                    app.pending_repo_apply_overlap_check = None;
                    app.pending_repositories_modal_resume = None;
                }
                // Store the execution result in the modal
                *success = Some(exec_success);
                log_lines.push(String::new()); // Empty line before completion message
                if exec_success {
                    let completion_msg = match action {
                        crate::state::PreflightAction::Install => {
                            "Installation successfully completed!".to_string()
                        }
                        crate::state::PreflightAction::Remove => {
                            "Removal successfully completed!".to_string()
                        }
                        crate::state::PreflightAction::Downgrade => {
                            "Downgrade successfully completed!".to_string()
                        }
                        crate::state::PreflightAction::RestartServices => {
                            "Service restart completed.".to_string()
                        }
                    };
                    log_lines.push(completion_msg);
                    tracing::info!(
                        "Added completion message, log_lines.len()={}",
                        log_lines.len()
                    );

                    // Clone items to avoid borrow checker issues when calling handlers
                    let items_clone = items.clone();
                    let action_clone = *action;

                    // Handle successful operations: refresh installed packages and update UI
                    match action_clone {
                        crate::state::PreflightAction::Install => {
                            handle_install_success(app, &items_clone);
                        }
                        crate::state::PreflightAction::Remove => {
                            handle_remove_success(app, &items_clone);
                        }
                        crate::state::PreflightAction::Downgrade => {
                            handle_downgrade_success(app, &items_clone);
                        }
                        // Package state did not change; nothing to refresh.
                        crate::state::PreflightAction::RestartServices => {}
                    }
                } else {
                    log_lines.push(execution_failed_line(exit_code));

                    // If this was a system update (empty items) and AUR update is pending, show confirmation
                    if items.is_empty() && app.pending_aur_update_command.is_some() {
                        tracing::info!(
                            "[EventLoop] System update failed (exit_code: {:?}), AUR update pending - showing confirmation popup",
                            exit_code
                        );
                        // Preserve password and header_chips for AUR update if user confirms
                        // (they're already stored in app state, so we just need to show the modal)

                        // Determine which command failed by checking the command list
                        let failed_command_name = app
                            .pending_update_commands
                            .as_ref()
                            .and_then(|cmds| {
                                // Extract command name from the first command (since commands are chained with &&,
                                // the first command that fails stops execution)
                                cmds.first().map(|cmd| {
                                    // Extract command name: "sudo pacman -Syu" -> "pacman", "paru -Sua" -> "paru"
                                    if cmd.contains("pacman") {
                                        "pacman"
                                    } else if cmd.contains("paru") {
                                        "paru"
                                    } else if cmd.contains("yay") {
                                        "yay"
                                    } else if cmd.contains("reflector") {
                                        "reflector"
                                    } else if cmd.contains("pacman-mirrors") {
                                        "pacman-mirrors"
                                    } else if cmd.contains("eos-rankmirrors") {
                                        "eos-rankmirrors"
                                    } else if cmd.contains("cachyos-rate-mirrors") {
                                        "cachyos-rate-mirrors"
                                    } else {
                                        "update command"
                                    }
                                })
                            })
                            .unwrap_or("update command");

                        // Close PreflightExec and show confirmation modal
                        let exit_code_str =
                            exit_code.map_or_else(|| "unknown".to_string(), |c| c.to_string());
                        app.modal = crate::state::Modal::ConfirmAurUpdate {
                            message: format!(
                                "{}\n\n{}\n{}\n\n{}",
                                i18n::t_fmt2(
                                    app,
                                    "app.modals.confirm_aur_update.command_failed",
                                    failed_command_name,
                                    &exit_code_str
                                ),
                                i18n::t(app, "app.modals.confirm_aur_update.continue_prompt"),
                                i18n::t(app, "app.modals.confirm_aur_update.warning"),
                                i18n::t(app, "app.modals.confirm_aur_update.hint")
                            ),
                        };
                    } else {
                        tracing::debug!(
                            "[EventLoop] System update failed but no confirmation popup - items.is_empty(): {}, pending_aur_update_command.is_some(): {}",
                            items.is_empty(),
                            app.pending_aur_update_command.is_some()
                        );
                    }
                }
            }
            crate::install::ExecutorOutput::Error(err) => {
                *abortable = false;
                log_lines.push(format!("Error: {err}"));
            }
        }
    } else {
        tracing::warn!(
            "[EventLoop] Received executor output but modal is not PreflightExec, modal={:?}",
            std::mem::discriminant(&app.modal)
        );
    }
    if failed && sync_retry_eligible {
        offer_sync_retry(app);
    }
}

/// What: Replace a failed install's progress modal with the `-Sy` retry choice (A.6).
///
/// Inputs:
/// - `app`: Application state whose modal shows the failed install.
///
/// Output:
/// - Opens `Modal::ConfirmSyncRetry` when the output shows a stale sync database; otherwise
///   leaves the progress modal with its failure line unchanged.
///
/// Details:
/// - Callers only invoke this for a failed, retry-eligible install request.
/// - Other failures (for example a declined conflict removal) cannot be fixed by `-Sy`, so
///   they get no retry offer.
fn offer_sync_retry(app: &mut AppState) {
    let crate::state::Modal::PreflightExec {
        items,
        action: crate::state::PreflightAction::Install,
        log_lines,
        header_chips,
        ..
    } = &app.modal
    else {
        return;
    };
    let Some(failure_line) = crate::install::sync_retry::stale_sync_db_failure_line(log_lines)
    else {
        return;
    };
    let items = items.clone();
    let header_chips = header_chips.clone();
    tracing::info!(
        item_count = items.len(),
        "[EventLoop] Install failed on a stale sync database; offering -Sy retry"
    );
    let message = crate::install::sync_retry::sync_retry_message(app, &failure_line);
    app.modal = crate::state::Modal::ConfirmSyncRetry {
        items,
        header_chips,
        message,
        scroll: 0,
    };
}

/// What: Remove news items already read by ID or URL.
///
/// Inputs:
/// - `items`: Candidate news items.
/// - `read_ids`: Read item IDs.
/// - `read_urls`: Read item URLs.
///
/// Output:
/// - Unread items in their original order.
///
/// Details:
/// - Either a matching ID or URL marks an item as read.
fn filter_unread_news(
    items: Vec<crate::state::types::NewsFeedItem>,
    read_ids: &std::collections::HashSet<String>,
    read_urls: &std::collections::HashSet<String>,
) -> Vec<crate::state::types::NewsFeedItem> {
    items
        .into_iter()
        .filter(|item| {
            !read_ids.contains(&item.id)
                && item.url.as_ref().is_none_or(|url| !read_urls.contains(url))
        })
        .collect()
}

/// What: Trigger startup news fetch using current startup news settings.
///
/// Inputs:
/// - `channels`: Communication channels for background workers
/// - `app`: Application state for read sets
///
/// Output: None
///
/// Details:
/// - Fetches news feed using startup news settings and sends to `news_tx` channel
/// - Called when `trigger_startup_news_fetch` flag is set after `NewsSetup` completion
/// - Sets `news_loading` flag to show loading modal
fn trigger_startup_news_fetch(channels: &Channels, app: &mut AppState) {
    use crate::sources;
    use crate::state::types::NewsSortMode;
    use std::collections::HashSet;

    let prefs = crate::theme::settings();
    if !prefs.startup_news_configured {
        return;
    }

    // Set loading flag to show loading modal
    app.news_loading = true;
    tracing::info!("news_loading set to true, triggering startup news fetch");

    let news_tx = channels.news_tx.clone();
    let read_urls = app.news_read_urls.clone();
    let read_ids = app.news_read_ids.clone();
    let installed: HashSet<String> = crate::index::explicit_names().into_iter().collect();
    // Create mutable copies for the fetch (won't be persisted, but needed for API)
    let mut seen_versions = app.news_seen_pkg_versions.clone();
    let mut seen_aur_comments = app.news_seen_aur_comments.clone();

    tokio::spawn(async move {
        tracing::info!("on-demand startup news fetch task started");
        let installed_set =
            crate::app::runtime::workers::news::ensure_installed_set(installed).await;
        let include_pkg_updates =
            prefs.startup_news_show_pkg_updates || prefs.startup_news_show_aur_updates;
        // Use lower limit for startup popup (20) vs main feed (50)
        // If both official and AUR updates are requested, double the limit so both types can be included
        #[allow(clippy::items_after_statements)]
        const STARTUP_NEWS_LIMIT: usize = 20;
        let updates_limit =
            if prefs.startup_news_show_pkg_updates && prefs.startup_news_show_aur_updates {
                STARTUP_NEWS_LIMIT * 2
            } else {
                STARTUP_NEWS_LIMIT
            };
        let ctx = sources::NewsFeedContext {
            force_emit_all: true,
            updates_list_path: Some(crate::theme::lists_dir().join("available_updates.txt")),
            limit: updates_limit,
            include_arch_news: prefs.startup_news_show_arch_news,
            include_advisories: prefs.startup_news_show_advisories,
            include_pkg_updates,
            include_aur_comments: prefs.startup_news_show_aur_comments,
            installed_filter: Some(&installed_set),
            installed_only: false,
            sort_mode: NewsSortMode::DateDesc,
            seen_pkg_versions: &mut seen_versions,
            seen_aur_comments: &mut seen_aur_comments,
            max_age_days: prefs.startup_news_max_age_days,
        };
        tracing::info!(
            limit = updates_limit,
            include_arch_news = prefs.startup_news_show_arch_news,
            include_advisories = prefs.startup_news_show_advisories,
            include_pkg_updates,
            include_aur_comments = prefs.startup_news_show_aur_comments,
            max_age_days = ?prefs.startup_news_max_age_days,
            installed_count = installed_set.len(),
            "starting on-demand startup news fetch"
        );
        match sources::fetch_news_feed(ctx).await {
            Ok(feed) => {
                tracing::info!(
                    total_items = feed.len(),
                    "on-demand startup news fetch completed successfully"
                );
                // Filter by source type for package updates (AUR vs official are mixed in fetch_installed_updates)
                let source_filtered: Vec<crate::state::types::NewsFeedItem> = feed
                    .into_iter()
                    .filter(|item| match item.source {
                        crate::state::types::NewsFeedSource::ArchNews => {
                            prefs.startup_news_show_arch_news
                        }
                        crate::state::types::NewsFeedSource::SecurityAdvisory => {
                            prefs.startup_news_show_advisories
                        }
                        crate::state::types::NewsFeedSource::InstalledPackageUpdate => {
                            prefs.startup_news_show_pkg_updates
                        }
                        crate::state::types::NewsFeedSource::AurPackageUpdate => {
                            prefs.startup_news_show_aur_updates
                        }
                        crate::state::types::NewsFeedSource::AurComment => {
                            prefs.startup_news_show_aur_comments
                        }
                    })
                    .collect();
                // Filter by max age days
                let filtered: Vec<crate::state::types::NewsFeedItem> =
                    if let Some(max_days) = prefs.startup_news_max_age_days {
                        let cutoff_date = jiff::Timestamp::now()
                            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                            .checked_sub(jiff::Span::new().days(i64::from(max_days)))
                            .ok()
                            .map(|dt| dt.date().to_string());
                        #[allow(clippy::unnecessary_map_or)]
                        let filtered_items = source_filtered
                            .into_iter()
                            .filter(|item| {
                                cutoff_date
                                    .as_ref()
                                    .map_or(true, |cutoff| &item.date >= cutoff)
                            })
                            .collect();
                        filtered_items
                    } else {
                        source_filtered
                    };
                let unread = filter_unread_news(filtered, &read_ids, &read_urls);
                tracing::info!(
                    unread_count = unread.len(),
                    "sending on-demand startup news items to channel"
                );
                match news_tx.send(unread) {
                    Ok(()) => {
                        tracing::info!("on-demand startup news items sent to channel successfully");
                    }
                    Err(e) => {
                        tracing::error!(
                            error = %e,
                            "failed to send on-demand startup news items to channel (receiver dropped?)"
                        );
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "on-demand startup news fetch failed");
                tracing::info!("sending empty array to clear loading flag after fetch error");
                let _ = news_tx.send(Vec::new());
            }
        }
    });
}

#[cfg(test)]
mod startup_news_tests {
    use crate::state::types::{NewsFeedItem, NewsFeedSource};
    use std::collections::HashSet;

    #[test]
    /// What: Test filtering logic for already-read news items.
    ///
    /// Inputs:
    /// - News items with some marked as read (by ID and URL).
    ///
    /// Output:
    /// - Only unread items returned.
    ///
    /// Details:
    /// - Verifies read filtering excludes items by both ID and URL.
    fn test_filter_already_read_items() {
        let read_ids: HashSet<String> = HashSet::from(["id-1".to_string()]);

        let read_urls: HashSet<String> = HashSet::from(["https://example.com/news/2".to_string()]);

        let items = vec![
            NewsFeedItem {
                id: "id-1".to_string(),
                date: "2025-01-01".to_string(),
                title: "Item 1".to_string(),
                summary: None,
                url: Some("https://example.com/news/1".to_string()),
                source: NewsFeedSource::ArchNews,
                severity: None,
                packages: Vec::new(),
            },
            NewsFeedItem {
                id: "id-2".to_string(),
                date: "2025-01-02".to_string(),
                title: "Item 2".to_string(),
                summary: None,
                url: Some("https://example.com/news/2".to_string()),
                source: NewsFeedSource::ArchNews,
                severity: None,
                packages: Vec::new(),
            },
            NewsFeedItem {
                id: "id-3".to_string(),
                date: "2025-01-03".to_string(),
                title: "Item 3".to_string(),
                summary: None,
                url: Some("https://example.com/news/3".to_string()),
                source: NewsFeedSource::ArchNews,
                severity: None,
                packages: Vec::new(),
            },
        ];

        let unread = super::filter_unread_news(items, &read_ids, &read_urls);

        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].id, "id-3");
    }
}

/// What: Prepare the final popup when exit must abort an active Pi AUR scan.
///
/// Inputs:
/// - `app`: Current application and Pi Scan runtime projection.
///
/// Output:
/// - `true` when a closing popup was installed and needs one final draw.
///
/// Details:
/// - Idle exits preserve the current modal. Active exits replace it with a non-interactive status
///   that remains visible while bounded cleanup aborts and reaps the Pi process group.
fn prepare_pi_scan_exit_popup(app: &mut AppState) -> bool {
    if app.pi_scan.runtime.active.is_none() {
        return false;
    }
    app.modal = crate::state::Modal::ClosingPiScan;
    true
}

/// What: Build the log line shown when an operation fails.
///
/// Inputs:
/// - `exit_code`: Process exit code, if the process exited normally.
///
/// Output:
/// - `Execution failed (exit code 1)`, or a note that no exit code was reported.
///
/// Details:
/// - Replaces the Rust `Debug` form `Some(1)` the log used to show (A.21).
fn execution_failed_line(exit_code: Option<i32>) -> String {
    exit_code.map_or_else(
        || "Execution failed (no exit code; the process was stopped by a signal)".to_string(),
        |code| format!("Execution failed (exit code {code})"),
    )
}

/// What: Show a network error from a background worker.
///
/// Inputs:
/// - `app`: Application state
/// - `msg`: User-facing error text
///
/// Output:
/// - None; sets a toast or opens an alert (non-Windows), or only logs (Windows)
///
/// Details:
/// - Package-details errors are expected when scrolling with a flaky network or an open
///   circuit breaker, so they are only logged.
/// - AUR search errors become a toast: they arrive for every query while offline, and a
///   blocking modal per query made searching unusable (A.15). Official results still show.
/// - Other errors open an alert.
fn handle_network_error(app: &mut AppState, msg: String) {
    tracing::warn!(error = %msg, "Network error received");
    if cfg!(windows) {
        return;
    }
    let is_details_unavailable = msg.starts_with("Official package details unavailable for")
        || msg.starts_with("AUR package details unavailable for");
    if is_details_unavailable {
        return;
    }
    if msg.starts_with("AUR search unavailable") {
        app.toast_message = Some(msg);
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(5));
        return;
    }
    app.modal = crate::state::Modal::Alert { message: msg };
}

/// What: Run the main event loop, processing all channel messages and rendering the UI.
///
/// Inputs:
/// - `terminal`: Optional terminal for rendering (None in headless mode)
/// - `app`: Application state
/// - `channels`: Communication channels for background workers
///
/// Output: None (runs until exit condition is met)
///
/// Details:
/// - Renders UI frames and handles all channel messages (events, search results, details,
///   preflight data, PKGBUILD, news, status, etc.)
/// - Exits when event handler returns true (e.g., quit command)
/// - Checks for `trigger_startup_news_fetch` flag and triggers fetch if set
pub async fn run_event_loop(
    terminal: &mut Option<Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>>,
    app: &mut AppState,
    channels: &mut Channels,
) {
    loop {
        // Check if we need to trigger startup news fetch
        if app.trigger_startup_news_fetch {
            app.trigger_startup_news_fetch = false;
            trigger_startup_news_fetch(channels, &mut *app);
        }

        if let Some(t) = terminal.as_mut() {
            crate::logic::faillock::sync_password_prompt_warning(app, || {
                let username = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
                crate::logic::faillock::check_faillock_status(&username)
            });
            let _ = t.draw(|f| ui(f, app));
        }

        if process_channel_messages(app, channels).await {
            if prepare_pi_scan_exit_popup(app)
                && let Some(terminal) = terminal.as_mut()
            {
                let _ = terminal.draw(|frame| ui(frame, app));
            }
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::apply_pi_scan_background_acknowledgement;
    use super::apply_pi_scan_budget_acknowledgement;
    use super::apply_pi_scan_progress;
    use super::apply_pi_scan_result;
    use super::apply_pi_scan_runtime_notice;
    use super::continue_selected_pi_scan_result;
    use super::dispatch_pi_scan_background_toggle;
    use super::dispatch_pi_scan_ui_action;
    use super::execution_failed_line;
    use super::finish_pi_scan_continuation;
    use super::handle_aur_vote_response;
    use super::handle_aur_vote_state_response;
    use super::handle_executor_output;
    use super::handle_index_notification;
    use super::handle_network_error;
    use super::handle_news_content;
    use super::handle_updates_list;
    use super::install_pi_scan_owner;
    use super::poll_pi_scan_background_acknowledgement;
    use super::poll_pi_scan_budget_acknowledgement;
    use super::process_channel_messages;
    use super::project_pi_scan_rollback_report;
    use crate::app::runtime::background::Channels;
    use crate::app::runtime::workers::UpdateCheckPayload;
    use crate::state::AppState;
    use crate::state::types::{NewsFeedItem, NewsFeedSource};
    use std::collections::BTreeSet;

    /// What: Build an `AppState` preloaded with translations for message assertions.
    ///
    /// Inputs:
    /// - `locale`: Shipped locale code such as `en-US` or `zh-CN`.
    ///
    /// Output:
    /// - `AppState` whose primary and fallback translation maps contain the locale file.
    ///
    /// Details:
    /// - Keeps vote-message tests deterministic without relying on system locale.
    fn app_with_locale(locale: &str) -> AppState {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        let translations = crate::i18n::load_locale_file(locale, &locales)
            .unwrap_or_else(|error| panic!("{locale} locale failed: {error}"));
        app.translations = translations.clone();
        app.translations_fallback = translations;
        app
    }

    /// What: Attach a deterministic submitting budget dialog for acknowledgement tests.
    ///
    /// Inputs:
    /// - `app`: Workspace under test.
    /// - `selection`: Double or Unlimited request selection.
    ///
    /// Output:
    /// - A submitting dialog affecting Tokens under the default runtime limit snapshot.
    ///
    /// Details:
    /// - No receiver is needed when testing the terminal projection function directly.
    fn attach_budget_dialog(
        app: &mut AppState,
        selection: crate::state::pi_scan::PiScanBudgetAdjustment,
    ) {
        app.pi_scan.budget_dialog = Some(crate::state::pi_scan_ui::PiScanBudgetDialogState {
            selection,
            affected: BTreeSet::from([crate::state::pi_scan::PiScanBudgetDimension::Tokens]),
            previous_limits: app.pi_scan.runtime.budget_limits,
            status: crate::state::pi_scan_ui::PiScanBudgetDialogStatus::Submitting,
            rejection: None,
        });
    }

    /// What: Build one deterministic authoritative budget result for projection tests.
    ///
    /// Inputs:
    /// - `previous`: Limits before Apply.
    /// - `current`: Limits after Apply.
    /// - `remaining`: Scheduler-owned residual exceeded set.
    ///
    /// Output:
    /// - Typed result affecting Tokens with pause truth derived from `remaining`.
    ///
    /// Details:
    /// - Keeps acknowledgement tests independent from scheduler implementation details.
    fn budget_result(
        previous: crate::state::pi_scan::PiScanBudgetLimits,
        current: crate::state::pi_scan::PiScanBudgetLimits,
        remaining: BTreeSet<crate::state::pi_scan::PiScanBudgetDimension>,
    ) -> crate::state::pi_scan::PiScanBudgetAdjustmentResult {
        crate::state::pi_scan::PiScanBudgetAdjustmentResult {
            previous_limits: previous,
            current_limits: current,
            affected: BTreeSet::from([crate::state::pi_scan::PiScanBudgetDimension::Tokens]),
            budget_paused: !remaining.is_empty(),
            remaining_exceeded: remaining,
        }
    }

    /// What: Build a minimal `NewsFeedItem` for news content tests.
    ///
    /// Inputs:
    /// - `id`: Stable identifier for the item.
    /// - `url`: URL to associate with the item.
    ///
    /// Output:
    /// - `NewsFeedItem` with Arch news source and empty optional fields.
    ///
    /// Details:
    /// - Uses a fixed date to keep assertions deterministic.
    fn make_news_item(id: &str, url: &str) -> NewsFeedItem {
        NewsFeedItem {
            id: id.to_string(),
            date: "2024-01-01".to_string(),
            title: format!("Title {id}"),
            summary: None,
            url: Some(url.to_string()),
            source: NewsFeedSource::ArchNews,
            severity: None,
            packages: Vec::new(),
        }
    }

    /// Build one deterministic Pi Scan request for projection regressions.
    fn pi_scan_request(
        package_base: &str,
        oid_character: char,
    ) -> crate::state::pi_scan::PiScanJobRequest {
        crate::state::pi_scan::PiScanJobRequest {
            request_id: 7,
            key: crate::state::pi_scan::PiScanQueueKey {
                package_base: crate::logic::pi_scan::identity::PackageBase::new(package_base)
                    .expect("package base"),
                commit_oid: crate::logic::pi_scan::identity::CommitOid::new(
                    oid_character.to_string().repeat(40),
                )
                .expect("commit oid"),
            },
            priority: crate::state::pi_scan::PiScanPriority::Foreground,
            reservation: crate::state::pi_scan::PiScanReservation {
                tokens: 100,
                cost_microusd: 20,
                per_scan_unlimited: false,
            },
            manual_budget_override_confirmed: false,
        }
    }

    /// Build one deterministic validated execution receipt for projection regressions.
    fn pi_scan_receipt(package_base: &str) -> crate::pi_scan_orchestrator::ExecutionReceipt {
        let request = pi_scan_request(package_base, 'a');
        crate::pi_scan_orchestrator::ExecutionReceipt {
            result: crate::logic::pi_scan::result::MergedScanResult {
                identity: crate::logic::pi_scan::result::ExpectedIdentity {
                    scan_id: "scan-validated".to_string(),
                    package_base: package_base.to_string(),
                    commit_oid: request.key.commit_oid.as_str().to_string(),
                },
                coverage: crate::logic::pi_scan::result::Coverage::Complete,
                limitations: Vec::new(),
                findings: Vec::new(),
            },
            observed_head_oid: request.key.commit_oid,
            provenance: crate::logic::pi_scan::result::ScanProvenance {
                pi_version: "0.84.0".to_string(),
                extension_sha256: "b".repeat(64),
                prompt_version: "pacsea-scan-prompt-1".to_string(),
                schema_version: "pacsea-scan-result-1".to_string(),
                tool_contract_version: "pacsea-scan-tools-1".to_string(),
                attempts: Vec::new(),
            },
            manifests: vec![crate::logic::pi_scan::manifest::CanonicalManifest::new(
                Vec::new(),
            )],
            usage: crate::state::pi_scan::PiScanActualUsage {
                tokens: 10,
                cost_microusd: 2,
            },
            stale: false,
            mutable_sources: Vec::new(),
        }
    }

    /// Typed dispatch retains its request-owned receiver and polling projects the exact response.
    #[tokio::test]
    async fn budget_dispatch_owns_and_polls_typed_acknowledgement() {
        let mut app = AppState {
            app_mode: crate::state::types::AppMode::PiScan,
            ..AppState::default()
        };
        let mut channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");
        let (request_tx, mut request_rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = request_tx;
        attach_budget_dialog(
            &mut app,
            crate::state::pi_scan::PiScanBudgetAdjustment::Double,
        );
        app.pi_scan.budget_dialog.as_mut().expect("dialog").status =
            crate::state::pi_scan_ui::PiScanBudgetDialogStatus::Choosing;
        assert!(app.pi_scan.submit_budget_dialog());

        dispatch_pi_scan_ui_action(&mut app, &channels);
        assert!(app.pi_scan.budget_acknowledgement_rx.is_some());
        let request = request_rx.try_recv().expect("typed adjustment request");
        let crate::app::runtime::workers::pi_scan::PiScanRequestMessage::AdjustBudgets {
            adjustment,
            acknowledge,
            ..
        } = request
        else {
            panic!("unexpected Pi Scan request")
        };
        assert_eq!(
            adjustment,
            crate::state::pi_scan::PiScanBudgetAdjustment::Double
        );
        let previous = app.pi_scan.runtime.budget_limits;
        let current = crate::state::pi_scan::PiScanBudgetLimits {
            tokens_per_24h: previous.tokens_per_24h * 2,
            ..previous
        };
        acknowledge
            .send(
                crate::app::runtime::workers::pi_scan::PiScanBudgetAdjustmentAcknowledgement::Applied {
                    adjustment,
                    result: budget_result(previous, current, BTreeSet::new()),
                    durable: true,
                    dry_run: false,
                },
            )
            .expect("typed acknowledgement");

        poll_pi_scan_budget_acknowledgement(&mut app);
        assert!(app.pi_scan.budget_acknowledgement_rx.is_none());
        assert!(app.pi_scan.budget_dialog.is_none());
        assert_eq!(app.pi_scan.runtime.budget_limits, current);
    }

    /// Toggle dispatch retains one receiver and projects only the runtime acknowledgement.
    #[tokio::test]
    async fn background_toggle_dispatch_owns_and_polls_typed_acknowledgement() {
        let mut app = AppState {
            app_mode: crate::state::types::AppMode::PiScan,
            ..AppState::default()
        };
        app.pi_scan.settings.enabled = true;
        app.pi_scan.availability = crate::state::PiScanAvailability::RuntimeConnected;
        app.pi_scan.setup_facts_verified = true;
        app.pi_scan.disclosure_confirmed = true;
        app.pi_scan.runtime.consent = crate::state::pi_scan::PiScanConsentState {
            background_observation: true,
            paid_execution: true,
        };
        app.pi_scan.background_paid_execution_confirmed = true;
        app.pi_scan.readiness = crate::state::PiScanReadiness::Confirmed;
        assert!(app.pi_scan.request_background_toggle());
        let mut channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");
        let (request_tx, mut request_rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = request_tx;

        dispatch_pi_scan_ui_action(&mut app, &channels);
        assert!(app.pi_scan.background_acknowledgement_rx.is_some());
        let request = request_rx.try_recv().expect("typed background request");
        let crate::app::runtime::workers::pi_scan::PiScanRequestMessage::SetBackgroundExecution {
            enabled,
            acknowledge,
        } = request
        else {
            panic!("unexpected Pi Scan request")
        };
        assert!(enabled);
        acknowledge
            .send(
                crate::app::runtime::workers::pi_scan::PiScanBackgroundExecutionAcknowledgement::Applied {
                    enabled: true,
                },
            )
            .expect("typed acknowledgement");

        poll_pi_scan_background_acknowledgement(&mut app);
        assert!(app.pi_scan.background_acknowledgement_rx.is_none());
        assert!(app.pi_scan.background_toggle_pending.is_none());
        assert!(app.pi_scan.settings.background_enabled);
    }

    /// A dropped request channel reports localized retry guidance instead of a raw channel error.
    #[tokio::test]
    async fn background_toggle_send_failure_uses_localized_channel_guidance() {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations = crate::i18n::load_locale_file("de-DE", &locales).expect("German locale");
        app.pi_scan.background_toggle_pending = Some(true);
        let expected = crate::i18n::t(&app, "app.pi_scan.notices.background_channel_closed");
        let mut channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");
        let (request_tx, request_rx) = tokio::sync::mpsc::unbounded_channel();
        drop(request_rx);
        channels.pi_scan_request_tx = request_tx;

        let reason = dispatch_pi_scan_background_toggle(&mut app, &channels, true)
            .expect_err("closed request channel must reject the toggle");

        assert_eq!(reason, expected);
        assert!(app.pi_scan.background_acknowledgement_rx.is_none());
        assert!(app.pi_scan.background_toggle_pending.is_none());
    }

    /// Enable failures retain runtime detail inside localized actionable guidance.
    #[test]
    fn background_toggle_enable_failure_wraps_runtime_detail_in_locale() {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations = crate::i18n::load_locale_file("de-DE", &locales).expect("German locale");

        apply_pi_scan_background_acknowledgement(
            &mut app,
            crate::app::runtime::workers::pi_scan::PiScanBackgroundExecutionAcknowledgement::Failed {
                requested_enabled: true,
                effective_enabled: false,
                reason: "disk full".to_string(),
            },
        );

        assert_eq!(
            app.pi_scan.notices.foreground_text(),
            Some("Die Einstellung für Hintergrundscans konnte nicht geändert werden: disk full")
        );
    }

    /// Preview, setup guidance, fail-closed disable, and closed channels stay runtime-authoritative.
    #[test]
    fn background_toggle_acknowledgements_project_distinct_outcomes() {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        app.pi_scan.settings.background_enabled = true;
        apply_pi_scan_background_acknowledgement(
            &mut app,
            crate::app::runtime::workers::pi_scan::PiScanBackgroundExecutionAcknowledgement::DryRunPreview {
                enabled: false,
            },
        );
        assert!(app.pi_scan.settings.background_enabled);

        let consent = app.pi_scan.runtime.consent;
        apply_pi_scan_background_acknowledgement(
            &mut app,
            crate::app::runtime::workers::pi_scan::PiScanBackgroundExecutionAcknowledgement::NeedsSetup {
                requested_enabled: true,
                effective_enabled: false,
                reason: "missing consent".to_string(),
            },
        );
        assert!(app.pi_scan.wizard.is_some());
        assert_eq!(app.pi_scan.runtime.consent, consent);
        assert!(!app.pi_scan.settings.background_enabled);

        app.pi_scan.wizard = None;
        app.pi_scan.settings.background_enabled = true;
        apply_pi_scan_background_acknowledgement(
            &mut app,
            crate::app::runtime::workers::pi_scan::PiScanBackgroundExecutionAcknowledgement::Failed {
                requested_enabled: false,
                effective_enabled: false,
                reason: "runtime unavailable".to_string(),
            },
        );
        assert!(!app.pi_scan.settings.background_enabled);
        assert!(
            app.pi_scan
                .notices
                .foreground_text()
                .is_some_and(|text| text.contains("restart"))
        );

        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        drop(sender);
        app.pi_scan.background_acknowledgement_rx = Some(receiver);
        app.pi_scan.background_toggle_pending = Some(true);
        poll_pi_scan_background_acknowledgement(&mut app);
        assert!(app.pi_scan.background_acknowledgement_rx.is_none());
        assert!(app.pi_scan.background_toggle_pending.is_none());
    }

    /// Applied acknowledgement projects authoritative limits and preserves unrelated pauses.
    #[test]
    fn budget_applied_projects_limits_residual_pause_and_sticky_pauses() {
        let mut app = AppState::default();
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "budget-projection".to_string(),
            package_base: "budget-projection".to_string(),
            commit_oid: None,
            newer_version_of: None,
            selected: true,
            status: crate::state::PiScanTargetStatus::Unbaselined,
        });
        app.pi_scan.runtime.pause_reasons.extend([
            crate::state::pi_scan::PiScanPauseReason::User,
            crate::state::pi_scan::PiScanPauseReason::Service,
            crate::state::pi_scan::PiScanPauseReason::Budget,
        ]);
        attach_budget_dialog(
            &mut app,
            crate::state::pi_scan::PiScanBudgetAdjustment::Double,
        );
        let previous = app.pi_scan.runtime.budget_limits;
        let current = crate::state::pi_scan::PiScanBudgetLimits {
            starts_per_hour: 0,
            tokens_per_24h: 1_000_001,
            cost_microusd_per_24h: 1,
        };
        apply_pi_scan_budget_acknowledgement(
            &mut app,
            crate::app::runtime::workers::pi_scan::PiScanBudgetAdjustmentAcknowledgement::Applied {
                adjustment: crate::state::pi_scan::PiScanBudgetAdjustment::Double,
                result: budget_result(previous, current, BTreeSet::new()),
                durable: true,
                dry_run: false,
            },
        );
        assert_eq!(app.pi_scan.runtime.budget_limits, current);
        assert_eq!(app.pi_scan.settings.background_starts_per_hour, 0);
        assert_eq!(app.pi_scan.settings.background_token_cap_24h, 1_000_001);
        assert_eq!(app.pi_scan.settings.background_cost_cap_24h, "0.000001");
        app.pi_scan.snapshot_queue_intent();
        let intent = app
            .pi_scan
            .pending_queue_intent
            .as_ref()
            .expect("queue intent");
        assert_eq!(intent.reservation_tokens, 1_000_001);
        assert_eq!(intent.reservation_cost_cap, "0.000001");
        assert!(
            app.pi_scan
                .runtime
                .pause_reasons
                .contains(&crate::state::pi_scan::PiScanPauseReason::User)
        );
        assert!(
            app.pi_scan
                .runtime
                .pause_reasons
                .contains(&crate::state::pi_scan::PiScanPauseReason::Service)
        );
        assert!(
            !app.pi_scan
                .runtime
                .pause_reasons
                .contains(&crate::state::pi_scan::PiScanPauseReason::Budget)
        );
        assert!(app.pi_scan.budget_dialog.is_none());

        attach_budget_dialog(
            &mut app,
            crate::state::pi_scan::PiScanBudgetAdjustment::Double,
        );
        apply_pi_scan_budget_acknowledgement(
            &mut app,
            crate::app::runtime::workers::pi_scan::PiScanBudgetAdjustmentAcknowledgement::Applied {
                adjustment: crate::state::pi_scan::PiScanBudgetAdjustment::Double,
                result: budget_result(
                    current,
                    current,
                    BTreeSet::from([crate::state::pi_scan::PiScanBudgetDimension::Tokens]),
                ),
                durable: true,
                dry_run: false,
            },
        );
        assert!(
            app.pi_scan
                .runtime
                .pause_reasons
                .contains(&crate::state::pi_scan::PiScanPauseReason::Budget)
        );
        assert!(
            app.pi_scan
                .notices
                .foreground_text()
                .is_some_and(|text| text.contains("app.pi_scan.notices.budget_applied_residual"))
        );
    }

    /// Dry-run, stale-modal, and rejection acknowledgements obey their distinct mutation rules.
    #[test]
    fn budget_acknowledgements_handle_preview_no_longer_blocked_and_rejection() {
        let mut app = AppState::default();
        let previous = app.pi_scan.runtime.budget_limits;
        let previous_settings = app.pi_scan.settings.clone();
        let proposed = crate::state::pi_scan::PiScanBudgetLimits {
            tokens_per_24h: previous.tokens_per_24h * 2,
            ..previous
        };
        attach_budget_dialog(
            &mut app,
            crate::state::pi_scan::PiScanBudgetAdjustment::Double,
        );
        apply_pi_scan_budget_acknowledgement(
            &mut app,
            crate::app::runtime::workers::pi_scan::PiScanBudgetAdjustmentAcknowledgement::Applied {
                adjustment: crate::state::pi_scan::PiScanBudgetAdjustment::Double,
                result: budget_result(previous, proposed, BTreeSet::new()),
                durable: false,
                dry_run: true,
            },
        );
        assert_eq!(app.pi_scan.runtime.budget_limits, previous);
        assert_eq!(app.pi_scan.settings, previous_settings);
        assert!(app.pi_scan.budget_dialog.is_none());

        attach_budget_dialog(
            &mut app,
            crate::state::pi_scan::PiScanBudgetAdjustment::Unlimited,
        );
        let no_hit = crate::state::pi_scan::PiScanBudgetAdjustmentResult {
            previous_limits: previous,
            current_limits: previous,
            affected: BTreeSet::new(),
            remaining_exceeded: BTreeSet::new(),
            budget_paused: false,
        };
        apply_pi_scan_budget_acknowledgement(
            &mut app,
            crate::app::runtime::workers::pi_scan::PiScanBudgetAdjustmentAcknowledgement::NoLongerBlocked {
                adjustment: crate::state::pi_scan::PiScanBudgetAdjustment::Unlimited,
                result: no_hit,
                dry_run: false,
            },
        );
        assert_eq!(app.pi_scan.runtime.budget_limits, previous);
        assert_eq!(app.pi_scan.settings, previous_settings);
        assert!(app.pi_scan.budget_dialog.is_none());

        attach_budget_dialog(
            &mut app,
            crate::state::pi_scan::PiScanBudgetAdjustment::Double,
        );
        apply_pi_scan_budget_acknowledgement(
            &mut app,
            crate::app::runtime::workers::pi_scan::PiScanBudgetAdjustmentAcknowledgement::Rejected {
                adjustment: crate::state::pi_scan::PiScanBudgetAdjustment::Double,
                reason: "overflow; choose Unlimited".to_string(),
            },
        );
        let dialog = app.pi_scan.budget_dialog.as_ref().expect("rejected dialog");
        assert_eq!(
            dialog.status,
            crate::state::pi_scan_ui::PiScanBudgetDialogStatus::Rejected
        );
        assert_eq!(
            dialog.rejection.as_deref(),
            Some("overflow; choose Unlimited")
        );
        assert_eq!(app.pi_scan.runtime.budget_limits, previous);
    }

    #[test]
    /// Budget revalidation projects authoritative pause/accounting state without observation wake.
    fn budget_revalidation_progress_clears_stale_ui_pause_without_request_channel() {
        let mut app = AppState::default();
        app.pi_scan.runtime.consent.background_observation = false;
        app.pi_scan
            .runtime
            .pause_reasons
            .insert(crate::state::pi_scan::PiScanPauseReason::Budget);
        app.pi_scan
            .runtime
            .budget
            .records
            .push(crate::state::pi_scan::PiScanBudgetRecord {
                correlation_id: 1,
                started_at_unix: 1,
                class: crate::state::pi_scan::PiScanAccountingClass::Background,
                reserved: crate::state::pi_scan::PiScanReservation {
                    tokens: 10,
                    cost_microusd: 10,
                    per_scan_unlimited: false,
                },
                consumed_tokens: None,
                consumed_cost_microusd: None,
            });
        let mut authoritative = app.pi_scan.runtime.clone();
        authoritative
            .pause_reasons
            .remove(&crate::state::pi_scan::PiScanPauseReason::Budget);
        authoritative.budget.records.clear();

        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::BudgetRevalidated(
                Box::new(authoritative),
            ),
        );

        assert!(!app.pi_scan.runtime.consent.background_observation);
        assert_eq!(
            app.pi_scan.runtime.budget.records,
            [] as [crate::state::pi_scan::PiScanBudgetRecord; 0]
        );
        assert!(
            !app.pi_scan
                .runtime
                .pause_reasons
                .contains(&crate::state::pi_scan::PiScanPauseReason::Budget)
        );
    }

    #[tokio::test]
    /// Replacing the runtime owner must retain its dedicated typed notice receiver.
    async fn pi_scan_owner_replacement_retains_notice_receiver() {
        use crate::app::runtime::workers::pi_scan::{
            PiScanNoticeProvenance, PiScanNoticeSource, PiScanPolicyAcknowledgement,
            PiScanRuntimeAction, PiScanRuntimeChannels, PiScanRuntimeNotice,
        };
        let mut channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");
        let (request_tx, _request_rx) = tokio::sync::mpsc::unbounded_channel();
        let (user_pause_tx, _user_pause_rx) = tokio::sync::mpsc::unbounded_channel();
        let (cancel_tx, _cancel_rx) = tokio::sync::mpsc::unbounded_channel();
        let (session_tx, _session_rx) = tokio::sync::mpsc::unbounded_channel();
        let (shutdown_tx, _shutdown_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_progress_tx, progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_result_tx, result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice_tx, notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let notice = PiScanRuntimeNotice {
            provenance: PiScanNoticeProvenance {
                source: PiScanNoticeSource::Foreground,
                action: Some(PiScanRuntimeAction::Pause),
                correlation_id: None,
            },
            user_paused: true,
            acknowledgement: PiScanPolicyAcknowledgement::Queued,
        };
        notice_tx.send(notice.clone()).expect("notice send");

        install_pi_scan_owner(
            &mut channels,
            PiScanRuntimeChannels {
                request_tx,
                user_pause_tx,
                cancel_tx,
                session_tx,
                shutdown_tx,
                progress_rx,
                result_rx,
                notice_rx,
            },
            crate::app::runtime::workers::pi_scan::PiScanRuntimeOptions::default(),
        );

        assert_eq!(channels.pi_scan_notice_rx.try_recv(), Ok(notice));
    }

    #[test]
    /// Setup failures after wizard closure must surface and terminalize workspace ownership.
    fn pi_scan_closed_wizard_setup_failure_reaches_workspace_notice() {
        let mut app = AppState::default();
        app.pi_scan.setup_transaction = Some(crate::state::pi_scan_ui::PiScanSetupTransaction {
            correlation_id: 55,
            abandonment: crate::state::pi_scan_ui::PiScanSetupAbandonment::Active,
        });

        super::apply_pi_scan_setup_event(
            &mut app,
            crate::app::runtime::workers::pi_scan_setup::PiScanSetupEvent::Failed {
                correlation_id: 55,
                stage: crate::app::runtime::workers::pi_scan_setup::PiScanSetupStage::Activation,
                reason: "candidate failed".to_string(),
            },
        );

        assert!(app.pi_scan.setup_transaction.is_none());
        assert!(app.pi_scan.notices.foreground.is_some());

        let mut timed_out = AppState::default();
        timed_out.pi_scan.last_setup_correlation = 56;
        super::apply_pi_scan_setup_timeout(
            &mut timed_out,
            crate::app::runtime::workers::pi_scan_setup::PiScanSetupTimeout {
                correlation_id: 56,
                stage: crate::app::runtime::workers::pi_scan_setup::PiScanSetupStage::Probe,
                deadline: std::time::Duration::from_secs(30),
            },
        );
        assert!(timed_out.pi_scan.notices.foreground.is_some());
    }

    #[test]
    /// Typed policy acknowledgements distinguish queued, persisted, and failed durability.
    fn pi_scan_policy_notice_projects_without_false_persistence() {
        use crate::app::runtime::workers::pi_scan::{
            PiScanNoticeProvenance, PiScanNoticeSource, PiScanPolicyAcknowledgement,
            PiScanRuntimeAction, PiScanRuntimeNotice,
        };
        let mut app = AppState::default();
        let provenance = PiScanNoticeProvenance {
            source: PiScanNoticeSource::Foreground,
            action: Some(PiScanRuntimeAction::Pause),
            correlation_id: Some(8),
        };

        apply_pi_scan_runtime_notice(
            &mut app,
            PiScanRuntimeNotice {
                provenance,
                user_paused: true,
                acknowledgement: PiScanPolicyAcknowledgement::Queued,
            },
        );
        assert!(
            !app.pi_scan
                .runtime
                .pause_reasons
                .contains(&crate::state::pi_scan::PiScanPauseReason::User)
        );

        apply_pi_scan_runtime_notice(
            &mut app,
            PiScanRuntimeNotice {
                provenance,
                user_paused: true,
                acknowledgement: PiScanPolicyAcknowledgement::Persisted,
            },
        );
        assert!(
            app.pi_scan
                .runtime
                .pause_reasons
                .contains(&crate::state::pi_scan::PiScanPauseReason::User)
        );

        apply_pi_scan_runtime_notice(
            &mut app,
            PiScanRuntimeNotice {
                provenance: PiScanNoticeProvenance {
                    source: PiScanNoticeSource::Background,
                    action: Some(PiScanRuntimeAction::Resume),
                    correlation_id: Some(8),
                },
                user_paused: false,
                acknowledgement: PiScanPolicyAcknowledgement::Failed {
                    reason: "durability unavailable".to_string(),
                },
            },
        );
        assert!(
            app.pi_scan
                .runtime
                .pause_reasons
                .contains(&crate::state::pi_scan::PiScanPauseReason::User)
        );
        assert!(app.pi_scan.notices.background.is_some());
    }

    #[tokio::test]
    /// Cancellation without a teardown warning must retain existing foreground feedback.
    async fn pi_scan_cancelled_without_warning_preserves_foreground_feedback() {
        let mut app = AppState::default();
        app.pi_scan.set_foreground_notice(
            "cancel requested",
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        );
        let request = pi_scan_request("cancel-demo", 'c');
        let record = crate::state::pi_scan::PiScanTerminalRecord {
            request,
            correlation_id: 9,
            status: crate::state::pi_scan::PiScanTerminalStatus::Cancelled,
            finished_at_unix: 10,
        };
        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");

        apply_pi_scan_result(
            &mut app,
            &channels,
            crate::app::runtime::workers::pi_scan::PiScanResultMessage::Cancelled {
                record,
                warning: None,
            },
        );

        assert_eq!(
            app.pi_scan.notices.foreground_text(),
            Some("cancel requested")
        );

        app.pi_scan.notices.foreground = None;
        let request = pi_scan_request("cancel-demo-empty", 'd');
        apply_pi_scan_result(
            &mut app,
            &channels,
            crate::app::runtime::workers::pi_scan::PiScanResultMessage::Cancelled {
                record: crate::state::pi_scan::PiScanTerminalRecord {
                    request,
                    correlation_id: 10,
                    status: crate::state::pi_scan::PiScanTerminalStatus::Cancelled,
                    finished_at_unix: 11,
                },
                warning: None,
            },
        );
        assert!(app.pi_scan.notices.foreground.is_some());
    }

    #[tokio::test]
    /// A correlated failed terminal record must update live counts and retain its reason.
    async fn pi_scan_failed_terminal_projects_live_failure() {
        let mut app = AppState::default();
        let request = pi_scan_request("failed-demo", 'f');
        app.pi_scan.runtime.active = Some(crate::state::pi_scan::PiScanActiveItem {
            correlation_id: 11,
            request: request.clone(),
            started_at_unix: 1,
            cancellation_suppressed: false,
        });
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "failed-demo".to_string(),
            package_base: "failed-demo".to_string(),
            commit_oid: Some(request.key.commit_oid.as_str().to_string()),
            newer_version_of: None,
            selected: false,
            status: crate::state::PiScanTargetStatus::Running,
        });
        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");

        apply_pi_scan_result(
            &mut app,
            &channels,
            crate::app::runtime::workers::pi_scan::PiScanResultMessage::Failed {
                record: crate::state::pi_scan::PiScanTerminalRecord {
                    request,
                    correlation_id: 11,
                    status: crate::state::pi_scan::PiScanTerminalStatus::Failed,
                    finished_at_unix: 12,
                },
                reason: "model response failed validation".to_string(),
            },
        );

        assert!(app.pi_scan.runtime.active.is_none());
        assert_eq!(app.pi_scan.runtime.terminal.len(), 1);
        assert_eq!(
            app.pi_scan.runtime.terminal[0].status,
            crate::state::pi_scan::PiScanTerminalStatus::Failed
        );
        assert_eq!(
            app.pi_scan.targets[0].status,
            crate::state::PiScanTargetStatus::Failed
        );
        assert!(
            app.pi_scan
                .notices
                .foreground_text()
                .is_some_and(|notice| notice.contains("model response failed validation"))
        );
    }

    #[tokio::test]
    /// Shutdown interruption must remain interrupted in target and terminal projections.
    async fn pi_scan_interrupted_terminal_preserves_disposition() {
        let mut app = AppState::default();
        let request = pi_scan_request("interrupted-demo", 'e');
        app.pi_scan.runtime.active = Some(crate::state::pi_scan::PiScanActiveItem {
            correlation_id: 12,
            request: request.clone(),
            started_at_unix: 1,
            cancellation_suppressed: false,
        });
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "interrupted-demo".to_string(),
            package_base: "interrupted-demo".to_string(),
            commit_oid: Some(request.key.commit_oid.as_str().to_string()),
            newer_version_of: None,
            selected: false,
            status: crate::state::PiScanTargetStatus::Running,
        });
        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");

        apply_pi_scan_result(
            &mut app,
            &channels,
            crate::app::runtime::workers::pi_scan::PiScanResultMessage::Cancelled {
                record: crate::state::pi_scan::PiScanTerminalRecord {
                    request,
                    correlation_id: 12,
                    status: crate::state::pi_scan::PiScanTerminalStatus::Interrupted,
                    finished_at_unix: 13,
                },
                warning: None,
            },
        );

        assert_eq!(
            app.pi_scan.runtime.terminal[0].status,
            crate::state::pi_scan::PiScanTerminalStatus::Interrupted
        );
        assert_eq!(
            app.pi_scan.targets[0].status,
            crate::state::PiScanTargetStatus::Interrupted
        );
    }

    #[tokio::test]
    /// A successful production result must advance progress and increment unseen state once.
    async fn pi_scan_success_advances_progress_and_inserts_validated_result_once() {
        let mut app = AppState::default();
        app.pi_scan.view = crate::state::PiScanView::Progress;
        let request = pi_scan_request("validated-demo", 'a');
        app.pi_scan.runtime.active = Some(crate::state::pi_scan::PiScanActiveItem {
            correlation_id: 19,
            request: request.clone(),
            started_at_unix: 1,
            cancellation_suppressed: false,
        });
        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");
        let message = crate::app::runtime::workers::pi_scan::PiScanResultMessage::Validated {
            receipt: Box::new(pi_scan_receipt("validated-demo")),
            record: crate::state::pi_scan::PiScanTerminalRecord {
                request,
                correlation_id: 19,
                status: crate::state::pi_scan::PiScanTerminalStatus::Completed,
                finished_at_unix: 2,
            },
        };

        apply_pi_scan_result(&mut app, &channels, message.clone());
        apply_pi_scan_result(&mut app, &channels, message);

        assert_eq!(app.pi_scan.results.len(), 1);
        assert_eq!(app.pi_scan.runtime.terminal.len(), 1);
        assert_eq!(app.pi_scan.unseen_result_count, 1);
        assert!(app.pi_scan.notices.foreground.is_some());
    }

    #[tokio::test]
    /// A late successful result must not clear the next package's active projection.
    async fn pi_scan_late_success_preserves_next_active_package() {
        let mut app = AppState::default();
        let next_request = pi_scan_request("next-demo", 'b');
        app.pi_scan.runtime.active = Some(crate::state::pi_scan::PiScanActiveItem {
            correlation_id: 20,
            request: next_request.clone(),
            started_at_unix: 3,
            cancellation_suppressed: false,
        });
        app.pi_scan.active_progress = Some(crate::state::PiScanExecutionProgress {
            correlation_id: 20,
            phase: crate::state::PiScanExecutionPhase::RunningModel,
        });
        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");

        apply_pi_scan_result(
            &mut app,
            &channels,
            crate::app::runtime::workers::pi_scan::PiScanResultMessage::Validated {
                receipt: Box::new(pi_scan_receipt("validated-demo")),
                record: crate::state::pi_scan::PiScanTerminalRecord {
                    request: pi_scan_request("validated-demo", 'a'),
                    correlation_id: 19,
                    status: crate::state::pi_scan::PiScanTerminalStatus::Completed,
                    finished_at_unix: 2,
                },
            },
        );

        assert_eq!(
            app.pi_scan
                .runtime
                .active
                .as_ref()
                .map(|active| active.correlation_id),
            Some(20)
        );
        assert_eq!(
            app.pi_scan
                .active_progress
                .map(|progress| progress.correlation_id),
            Some(20)
        );
        assert_eq!(app.pi_scan.runtime.terminal.len(), 1);
        assert_eq!(
            app.pi_scan
                .runtime
                .active
                .as_ref()
                .map(|active| &active.request),
            Some(&next_request)
        );

        assert_eq!(app.pi_scan.results.len(), 1);
        assert_eq!(app.pi_scan.runtime.terminal.len(), 1);
        assert_eq!(app.pi_scan.unseen_result_count, 1);
        assert!(app.pi_scan.notices.foreground.is_some());
    }

    #[test]
    /// An abandoned transfer must terminalize through an explicit correlated rollback report.
    fn pi_scan_abandoned_transfer_explicitly_reports_rollback() {
        let mut app = AppState::default();
        app.pi_scan.setup_transaction = Some(crate::state::pi_scan_ui::PiScanSetupTransaction {
            correlation_id: 44,
            abandonment: crate::state::pi_scan_ui::PiScanSetupAbandonment::AbandonRequested,
        });

        project_pi_scan_rollback_report(
            &mut app,
            crate::app::runtime::workers::pi_scan_setup::PiScanRollbackReport {
                correlation_id: 44,
                outcome:
                    crate::app::runtime::workers::pi_scan_setup::PiScanRollbackOutcome::Succeeded,
            },
        );

        assert!(app.pi_scan.setup_transaction.is_none());
        assert!(app.pi_scan.notices.foreground.is_some());
    }

    #[tokio::test]
    /// A rejected target observation must discard its intent so the next selection is fresh.
    async fn pi_scan_rejected_observation_discards_stale_queue_intent() {
        let mut app = AppState::default();
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "missing-bin".to_string(),
            package_base: "missing-bin".to_string(),
            commit_oid: None,
            newer_version_of: None,
            selected: true,
            status: crate::state::PiScanTargetStatus::Unbaselined,
        });
        app.pi_scan.snapshot_queue_intent();
        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");

        apply_pi_scan_result(
            &mut app,
            &channels,
            crate::app::runtime::workers::pi_scan::PiScanResultMessage::Rejected {
                reason: "selected target is unavailable".to_string(),
            },
        );

        assert!(app.pi_scan.pending_queue_intent.is_none());
    }

    /// Enter on a newer queued row promotes its exact commit, never an older terminal one.
    #[tokio::test]
    async fn enter_on_newer_target_dispatches_exact_commit_after_completed_or_failed_old_scan() {
        for old_status in [
            crate::state::PiScanTargetStatus::Completed,
            crate::state::PiScanTargetStatus::Failed,
        ] {
            let mut app = AppState {
                app_mode: crate::state::types::AppMode::PiScan,
                ..AppState::default()
            };
            app.pi_scan.settings.enabled = true;
            app.pi_scan.disclosure_confirmed = true;
            app.pi_scan.runtime.consent.paid_execution = true;
            app.pi_scan.readiness = crate::state::PiScanReadiness::Confirmed;
            app.pi_scan.availability = crate::state::PiScanAvailability::RuntimeConnected;
            app.pi_scan.targets.extend([
                crate::state::PiScanTarget {
                    package_name: "demo".into(),
                    package_base: "demo".into(),
                    commit_oid: Some("a".repeat(40)),
                    newer_version_of: None,
                    selected: old_status == crate::state::PiScanTargetStatus::Failed,
                    status: old_status,
                },
                crate::state::PiScanTarget {
                    package_name: "demo".into(),
                    package_base: "demo".into(),
                    commit_oid: Some("b".repeat(40)),
                    newer_version_of: Some("a".repeat(40)),
                    selected: false,
                    status: crate::state::PiScanTargetStatus::Queued,
                },
            ]);
            app.pi_scan.set_view(crate::state::PiScanView::Targets);
            app.pi_scan.selected_target = 1;
            assert!(crate::events::pi_scan::handle_key(
                crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Enter,
                    crossterm::event::KeyModifiers::NONE
                ),
                &mut app,
            ));
            let mut channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            channels.pi_scan_request_tx = tx;
            channels.pi_scan_runtime_enabled = true;
            dispatch_pi_scan_ui_action(&mut app, &channels);
            assert!(
                matches!(rx.try_recv(), Ok(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::Enqueue(request))
                if request.key.commit_oid.as_str() == "b".repeat(40))
            );
            assert!(rx.try_recv().is_err());
        }
    }

    /// Earlier completed history marks only pending later rows, never older failures.
    #[test]
    fn new_version_markers_follow_target_order_and_completion() {
        let mut app = AppState::default();
        for (oid, status) in [
            ('a', crate::state::PiScanTargetStatus::Failed),
            ('b', crate::state::PiScanTargetStatus::Completed),
        ] {
            app.pi_scan.targets.push(crate::state::PiScanTarget {
                package_name: "demo".into(),
                package_base: "demo".into(),
                commit_oid: Some(oid.to_string().repeat(40)),
                newer_version_of: None,
                selected: false,
                status,
            });
        }
        super::refresh_pi_scan_new_version_markers(&mut app);
        assert!(
            app.pi_scan
                .targets
                .iter()
                .all(|target| target.newer_version_of.is_none())
        );
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "demo".into(),
            package_base: "demo".into(),
            commit_oid: Some("c".repeat(40)),
            newer_version_of: None,
            selected: false,
            status: crate::state::PiScanTargetStatus::Queued,
        });
        super::refresh_pi_scan_new_version_markers(&mut app);
        assert_eq!(
            app.pi_scan.targets[2].newer_version_of.as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        app.pi_scan.targets[2].status = crate::state::PiScanTargetStatus::Completed;
        super::refresh_pi_scan_new_version_markers(&mut app);
        assert!(
            app.pi_scan
                .targets
                .iter()
                .all(|target| target.newer_version_of.is_none())
        );
    }

    /// A new retry id must replace terminal presentation even while execution is paused.
    #[test]
    fn retry_queue_projection_uses_request_id_not_old_terminal_row() {
        for status in [
            crate::state::PiScanTargetStatus::Failed,
            crate::state::PiScanTargetStatus::Interrupted,
            crate::state::PiScanTargetStatus::Cancelled,
        ] {
            for paused in [false, true] {
                let mut app = AppState::default();
                let mut old = pi_scan_request("demo", 'b');
                old.request_id = 41;
                app.pi_scan
                    .runtime
                    .terminal
                    .push(crate::state::pi_scan::PiScanTerminalRecord {
                        request: old,
                        correlation_id: 10,
                        status: crate::state::pi_scan::PiScanTerminalStatus::Failed,
                        finished_at_unix: 11,
                    });
                app.pi_scan.targets.push(crate::state::PiScanTarget {
                    package_name: "demo".into(),
                    package_base: "demo".into(),
                    commit_oid: Some("b".repeat(40)),
                    newer_version_of: None,
                    selected: true,
                    status,
                });
                if paused {
                    app.pi_scan
                        .runtime
                        .pause_reasons
                        .insert(crate::state::pi_scan::PiScanPauseReason::User);
                }
                let mut retry = pi_scan_request("demo", 'b');
                retry.request_id = 42;
                apply_pi_scan_progress(
                    &mut app,
                    None,
                    crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Queued {
                        request: retry.clone(),
                        queue_len: 1,
                    },
                );
                assert_eq!(
                    app.pi_scan.targets[0].status,
                    crate::state::PiScanTargetStatus::Queued
                );
                assert_eq!(app.pi_scan.runtime.queue.front(), Some(&retry));
                assert_eq!(
                    app.pi_scan
                        .runtime
                        .pause_reasons
                        .contains(&crate::state::pi_scan::PiScanPauseReason::User),
                    paused
                );
            }
        }
    }

    /// Started before both discovery projections must stay Running after they arrive.
    #[test]
    fn started_before_observed_and_queued_retains_running_target() {
        let (mut app, frozen) = new_version_projection_fixture();
        let mut request = pi_scan_request("demo", 'b');
        request.request_id = 42;
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Started(
                crate::state::pi_scan::PiScanActiveItem {
                    correlation_id: 7,
                    request: request.clone(),
                    started_at_unix: 1,
                    cancellation_suppressed: false,
                },
            ),
        );
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Observed {
                targets: vec![frozen],
            },
        );
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Queued {
                request,
                queue_len: 1,
            },
        );
        assert_eq!(
            app.pi_scan.targets[1].status,
            crate::state::PiScanTargetStatus::Running
        );
        assert!(app.pi_scan.runtime.queue.is_empty());
    }

    /// Terminal progress can precede discovery, and must win over late Queued projection.
    #[tokio::test]
    async fn completed_before_observed_and_queued_retains_completed_target() {
        let (mut app, frozen) = new_version_projection_fixture();
        let mut request = pi_scan_request("demo", 'b');
        request.request_id = 42;
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Started(
                crate::state::pi_scan::PiScanActiveItem {
                    correlation_id: 7,
                    request: request.clone(),
                    started_at_unix: 1,
                    cancellation_suppressed: false,
                },
            ),
        );
        let channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
        apply_pi_scan_result(
            &mut app,
            &channels,
            crate::app::runtime::workers::pi_scan::PiScanResultMessage::Completed(
                crate::state::pi_scan::PiScanTerminalRecord {
                    request: request.clone(),
                    correlation_id: 7,
                    status: crate::state::pi_scan::PiScanTerminalStatus::Completed,
                    finished_at_unix: 2,
                },
            ),
        );
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Observed {
                targets: vec![frozen],
            },
        );
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Queued {
                request,
                queue_len: 1,
            },
        );
        assert_eq!(
            app.pi_scan.targets[1].status,
            crate::state::PiScanTargetStatus::Completed
        );
        assert!(app.pi_scan.runtime.queue.is_empty());
    }

    /// Late Queued progress cannot undo Started or terminal projection for the same request.
    #[test]
    fn late_queued_progress_does_not_downgrade_running_or_completed() {
        let mut app = AppState::default();
        let request = crate::state::pi_scan::PiScanJobRequest {
            request_id: 42,
            key: crate::state::pi_scan::PiScanQueueKey {
                package_base: crate::logic::pi_scan::identity::PackageBase::new("demo")
                    .expect("base"),
                commit_oid: crate::logic::pi_scan::identity::CommitOid::new("b".repeat(40))
                    .expect("oid"),
            },
            priority: crate::state::pi_scan::PiScanPriority::Background,
            reservation: crate::state::pi_scan::PiScanReservation {
                tokens: 100,
                cost_microusd: 10,
                per_scan_unlimited: false,
            },
            manual_budget_override_confirmed: false,
        };
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "demo".into(),
            package_base: "demo".into(),
            commit_oid: Some("b".repeat(40)),
            newer_version_of: None,
            selected: false,
            status: crate::state::PiScanTargetStatus::Unbaselined,
        });
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Started(
                crate::state::pi_scan::PiScanActiveItem {
                    correlation_id: 7,
                    request: request.clone(),
                    started_at_unix: 1,
                    cancellation_suppressed: false,
                },
            ),
        );
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Queued {
                request: request.clone(),
                queue_len: 1,
            },
        );
        assert_eq!(
            app.pi_scan.targets[0].status,
            crate::state::PiScanTargetStatus::Running
        );
        assert!(app.pi_scan.runtime.queue.is_empty());
        app.pi_scan.runtime.active = None;
        super::set_pi_scan_target_key_status(
            &mut app,
            &request.key,
            crate::state::PiScanTargetStatus::Completed,
        );
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Queued {
                request,
                queue_len: 1,
            },
        );
        assert_eq!(
            app.pi_scan.targets[0].status,
            crate::state::PiScanTargetStatus::Completed
        );
        assert!(app.pi_scan.runtime.queue.is_empty());
    }

    /// Build an observed newer commit with an older completed row for projection tests.
    fn new_version_projection_fixture()
    -> (AppState, crate::pi_scan_orchestrator::FrozenScanIdentity) {
        use crate::logic::pi_scan::identity::{CommitOid, PackageBase};
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations = crate::i18n::load_locale_file("en-US", &locales).expect("locale");
        app.pi_scan.settings.enabled = true;
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "demo".to_string(),
            package_base: "demo".to_string(),
            commit_oid: Some("a".repeat(40)),
            newer_version_of: None,
            selected: false,
            status: crate::state::PiScanTargetStatus::Completed,
        });
        let frozen = crate::pi_scan_orchestrator::FrozenScanIdentity {
            scan_id: "scan-new".to_string(),
            package_name: "demo".to_string(),
            package_base: PackageBase::new("demo").expect("base"),
            installed_names: vec!["demo".to_string()],
            installed_version: "1".to_string(),
            candidate_version: Some("2".to_string()),
            commit_oid: CommitOid::new("b".repeat(40)).expect("oid"),
            observed_head_oid: CommitOid::new("b".repeat(40)).expect("oid"),
            cycle_id: "cycle".to_string(),
            provider: "provider".to_string(),
            model: "model".to_string(),
            priority: crate::state::pi_scan::PiScanPriority::Background,
            reservation: crate::state::pi_scan::PiScanReservation {
                tokens: 100,
                cost_microusd: 10,
                per_scan_unlimited: false,
            },
        };
        (app, frozen)
    }

    /// Resolving an early placeholder preserves selection and appends after completed history.
    #[test]
    fn resolved_placeholder_keeps_newer_observation_order_and_notice() {
        let (mut app, frozen) = new_version_projection_fixture();
        app.pi_scan.targets.insert(
            0,
            crate::state::PiScanTarget {
                package_name: "demo".into(),
                package_base: "demo".into(),
                commit_oid: None,
                newer_version_of: None,
                selected: true,
                status: crate::state::PiScanTargetStatus::Unbaselined,
            },
        );
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Observed {
                targets: vec![frozen],
            },
        );
        assert_eq!(
            app.pi_scan.targets[0].commit_oid.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            app.pi_scan.targets[1].commit_oid.as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert!(app.pi_scan.targets[1].selected);
        assert_eq!(
            app.pi_scan.targets[1].newer_version_of.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert!(
            app.toast_message
                .as_deref()
                .is_some_and(|text| text.contains("New AUR version of demo"))
        );
    }

    /// Selected unresolved intent must observe HEAD rather than reuse historical same-name scans.
    #[tokio::test]
    async fn placeholder_with_old_resolved_same_name_observes_before_dispatch() {
        let (mut app, mut frozen) = new_version_projection_fixture();
        frozen.priority = crate::state::pi_scan::PiScanPriority::Foreground;
        app.pi_scan.targets.insert(
            0,
            crate::state::PiScanTarget {
                package_name: "demo".into(),
                package_base: "demo".into(),
                commit_oid: None,
                newer_version_of: None,
                selected: true,
                status: crate::state::PiScanTargetStatus::Unbaselined,
            },
        );
        app.pi_scan.snapshot_queue_intent();
        let mut channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = tx;
        channels.pi_scan_runtime_enabled = true;
        super::send_selected_pi_scan_targets(&mut app, &channels, None)
            .expect("manual observation");
        assert!(
            matches!(rx.try_recv(), Ok(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::ManualObservation { package_names }) if package_names == ["demo"])
        );
        assert!(rx.try_recv().is_err());
        apply_pi_scan_progress(
            &mut app,
            Some(&channels.pi_scan_request_tx),
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::ManualObserved {
                targets: vec![frozen],
            },
        );
        assert!(
            matches!(rx.try_recv(), Ok(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::Enqueue(request))
            if request.key.commit_oid.as_str() == "b".repeat(40))
        );
        assert!(app.pi_scan.pending_queue_intent.is_none());
    }

    /// Empty manual observation resolves a ledgered HEAD from the newest restored queue row.
    #[tokio::test]
    async fn empty_manual_observation_resolves_restored_queued_head() {
        let (mut app, frozen) = new_version_projection_fixture();
        app.pi_scan.targets.clear();
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "demo".into(),
            package_base: "demo".into(),
            commit_oid: None,
            newer_version_of: None,
            selected: true,
            status: crate::state::PiScanTargetStatus::Unbaselined,
        });
        let mut request = pi_scan_request("demo", 'b');
        request.request_id = 2;
        let mut restored = crate::pi_scan_orchestrator::OrchestrationState::default();
        restored.targets.insert(2, frozen);
        restored.runtime.queue.push_back(request);
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::RestoredRuntime(
                Box::new(restored),
            ),
        );
        let mut channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = tx;
        channels.pi_scan_runtime_enabled = true;
        app.pi_scan.snapshot_queue_intent();
        super::send_selected_pi_scan_targets(&mut app, &channels, None)
            .expect("observe selected placeholder");
        assert!(
            matches!(rx.try_recv(), Ok(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::ManualObservation { package_names }) if package_names == ["demo"])
        );
        apply_pi_scan_progress(
            &mut app,
            Some(&channels.pi_scan_request_tx),
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::ManualObserved {
                targets: Vec::new(),
            },
        );
        assert!(
            matches!(rx.try_recv(), Ok(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::Enqueue(request))
            if request.key.commit_oid.as_str() == "b".repeat(40))
        );
        assert!(rx.try_recv().is_err());
        assert!(app.pi_scan.pending_queue_intent.is_none());
        assert_eq!(app.pi_scan.targets.len(), 1);
        assert!(app.pi_scan.targets[0].selected);
        assert_eq!(
            app.pi_scan.targets[0].status,
            crate::state::PiScanTargetStatus::Queued
        );
    }

    /// A ledgered current HEAD with a completed result needs no duplicate paid retry.
    #[tokio::test]
    async fn empty_manual_observation_of_completed_head_shows_results_notice() {
        let (mut app, _) = new_version_projection_fixture();
        app.pi_scan.targets.insert(
            0,
            crate::state::PiScanTarget {
                package_name: "demo".into(),
                package_base: "demo".into(),
                commit_oid: None,
                newer_version_of: None,
                selected: true,
                status: crate::state::PiScanTargetStatus::Unbaselined,
            },
        );
        let mut channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = tx;
        channels.pi_scan_runtime_enabled = true;
        app.pi_scan.snapshot_queue_intent();
        super::send_selected_pi_scan_targets(&mut app, &channels, None)
            .expect("manual observation");
        assert!(
            matches!(rx.try_recv(), Ok(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::ManualObservation { package_names }) if package_names == ["demo"])
        );
        apply_pi_scan_progress(
            &mut app,
            Some(&channels.pi_scan_request_tx),
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::ManualObserved {
                targets: Vec::new(),
            },
        );
        assert!(rx.try_recv().is_err());
        assert!(app.pi_scan.pending_queue_intent.is_none());
        assert_eq!(app.pi_scan.targets.len(), 1);
        assert!(app.pi_scan.targets[0].selected);
        assert_eq!(
            app.pi_scan.targets[0].status,
            crate::state::PiScanTargetStatus::Completed
        );
        assert_eq!(
            app.pi_scan.notices.foreground_text(),
            Some("demo is already scanned at its current AUR version; see Results (3)")
        );
    }

    /// Completed names are skipped while other selected identities still dispatch.
    #[tokio::test]
    async fn completed_head_does_not_block_other_pending_targets() {
        let (mut app, _) = new_version_projection_fixture();
        for name in ["demo", "other"] {
            app.pi_scan.targets.insert(
                0,
                crate::state::PiScanTarget {
                    package_name: name.into(),
                    package_base: name.into(),
                    commit_oid: None,
                    newer_version_of: None,
                    selected: true,
                    status: crate::state::PiScanTargetStatus::Unbaselined,
                },
            );
        }
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "other".into(),
            package_base: "other".into(),
            commit_oid: Some("b".repeat(40)),
            newer_version_of: None,
            selected: false,
            status: crate::state::PiScanTargetStatus::Queued,
        });
        let mut channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = tx;
        channels.pi_scan_runtime_enabled = true;
        app.pi_scan.snapshot_queue_intent();
        super::send_selected_pi_scan_targets(&mut app, &channels, None)
            .expect("manual observation");
        assert!(matches!(
            rx.try_recv(),
            Ok(
                crate::app::runtime::workers::pi_scan::PiScanRequestMessage::ManualObservation { .. }
            )
        ));
        apply_pi_scan_progress(
            &mut app,
            Some(&channels.pi_scan_request_tx),
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::ManualObserved {
                targets: Vec::new(),
            },
        );
        assert!(
            matches!(rx.try_recv(), Ok(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::Enqueue(request))
            if request.key.package_base.as_str() == "other" && request.key.commit_oid.as_str() == "b".repeat(40))
        );
        assert!(rx.try_recv().is_err());
        assert!(app.pi_scan.pending_queue_intent.is_none());
        assert_eq!(
            app.pi_scan.notices.foreground_text(),
            Some("demo is already scanned at its current AUR version; see Results (3)")
        );
    }

    /// An empty manual response without any retained identity terminates the unresolved intent.
    #[tokio::test]
    async fn empty_manual_observation_without_history_ends_intent() {
        let mut app = AppState::default();
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "missing".into(),
            package_base: "missing".into(),
            commit_oid: None,
            newer_version_of: None,
            selected: true,
            status: crate::state::PiScanTargetStatus::Unbaselined,
        });
        app.pi_scan.snapshot_queue_intent();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        apply_pi_scan_progress(
            &mut app,
            Some(&tx),
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::ManualObserved {
                targets: Vec::new(),
            },
        );
        assert!(app.pi_scan.pending_queue_intent.is_none());
        assert!(rx.try_recv().is_err());
        assert!(app.pi_scan.notices.foreground.is_some());
    }

    /// What: Continue must refuse a historical result scanned at a commit older than HEAD.
    ///
    /// Inputs:
    /// - An acknowledged result for commit `3...` whose observed HEAD is `4...`.
    ///
    /// Output:
    /// - Both the Continue request and the post-recheck finish step return an error, and
    ///   nothing reaches the runtime or the install queue.
    ///
    /// Details:
    /// - Regression: the recheck compared HEAD with the observed HEAD, so a history scan
    ///   authorized installing newer, unscanned code.
    #[tokio::test]
    async fn continuation_refuses_result_for_a_commit_other_than_head() {
        let mut app = AppState::default();
        app.pi_scan.results.push(crate::state::PiScanDisplayResult {
            validated: crate::logic::pi_scan::result::MergedScanResult {
                identity: crate::logic::pi_scan::result::ExpectedIdentity {
                    scan_id: "scan-history".into(),
                    package_base: "demo".into(),
                    commit_oid: "3".repeat(40),
                },
                coverage: crate::logic::pi_scan::result::Coverage::Complete,
                limitations: Vec::new(),
                findings: Vec::new(),
            },
            observed_head_oid: "4".repeat(40),
            stale: false,
            mutable_sources: Vec::new(),
        });
        app.pi_scan.selected_result = 0;
        assert!(app.pi_scan.selected_result_acknowledged());
        let mut channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");
        let (request_tx, mut request_rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = request_tx;
        let (add_tx, mut add_rx) = tokio::sync::mpsc::unbounded_channel();
        channels.add_tx = add_tx;
        let error = continue_selected_pi_scan_result(&app, &channels)
            .expect_err("historical result must not continue");
        assert!(error.contains("HEAD"), "{error}");
        assert!(request_rx.try_recv().is_err());
        let binding = app.pi_scan.results[0].binding();
        let error = finish_pi_scan_continuation(&mut app, &channels, "demo", &binding, false)
            .expect_err("historical result must not finish continuation");
        assert!(error.contains("HEAD"), "{error}");
        assert!(add_rx.try_recv().is_err());
    }

    /// A stored result without a retained target is still earlier than newly observed work.
    #[test]
    fn restored_result_without_target_marks_new_commit_and_notifies() {
        let (mut app, frozen) = new_version_projection_fixture();
        app.pi_scan.targets.clear();
        app.pi_scan.results.push(crate::state::PiScanDisplayResult {
            validated: crate::logic::pi_scan::result::MergedScanResult {
                identity: crate::logic::pi_scan::result::ExpectedIdentity {
                    scan_id: "scan-old".into(),
                    package_base: "demo".into(),
                    commit_oid: "a".repeat(40),
                },
                coverage: crate::logic::pi_scan::result::Coverage::Complete,
                limitations: Vec::new(),
                findings: Vec::new(),
            },
            observed_head_oid: "a".repeat(40),
            stale: false,
            mutable_sources: Vec::new(),
        });
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Observed {
                targets: vec![frozen],
            },
        );
        assert_eq!(
            app.pi_scan.targets[0].newer_version_of.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert!(
            app.toast_message
                .as_deref()
                .is_some_and(|text| text.contains("New AUR version of demo"))
        );
    }

    /// New committed work projects queue state and separate version notices under both policies.
    #[test]
    fn observed_new_version_projects_queue_notice_and_restore_marker() {
        use crate::app::runtime::workers::pi_scan::PiScanProgressMessage;
        let (mut app, frozen) = new_version_projection_fixture();
        apply_pi_scan_progress(
            &mut app,
            None,
            PiScanProgressMessage::Observed {
                targets: vec![frozen.clone()],
            },
        );
        assert_eq!(
            app.pi_scan.targets[1].newer_version_of.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert!(
            app.toast_message
                .as_deref()
                .is_some_and(|text| text.contains("background scanning is off"))
        );
        let request = crate::state::pi_scan::PiScanJobRequest {
            request_id: 2,
            key: crate::state::pi_scan::PiScanQueueKey {
                package_base: frozen.package_base.clone(),
                commit_oid: frozen.commit_oid.clone(),
            },
            priority: crate::state::pi_scan::PiScanPriority::Background,
            reservation: frozen.reservation,
            manual_budget_override_confirmed: false,
        };
        apply_pi_scan_progress(
            &mut app,
            None,
            PiScanProgressMessage::Queued {
                request: request.clone(),
                queue_len: 1,
            },
        );
        assert_eq!(
            app.pi_scan.targets[1].status,
            crate::state::PiScanTargetStatus::Queued
        );
        assert_eq!(app.pi_scan.runtime.queue.len(), 1);
        let mut restored = crate::pi_scan_orchestrator::OrchestrationState::default();
        restored.targets.insert(2, frozen);
        restored.runtime.queue.push_back(request);
        app.pi_scan.targets.pop();
        apply_pi_scan_progress(
            &mut app,
            None,
            PiScanProgressMessage::RestoredRuntime(Box::new(restored)),
        );
        assert_eq!(
            app.pi_scan.targets[1].newer_version_of.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
    }

    /// Notices describe distinct package bases and do not repeat in dry-run observations.
    #[test]
    fn new_version_notices_aggregate_and_only_fire_for_new_rows() {
        use crate::app::runtime::workers::pi_scan::PiScanProgressMessage;
        use crate::logic::pi_scan::identity::CommitOid;
        let (mut app, frozen) = new_version_projection_fixture();
        app.pi_scan.targets.push(crate::state::PiScanTarget {
            package_name: "demo".into(),
            package_base: "demo".into(),
            commit_oid: Some("b".repeat(40)),
            newer_version_of: None,
            selected: false,
            status: crate::state::PiScanTargetStatus::Queued,
        });
        app.pi_scan.settings.background_enabled = true;
        app.pi_scan.availability = crate::state::PiScanAvailability::RuntimeConnected;
        app.pi_scan.setup_facts_verified = true;
        app.pi_scan.disclosure_confirmed = true;
        app.pi_scan.runtime.consent.background_observation = true;
        app.pi_scan.runtime.consent.paid_execution = true;
        app.pi_scan.background_paid_execution_confirmed = true;
        app.pi_scan.readiness = crate::state::PiScanReadiness::Confirmed;
        app.pi_scan.targets.pop();
        apply_pi_scan_progress(
            &mut app,
            None,
            PiScanProgressMessage::Observed {
                targets: vec![frozen.clone()],
            },
        );
        assert!(
            app.toast_message
                .as_deref()
                .is_some_and(|text| text.contains("rescan queued in the background"))
        );
        super::set_pi_scan_target_key_status(
            &mut app,
            &crate::state::pi_scan::PiScanQueueKey {
                package_base: frozen.package_base.clone(),
                commit_oid: frozen.commit_oid.clone(),
            },
            crate::state::PiScanTargetStatus::Completed,
        );
        assert!(app.pi_scan.targets[1].newer_version_of.is_none());
        let mut c = frozen.clone();
        c.commit_oid = CommitOid::new("c".repeat(40)).expect("oid");
        let mut d = frozen.clone();
        d.commit_oid = CommitOid::new("d".repeat(40)).expect("oid");
        apply_pi_scan_progress(
            &mut app,
            None,
            PiScanProgressMessage::Observed {
                targets: vec![c, d],
            },
        );
        assert!(
            app.toast_message
                .as_deref()
                .is_some_and(|text| text.contains("New AUR version of demo:"))
        );
        assert!(
            !app.toast_message
                .as_deref()
                .is_some_and(|text| text.contains("2 packages"))
        );
        app.pi_scan
            .runtime
            .pause_reasons
            .insert(crate::state::pi_scan::PiScanPauseReason::User);
        app.toast_message = None;
        app.pi_scan.notices.background = None;
        let mut paused = frozen.clone();
        paused.commit_oid = CommitOid::new("e".repeat(40)).expect("oid");
        apply_pi_scan_progress(
            &mut app,
            None,
            PiScanProgressMessage::Observed {
                targets: vec![paused],
            },
        );
        assert!(
            app.toast_message
                .as_deref()
                .is_some_and(|text| text.contains("background scanning is off"))
        );
        app.dry_run = true;
        let mut preview = frozen;
        preview.commit_oid = CommitOid::new("f".repeat(40)).expect("oid");
        apply_pi_scan_progress(
            &mut app,
            None,
            PiScanProgressMessage::Observed {
                targets: vec![preview.clone()],
            },
        );
        assert!(
            app.toast_message
                .as_deref()
                .is_some_and(|text| text.contains("Dry-run"))
        );
        app.toast_message = None;
        app.pi_scan.notices.background = None;
        apply_pi_scan_progress(
            &mut app,
            None,
            PiScanProgressMessage::Observed {
                targets: vec![preview],
            },
        );
        assert!(app.toast_message.is_none());
        assert!(app.pi_scan.notices.background.is_none());
        app.app_mode = crate::state::types::AppMode::PiScan;
        app.pi_scan.set_view(crate::state::PiScanView::Targets);
        app.pi_scan.selected_target = app.pi_scan.targets.len() - 1;
        assert!(crate::events::pi_scan::handle_key(
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ),
            &mut app,
        ));
        assert!(
            app.pi_scan
                .targets
                .last()
                .is_some_and(|target| target.selected)
        );
        assert!(app.pi_scan.dry_run_preview.is_some());
    }

    #[test]
    /// Exact queue intent waits for every intended identity and ignores unrelated observations.
    fn pi_scan_exact_queue_intent_waits_for_all_intended_identities() {
        let mut app = AppState::default();
        app.pi_scan.targets.extend([
            crate::state::PiScanTarget {
                package_name: "alpha-bin".to_string(),
                package_base: "alpha-bin".to_string(),
                commit_oid: None,
                newer_version_of: None,
                selected: true,
                status: crate::state::PiScanTargetStatus::Unbaselined,
            },
            crate::state::PiScanTarget {
                package_name: "beta-bin".to_string(),
                package_base: "beta-bin".to_string(),
                commit_oid: None,
                newer_version_of: None,
                selected: true,
                status: crate::state::PiScanTargetStatus::Unbaselined,
            },
        ]);
        app.pi_scan.snapshot_queue_intent();
        let (request_tx, mut request_rx) = tokio::sync::mpsc::unbounded_channel();
        let observed = |package_name: &str, package_base: &str, character: char| {
            crate::pi_scan_orchestrator::FrozenScanIdentity {
                scan_id: format!("scan-{package_name}"),
                package_name: package_name.to_string(),
                package_base: crate::logic::pi_scan::identity::PackageBase::new(package_base)
                    .expect("package base"),
                installed_names: vec![package_name.to_string()],
                installed_version: "1.0-1".to_string(),
                candidate_version: None,
                commit_oid: crate::logic::pi_scan::identity::CommitOid::new(
                    character.to_string().repeat(40),
                )
                .expect("commit oid"),
                observed_head_oid: crate::logic::pi_scan::identity::CommitOid::new(
                    character.to_string().repeat(40),
                )
                .expect("observed oid"),
                cycle_id: "manual".to_string(),
                provider: "provider".to_string(),
                model: "model".to_string(),
                priority: crate::state::pi_scan::PiScanPriority::Foreground,
                reservation: crate::state::pi_scan::PiScanReservation {
                    tokens: 100,
                    cost_microusd: 20,
                    per_scan_unlimited: false,
                },
            }
        };

        apply_pi_scan_progress(
            &mut app,
            Some(&request_tx),
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Observed {
                targets: vec![observed("unrelated-bin", "unrelated", 'c')],
            },
        );
        assert!(app.pi_scan.pending_queue_intent.is_some());
        assert!(request_rx.try_recv().is_err());
        apply_pi_scan_progress(
            &mut app,
            Some(&request_tx),
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Observed {
                targets: vec![observed("alpha-bin", "alpha", 'a')],
            },
        );
        assert!(app.pi_scan.pending_queue_intent.is_some());
        assert!(request_rx.try_recv().is_err());
        apply_pi_scan_progress(
            &mut app,
            Some(&request_tx),
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Observed {
                targets: vec![observed("beta-bin", "beta", 'b')],
            },
        );
        assert!(app.pi_scan.pending_queue_intent.is_none());
        let mut queued = Vec::new();
        while let Ok(message) = request_rx.try_recv() {
            if let crate::app::runtime::workers::pi_scan::PiScanRequestMessage::Enqueue(request) =
                message
            {
                queued.push(request.key.package_base.as_str().to_string());
            }
        }
        queued.sort();
        assert_eq!(queued, ["alpha", "beta"]);
    }

    #[test]
    /// What: Ensure stale news content responses do not clear loading for the active selection.
    ///
    /// Inputs:
    /// - App with selection on item `b` and loading flagged true.
    /// - Content response for outdated item `a`.
    ///
    /// Output:
    /// - `news_content_loading` remains true and displayed content stays `None`.
    ///
    /// Details:
    /// - Prevents stale responses from cancelling the fetch for the current item.
    fn handle_news_content_keeps_loading_for_mismatched_url() {
        let mut app = AppState {
            news_results: vec![
                make_news_item("a", "https://example.com/a"),
                make_news_item("b", "https://example.com/b"),
            ],
            news_selected: 1,
            news_content_loading: true,
            ..AppState::default()
        };

        handle_news_content(&mut app, "https://example.com/a", "old".to_string());

        assert!(!app.news_content_loading);
        assert!(app.news_content.is_none());
        assert!(app.news_content_cache.contains_key("https://example.com/a"));
    }

    #[test]
    /// What: Ensure news content responses for the selected item clear loading and set content.
    ///
    /// Inputs:
    /// - App with selection on item `a` and loading flagged true.
    /// - Content response for the same item.
    ///
    /// Output:
    /// - Loading flag clears and content is stored.
    ///
    /// Details:
    /// - Confirms the happy path still updates UI state correctly.
    fn handle_news_content_updates_current_selection() {
        let mut app = AppState {
            news_results: vec![make_news_item("a", "https://example.com/a")],
            news_content_loading: true,
            ..AppState::default()
        };

        handle_news_content(&mut app, "https://example.com/a", "payload".to_string());

        assert!(!app.news_content_loading);
        assert_eq!(app.news_content, Some("payload".to_string()));
        assert!(app.news_content_cache.contains_key("https://example.com/a"));
    }

    #[test]
    /// What: Verify degraded update-check payloads set authoritative flag and user toast.
    ///
    /// Inputs:
    /// - Default `AppState` and a synthetic [`UpdateCheckPayload`] with `authoritative` false.
    ///
    /// Output:
    /// - `updates_last_check_authoritative` is `Some(false)` and a toast is scheduled.
    ///
    /// Details:
    /// - Ensures silent failure modes surface guidance instead of looking like a clean zero-update state.
    fn handle_updates_list_degraded_surfaces_toast() {
        let mut app = AppState::default();
        let payload = UpdateCheckPayload {
            count: 0,
            package_names: Vec::new(),
            candidates: Vec::new(),
            authoritative: false,
            reason_codes: vec!["stale_db_fallback".to_string()],
            official_strategy: "stale_pacman_qu",
        };
        handle_updates_list(&mut app, payload, None);
        assert_eq!(app.updates_last_check_authoritative, Some(false));
        assert!(app.toast_message.is_some());
        assert!(app.toast_expires_at.is_some());
    }

    #[test]
    /// What: Verify authoritative update-check payloads do not set a degraded toast.
    ///
    /// Inputs:
    /// - Default `AppState` and a synthetic authoritative [`UpdateCheckPayload`].
    ///
    /// Output:
    /// - `updates_last_check_authoritative` is `Some(true)`; no toast from this handler.
    ///
    /// Details:
    /// - Guards against noisy toasts on the happy path.
    fn handle_updates_list_authoritative_skips_degraded_toast() {
        let mut app = AppState::default();
        let payload = UpdateCheckPayload {
            count: 2,
            package_names: vec!["a".to_string(), "b".to_string()],
            candidates: Vec::new(),
            authoritative: true,
            reason_codes: Vec::new(),
            official_strategy: "checkupdates_db",
        };
        handle_updates_list(&mut app, payload, None);
        assert_eq!(app.updates_last_check_authoritative, Some(true));
        assert!(app.toast_message.is_none());
    }

    #[test]
    /// What: Verify durable material-bound consent restores into the Pi workspace projection.
    fn pi_scan_restored_consent_updates_runtime_and_setup_projection() {
        let mut app = AppState::default();
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::RestoredConsent {
                consent: crate::state::pi_scan::PiScanConsentState {
                    background_observation: true,
                    paid_execution: true,
                },
                setup: crate::pi_scan_orchestrator::PiScanSetupConsentState {
                    configuration_binding: "binding".to_string(),
                    disclosure_confirmed: true,
                    fallback_confirmed: true,
                    background_paid_execution: true,
                    readiness_warning_confirmed: true,
                    confirmed_pi_version: "0.84.0".to_string(),
                    confirmed_pricing_binding: "pricing".to_string(),
                },
            },
        );

        assert!(app.pi_scan.runtime.consent.background_observation);
        assert!(app.pi_scan.runtime.consent.paid_execution);
        assert!(app.pi_scan.disclosure_confirmed);
        assert!(app.pi_scan.fallback_confirmed);
        assert!(app.pi_scan.background_paid_execution_confirmed);
        assert!(app.pi_scan.readiness_warning_confirmed);
        assert_eq!(app.pi_scan.verified_pi_version, "0.84.0");
        assert_eq!(app.pi_scan.verified_pricing_binding, "pricing");
        assert!(app.pi_scan.setup_facts_verified);
    }

    #[test]
    /// What: Verify exact setup facts become visible before material consent can be granted.
    fn pi_scan_setup_verification_projects_exact_pricing_facts() {
        let mut app = AppState::default();
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::SetupVerified(
                crate::pi_scan_orchestrator::SetupSnapshot {
                    pi_version: "0.84.0".to_string(),
                    available_models: vec![("provider".to_string(), "model".to_string())],
                    selected_provider: "provider".to_string(),
                    selected_model: "model".to_string(),
                    reservation: crate::state::pi_scan::PiScanReservation {
                        tokens: 10_000,
                        cost_microusd: 50,
                        per_scan_unlimited: false,
                    },
                    route_reservations: vec![(
                        "provider".to_string(),
                        "model".to_string(),
                        crate::state::pi_scan::PiScanReservation {
                            tokens: 10_000,
                            cost_microusd: 50,
                            per_scan_unlimited: false,
                        },
                    )],
                    pricing_binding: "pricing-binding".to_string(),
                    legacy_pricing_bindings: Vec::new(),
                    pricing_observed_at_unix_seconds: 1_000,
                    maximum_pricing_age_seconds: 900,
                    pricing_summary: vec![
                        "provider/model · Pi native model metadata · cost={input:1,output:2}"
                            .to_string(),
                    ],
                },
            ),
        );

        assert!(app.pi_scan.setup_facts_verified);
        assert_eq!(app.pi_scan.verified_pi_version, "0.84.0");
        assert_eq!(app.pi_scan.verified_provider, "provider");
        assert_eq!(app.pi_scan.verified_model, "model");
        assert_eq!(app.pi_scan.verified_available_models, ["provider/model"]);
        assert_eq!(app.pi_scan.verified_reservation.tokens, 10_000);
        assert_eq!(app.pi_scan.verified_reservation.cost_microusd, 50);
        assert_eq!(app.pi_scan.verified_pricing_binding, "pricing-binding");
        assert_eq!(app.pi_scan.verified_pricing_summary.len(), 1);
        assert!(matches!(
            app.pi_scan.readiness,
            crate::state::PiScanReadiness::Confirmed
        ));
    }

    #[test]
    /// What: Verify validated persisted Pi results reopen once after restart projection.
    fn pi_scan_restored_results_reopen_without_duplicates() {
        let mut app = AppState::default();
        let merged = crate::logic::pi_scan::result::MergedScanResult {
            identity: crate::logic::pi_scan::result::ExpectedIdentity {
                scan_id: "scan-restored".to_string(),
                package_base: "demo".to_string(),
                commit_oid: "a".repeat(40),
            },
            coverage: crate::logic::pi_scan::result::Coverage::Complete,
            limitations: Vec::new(),
            findings: Vec::new(),
        };
        let document =
            crate::logic::pi_scan::result_store::StoredScanResult::from_validated_with_staleness(
                "scan-restored",
                &merged,
                &crate::logic::pi_scan::result::ScanProvenance {
                    pi_version: "0.84.0".to_string(),
                    extension_sha256: "b".repeat(64),
                    prompt_version: "pacsea-scan-prompt-1".to_string(),
                    schema_version: "pacsea-scan-result-1".to_string(),
                    tool_contract_version: "pacsea-scan-tools-1".to_string(),
                    attempts: Vec::new(),
                },
                &[crate::logic::pi_scan::manifest::CanonicalManifest::new(
                    Vec::new(),
                )],
                1,
                false,
                &"c".repeat(40),
                true,
            )
            .expect("stored result");
        let progress =
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::RestoredResults {
                documents: vec![document.clone()],
            };
        apply_pi_scan_progress(&mut app, None, progress);
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::RestoredResults {
                documents: vec![document],
            },
        );

        assert_eq!(app.pi_scan.results.len(), 1);
        assert_eq!(app.pi_scan.results[0].observed_head_oid, "c".repeat(40));
        assert!(app.pi_scan.results[0].stale);
    }

    #[tokio::test]
    /// What: Ensure index-ready notification re-runs current query.
    ///
    /// Inputs:
    /// - `AppState` with `loading_index=true` and default query counters.
    /// - Runtime channels instance.
    ///
    /// Output:
    /// - `loading_index` is cleared.
    /// - `latest_query_id` advances, confirming a query dispatch was triggered.
    ///
    /// Details:
    /// - Prevents first-launch empty result list after async index refresh finishes.
    async fn handle_index_notification_retriggers_query() {
        let mut app = AppState {
            loading_index: true,
            ..AppState::default()
        };
        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");
        let latest_before = app.latest_query_id;

        let should_exit = handle_index_notification(&mut app, &channels);

        assert!(!should_exit);
        assert!(!app.loading_index);
        assert!(app.latest_query_id > latest_before);
    }

    #[test]
    /// What: Ensure successful AUR vote responses are surfaced as toasts.
    ///
    /// Inputs:
    /// - `AppState` default and a synthetic success vote response.
    ///
    /// Output:
    /// - Toast message and expiration are set.
    ///
    /// Details:
    /// - Confirms UI-safe success feedback path from runtime worker results.
    fn handle_aur_vote_response_success_sets_toast() {
        let mut app = app_with_locale("en-US");
        let response = crate::app::runtime::workers::aur_vote::AurVoteResponse {
            result: Ok(crate::sources::AurVoteOutcome {
                action: crate::sources::VoteAction::Vote,
                pkgbase: "pacsea-bin".to_string(),
                dry_run: false,
            }),
        };

        handle_aur_vote_response(&mut app, response);

        let toast = app
            .toast_message
            .as_ref()
            .expect("success vote should set a toast");
        assert!(toast.contains("Voted for"));
        assert!(app.toast_expires_at.is_some());
    }

    #[test]
    /// What: Ensure vote result toasts use the active Chinese locale.
    ///
    /// Inputs:
    /// - `AppState` with `zh-CN` loaded and a synthetic successful vote response.
    ///
    /// Output:
    /// - Toast message is the localized Chinese vote confirmation.
    ///
    /// Details:
    /// - Guards the localized outcome lookup in the runtime event loop.
    fn handle_aur_vote_response_uses_selected_locale() {
        let mut app = app_with_locale("zh-CN");
        let response = crate::app::runtime::workers::aur_vote::AurVoteResponse {
            result: Ok(crate::sources::AurVoteOutcome {
                action: crate::sources::VoteAction::Vote,
                pkgbase: "pacsea-bin".to_string(),
                dry_run: false,
            }),
        };

        handle_aur_vote_response(&mut app, response);

        assert_eq!(
            app.toast_message.as_deref(),
            Some("已为“pacsea-bin”投票"),
            "vote toast should be localized"
        );
    }

    #[test]
    /// What: Ensure dry-run vote responses do not persist local vote state.
    ///
    /// Inputs:
    /// - `AppState` default and a synthetic dry-run success vote response.
    ///
    /// Output:
    /// - Vote-state cache remains unchanged and dirty flag stays false.
    ///
    /// Details:
    /// - Dry-run must not mark package votes as changed because no remote mutation occurred.
    fn handle_aur_vote_response_dry_run_does_not_mark_cache_dirty() {
        let mut app = app_with_locale("en-US");
        let before_vote_state = app.aur_vote_state_by_pkgbase.clone();
        let before_dirty = app.aur_vote_state_dirty;
        let response = crate::app::runtime::workers::aur_vote::AurVoteResponse {
            result: Ok(crate::sources::AurVoteOutcome {
                action: crate::sources::VoteAction::Vote,
                pkgbase: "pacsea-bin".to_string(),
                dry_run: true,
            }),
        };

        handle_aur_vote_response(&mut app, response);

        assert_eq!(app.aur_vote_state_by_pkgbase, before_vote_state);
        assert_eq!(app.aur_vote_state_dirty, before_dirty);
        let toast = app
            .toast_message
            .as_ref()
            .expect("dry-run vote should set a toast");
        assert!(toast.contains("[dry-run]"));
        assert!(app.toast_expires_at.is_some());
    }

    #[test]
    /// What: Ensure failed AUR vote responses are surfaced as actionable alerts.
    ///
    /// Inputs:
    /// - `AppState` default and synthetic auth failure response.
    ///
    /// Output:
    /// - Modal transitions to `Modal::Alert` with actionable guidance.
    ///
    /// Details:
    /// - Verifies runtime failure mapping reaches user-visible guidance text.
    fn handle_aur_vote_response_auth_failure_sets_alert() {
        let mut app = app_with_locale("en-US");
        let response = crate::app::runtime::workers::aur_vote::AurVoteResponse {
            result: Err(crate::sources::AurVoteError::AuthFailed(
                "Permission denied".to_string(),
            )),
        };

        handle_aur_vote_response(&mut app, response);

        match app.modal {
            crate::state::Modal::Alert { message } => {
                assert!(message.contains("AUR vote failed"));
                assert!(message.contains("Upload your SSH public key"));
            }
            other => panic!("expected alert modal, got {other:?}"),
        }
    }

    #[test]
    /// What: Ensure `AlreadyVoted` syncs local vote cache without blocking alert.
    ///
    /// Inputs:
    /// - `AppState` default and synthetic `AlreadyVoted` response for one pkgbase.
    ///
    /// Output:
    /// - Vote-state cache is set to `Voted`, persistence dirty flag is set, and toast is shown.
    ///
    /// Details:
    /// - Keeps local state aligned with AUR when duplicate vote attempts occur.
    fn handle_aur_vote_response_already_voted_syncs_cache() {
        let mut app = app_with_locale("en-US");
        let response = crate::app::runtime::workers::aur_vote::AurVoteResponse {
            result: Err(crate::sources::AurVoteError::AlreadyVoted(
                "pacsea-bin".to_string(),
            )),
        };

        handle_aur_vote_response(&mut app, response);

        assert!(matches!(
            app.aur_vote_state_by_pkgbase.get("pacsea-bin"),
            Some(crate::state::app_state::AurVoteStateUi::Voted)
        ));
        assert!(app.aur_vote_state_dirty);
        assert!(matches!(app.modal, crate::state::Modal::None));
        assert!(
            app.toast_message
                .as_ref()
                .is_some_and(|msg| msg.contains("Already voted"))
        );
    }

    #[test]
    /// What: Ensure `NotVoted` syncs local vote cache without blocking alert.
    ///
    /// Inputs:
    /// - `AppState` default and synthetic `NotVoted` response for one pkgbase.
    ///
    /// Output:
    /// - Vote-state cache is set to `NotVoted`, persistence dirty flag is set, and toast is shown.
    ///
    /// Details:
    /// - Keeps local state aligned with AUR when duplicate unvote attempts occur.
    fn handle_aur_vote_response_not_voted_syncs_cache() {
        let mut app = app_with_locale("en-US");
        let response = crate::app::runtime::workers::aur_vote::AurVoteResponse {
            result: Err(crate::sources::AurVoteError::NotVoted(
                "pacsea-bin".to_string(),
            )),
        };

        handle_aur_vote_response(&mut app, response);

        assert!(matches!(
            app.aur_vote_state_by_pkgbase.get("pacsea-bin"),
            Some(crate::state::app_state::AurVoteStateUi::NotVoted)
        ));
        assert!(app.aur_vote_state_dirty);
        assert!(matches!(app.modal, crate::state::Modal::None));
        assert!(
            app.toast_message
                .as_ref()
                .is_some_and(|msg| msg.contains("No vote exists"))
        );
    }

    #[test]
    /// What: Ensure vote-state worker responses update the app vote-state cache.
    ///
    /// Inputs:
    /// - `AppState` default and a synthetic `Voted` vote-state response.
    ///
    /// Output:
    /// - Vote-state cache stores `AurVoteStateUi::Voted` for pkgbase.
    ///
    /// Details:
    /// - Verifies event-loop mapping for live check responses.
    fn handle_aur_vote_state_response_updates_cache() {
        let mut app = AppState::default();
        let response = crate::app::runtime::workers::aur_vote::AurVoteStateResponse {
            pkgbase: "pacsea-bin".to_string(),
            result: Ok(crate::sources::AurPackageVoteState::Voted),
        };

        handle_aur_vote_state_response(&mut app, response);

        assert!(matches!(
            app.aur_vote_state_by_pkgbase.get("pacsea-bin"),
            Some(crate::state::app_state::AurVoteStateUi::Voted)
        ));
    }

    #[test]
    /// What: Ensure unsupported vote-state command errors degrade to `Unknown`.
    ///
    /// Inputs:
    /// - `AppState` default and synthetic unsupported-command vote-state response.
    ///
    /// Output:
    /// - Vote-state cache stores `AurVoteStateUi::Unknown` for pkgbase.
    ///
    /// Details:
    /// - Prevents noisy inline error rendering when upstream SSH endpoint
    ///   does not expose `list-votes`.
    fn handle_aur_vote_state_response_unsupported_maps_to_unknown() {
        let mut app = AppState::default();
        let pkgbase = "pkg-unsupported-unknown-test";
        let response = crate::app::runtime::workers::aur_vote::AurVoteStateResponse {
            pkgbase: pkgbase.to_string(),
            result: Err(crate::sources::AurVoteError::Unexpected(
                "AUR SSH server does not support vote-state lookup.".to_string(),
            )),
        };

        handle_aur_vote_state_response(&mut app, response);

        assert!(matches!(
            app.aur_vote_state_by_pkgbase.get(pkgbase),
            Some(crate::state::app_state::AurVoteStateUi::Unknown)
        ));
        assert!(!app.aur_vote_state_lookup_supported);
    }

    #[test]
    /// What: Ensure unsupported live lookup does not override stable persisted vote-state.
    ///
    /// Inputs:
    /// - Existing `Voted` cache entry and unsupported-command vote-state response.
    ///
    /// Output:
    /// - Cache remains `Voted` and live lookup is disabled for the runtime session.
    ///
    /// Details:
    /// - Prevents "Loading..." followed by losing the visible vote-state when `list-votes`
    ///   is unavailable upstream.
    fn handle_aur_vote_state_response_unsupported_keeps_stable_cache() {
        let mut app = AppState::default();
        app.aur_vote_state_by_pkgbase.insert(
            "pacsea-bin".to_string(),
            crate::state::app_state::AurVoteStateUi::Voted,
        );
        let response = crate::app::runtime::workers::aur_vote::AurVoteStateResponse {
            pkgbase: "pacsea-bin".to_string(),
            result: Err(crate::sources::AurVoteError::Unexpected(
                "AUR SSH server does not support vote-state lookup.".to_string(),
            )),
        };

        handle_aur_vote_state_response(&mut app, response);

        assert!(matches!(
            app.aur_vote_state_by_pkgbase.get("pacsea-bin"),
            Some(crate::state::app_state::AurVoteStateUi::Voted)
        ));
        assert!(!app.aur_vote_state_lookup_supported);
    }

    #[tokio::test]
    /// Correlation-owned phase projection ignores stale updates and clears on completion.
    async fn pi_scan_phase_projection_is_correlation_safe_and_terminally_cleared() {
        let mut app = AppState::default();
        let request = crate::state::pi_scan::PiScanJobRequest {
            request_id: 17,
            key: crate::state::pi_scan::PiScanQueueKey {
                package_base: crate::logic::pi_scan::identity::PackageBase::new("pacsea-bin")
                    .expect("package base should validate"),
                commit_oid: crate::logic::pi_scan::identity::CommitOid::new(
                    "0123456789abcdef0123456789abcdef01234567",
                )
                .expect("commit should validate"),
            },
            priority: crate::state::pi_scan::PiScanPriority::Foreground,
            reservation: crate::state::pi_scan::PiScanReservation {
                tokens: 500_000,
                cost_microusd: 600_000,
                per_scan_unlimited: false,
            },
            manual_budget_override_confirmed: false,
        };
        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::Started(
                crate::state::pi_scan::PiScanActiveItem {
                    correlation_id: 41,
                    request: request.clone(),
                    started_at_unix: 100,
                    cancellation_suppressed: false,
                },
            ),
        );
        assert_eq!(
            app.pi_scan.active_progress,
            Some(crate::state::PiScanExecutionProgress {
                correlation_id: 41,
                phase: crate::state::PiScanExecutionPhase::Preparing,
            })
        );

        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::PhaseChanged(
                crate::state::PiScanExecutionProgress {
                    correlation_id: 40,
                    phase: crate::state::PiScanExecutionPhase::RunningModel,
                },
            ),
        );
        assert_eq!(
            app.pi_scan.active_progress.map(|progress| progress.phase),
            Some(crate::state::PiScanExecutionPhase::Preparing)
        );

        apply_pi_scan_progress(
            &mut app,
            None,
            crate::app::runtime::workers::pi_scan::PiScanProgressMessage::PhaseChanged(
                crate::state::PiScanExecutionProgress {
                    correlation_id: 41,
                    phase: crate::state::PiScanExecutionPhase::RunningModel,
                },
            ),
        );
        assert_eq!(
            app.pi_scan.active_progress.map(|progress| progress.phase),
            Some(crate::state::PiScanExecutionPhase::RunningModel)
        );

        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");
        apply_pi_scan_result(
            &mut app,
            &channels,
            crate::app::runtime::workers::pi_scan::PiScanResultMessage::Completed(
                crate::state::pi_scan::PiScanTerminalRecord {
                    request,
                    correlation_id: 41,
                    status: crate::state::pi_scan::PiScanTerminalStatus::Completed,
                    finished_at_unix: 120,
                },
            ),
        );
        assert!(app.pi_scan.active_progress.is_none());
        assert!(app.pi_scan.runtime.active.is_none());
    }

    /// A failed Setup probe send clears the pending consent marker and exposes its send failure.
    #[tokio::test]
    async fn failed_setup_probe_dispatch_clears_pending_consent() {
        let mut app = AppState {
            app_mode: crate::state::types::AppMode::PiScan,
            ..AppState::default()
        };
        app.pi_scan.pending_setup_consent = Some(5);
        app.pi_scan.pending_action = Some(crate::state::PiScanUiAction::ProbeSetup);
        let mut channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        channels.pi_scan_request_tx = tx;
        dispatch_pi_scan_ui_action(&mut app, &channels);
        assert!(app.pi_scan.pending_setup_consent.is_none());
        let notice = app
            .pi_scan
            .notices
            .foreground
            .as_ref()
            .expect("send failure notice");
        assert_eq!(
            notice.severity,
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Error
        );
        assert!(!notice.text.contains("press Space again"));
    }

    /// A runtime rejection clears a pending Setup consent without masking the actual reason.
    #[tokio::test]
    async fn rejected_setup_probe_clears_pending_consent() {
        let mut app = AppState {
            app_mode: crate::state::types::AppMode::PiScan,
            ..AppState::default()
        };
        app.pi_scan.pending_setup_consent = Some(5);
        let channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
        apply_pi_scan_result(
            &mut app,
            &channels,
            crate::app::runtime::workers::pi_scan::PiScanResultMessage::Rejected {
                reason: "dry-run setup is inert".to_string(),
            },
        );
        assert!(app.pi_scan.pending_setup_consent.is_none());
        let notice = app
            .pi_scan
            .notices
            .foreground
            .as_ref()
            .expect("rejection notice");
        assert_eq!(
            notice.severity,
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Error
        );
        assert!(notice.text.contains("dry-run setup is inert"));
    }

    /// Retry dispatch never queues successful selected targets, even if selection changes after the key press.
    #[tokio::test]
    async fn retry_dispatch_uses_only_selected_retryable_targets() {
        let mut app = AppState {
            app_mode: crate::state::types::AppMode::PiScan,
            ..AppState::default()
        };
        for (name, status, selected) in [
            ("failed", crate::state::PiScanTargetStatus::Failed, false),
            (
                "succeeded",
                crate::state::PiScanTargetStatus::Completed,
                true,
            ),
        ] {
            app.pi_scan.targets.push(crate::state::PiScanTarget {
                package_name: name.to_string(),
                package_base: name.to_string(),
                commit_oid: None,
                newer_version_of: None,
                selected,
                status,
            });
        }
        let mut channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = tx;
        channels.pi_scan_runtime_enabled = true;
        app.pi_scan.pending_action = Some(crate::state::PiScanUiAction::Retry);
        dispatch_pi_scan_ui_action(&mut app, &channels);
        assert!(rx.try_recv().is_err());
        assert!(app.pi_scan.pending_queue_intent.is_none());
        app.pi_scan.targets[0].selected = true;
        app.pi_scan.targets[1].selected = false;
        app.pi_scan.pending_action = Some(crate::state::PiScanUiAction::Retry);
        dispatch_pi_scan_ui_action(&mut app, &channels);
        let request = rx.try_recv();
        assert!(
            matches!(request, Ok(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::ManualObservation { ref package_names }) if package_names.len() == 1 && package_names[0] == "failed"),
            "{request:?} {:?} {:?}",
            app.pi_scan.notices.foreground,
            app.pi_scan.pending_queue_intent
        );
    }

    /// Mixed selected results retry only failed packages, never the successful ones.
    #[tokio::test]
    async fn mixed_selection_retry_dispatches_only_failed_target() {
        let mut app = AppState {
            app_mode: crate::state::types::AppMode::PiScan,
            ..AppState::default()
        };
        for (name, status) in [
            ("failed", crate::state::PiScanTargetStatus::Failed),
            ("succeeded", crate::state::PiScanTargetStatus::Completed),
        ] {
            app.pi_scan.targets.push(crate::state::PiScanTarget {
                package_name: name.to_string(),
                package_base: name.to_string(),
                commit_oid: None,
                newer_version_of: None,
                selected: true,
                status,
            });
        }
        let mut channels = Channels::new(std::path::PathBuf::from("/tmp")).expect("channels");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = tx;
        channels.pi_scan_runtime_enabled = true;
        app.pi_scan.pending_action = Some(crate::state::PiScanUiAction::Retry);
        dispatch_pi_scan_ui_action(&mut app, &channels);
        let request = rx.try_recv();
        assert!(
            matches!(request, Ok(crate::app::runtime::workers::pi_scan::PiScanRequestMessage::ManualObservation { ref package_names })
            if package_names.len() == 1 && package_names[0] == "failed"),
            "{request:?}"
        );
        assert!(app.pi_scan.targets[1].selected);
    }

    /// Active Pi work prepares the final closing overlay before cleanup begins.
    #[test]
    fn active_pi_scan_prepares_exit_popup() {
        let mut app = AppState::default();
        app.pi_scan.runtime.active = Some(crate::state::pi_scan::PiScanActiveItem {
            correlation_id: 88,
            request: pi_scan_request("closing-demo", 'c'),
            started_at_unix: 1,
            cancellation_suppressed: false,
        });

        assert!(super::prepare_pi_scan_exit_popup(&mut app));
        assert!(matches!(app.modal, crate::state::Modal::ClosingPiScan));
    }

    /// Idle exit leaves the current modal untouched and needs no final redraw.
    #[test]
    fn idle_exit_does_not_prepare_pi_scan_popup() {
        let mut app = AppState {
            modal: crate::state::Modal::Help,
            ..AppState::default()
        };

        assert!(!super::prepare_pi_scan_exit_popup(&mut app));
        assert!(matches!(app.modal, crate::state::Modal::Help));
    }

    /// What: Route Progress-page pause and cancel keys through the live event-loop dispatch path.
    ///
    /// Inputs:
    /// - Plain `p` and `x` key events with one correlated active scan.
    ///
    /// Output:
    /// - Pause reaches the request channel and cancel reaches the exact cancellation channel.
    ///
    /// Details:
    /// - This covers the boundary between terminal input, Pi Scan key handling, and central
    ///   dispatch. Testing only `events::pi_scan::handle_key` would miss a dropped pending action.
    #[tokio::test]
    async fn pi_scan_progress_controls_reach_runtime_channels() {
        let mut app = AppState {
            app_mode: crate::state::types::AppMode::PiScan,
            ..AppState::default()
        };
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        app.pi_scan.set_view(crate::state::PiScanView::Progress);
        app.pi_scan.runtime.active = Some(crate::state::pi_scan::PiScanActiveItem {
            correlation_id: 77,
            request: pi_scan_request("controls-demo", 'a'),
            started_at_unix: 1,
            cancellation_suppressed: false,
        });
        let mut channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");
        let (request_tx, _request_rx) = tokio::sync::mpsc::unbounded_channel();
        let (user_pause_tx, mut user_pause_rx) = tokio::sync::mpsc::unbounded_channel();
        let (cancel_tx, mut cancel_rx) = tokio::sync::mpsc::unbounded_channel();
        channels.pi_scan_request_tx = request_tx;
        channels.pi_scan_user_pause_tx = user_pause_tx;
        channels.pi_scan_cancel_tx = cancel_tx;

        channels
            .event_tx
            .send(crossterm::event::Event::Key(
                crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Char('p'),
                    crossterm::event::KeyModifiers::NONE,
                ),
            ))
            .expect("pause event");
        assert!(!process_channel_messages(&mut app, &mut channels).await);
        assert_eq!(
            user_pause_rx.try_recv().expect("pause request"),
            crate::app::runtime::workers::pi_scan::PiScanUserPauseMessage { paused: true }
        );
        assert_eq!(
            app.pi_scan
                .notices
                .foreground
                .as_ref()
                .expect("pause feedback")
                .text,
            "Pause queued until the active scan finishes."
        );

        channels
            .event_tx
            .send(crossterm::event::Event::Key(
                crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Char('x'),
                    crossterm::event::KeyModifiers::NONE,
                ),
            ))
            .expect("first cancel event");
        assert!(!process_channel_messages(&mut app, &mut channels).await);
        assert!(cancel_rx.try_recv().is_err());
        channels
            .event_tx
            .send(crossterm::event::Event::Key(
                crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Char('x'),
                    crossterm::event::KeyModifiers::NONE,
                ),
            ))
            .expect("cancel event");
        assert!(!process_channel_messages(&mut app, &mut channels).await);
        assert_eq!(
            cancel_rx.try_recv().expect("cancel request").correlation_id,
            77
        );
        assert_eq!(
            app.pi_scan
                .notices
                .foreground
                .as_ref()
                .expect("cancel feedback")
                .text,
            "Cancelling active scan…"
        );
    }

    #[test]
    /// What: Verify streamed executor lines keep only the newest bounded window.
    ///
    /// Inputs:
    /// - A `PreflightExec` modal fed one more `Line` output than the retention limit.
    ///
    /// Output:
    /// - The log holds exactly 1000 lines, oldest line dropped, newest line last.
    ///
    /// Details:
    /// - Pins the `drain`-based trim that replaced `remove(0)` to silence a `CodeQL` false positive.
    fn executor_lines_keep_newest_bounded_window() {
        let mut app = AppState {
            modal: crate::state::Modal::PreflightExec {
                items: Vec::new(),
                action: crate::state::PreflightAction::Install,
                tab: crate::state::PreflightTab::Summary,
                verbose: false,
                log_lines: Vec::new(),
                abortable: true,
                header_chips: crate::state::modal::PreflightHeaderChips::default(),
                success: None,
            },
            ..AppState::default()
        };

        for index in 0..=super::PREFLIGHT_EXEC_LOG_LINE_LIMIT {
            handle_executor_output(
                &mut app,
                crate::install::ExecutorOutput::Line(format!("line {index}")),
            );
        }

        let crate::state::Modal::PreflightExec { log_lines, .. } = &app.modal else {
            panic!("PreflightExec modal should stay active while lines stream");
        };
        assert_eq!(log_lines.len(), super::PREFLIGHT_EXEC_LOG_LINE_LIMIT);
        assert_eq!(log_lines.first().map(String::as_str), Some("line 1"));
        assert_eq!(log_lines.last().map(String::as_str), Some("line 1000"));
    }

    /// What: Executor completion clears the running flag even with the modal hidden.
    ///
    /// Inputs:
    /// - `executor_running = true`, no modal; `Finished` and `Error` outputs.
    ///
    /// Output:
    /// - The flag and any pending exit confirmation are cleared.
    ///
    /// Details:
    /// - Otherwise quitting would keep asking for confirmation after the operation ended (A.7).
    #[test]
    fn executor_completion_clears_running_flag_without_modal() {
        for output in [
            crate::install::ExecutorOutput::Finished {
                success: true,
                exit_code: Some(0),
                failed_command: None,
            },
            crate::install::ExecutorOutput::Error("boom".into()),
        ] {
            let mut app = AppState {
                executor_running: true,
                exit_confirm_deadline: Some(std::time::Instant::now()),
                ..AppState::default()
            };
            handle_executor_output(&mut app, output);
            assert!(!app.executor_running);
            assert!(app.exit_confirm_deadline.is_none());
        }
    }

    /// What: Build a running install `PreflightExec` modal for one official package.
    ///
    /// Inputs:
    /// - `log_lines`: pacman output already shown in the modal.
    ///
    /// Output:
    /// - `AppState` with en-US texts, the modal, the running flag and the `-Sy` retry
    ///   eligibility set.
    ///
    /// Details:
    /// - Mirrors the state after `send_pending_executor_request` sent a plain `-S` install.
    fn failing_install_app(log_lines: Vec<String>) -> AppState {
        let item = crate::state::PackageItem {
            name: "bat".into(),
            version: "0.26.1-3".into(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        let translations = crate::i18n::load_locale_file("en-US", &dir).expect("en-US loads");
        AppState {
            translations: translations.clone(),
            translations_fallback: translations,
            modal: crate::state::Modal::PreflightExec {
                items: vec![item],
                action: crate::state::PreflightAction::Install,
                tab: crate::state::PreflightTab::Summary,
                verbose: false,
                log_lines,
                abortable: false,
                header_chips: crate::state::modal::PreflightHeaderChips::default(),
                success: None,
            },
            executor_running: true,
            executor_install_sync_retry_eligible: true,
            ..AppState::default()
        }
    }

    /// What: A plain `-S` install that failed on a stale database offers the `-Sy` retry (A.6).
    ///
    /// Inputs:
    /// - Failing install whose output has a 404 download error; the same with a conflict
    ///   error; the 404 case with retry eligibility off.
    ///
    /// Output:
    /// - Only the first opens `ConfirmSyncRetry` carrying the package and the pacman error line.
    ///
    /// Details:
    /// - Eligibility is cleared after every completion so a later failure cannot reuse it.
    #[test]
    fn stale_db_install_failure_offers_sync_retry() {
        let failed = || crate::install::ExecutorOutput::Finished {
            success: false,
            exit_code: Some(1),
            failed_command: None,
        };
        let error_404 = "error: failed retrieving file 'bat-0.26.1-3-x86_64.pkg.tar.zst' from \
                         mirror : The requested URL returned error: 404";

        let mut app = failing_install_app(vec![error_404.to_string()]);
        handle_executor_output(&mut app, failed());
        let crate::state::Modal::ConfirmSyncRetry { items, message, .. } = &app.modal else {
            panic!(
                "expected ConfirmSyncRetry, got {:?}",
                std::mem::discriminant(&app.modal)
            );
        };
        assert_eq!(items.first().map(|item| item.name.as_str()), Some("bat"));
        assert!(message.contains(error_404), "{message}");
        assert!(!app.executor_install_sync_retry_eligible);

        let mut conflict = failing_install_app(vec![
            "error: unresolvable package conflicts detected".to_string(),
        ]);
        handle_executor_output(&mut conflict, failed());
        assert!(matches!(
            conflict.modal,
            crate::state::Modal::PreflightExec { .. }
        ));
        assert!(!conflict.executor_install_sync_retry_eligible);

        let mut ineligible = failing_install_app(vec![error_404.to_string()]);
        ineligible.executor_install_sync_retry_eligible = false;
        handle_executor_output(&mut ineligible, failed());
        assert!(matches!(
            ineligible.modal,
            crate::state::Modal::PreflightExec { .. }
        ));
    }

    /// What: Deliver one key press through the real event dispatcher.
    ///
    /// Inputs:
    /// - `app`: State to mutate.
    /// - `code`, `mods`: The key and its modifiers.
    ///
    /// Output:
    /// - None; `app` changes as the handlers decide.
    ///
    /// Details:
    /// - Uses throwaway channels; B.4 tests only inspect modal state.
    fn press_key(
        app: &mut AppState,
        code: crossterm::event::KeyCode,
        mods: crossterm::event::KeyModifiers,
    ) {
        let (query_tx, _query_rx) = tokio::sync::mpsc::unbounded_channel();
        let (details_tx, _details_rx) = tokio::sync::mpsc::unbounded_channel();
        let (preview_tx, _preview_rx) = tokio::sync::mpsc::unbounded_channel();
        let (add_tx, _add_rx) = tokio::sync::mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = tokio::sync::mpsc::unbounded_channel();
        let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
        let (pkgb_check_tx, _pkgb_check_rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = crate::events::handle_event(
            &crossterm::event::Event::Key(crossterm::event::KeyEvent::new(code, mods)),
            app,
            &query_tx,
            &details_tx,
            &preview_tx,
            &add_tx,
            &pkgb_tx,
            &comments_tx,
            &pkgb_check_tx,
        );
    }

    /// What: Output keeps buffering while the progress window is hidden, and Ctrl+O reopens it.
    ///
    /// Inputs:
    /// - Running install modal; Esc; more lines than the log cap plus `Finished`; Ctrl+O; Esc.
    ///
    /// Output:
    /// - After Ctrl+O the modal shows the bounded log ending with the completion line and the
    ///   success flag; Esc on the finished window dismisses it for good.
    ///
    /// Details:
    /// - B.4: hiding used to discard all later output, and nothing reopened the window.
    #[test]
    fn hidden_progress_window_keeps_output_and_reopens() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut app = failing_install_app(vec!["before hide".to_string()]);
        app.executor_install_sync_retry_eligible = false;
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(matches!(app.modal, crate::state::Modal::None));

        for index in 0..=super::PREFLIGHT_EXEC_LOG_LINE_LIMIT {
            handle_executor_output(
                &mut app,
                crate::install::ExecutorOutput::Line(format!("hidden line {index}")),
            );
        }
        handle_executor_output(
            &mut app,
            crate::install::ExecutorOutput::Finished {
                success: true,
                exit_code: Some(0),
                failed_command: None,
            },
        );
        assert!(matches!(app.modal, crate::state::Modal::None));

        press_key(&mut app, KeyCode::Char('o'), KeyModifiers::CONTROL);
        let crate::state::Modal::PreflightExec {
            log_lines, success, ..
        } = &app.modal
        else {
            panic!(
                "Ctrl+O should reopen the progress window, got {:?}",
                std::mem::discriminant(&app.modal)
            );
        };
        assert_eq!(*success, Some(true));
        assert!(log_lines.len() <= super::PREFLIGHT_EXEC_LOG_LINE_LIMIT + 2);
        assert!(log_lines.iter().any(|line| line == "hidden line 1000"));
        assert_eq!(
            log_lines.last().map(String::as_str),
            Some("Installation successfully completed!")
        );

        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        press_key(&mut app, KeyCode::Char('o'), KeyModifiers::CONTROL);
        assert!(
            !matches!(app.modal, crate::state::Modal::PreflightExec { .. }),
            "a dismissed result must not reopen"
        );
    }

    /// What: A stale-database failure that completes while the window is hidden still offers `-Sy`.
    ///
    /// Inputs:
    /// - Retry-eligible running install; Esc; 404 download error line; failed `Finished`.
    ///
    /// Output:
    /// - `ConfirmSyncRetry` opens, as it does when the window stays visible (A.6).
    ///
    /// Details:
    /// - B.4: the hidden window used to drop the output, so the retry check never saw the error.
    #[test]
    fn stale_db_failure_while_hidden_offers_sync_retry() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut app = failing_install_app(Vec::new());
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        handle_executor_output(
            &mut app,
            crate::install::ExecutorOutput::Line(
                "error: failed retrieving file 'bat-0.26.1-3-x86_64.pkg.tar.zst' from mirror : \
                 The requested URL returned error: 404"
                    .to_string(),
            ),
        );
        handle_executor_output(
            &mut app,
            crate::install::ExecutorOutput::Finished {
                success: false,
                exit_code: Some(1),
                failed_command: None,
            },
        );
        assert!(
            matches!(app.modal, crate::state::Modal::ConfirmSyncRetry { .. }),
            "expected ConfirmSyncRetry, got {:?}",
            std::mem::discriminant(&app.modal)
        );
    }

    /// What: A follow-up dialog that opens while the user is in another modal waits behind it.
    ///
    /// Inputs:
    /// - Retry-eligible install hidden with Esc; Help opened; stale-db failure completes.
    ///
    /// Output:
    /// - Help stays open; after closing it, Ctrl+O shows `ConfirmSyncRetry`.
    ///
    /// Details:
    /// - B.4: completion must not replace a modal the user is working in.
    #[test]
    fn retry_dialog_waits_behind_other_modal_until_reopened() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut app = failing_install_app(vec![
            "error: failed retrieving file 'bat-0.26.1-3-x86_64.pkg.tar.zst' from mirror : \
             The requested URL returned error: 404"
                .to_string(),
        ]);
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        app.modal = crate::state::Modal::Help;
        handle_executor_output(
            &mut app,
            crate::install::ExecutorOutput::Finished {
                success: false,
                exit_code: Some(1),
                failed_command: None,
            },
        );
        assert!(matches!(app.modal, crate::state::Modal::Help));
        assert!(matches!(
            app.hidden_operation_modal,
            Some(crate::state::Modal::ConfirmSyncRetry { .. })
        ));

        app.modal = crate::state::Modal::None;
        press_key(&mut app, KeyCode::Char('o'), KeyModifiers::CONTROL);
        assert!(matches!(
            app.modal,
            crate::state::Modal::ConfirmSyncRetry { .. }
        ));
        assert!(app.hidden_operation_modal.is_none());
    }

    /// What: The executor's exit result is recorded for the hidden-window indicator.
    ///
    /// Inputs:
    /// - Hidden running install finishing with exit 1; then one finishing with exit 0; then
    ///   an executor `Error`.
    ///
    /// Output:
    /// - `last_operation_success` is `Some(false)`, `Some(true)`, then `Some(false)`.
    ///
    /// Details:
    /// - B.4 follow-up: the top bar must tell success from failure using the real result.
    #[test]
    fn hidden_operation_records_exit_result() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let cases = [
            (
                crate::install::ExecutorOutput::Finished {
                    success: false,
                    exit_code: Some(1),
                    failed_command: None,
                },
                Some(false),
            ),
            (
                crate::install::ExecutorOutput::Finished {
                    success: true,
                    exit_code: Some(0),
                    failed_command: None,
                },
                Some(true),
            ),
            (
                crate::install::ExecutorOutput::Error("spawn failed".into()),
                Some(false),
            ),
        ];
        for (output, expected) in cases {
            let mut app = failing_install_app(Vec::new());
            app.executor_install_sync_retry_eligible = false;
            press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
            handle_executor_output(&mut app, output);
            assert_eq!(app.last_operation_success, expected);
            assert!(app.hidden_operation_modal.is_some());
        }
    }

    /// What: A repository apply hidden while running keeps its follow-up steps for completion.
    ///
    /// Inputs:
    /// - Running repository-apply window (no items) with a pending overlap check and a pending
    ///   "reopen Repositories" step; Esc; an Alert opened and closed; successful `Finished`;
    ///   Ctrl+O; Esc on the finished window.
    ///
    /// Output:
    /// - Both steps survive hiding and the unrelated Alert; Ctrl+O shows the finished window and
    ///   Esc there reopens the Repositories modal, as it does when the window stayed visible.
    ///
    /// Details:
    /// - B.4 follow-up: hiding used to clear both steps, so they never ran after a hidden apply.
    #[test]
    fn hidden_repo_apply_keeps_follow_up_steps_until_finished_window_closes() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut app = failing_install_app(vec![":: Synchronizing package databases…".into()]);
        app.executor_install_sync_retry_eligible = false;
        if let crate::state::Modal::PreflightExec { items, .. } = &mut app.modal {
            items.clear();
        }
        app.pending_repo_apply_overlap_check = Some(crate::state::modal::RepoOverlapApplyPending {
            repo_section: "chaotic-aur".into(),
            pre_apply_foreign_snapshot: None,
        });
        app.pending_repositories_modal_resume =
            Some(crate::state::modal::RepositoriesModalResume {
                section_name: "chaotic-aur".into(),
                scroll: 0,
            });

        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(matches!(app.modal, crate::state::Modal::None));
        assert!(app.pending_repo_apply_overlap_check.is_some());
        assert!(app.pending_repositories_modal_resume.is_some());

        app.modal = crate::state::Modal::Alert {
            message: "unrelated".into(),
        };
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(
            matches!(app.modal, crate::state::Modal::None),
            "closing an unrelated alert must not reopen Repositories mid-operation"
        );
        assert!(app.pending_repositories_modal_resume.is_some());

        handle_executor_output(
            &mut app,
            crate::install::ExecutorOutput::Finished {
                success: true,
                exit_code: Some(0),
                failed_command: None,
            },
        );
        assert!(matches!(app.modal, crate::state::Modal::None));
        assert!(
            app.hidden_operation_repo_follow_ups
                .as_ref()
                .is_some_and(
                    |parked| parked.overlap_check.is_some() && parked.repositories_resume.is_some()
                )
        );

        press_key(&mut app, KeyCode::Char('o'), KeyModifiers::CONTROL);
        assert!(matches!(
            app.modal,
            crate::state::Modal::PreflightExec {
                success: Some(true),
                ..
            }
        ));
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(
            matches!(app.modal, crate::state::Modal::Repositories { .. }),
            "expected Repositories, got {:?}",
            std::mem::discriminant(&app.modal)
        );
        assert!(app.pending_repositories_modal_resume.is_none());
    }

    /// What: A new operation that replaces a hidden repository apply does not inherit its
    /// follow-up steps.
    ///
    /// Inputs:
    /// - Running repository-apply window (A) with a pending overlap check and a pending
    ///   "reopen Repositories" step; Esc hides it; it finishes successfully while hidden.
    /// - A new install window (B) is shown and its request is sent; B finishes; Esc.
    ///
    /// Output:
    /// - Sending B drops A's hidden window together with A's overlap check and reopen step;
    ///   closing B's finished window leaves no modal instead of reopening Repositories.
    ///
    /// Details:
    /// - B.4 follow-up: replacing the hidden window used to leave A's steps behind, so B's
    ///   window ran them as if they were its own.
    #[test]
    fn new_operation_does_not_inherit_replaced_hidden_repo_apply_follow_ups() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let finished_ok = || crate::install::ExecutorOutput::Finished {
            success: true,
            exit_code: Some(0),
            failed_command: None,
        };
        let mut app = failing_install_app(Vec::new());
        app.executor_install_sync_retry_eligible = false;
        let crate::state::Modal::PreflightExec { items, .. } = &mut app.modal else {
            panic!("failing_install_app should show a PreflightExec window");
        };
        let install_items = std::mem::take(items);
        app.pending_repo_apply_overlap_check = Some(crate::state::modal::RepoOverlapApplyPending {
            repo_section: "chaotic-aur".into(),
            pre_apply_foreign_snapshot: None,
        });
        app.pending_repositories_modal_resume =
            Some(crate::state::modal::RepositoriesModalResume {
                section_name: "chaotic-aur".into(),
                scroll: 0,
            });
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        handle_executor_output(&mut app, finished_ok());
        assert!(app.hidden_operation_modal.is_some());

        app.modal = crate::state::Modal::PreflightExec {
            items: install_items,
            action: crate::state::PreflightAction::Install,
            tab: crate::state::PreflightTab::Summary,
            verbose: false,
            log_lines: Vec::new(),
            abortable: false,
            header_chips: crate::state::modal::PreflightHeaderChips::default(),
            success: None,
        };
        app.pending_executor_request = Some(crate::install::ExecutorRequest::CustomCommand {
            command: "true".to_string(),
            password: None,
            dry_run: true,
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        super::super::tick_handler::send_pending_executor_request(&mut app, &tx);
        assert!(rx.try_recv().is_ok(), "operation B was not sent");
        assert!(app.hidden_operation_modal.is_none());
        assert!(
            app.pending_repo_apply_overlap_check.is_none(),
            "operation B inherited the replaced window's overlap check"
        );

        handle_executor_output(&mut app, finished_ok());
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(
            matches!(app.modal, crate::state::Modal::None),
            "closing B's window must not reopen Repositories, got {:?}",
            std::mem::discriminant(&app.modal)
        );
        assert!(app.pending_repositories_modal_resume.is_none());
    }

    /// What: A new repository apply that replaces a hidden one keeps its own follow-up steps.
    ///
    /// Inputs:
    /// - Repository apply A for `chaotic-aur` hidden and finished successfully; a new apply B
    ///   for `endeavouros` sets its overlap check and reopen step, shows its window and sends.
    ///
    /// Output:
    /// - A's parked steps are dropped; the live steps are still B's (`endeavouros`).
    ///
    /// Details:
    /// - B.4: B sets its steps before its request is sent, so dropping A's steps must not touch
    ///   the live fields.
    #[test]
    fn new_repo_apply_keeps_own_follow_ups_when_replacing_hidden_repo_apply() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let repo_steps = |app: &mut AppState, section: &str| {
            app.pending_repo_apply_overlap_check =
                Some(crate::state::modal::RepoOverlapApplyPending {
                    repo_section: section.into(),
                    pre_apply_foreign_snapshot: None,
                });
            app.pending_repositories_modal_resume =
                Some(crate::state::modal::RepositoriesModalResume {
                    section_name: section.into(),
                    scroll: 0,
                });
        };
        let mut app = failing_install_app(Vec::new());
        app.executor_install_sync_retry_eligible = false;
        if let crate::state::Modal::PreflightExec { items, .. } = &mut app.modal {
            items.clear();
        }
        repo_steps(&mut app, "chaotic-aur");
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        handle_executor_output(
            &mut app,
            crate::install::ExecutorOutput::Finished {
                success: true,
                exit_code: Some(0),
                failed_command: None,
            },
        );

        repo_steps(&mut app, "endeavouros");
        app.modal = crate::state::Modal::PreflightExec {
            items: Vec::new(),
            action: crate::state::PreflightAction::Install,
            tab: crate::state::PreflightTab::Summary,
            verbose: false,
            log_lines: Vec::new(),
            abortable: false,
            header_chips: crate::state::modal::PreflightHeaderChips::default(),
            success: None,
        };
        app.pending_executor_request = Some(crate::install::ExecutorRequest::CustomCommand {
            command: "true".to_string(),
            password: None,
            dry_run: true,
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        super::super::tick_handler::send_pending_executor_request(&mut app, &tx);
        assert!(rx.try_recv().is_ok(), "operation B was not sent");
        assert!(app.hidden_operation_modal.is_none());
        assert!(app.hidden_operation_repo_follow_ups.is_none());
        assert_eq!(
            app.pending_repo_apply_overlap_check
                .as_ref()
                .map(|pending| pending.repo_section.as_str()),
            Some("endeavouros")
        );
        assert_eq!(
            app.pending_repositories_modal_resume
                .as_ref()
                .map(|resume| resume.section_name.as_str()),
            Some("endeavouros")
        );
    }

    /// What: An AUR search error is a toast, other network errors stay alerts.
    ///
    /// Inputs:
    /// - `AUR search unavailable: … check the network and retry`, then
    ///   `Failed to refresh official index: …`.
    ///
    /// Output:
    /// - The first sets a toast and leaves no modal; the second opens an alert.
    ///
    /// Details:
    /// - Regression test for A.15: offline, every query opened a blocking modal.
    #[cfg(not(windows))]
    #[test]
    fn aur_search_error_is_a_toast_not_a_modal() {
        let mut app = AppState::default();
        handle_network_error(
            &mut app,
            "AUR search unavailable: timeout; check the network and retry".to_string(),
        );
        assert!(matches!(app.modal, crate::state::Modal::None));
        assert!(
            app.toast_message
                .as_deref()
                .is_some_and(|t| t.starts_with("AUR search unavailable"))
        );

        handle_network_error(&mut app, "Failed to refresh official index: x".to_string());
        assert!(matches!(app.modal, crate::state::Modal::Alert { .. }));
    }

    #[test]
    /// What: Failure lines show a plain exit code, not Rust's `Some(1)`.
    ///
    /// Inputs:
    /// - Exit codes `Some(1)` and `None`.
    ///
    /// Output:
    /// - "Execution failed (exit code 1)" and a signal note.
    ///
    /// Details:
    /// - Regression test for A.21.
    fn failure_line_shows_plain_exit_code() {
        assert_eq!(
            execution_failed_line(Some(1)),
            "Execution failed (exit code 1)"
        );
        assert!(!execution_failed_line(None).contains("None"));
    }
}
