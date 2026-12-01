use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;

use crate::sources::VoteAction;
use crate::state::{AppState, PackageItem, QueryInput};

use super::super::utils::matches_any;
use super::helpers::{enter_blocked_by_stale_results, handle_shift_keybinds, navigate_pane};
use super::preflight_helpers::open_preflight_modal;
use crate::events::utils::{char_count, move_sel_cached_with_vote_state, refresh_install_details};
use crate::logic::send_query;

/// What: Handle character input in insert mode.
///
/// Inputs:
/// - `ch`: Character to add.
/// - `app`: Mutable application state.
/// - `query_tx`: Channel to send debounced search queries.
///
/// Output: None (modifies app state in place).
///
/// Details:
/// - Delegates to [`insert_text`] with the single character.
fn handle_character_input(
    ch: char,
    app: &mut AppState,
    query_tx: &mpsc::UnboundedSender<QueryInput>,
) {
    insert_text(ch.encode_utf8(&mut [0; 4]), app, query_tx);
}

/// What: Append text to the active search input.
///
/// Inputs:
/// - `text`: Text to append (one typed character or a sanitized paste).
/// - `app`: Mutable application state.
/// - `query_tx`: Channel to send debounced search queries.
///
/// Output: None (modifies app state in place).
///
/// Details:
/// - Handles both News mode and normal search mode.
/// - Updates input and caret, then refreshes results or sends one query.
pub(in crate::events) fn insert_text(
    text: &str,
    app: &mut AppState,
    query_tx: &mpsc::UnboundedSender<QueryInput>,
) {
    if matches!(app.app_mode, crate::state::types::AppMode::News) {
        app.news_search_input.push_str(text);
        app.last_input_change = std::time::Instant::now();
        app.last_saved_value = None;
        let caret = char_count(&app.news_search_input);
        app.news_search_caret = caret;
        app.news_search_select_anchor = None;
        app.refresh_news_results();
    } else {
        app.input.push_str(text);
        app.last_input_change = std::time::Instant::now();
        app.last_saved_value = None;
        app.search_caret = char_count(&app.input);
        app.search_select_anchor = None;
        send_query(app, query_tx);
    }
}

/// What: Handle backspace in insert mode.
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `query_tx`: Channel to send debounced search queries.
///
/// Output: None (modifies app state in place).
///
/// Details:
/// - Handles both News mode and normal search mode.
/// - Removes last character and updates caret position.
fn handle_backspace(app: &mut AppState, query_tx: &mpsc::UnboundedSender<QueryInput>) {
    if matches!(app.app_mode, crate::state::types::AppMode::News) {
        app.news_search_input.pop();
        app.last_input_change = std::time::Instant::now();
        app.last_saved_value = None;
        let caret = char_count(&app.news_search_input);
        app.news_search_caret = caret;
        app.news_search_select_anchor = None;
        app.refresh_news_results();
    } else {
        app.input.pop();
        app.last_input_change = std::time::Instant::now();
        app.last_saved_value = None;
        app.search_caret = char_count(&app.input);
        app.search_select_anchor = None;
        send_query(app, query_tx);
    }
}

/// What: Handle navigation keys (up, down, page up, page down).
///
/// Inputs:
/// - `ke`: Key event.
/// - `app`: Mutable application state.
/// - `details_tx`: Channel to request details.
/// - `comments_tx`: Channel to request comments.
///
/// Output: `true` if the key was handled, `false` otherwise.
///
/// Details:
/// - Handles both News mode and normal search mode.
/// - Moves selection and updates details/comments.
fn handle_navigation_keys(
    ke: &KeyEvent,
    app: &mut AppState,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    comments_tx: &mpsc::UnboundedSender<String>,
) -> bool {
    let is_news = matches!(app.app_mode, crate::state::types::AppMode::News);
    let km = &app.keymap;

    if matches_any(ke, &km.search_move_up) {
        if is_news {
            crate::events::utils::move_news_selection(app, -1);
        } else {
            move_sel_cached_with_vote_state(app, -1, details_tx, comments_tx);
        }
        return true;
    }
    if matches_any(ke, &km.search_move_down) {
        if is_news {
            crate::events::utils::move_news_selection(app, 1);
        } else {
            move_sel_cached_with_vote_state(app, 1, details_tx, comments_tx);
        }
        return true;
    }
    if matches_any(ke, &km.search_page_up) {
        if is_news {
            crate::events::utils::move_news_selection(app, -10);
        } else {
            move_sel_cached_with_vote_state(app, -10, details_tx, comments_tx);
        }
        return true;
    }
    if matches_any(ke, &km.search_page_down) {
        if is_news {
            crate::events::utils::move_news_selection(app, 10);
        } else {
            move_sel_cached_with_vote_state(app, 10, details_tx, comments_tx);
        }
        return true;
    }
    false
}

/// What: Handle AUR vote key actions in Search insert mode.
///
/// Inputs:
/// - `ke`: Key event from terminal.
/// - `app`: Mutable application state.
///
/// Output:
/// - `true` when key was consumed for vote flow; otherwise `false`.
///
/// Details:
/// - `Ctrl+e` opens a vote/unvote confirmation based on current cached vote-state.
/// - Only available for selected AUR items in package mode.
/// - Uses app runtime dry-run indicator in confirmation content.
fn handle_aur_vote_action(ke: &KeyEvent, app: &mut AppState) -> bool {
    if matches!(app.app_mode, crate::state::types::AppMode::News) {
        return false;
    }

    let trigger_pressed = match (ke.code, ke.modifiers) {
        (KeyCode::Char('e' | 'E'), mods)
            if mods.contains(KeyModifiers::CONTROL) && !mods.contains(KeyModifiers::ALT) =>
        {
            !mods.contains(KeyModifiers::SHIFT)
        }
        _ => false,
    };
    if !trigger_pressed {
        return false;
    }

    let Some(item) = app.results.get(app.selected) else {
        return true;
    };
    if !matches!(item.source, crate::state::Source::Aur) {
        app.toast_message = Some("AUR vote is only available for AUR packages.".to_string());
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
        return true;
    }
    let action = match app.aur_vote_state_by_pkgbase.get(&item.name) {
        Some(crate::state::app_state::AurVoteStateUi::Voted) => VoteAction::Unvote,
        _ => VoteAction::Vote,
    };

    let settings = crate::theme::settings();
    if !settings.aur_vote_enabled {
        app.modal = crate::state::Modal::Alert {
            message: "AUR voting is disabled. Enable aur_vote_enabled in settings.conf."
                .to_string(),
        };
        return true;
    }

    if app.pending_aur_vote_request.is_some() {
        app.toast_message = Some("An AUR vote request is already queued.".to_string());
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
        return true;
    }
    if app.pending_aur_vote_intent.is_some() {
        app.toast_message = Some("An AUR vote confirmation is already open.".to_string());
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
        return true;
    }

    let action_label = match action {
        VoteAction::Vote => "vote",
        VoteAction::Unvote => "unvote",
    };
    let dry_run_line = if app.dry_run {
        "Dry-run enabled: no remote mutation will be performed."
    } else {
        "This action will contact aur.archlinux.org over SSH."
    };
    app.pending_aur_vote_intent = Some((item.name.clone(), action));
    app.modal = crate::state::Modal::ConfirmAurVote {
        pkgbase: item.name.clone(),
        action,
        message: format!(
            "Confirm AUR {action_label} for '{}'?\n\n{dry_run_line}\n\nPress Enter to continue, Esc/q to cancel.",
            item.name
        ),
    };
    true
}

/// What: Handle key events in Insert mode for the Search pane.
///
/// Inputs:
/// - `ke`: Key event received from the terminal
/// - `app`: Mutable application state
/// - `query_tx`: Channel to send debounced search queries
/// - `details_tx`: Channel to request details for the focused item
/// - `add_tx`: Channel to add items to the Install/Remove lists
/// - `preview_tx`: Channel to request preview details when moving focus
///
/// Output:
/// - `true` to request application exit (e.g., Ctrl+C); `false` to continue processing
///
/// Details:
/// - Handles typing, backspace, navigation, space to add items, and Enter to open install preflight
///   (or remove preflight in installed-only mode for the selected result).
/// - Typing updates the input, caret position, and triggers debounced search queries.
pub fn handle_insert_mode(
    ke: KeyEvent,
    app: &mut AppState,
    query_tx: &mpsc::UnboundedSender<QueryInput>,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    add_tx: &mpsc::UnboundedSender<PackageItem>,
    preview_tx: &mpsc::UnboundedSender<PackageItem>,
    comments_tx: &mpsc::UnboundedSender<String>,
) -> bool {
    // Handle Shift+char keybinds (menus, import, export, updates, status) that work in all modes
    if handle_shift_keybinds(&ke, app) {
        return false;
    }
    if handle_aur_vote_action(&ke, app) {
        return false;
    }

    match (ke.code, ke.modifiers) {
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            return crate::events::global::request_exit(app);
        }
        (c, m)
            if {
                let km = &app.keymap;
                matches_any(&ke, &km.pane_next) && (c, m) == (ke.code, ke.modifiers)
            } =>
        {
            if matches!(app.app_mode, crate::state::types::AppMode::News) {
                app.focus = crate::state::Focus::Install;
            } else {
                // Desired cycle: Recent -> Search -> Downgrade -> Remove -> Recent
                if app.installed_only_mode {
                    app.right_pane_focus = crate::state::RightPaneFocus::Downgrade;
                    if app.downgrade_state.selected().is_none() && !app.downgrade_list.is_empty() {
                        app.downgrade_state.select(Some(0));
                    }
                    app.focus = crate::state::Focus::Install;
                    crate::events::utils::refresh_downgrade_details(app, details_tx);
                } else {
                    if app.install_state.selected().is_none() && !app.install_list.is_empty() {
                        app.install_state.select(Some(0));
                    }
                    app.focus = crate::state::Focus::Install;
                    refresh_install_details(app, details_tx);
                }
            }
        }
        (KeyCode::Right, _) => {
            navigate_pane(app, "right", details_tx, preview_tx);
        }
        (KeyCode::Left, _) => {
            navigate_pane(app, "left", details_tx, preview_tx);
        }
        (KeyCode::Char(' '), KeyModifiers::CONTROL) => {
            if app.installed_only_mode
                && let Some(item) = app.results.get(app.selected).cloned()
            {
                crate::logic::add_to_downgrade_list(app, item);
                // Do not change focus; only update details to reflect the new selection
                crate::events::utils::refresh_downgrade_details(app, details_tx);
            }
        }
        (KeyCode::Char(' '), _) => {
            if let Some(item) = app.results.get(app.selected).cloned() {
                if app.installed_only_mode {
                    crate::logic::add_to_remove_list(app, item);
                    crate::events::utils::refresh_remove_details(app, details_tx);
                } else {
                    let _ = add_tx.send(item);
                }
            }
        }
        (KeyCode::Backspace, _) => {
            handle_backspace(app, query_tx);
        }
        // Handle Enter - but NOT if it's actually Ctrl+M (which some terminals send as Enter)
        (KeyCode::Char('\n' | '\r') | KeyCode::Enter, m) => {
            // Don't open preflight if Ctrl is held (might be Ctrl+M interpreted as Enter)
            if m.contains(KeyModifiers::CONTROL) {
                tracing::debug!(
                    "[InsertMode] Enter with Ctrl detected, ignoring (likely Ctrl+M interpreted as Enter)"
                );
                return false;
            }
            if enter_blocked_by_stale_results(app) {
                return false;
            }
            if let Some(item) = app.results.get(app.selected).cloned() {
                if app.installed_only_mode {
                    tracing::debug!(
                        "[InsertMode] Installed-only Enter: remove flow for {}",
                        item.name
                    );
                    crate::events::install::remove_installed_package_from_results(app, item);
                } else {
                    tracing::debug!(
                        "[InsertMode] Enter pressed, opening preflight for package: {}",
                        item.name
                    );
                    open_preflight_modal(app, vec![item], false);
                }
            }
        }
        // Only handle character input if no modifiers are present (to allow global keybinds with modifiers)
        (KeyCode::Char(ch), m) if m.is_empty() => {
            handle_character_input(ch, app, query_tx);
        }
        _ => {
            if handle_navigation_keys(&ke, app, details_tx, comments_tx) {
                // Navigation handled
            } else {
                let km = &app.keymap;
                if matches_any(&ke, &km.search_insert_clear) {
                    // Clear entire search input
                    if matches!(app.app_mode, crate::state::types::AppMode::News) {
                        if !app.news_search_input.is_empty() {
                            app.news_search_input.clear();
                            app.news_search_caret = 0;
                            app.news_search_select_anchor = None;
                            app.last_input_change = std::time::Instant::now();
                            app.last_saved_value = None;
                            app.refresh_news_results();
                        }
                    } else if !app.input.is_empty() {
                        app.input.clear();
                        app.search_caret = 0;
                        app.search_select_anchor = None;
                        app.last_input_change = std::time::Instant::now();
                        app.last_saved_value = None;
                        send_query(app, query_tx);
                    }
                }
            }
        }
    }
    false
}
