use crossterm::event::KeyEvent;

use super::super::utils::matches_any;
use super::normal_mode::{handle_export, handle_menu_toggles};
use crate::state::AppState;

/// What: Handle package-workspace Shift keybinds across all panes and search modes.
///
/// Inputs:
/// - `ke`: Key event from terminal
/// - `app`: Mutable application state
///
/// Output:
/// - `true` if a Shift+char keybind was handled, `false` otherwise
///
/// Details:
/// - Handles menu toggles, import, export, updates, status, and Pi Scan entry.
/// - Works in Search insert/normal modes and from the Search, Recent, and Install panes.
pub fn handle_shift_keybinds(ke: &KeyEvent, app: &mut AppState) -> bool {
    // Handle menu toggles
    if handle_menu_toggles(ke, app) {
        return true;
    }

    // Handle import (Shift+I)
    if matches_any(ke, &app.keymap.search_normal_import) {
        if !app.installed_only_mode {
            app.modal = crate::state::Modal::ImportHelp;
        }
        return true;
    }

    // Handle export (Shift+E)
    if matches_any(ke, &app.keymap.search_normal_export) {
        handle_export(app);
        return true;
    }

    // Handle updates (Shift+U)
    if matches_any(ke, &app.keymap.search_normal_updates) {
        // In News mode, open News modal; otherwise open Updates modal
        if matches!(app.app_mode, crate::state::types::AppMode::News) {
            crate::events::mouse::handle_news_button(app);
        } else {
            crate::events::mouse::handle_updates_button(app);
        }
        return true;
    }

    // Handle status (Shift+S)
    if matches_any(ke, &app.keymap.search_normal_open_status) {
        crate::util::open_url("https://status.archlinux.org");
        return true;
    }

    // Open Pi Scan (Shift+A)
    if matches_any(ke, &app.keymap.search_normal_pi_scan)
        && matches!(app.app_mode, crate::state::types::AppMode::Package)
    {
        crate::events::pi_scan::open_from_search(app);
        return true;
    }

    false
}

/// What: Handle pane navigation from Search pane to adjacent panes.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `direction`: Direction to navigate ("right" for Install, "left" for Recent)
/// - `details_tx`: Channel to request details for the focused item
/// - `preview_tx`: Channel to request preview details when moving focus
///
/// Output:
/// - None (modifies app state directly)
///
/// Details:
/// - In installed-only mode, right navigation targets Downgrade first.
/// - Otherwise, right navigation targets Install list.
/// - Left navigation always targets Recent pane.
pub fn navigate_pane(
    app: &mut AppState,
    direction: &str,
    details_tx: &tokio::sync::mpsc::UnboundedSender<crate::state::PackageItem>,
    preview_tx: &tokio::sync::mpsc::UnboundedSender<crate::state::PackageItem>,
) {
    if matches!(app.app_mode, crate::state::types::AppMode::News) {
        match direction {
            "right" => {
                app.focus = crate::state::Focus::Install; // bookmarks pane
            }
            "left" => {
                app.focus = crate::state::Focus::Recent; // history pane
            }
            _ => {}
        }
        return;
    }
    match direction {
        "right" => {
            if app.installed_only_mode {
                // Target Downgrade first in installed-only mode
                app.right_pane_focus = crate::state::RightPaneFocus::Downgrade;
                if app.downgrade_state.selected().is_none() && !app.downgrade_list.is_empty() {
                    app.downgrade_state.select(Some(0));
                }
                app.focus = crate::state::Focus::Install;
                super::super::utils::refresh_downgrade_details(app, details_tx);
            } else {
                if app.install_state.selected().is_none() && !app.install_list.is_empty() {
                    app.install_state.select(Some(0));
                }
                app.focus = crate::state::Focus::Install;
                super::super::utils::refresh_install_details(app, details_tx);
            }
        }
        "left" => {
            if app.history_state.selected().is_none() && !app.recent.is_empty() {
                app.history_state.select(Some(0));
            }
            app.focus = crate::state::Focus::Recent;
            crate::ui::helpers::trigger_recent_preview(app, preview_tx);
        }
        _ => {}
    }
}

/// What: Block Enter while the result list still shows a previous query.
///
/// Inputs:
/// - `app`: Mutable application state.
///
/// Output:
/// - `true` if Enter must be ignored; a short "results updating" toast is shown.
///
/// Details:
/// - Without this guard Enter opened the preflight for the previous query's selection
///   while the new results were debounced or in flight (A.9).
pub(super) fn enter_blocked_by_stale_results(app: &mut AppState) -> bool {
    if crate::logic::results_match_query(app) {
        return false;
    }
    app.toast_message = Some(crate::i18n::t(app, "app.toasts.results_updating"));
    app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
    true
}
