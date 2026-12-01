//! `pane_next` (Tab) focus cycle for the package view, skipping empty panes.

use tokio::sync::mpsc;

use crate::state::{AppState, Focus, PackageItem, RightPaneFocus};

use super::utils::{
    refresh_downgrade_details, refresh_install_details, refresh_remove_details,
    refresh_selected_details,
};

/// Pane that `pane_next` can move focus to in the package view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneStop {
    /// Center pane with the query input and results.
    Search,
    /// Right column, normal mode: pending installs.
    Install,
    /// Right column, installed-only mode: planned downgrades.
    Downgrade,
    /// Right column, installed-only mode: planned removals.
    Remove,
    /// Left pane: recent queries.
    Recent,
}

/// What: List the package-view panes in `pane_next` order, starting with Search.
///
/// Inputs:
/// - `installed_only_mode`: Whether the right column is split into Downgrade and Remove.
///
/// Output:
/// - Cycle order: Search, then Install (or Downgrade and Remove), then Recent.
///
/// Details:
/// - Matches the cycle the handlers used before empty panes were skipped.
const fn pane_cycle_order(installed_only_mode: bool) -> &'static [PaneStop] {
    if installed_only_mode {
        &[
            PaneStop::Search,
            PaneStop::Downgrade,
            PaneStop::Remove,
            PaneStop::Recent,
        ]
    } else {
        &[PaneStop::Search, PaneStop::Install, PaneStop::Recent]
    }
}

/// What: Identify the pane that currently has focus in the package view.
///
/// Inputs:
/// - `app`: Application state (`focus`, `right_pane_focus`, `installed_only_mode`).
///
/// Output:
/// - The matching `PaneStop`.
///
/// Details:
/// - Outside installed-only mode the right column is always the Install list.
const fn current_pane_stop(app: &AppState) -> PaneStop {
    match app.focus {
        Focus::Search => PaneStop::Search,
        Focus::Recent => PaneStop::Recent,
        Focus::Install if !app.installed_only_mode => PaneStop::Install,
        Focus::Install => match app.right_pane_focus {
            RightPaneFocus::Downgrade => PaneStop::Downgrade,
            RightPaneFocus::Remove => PaneStop::Remove,
            RightPaneFocus::Install => PaneStop::Install,
        },
    }
}

/// What: Decide whether a pane has something to focus.
///
/// Inputs:
/// - `app`: Application state with the pane lists.
/// - `stop`: Candidate pane.
///
/// Output:
/// - `true` when the pane can receive focus from `pane_next`.
///
/// Details:
/// - Search holds the query input, so it always counts as non-empty and anchors the cycle.
fn pane_has_entries(app: &AppState, stop: PaneStop) -> bool {
    match stop {
        PaneStop::Search => true,
        PaneStop::Install => !app.install_list.is_empty(),
        PaneStop::Downgrade => !app.downgrade_list.is_empty(),
        PaneStop::Remove => !app.remove_list.is_empty(),
        PaneStop::Recent => !app.recent.is_empty(),
    }
}

/// What: Pick the pane `pane_next` moves to from the current focus.
///
/// Inputs:
/// - `app`: Application state (focus, mode, pane lists).
///
/// Output:
/// - The next pane in cycle order that is not empty.
///
/// Details:
/// - Empty panes are skipped. Search is never skipped, so when every list is empty the result is
///   Search (from Search this keeps focus where it is rather than entering an empty list).
fn next_pane_stop(app: &AppState) -> PaneStop {
    let order = pane_cycle_order(app.installed_only_mode);
    let current = current_pane_stop(app);
    let start = order.iter().position(|s| *s == current).unwrap_or(0);
    (1..=order.len())
        .map(|offset| order[(start + offset) % order.len()])
        .find(|stop| pane_has_entries(app, *stop))
        .unwrap_or(PaneStop::Search)
}

/// What: Move focus to the next non-empty pane in the package view (`pane_next`).
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `details_tx`: Channel to request details for the newly focused item.
/// - `preview_tx`: Channel to request a preview when Recent gains focus.
///
/// Output:
/// - None; updates focus, the target list's selection, and the details pane.
///
/// Details:
/// - Cycle: Search -> Install -> Recent, or Search -> Downgrade -> Remove -> Recent in
///   installed-only mode, skipping empty panes (B.11).
/// - When the target is the current pane (only possible from Search) nothing changes.
/// - News mode keeps its own cycle in the callers.
pub fn focus_next_non_empty_pane(
    app: &mut AppState,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    preview_tx: &mpsc::UnboundedSender<PackageItem>,
) {
    let target = next_pane_stop(app);
    if target == current_pane_stop(app) {
        return;
    }
    match target {
        PaneStop::Search => {
            app.focus = Focus::Search;
            refresh_selected_details(app, details_tx);
        }
        PaneStop::Install => {
            if app.install_state.selected().is_none() {
                app.install_state.select(Some(0));
            }
            app.focus = Focus::Install;
            refresh_install_details(app, details_tx);
        }
        PaneStop::Downgrade => {
            app.right_pane_focus = RightPaneFocus::Downgrade;
            if app.downgrade_state.selected().is_none() {
                app.downgrade_state.select(Some(0));
            }
            app.focus = Focus::Install;
            refresh_downgrade_details(app, details_tx);
        }
        PaneStop::Remove => {
            app.right_pane_focus = RightPaneFocus::Remove;
            if app.remove_state.selected().is_none() {
                app.remove_state.select(Some(0));
            }
            app.focus = Focus::Install;
            refresh_remove_details(app, details_tx);
        }
        PaneStop::Recent => {
            if app.history_state.selected().is_none() {
                app.history_state.select(Some(0));
            }
            app.focus = Focus::Recent;
            crate::ui::helpers::trigger_recent_preview(app, preview_tx);
        }
    }
}
