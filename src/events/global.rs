//! Global shortcuts and dropdown menu handling.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;

use crate::app::{apply_settings_to_app_state, initialize_locale_system};
use crate::events::mouse::menus::{handle_mode_toggle, handle_news_age_toggle};
use crate::events::utils;
use crate::state::{AppState, PackageItem, PkgbuildCheckRequest};
use crate::theme::{reload_theme, settings};

/// What: Close all open dropdown menus when ESC is pressed.
///
/// Inputs:
/// - `app`: Mutable application state
///
/// Output:
/// - `true` if menus were closed, `false` otherwise
///
/// Details:
/// - Closes sort, options, panels, config, and filter dropdown menus.
#[allow(clippy::missing_const_for_fn)]
fn close_all_dropdowns(app: &mut AppState) -> bool {
    let any_open = app.sort_menu_open
        || app.options_menu_open
        || app.panels_menu_open
        || app.config_menu_open
        || app.artix_filter_menu_open
        || app.custom_repos_filter_menu_open;
    if any_open {
        app.sort_menu_open = false;
        app.sort_menu_auto_close_at = None;
        app.options_menu_open = false;
        app.panels_menu_open = false;
        app.config_menu_open = false;
        app.artix_filter_menu_open = false;
        app.custom_repos_filter_menu_open = false;
        true
    } else {
        false
    }
}

/// What: Handle menu-toggle shortcuts while config editor mode is active.
///
/// Inputs:
/// - `ke`: Key event to evaluate against menu toggle keybinds.
/// - `app`: Mutable application state.
///
/// Output:
/// - `Some(false)` when a menu toggle was handled, `None` otherwise.
///
/// Details:
/// - Keeps parity with package mode Shift+menu shortcuts (`Config/Lists`, `Options`, `Panels`)
///   while `AppMode::ConfigEditor` is active.
fn handle_config_editor_menu_toggle_shortcuts(ke: &KeyEvent, app: &mut AppState) -> Option<bool> {
    if !matches!(app.app_mode, crate::state::types::AppMode::ConfigEditor) {
        return None;
    }
    let km = &app.keymap;
    if utils::matches_any(ke, &km.config_menu_toggle) {
        app.config_menu_open = !app.config_menu_open;
        if app.config_menu_open {
            app.options_menu_open = false;
            app.panels_menu_open = false;
            app.sort_menu_open = false;
            app.sort_menu_auto_close_at = None;
        }
        return Some(false);
    }
    if utils::matches_any(ke, &km.options_menu_toggle) {
        app.options_menu_open = !app.options_menu_open;
        if app.options_menu_open {
            app.config_menu_open = false;
            app.panels_menu_open = false;
            app.sort_menu_open = false;
            app.sort_menu_auto_close_at = None;
        }
        return Some(false);
    }
    if utils::matches_any(ke, &km.panels_menu_toggle) {
        app.panels_menu_open = !app.panels_menu_open;
        if app.panels_menu_open {
            app.config_menu_open = false;
            app.options_menu_open = false;
            app.sort_menu_open = false;
            app.sort_menu_auto_close_at = None;
        }
        return Some(false);
    }
    None
}

/// What: Toggle between the all-packages view and the installed-only view.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `details_tx`: Channel to request package details
/// - `query_tx`: Channel to re-run the current search query
///
/// Output:
/// - None; switches the view, shows an immediate list and re-runs the query.
///
/// Details:
/// - The immediate list (the saved all-view list, or every explicitly installed package)
///   may not match the query in the box, so the query is re-sent; `handle_search_results`
///   then applies the view's filter to the current query's results (A.10).
/// - When enabling, saves installed packages list to config directory.
/// - Shared by the keyboard options menu and the mouse options menu.
pub(in crate::events) fn handle_options_installed_only_toggle(
    app: &mut AppState,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    query_tx: &mpsc::UnboundedSender<crate::state::QueryInput>,
) {
    use std::collections::HashSet;
    if app.installed_only_mode {
        if let Some(prev) = app.results_backup_for_toggle.take() {
            app.all_results = prev;
        }
        app.installed_only_mode = false;
        app.right_pane_focus = crate::state::RightPaneFocus::Install;
        crate::logic::apply_filters_and_sort_preserve_selection(app);
        utils::refresh_selected_details(app, details_tx);
    } else {
        app.results_backup_for_toggle = Some(app.all_results.clone());
        let explicit = crate::index::explicit_names();
        let mut items: Vec<crate::state::PackageItem> = crate::index::all_official()
            .into_iter()
            .filter(|p| explicit.contains(&p.name))
            .collect();
        let official_names: HashSet<String> = items.iter().map(|p| p.name.clone()).collect();
        for name in explicit {
            if !official_names.contains(&name) {
                let is_eos = crate::index::is_eos_name(&name);
                let src = if is_eos {
                    crate::state::Source::Official {
                        repo: "EOS".to_string(),
                        arch: String::new(),
                    }
                } else {
                    crate::state::Source::Aur
                };
                items.push(crate::state::PackageItem {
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
        app.all_results = items;
        app.installed_only_mode = true;
        app.right_pane_focus = crate::state::RightPaneFocus::Remove;
        crate::logic::apply_filters_and_sort_preserve_selection(app);
        utils::refresh_selected_details(app, details_tx);
        let path = crate::theme::config_dir().join("installed_packages.txt");
        // Query pacman directly with current mode to ensure file reflects the setting
        let names = crate::index::query_explicit_packages_sync(app.installed_packages_mode);
        let body = names.join("\n");
        let _ = std::fs::write(path, body);
    }
    crate::logic::send_query(app, query_tx);
}

/// What: Handle system update option from options menu.
///
/// Inputs:
/// - `app`: Mutable application state
///
/// Details:
/// - Opens `SystemUpdate` modal with default settings.
pub(super) fn handle_options_system_update(app: &mut AppState) {
    let countries = vec![
        "Worldwide".to_string(),
        "Germany".to_string(),
        "United States".to_string(),
        "United Kingdom".to_string(),
        "France".to_string(),
        "Netherlands".to_string(),
        "Sweden".to_string(),
        "Canada".to_string(),
        "Australia".to_string(),
        "Japan".to_string(),
        "China".to_string(),
    ];
    let prefs = crate::theme::settings();
    let initial_country_idx = {
        let sel = prefs
            .selected_countries
            .split(',')
            .next()
            .map_or_else(|| "Worldwide".to_string(), |s| s.trim().to_string());
        countries.iter().position(|c| c == &sel).unwrap_or(0)
    };
    app.modal = crate::state::Modal::SystemUpdate {
        do_mirrors: false,
        do_pacman: true,
        force_sync: false,
        do_aur: true,
        do_cache: false,
        country_idx: initial_country_idx,
        countries,
        mirror_count: prefs.mirror_count,
        cursor: 0,
    };
}

/// What: Handle optional deps option from options menu.
///
/// Inputs:
/// - `app`: Mutable application state
///
/// Details:
/// - Builds optional dependencies rows and opens `OptionalDeps` modal.
fn handle_options_optional_deps(app: &mut AppState) {
    let rows = crate::events::mouse::menu_options::build_optional_deps_rows(app);
    app.modal = crate::state::Modal::OptionalDeps {
        rows,
        selected: 0,
        selected_pkg_names: std::collections::HashSet::new(),
    };
    let ssh_command = crate::theme::settings().aur_vote_ssh_command;
    app.pending_aur_ssh_help_check_result = Some(
        crate::logic::ssh_setup::spawn_aur_ssh_help_check(ssh_command),
    );
}

/// What: Open the read-only Repositories modal from the options menu.
///
/// Inputs:
/// - `app`: Mutable application state.
///
/// Output:
/// - None (sets `app.modal`).
///
/// Details:
/// - Loads `repos.conf` from the resolved path and scans `/etc/pacman.conf` for section headers.
/// - On non-Linux targets, shows the same unsupported-platform alert as the mouse menu path.
fn handle_options_repositories(app: &mut AppState) {
    #[cfg(not(target_os = "linux"))]
    {
        app.modal = crate::state::Modal::Alert {
            message: crate::i18n::t(app, "app.modals.repositories.unsupported_platform"),
        };
        return;
    }
    #[cfg(target_os = "linux")]
    {
        let (rows, repos_conf_error, pacman_warnings) =
            crate::logic::repos::build_repositories_modal_fields_default();
        app.modal = crate::state::Modal::Repositories {
            rows,
            selected: 0,
            scroll: 0,
            repos_conf_error,
            pacman_warnings,
        };
    }
}

/// What: Handle panels menu numeric selection.
///
/// Inputs:
/// - `idx`: Selected menu index (0=recent, 1=install, 2=keybinds)
/// - `app`: Mutable application state
///
/// Details:
/// - Toggles visibility of recent pane, install pane, or keybinds footer.
fn handle_panels_menu_selection(idx: usize, app: &mut AppState) {
    let news_mode = matches!(app.app_mode, crate::state::types::AppMode::News);
    if news_mode {
        match idx {
            0 => {
                app.show_news_history_pane = !app.show_news_history_pane;
                if !app.show_news_history_pane && matches!(app.focus, crate::state::Focus::Recent) {
                    app.focus = crate::state::Focus::Search;
                }
            }
            1 => {
                app.show_news_bookmarks_pane = !app.show_news_bookmarks_pane;
                if !app.show_news_bookmarks_pane
                    && matches!(app.focus, crate::state::Focus::Install)
                {
                    app.focus = crate::state::Focus::Search;
                }
            }
            2 => {
                app.show_keybinds_footer = !app.show_keybinds_footer;
                crate::theme::save_show_keybinds_footer(app.show_keybinds_footer);
            }
            _ => {}
        }
    } else {
        match idx {
            0 => {
                app.show_recent_pane = !app.show_recent_pane;
                if !app.show_recent_pane && matches!(app.focus, crate::state::Focus::Recent) {
                    app.focus = crate::state::Focus::Search;
                }
                crate::theme::save_show_recent_pane(app.show_recent_pane);
            }
            1 => {
                app.show_install_pane = !app.show_install_pane;
                if !app.show_install_pane && matches!(app.focus, crate::state::Focus::Install) {
                    app.focus = crate::state::Focus::Search;
                }
                crate::theme::save_show_install_pane(app.show_install_pane);
            }
            2 => {
                app.show_keybinds_footer = !app.show_keybinds_footer;
                crate::theme::save_show_keybinds_footer(app.show_keybinds_footer);
            }
            _ => {}
        }
    }
}

/// What: Normalize `BackTab` modifiers so that `SHIFT` modifier does not affect matching across terminals.
///
/// Inputs:
/// - `ke`: Key event from crossterm
///
/// Output:
/// - Normalized modifiers (empty for `BackTab`, original modifiers otherwise)
///
/// Details:
/// - `BackTab` normalization ensures consistent keybind matching across different terminal emulators.
const fn normalize_key_modifiers(ke: &KeyEvent) -> KeyModifiers {
    if matches!(ke.code, KeyCode::BackTab) {
        KeyModifiers::empty()
    } else {
        ke.modifiers
    }
}

/// What: Create a normalized key chord from a key event for keybind matching.
///
/// Inputs:
/// - `ke`: Key event from crossterm
///
/// Output:
/// - Tuple of (`KeyCode`, `KeyModifiers`) suitable for matching against `KeyChord` lists
///
/// Details:
/// - Normalizes `BackTab` modifiers before creating the chord.
const fn create_key_chord(ke: &KeyEvent) -> (KeyCode, KeyModifiers) {
    (ke.code, normalize_key_modifiers(ke))
}

/// What: Check if a key event matches any chord in a list of keybinds.
///
/// Inputs:
/// - `ke`: Key event from crossterm
/// - `chords`: List of configured key chords to match against
///
/// Output:
/// - `true` if the key event matches any chord in the list, `false` otherwise
///
/// Details:
/// - Normalizes `BackTab` modifiers before matching.
fn matches_keybind(ke: &KeyEvent, chords: &[crate::theme::KeyChord]) -> bool {
    let chord = create_key_chord(ke);
    chords.iter().any(|c| (c.code, c.mods) == chord)
}

/// What: Handle escape key press - closes dropdown menus.
///
/// Inputs:
/// - `app`: Mutable application state
///
/// Output:
/// - `Some(false)` if menus were closed, `None` otherwise
///
/// Details:
/// - Closes all open dropdown menus when ESC is pressed.
fn handle_escape(app: &mut AppState) -> Option<bool> {
    if close_all_dropdowns(app) {
        Some(false)
    } else {
        None
    }
}

/// What: Show the operation window hidden while its operation ran (B.4).
///
/// Inputs:
/// - `app`: Mutable application state (no modal is shown).
///
/// Output:
/// - `false` (never exits).
///
/// Details:
/// - Moves `app.hidden_operation_modal` back into `app.modal`: the progress window with its
///   full buffered log, or the follow-up dialog its completion opened, together with its parked
///   repository follow-up steps.
/// - With nothing hidden, a short toast says so instead of doing nothing silently.
fn handle_show_hidden_operation(app: &mut AppState) -> bool {
    if !app.show_hidden_operation_modal() {
        app.toast_message = Some(crate::i18n::t(app, "app.toasts.no_hidden_operation"));
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
    }
    false
}

/// What: Handle help overlay keybind.
///
/// Inputs:
/// - `app`: Mutable application state
///
/// Output:
/// - `false` if help was opened
///
/// Details:
/// - Opens the Help modal when the help overlay keybind is pressed.
fn handle_help_overlay(app: &mut AppState) -> bool {
    app.modal = crate::state::Modal::Help;
    false
}

/// What: Handle configuration reload keybind.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `query_tx`: Channel sender for query input (to refresh results when installed mode changes)
///
/// Output:
/// - `false` if config was reloaded
///
/// Details:
/// - Reloads theme, settings, keybinds, and locale configuration from disk.
/// - Shows a toast message on success or error modal on failure.
/// - Updates app state with new settings and reloads translations if locale changed.
/// - If `installed_packages_mode` changed, refreshes the explicit cache in the background
///   and triggers a query refresh after the cache refresh completes (to avoid race conditions).
fn handle_reload_config(
    app: &mut AppState,
    query_tx: &mpsc::UnboundedSender<crate::state::QueryInput>,
) -> bool {
    let mut errors = Vec::new();

    // Reload settings first so theme resolution sees updated use_terminal_theme
    let new_settings = settings();
    let old_locale = app.locale.clone();

    // Reload theme (uses settings for use_terminal_theme)
    if let Err(msg) = reload_theme() {
        errors.push(format!("Theme reload failed: {msg}"));
    }

    crate::logic::repos::load_repos_config_into_app(app, crate::theme::resolve_repos_config_path());
    // Apply settings to app state
    let old_installed_mode = app.installed_packages_mode;
    apply_settings_to_app_state(app, &new_settings);

    // Reload locale if it changed
    if new_settings.locale != old_locale {
        initialize_locale_system(app, &new_settings.locale, &new_settings);
    }

    // Refresh explicit cache if installed packages mode changed
    if app.installed_packages_mode != old_installed_mode {
        let new_mode = app.installed_packages_mode;
        tracing::info!(
            "[Config] installed_packages_mode changed from {:?} to {:?}, refreshing cache",
            old_installed_mode,
            new_mode
        );
        // Prepare query input before spawning (to avoid race condition)
        let id = app.next_query_id;
        app.next_query_id += 1;
        app.latest_query_id = id;
        let query_input = crate::state::QueryInput {
            id,
            text: app.input.clone(),
            fuzzy: app.fuzzy_search_enabled,
        };
        // Clone query_tx to send query after cache refresh completes
        let query_tx_clone = query_tx.clone();
        tokio::spawn(async move {
            // Refresh cache first
            crate::index::refresh_explicit_cache(new_mode).await;
            // Then send query to ensure results use the refreshed cache
            let _ = query_tx_clone.send(query_input);
        });
    }

    // Show result
    if errors.is_empty() {
        app.toast_message = Some(crate::i18n::t(app, "app.toasts.config_reloaded"));
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
    } else {
        app.modal = crate::state::Modal::Alert {
            message: errors.join("\n"),
        };
    }
    false
}

/// How long a second exit chord confirms quitting while an operation runs.
const EXIT_CONFIRM_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);

/// What: Decide whether an exit request quits now or needs confirmation.
///
/// Inputs:
/// - `app`: Mutable application state.
///
/// Output:
/// - `true` to quit; `false` when a running operation requires a second press.
///
/// Details:
/// - While the PTY executor runs (install, remove, update), quitting closes its
///   terminal and interrupts pacman (A.7). The first press shows a warning toast;
///   a second press within [`EXIT_CONFIRM_WINDOW`] quits anyway.
pub fn request_exit(app: &mut AppState) -> bool {
    if !app.executor_running {
        return true;
    }
    let now = std::time::Instant::now();
    if app
        .exit_confirm_deadline
        .is_some_and(|deadline| now <= deadline)
    {
        return true;
    }
    let deadline = now + EXIT_CONFIRM_WINDOW;
    app.exit_confirm_deadline = Some(deadline);
    app.toast_message = Some(crate::i18n::t(app, "app.toasts.exit_while_running"));
    app.toast_expires_at = Some(deadline);
    false
}

/// What: Handle PKGBUILD viewer toggle keybind.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `pkgb_tx`: Channel to request PKGBUILD content
///
/// Output:
/// - `false` if PKGBUILD was toggled
///
/// Details:
/// - Toggles PKGBUILD viewer visibility and requests content if opening.
fn handle_toggle_pkgbuild(
    app: &mut AppState,
    pkgb_tx: &mpsc::UnboundedSender<PackageItem>,
) -> bool {
    if app.pkgb_visible {
        app.pkgb_visible = false;
        app.pkgb_text = None;
        app.pkgb_package_name = None;
        app.pkgb_scroll = 0;
        app.pkgb_section_cycle = 0;
        app.pkgb_rect = None;
    } else {
        app.pkgb_visible = true;
        app.pkgb_text = None;
        app.pkgb_package_name = None;
        if let Some(item) = app.results.get(app.selected).cloned() {
            let _ = pkgb_tx.send(item);
        }
    }
    false
}

/// What: Handle PKGBUILD checks keybind.
fn handle_run_pkgbuild_checks(
    app: &mut AppState,
    pkgb_check_tx: &mpsc::UnboundedSender<PkgbuildCheckRequest>,
) -> bool {
    let Some(text) = app.pkgb_text.clone() else {
        app.toast_message = Some(crate::i18n::t(app, "app.toasts.pkgbuild_not_loaded"));
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
        return false;
    };
    let package_name = app
        .results
        .get(app.selected)
        .map_or_else(String::new, |item| item.name.clone());
    app.pkgb_check_last_package_name = Some(package_name.clone());
    app.pkgb_check_status = crate::state::app_state::PkgbuildCheckStatus::Running;
    app.pkgb_check_findings.clear();
    app.pkgb_check_raw_results.clear();
    app.pkgb_check_missing_tools.clear();
    app.pkgb_check_last_error = None;
    app.pkgb_check_scroll = 0;
    app.pkgb_check_raw_scroll = 0;
    // Jump toward the bottom so the appended checks section is immediately visible.
    app.pkgb_scroll = u16::MAX;
    app.toast_message = Some("Running PKGBUILD checks...".to_string());
    app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
    if let Err(err) = pkgb_check_tx.send(PkgbuildCheckRequest {
        package_name,
        pkgbuild_text: text,
        dry_run: app.dry_run,
    }) {
        app.pkgb_check_status = crate::state::app_state::PkgbuildCheckStatus::Complete;
        app.pkgb_check_last_error = Some(format!("failed to queue PKGBUILD checks: {err}"));
        app.toast_message = Some("Failed to start PKGBUILD checks".to_string());
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
    }
    false
}

/// What: Cycle PKGBUILD viewer scroll between body, `ShellCheck`, and `Namcap` subsections.
///
/// Inputs:
/// - `app`: Mutable application state (requires [`AppState::pkgb_visible`])
///
/// Output:
/// - `false` (does not exit the app)
///
/// Details:
/// - Delegates to [`crate::ui::cycle_pkgbuild_view_section`].
fn handle_cycle_pkgbuild_sections(app: &mut AppState) -> bool {
    if !app.pkgb_visible {
        return false;
    }
    crate::ui::cycle_pkgbuild_view_section(app);
    false
}

/// What: Handle comments toggle keybind.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `comments_tx`: Channel to request comments content
///
/// Output:
/// - `false` (doesn't exit app)
///
/// Details:
/// - Toggles comments viewer visibility
/// - Clears comments when closing
/// - Sends request via channel when opening (only if AUR package)
fn handle_toggle_comments(app: &mut AppState, comments_tx: &mpsc::UnboundedSender<String>) -> bool {
    // Only allow for AUR packages
    let is_aur = app
        .results
        .get(app.selected)
        .is_some_and(|item| matches!(item.source, crate::state::Source::Aur));

    if !is_aur {
        return false;
    }

    if app.comments_visible {
        app.comments_visible = false;
        app.comments.clear();
        app.comments_package_name = None;
        app.comments_fetched_at = None;
        app.comments_scroll = 0;
        app.comments_rect = None;
        app.comments_loading = false;
        app.comments_error = None;
    } else {
        app.comments_visible = true;
        app.comments_scroll = 0;
        app.comments_error = None;
        if let Some(item) = app.results.get(app.selected) {
            // Check if we have cached comments for this package
            if app
                .comments_package_name
                .as_ref()
                .is_some_and(|cached_name| cached_name == &item.name && !app.comments.is_empty())
            {
                // Use cached comments
                app.comments_loading = false;
                return false;
            }
            // Request new comments
            app.comments.clear();
            app.comments_package_name = None;
            app.comments_fetched_at = None;
            app.comments_loading = true;
            let _ = comments_tx.send(item.name.clone());
        }
    }
    false
}

/// What: Handle sort mode change keybind.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `details_tx`: Channel to request package details
///
/// Output:
/// - `false` if sort mode was changed
///
/// Details:
/// - In News mode: cycles through news sort modes and refreshes news results.
/// - In Package mode: cycles through package sort modes, persists preference, re-sorts results.
fn handle_change_sort(app: &mut AppState, details_tx: &mpsc::UnboundedSender<PackageItem>) -> bool {
    if matches!(app.app_mode, crate::state::types::AppMode::News) {
        // News mode: cycle through news sort modes
        use crate::state::types::NewsSortMode;
        app.news_sort_mode = match app.news_sort_mode {
            NewsSortMode::DateDesc => NewsSortMode::DateAsc,
            NewsSortMode::DateAsc => NewsSortMode::Title,
            NewsSortMode::Title => NewsSortMode::SourceThenTitle,
            NewsSortMode::SourceThenTitle => NewsSortMode::SeverityThenDate,
            NewsSortMode::SeverityThenDate => NewsSortMode::UnreadThenDate,
            NewsSortMode::UnreadThenDate => NewsSortMode::DateDesc,
        };
        app.refresh_news_results();
    } else {
        // Package mode: cycle through package sort modes in fixed order
        app.sort_mode = match app.sort_mode {
            crate::state::SortMode::RepoThenName => {
                crate::state::SortMode::AurPopularityThenOfficial
            }
            crate::state::SortMode::AurPopularityThenOfficial => {
                crate::state::SortMode::BestMatches
            }
            crate::state::SortMode::BestMatches => crate::state::SortMode::RepoThenName,
        };
        // Persist preference and apply immediately
        crate::theme::save_sort_mode(app.sort_mode);
        crate::logic::sort_results_preserve_selection(app);
        // Jump selection to top and refresh details
        if app.results.is_empty() {
            app.list_state.select(None);
        } else {
            app.selected = 0;
            app.list_state.select(Some(0));
            utils::refresh_selected_details(app, details_tx);
        }
    }
    // Show the dropdown so the user sees the current option with a check mark
    app.sort_menu_open = true;
    false
}

/// What: Handle numeric menu selection for options menu.
///
/// Inputs:
/// - `idx`: Selected menu index (0-based, where '1' key maps to idx 0)
/// - `app`: Mutable application state
/// - `details_tx`: Channel to request package details
/// - `query_tx`: Channel to re-run the search query after a view toggle
///
/// Output:
/// - `Some(false)` if selection was handled, `None` otherwise
///
/// Details:
/// - Package mode display order: List installed (1), Update system (2), TUI Optional Deps (3), Repositories (4), Open Pi Scan Workspace (5), News management (6).
/// - News mode display order: Update system (1), TUI Optional Deps (2), Repositories (3), Open Pi Scan Workspace (4), Package mode (5).
/// - Closes the options menu when a selection is handled.
/// - Note: News age toggle (idx 5 in News mode) is not displayed in menu but handler remains for compatibility.
fn handle_options_menu_numeric(
    idx: usize,
    app: &mut AppState,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    query_tx: &mpsc::UnboundedSender<crate::state::QueryInput>,
) -> Option<bool> {
    let news_mode = matches!(app.app_mode, crate::state::types::AppMode::News);
    let config_editor_mode = matches!(app.app_mode, crate::state::types::AppMode::ConfigEditor);
    let handled = if news_mode {
        match idx {
            0 => {
                handle_options_system_update(app);
                true
            }
            1 => {
                handle_options_optional_deps(app);
                true
            }
            2 => {
                handle_options_repositories(app);
                true
            }
            3 => {
                crate::events::pi_scan::open_workspace(app);
                true
            }
            4 => {
                handle_mode_toggle(app, details_tx);
                true
            }
            5 => {
                handle_news_age_toggle(app);
                true
            }
            _ => false,
        }
    } else if config_editor_mode {
        // Config editor mode display order: Update system (1), TUI Optional Deps (2),
        // Repositories (3), Package mode (4), News management (5)
        match idx {
            0 => {
                handle_options_system_update(app);
                true
            }
            1 => {
                handle_options_optional_deps(app);
                true
            }
            2 => {
                handle_options_repositories(app);
                true
            }
            3 => {
                app.app_mode = crate::state::types::AppMode::Package;
                if app.results.is_empty() {
                    app.list_state.select(None);
                } else {
                    app.selected = app.selected.min(app.results.len().saturating_sub(1));
                    app.list_state.select(Some(app.selected));
                    utils::refresh_selected_details(app, details_tx);
                }
                true
            }
            4 => {
                handle_mode_toggle(app, details_tx);
                true
            }
            _ => false,
        }
    } else {
        match idx {
            0 => {
                handle_options_installed_only_toggle(app, details_tx, query_tx);
                true
            }
            1 => {
                handle_options_system_update(app);
                true
            }
            2 => {
                handle_options_optional_deps(app);
                true
            }
            3 => {
                handle_options_repositories(app);
                true
            }
            4 => {
                crate::events::pi_scan::open_workspace(app);
                true
            }
            5 => {
                handle_mode_toggle(app, details_tx);
                true
            }
            _ => false,
        }
    };

    if handled {
        app.options_menu_open = false;
        Some(false)
    } else {
        None
    }
}

/// What: Handle numeric menu selection for panels menu.
///
/// Inputs:
/// - `idx`: Selected menu index (0=recent, 1=install, 2=keybinds)
/// - `app`: Mutable application state
///
/// Output:
/// - `false` if selection was handled
///
/// Details:
/// - Routes numeric selection to panels menu handler and keeps menu open.
fn handle_panels_menu_numeric(idx: usize, app: &mut AppState) -> bool {
    handle_panels_menu_selection(idx, app);
    // Keep menu open after toggling panels
    false
}

/// What: Handle numeric menu selection for config menu.
///
/// Inputs:
/// - `idx`: Selected menu index (0=settings, 1=theme, 2=keybinds, 3=install, 4=installed, 5=recent)
/// - `app`: Mutable application state
///
/// Output:
/// - `false` if selection was handled
///
/// Details:
/// - Routes numeric selection to config menu handler.
fn handle_config_menu_numeric(
    idx: usize,
    app: &mut AppState,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
) -> bool {
    handle_config_menu_selection(idx, app, details_tx);
    false
}

/// What: Handle numeric key press when dropdown menus are open.
///
/// Inputs:
/// - `ch`: Character pressed (must be '1'-'9')
/// - `app`: Mutable application state
/// - `details_tx`: Channel to request package details
/// - `query_tx`: Channel to re-run the search query after a view toggle
///
/// Output:
/// - `Some(false)` if a menu selection was handled, `None` otherwise
///
/// Details:
/// - Routes numeric keys to the appropriate open menu handler.
fn handle_menu_numeric_selection(
    ch: char,
    app: &mut AppState,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    query_tx: &mpsc::UnboundedSender<crate::state::QueryInput>,
) -> Option<bool> {
    let idx = (ch as u8 - b'1') as usize; // '1' -> 0
    if app.options_menu_open {
        handle_options_menu_numeric(idx, app, details_tx, query_tx)
    } else if app.panels_menu_open {
        Some(handle_panels_menu_numeric(idx, app))
    } else if app.config_menu_open {
        Some(handle_config_menu_numeric(idx, app, details_tx))
    } else {
        None
    }
}

/// What: Report whether Package-only global chords apply in the current app mode.
///
/// Inputs:
/// - `app`: Current application state whose mode owns the active interaction surface.
///
/// Output:
/// - `true` only when hidden Package-pane state may be addressed by global chords.
///
/// Details:
/// - Config Editor and Pi Scan own their navigation keys, so Package-only PKGBUILD,
///   comments, and sorting chords must not preempt either mode. Exit, help, and reload
///   remain independently global and do not use this helper.
const fn package_global_chords_apply(app: &AppState) -> bool {
    !matches!(
        app.app_mode,
        crate::state::types::AppMode::ConfigEditor | crate::state::types::AppMode::PiScan
    )
}

/// What: Handle global keybinds (help, theme reload, exit, PKGBUILD, comments, sort).
///
/// Inputs:
/// - `ke`: Key event from crossterm
/// - `app`: Mutable application state
/// - `details_tx`: Channel to request package details
/// - `pkgb_tx`: Channel to request PKGBUILD content
/// - `comments_tx`: Channel to request comments content
/// - `query_tx`: Channel to send search queries
///
/// Output:
/// - `Some(true)` for exit, `Some(false)` if handled, `None` if not matched
///
/// Details:
/// - Checks key event against all global keybinds using a dispatch pattern.
/// - When a modal is open (except None), only exit keybind works globally.
/// - Other global keybinds are blocked to let modals handle their own keys.
fn handle_global_keybinds(
    ke: &KeyEvent,
    app: &mut AppState,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    pkgb_tx: &mpsc::UnboundedSender<PackageItem>,
    comments_tx: &mpsc::UnboundedSender<String>,
    query_tx: &mpsc::UnboundedSender<crate::state::QueryInput>,
    pkgb_check_tx: &mpsc::UnboundedSender<PkgbuildCheckRequest>,
) -> Option<bool> {
    let km = &app.keymap;

    // Exit should always work, even in modals (Ctrl+C to quit the app)
    if matches_keybind(ke, &km.exit) {
        return Some(request_exit(app));
    }

    // When a modal is open, block most global keybinds to let the modal handle keys
    // Exceptions: Modal::None (no modal), Preflight (has complex interaction with globals)
    if !matches!(
        app.modal,
        crate::state::Modal::None | crate::state::Modal::Preflight { .. }
    ) {
        return None; // Let modal handler process the key
    }

    // Log Ctrl+T specifically for debugging
    if ke.code == KeyCode::Char('t') && ke.modifiers.contains(KeyModifiers::CONTROL) {
        tracing::debug!(
            "[Keybind] Ctrl+T detected: code={:?}, mods={:?}, keybind_match={}, comments_toggle_keybinds={:?}",
            ke.code,
            ke.modifiers,
            matches_keybind(ke, &km.comments_toggle),
            km.comments_toggle
        );
    }

    // Comments toggle - check FIRST before other keybinds to ensure it's not intercepted
    if package_global_chords_apply(app) && matches_keybind(ke, &km.comments_toggle) {
        tracing::debug!("[Keybind] Comments toggle matched, calling handle_toggle_comments");
        return Some(handle_toggle_comments(app, comments_tx));
    }

    // Help overlay (only if no modal is active, except Preflight which handles its own help)
    if !matches!(app.modal, crate::state::Modal::Preflight { .. })
        && matches_keybind(ke, &km.help_overlay)
    {
        return Some(handle_help_overlay(app));
    }

    // Reopen the hidden operation window (only with no modal, so it never covers another one)
    if matches!(app.modal, crate::state::Modal::None) && matches_keybind(ke, &km.show_operation) {
        return Some(handle_show_hidden_operation(app));
    }

    // Configuration reload (only if no modal is active - modals should handle their own keys)
    if matches!(app.modal, crate::state::Modal::None)
        && !matches!(app.app_mode, crate::state::types::AppMode::ConfigEditor)
        && matches_keybind(ke, &km.reload_config)
    {
        return Some(handle_reload_config(app, query_tx));
    }

    // Exit (always works, even in modals)
    if matches_keybind(ke, &km.exit) {
        return Some(request_exit(app));
    }

    // PKGBUILD toggle (only if no modal is active - modals should handle their own keys)
    if matches!(app.modal, crate::state::Modal::None)
        && package_global_chords_apply(app)
        && matches_keybind(ke, &km.show_pkgbuild)
    {
        return Some(handle_toggle_pkgbuild(app, pkgb_tx));
    }
    if matches!(app.modal, crate::state::Modal::None)
        && package_global_chords_apply(app)
        && matches_keybind(ke, &km.run_pkgbuild_checks)
    {
        return Some(handle_run_pkgbuild_checks(app, pkgb_check_tx));
    }
    if matches!(app.modal, crate::state::Modal::None)
        && package_global_chords_apply(app)
        && matches_keybind(ke, &km.cycle_pkgbuild_sections)
    {
        return Some(handle_cycle_pkgbuild_sections(app));
    }

    // Sort change (only if no modal is active - modals should handle their own keys)
    if matches!(app.modal, crate::state::Modal::None)
        && package_global_chords_apply(app)
        && matches_keybind(ke, &km.change_sort)
    {
        return Some(handle_change_sort(app, details_tx));
    }

    None
}

/// What: Handle config menu numeric selection.
///
/// Inputs:
/// - `idx`: Selected menu index (0=settings, 1=theme, 2=keybinds, 3=repos.conf, 4=integrated config editor)
/// - `app`: Mutable application state
///
/// Details:
/// - Opens the selected config file in a terminal editor (idx 0..=3),
///   or activates integrated config editor mode (idx 4).
fn handle_config_menu_selection(
    idx: usize,
    app: &mut AppState,
    _details_tx: &mpsc::UnboundedSender<PackageItem>,
) {
    let settings_path = crate::theme::config_dir().join("settings.conf");
    let theme_path = crate::theme::config_dir().join("theme.conf");
    let keybinds_path = crate::theme::config_dir().join("keybinds.conf");
    let repos_path = crate::theme::config_dir().join("repos.conf");
    if idx == 4 && !matches!(app.app_mode, crate::state::types::AppMode::ConfigEditor) {
        app.app_mode = crate::state::types::AppMode::ConfigEditor;
        app.config_editor_state = super::modals::build_config_editor_state(app);
        app.config_menu_open = false;
        app.artix_filter_menu_open = false;
        app.custom_repos_filter_menu_open = false;
        return;
    }
    let target = match idx {
        0 => settings_path,
        1 => theme_path,
        2 => keybinds_path,
        3 => repos_path,
        _ => {
            app.config_menu_open = false;
            app.artix_filter_menu_open = false;
            app.custom_repos_filter_menu_open = false;
            return;
        }
    };
    #[cfg(target_os = "windows")]
    {
        crate::util::open_file(&target);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let editor_cmd = crate::install::editor_open_config_command(&target);
        let cmds = vec![editor_cmd];
        std::thread::spawn(move || {
            crate::install::spawn_shell_commands_in_terminal(&cmds);
        });
    }
    app.config_menu_open = false;
    app.artix_filter_menu_open = false;
    app.custom_repos_filter_menu_open = false;
}

/// What: Handle global shortcuts plus dropdown menus and optionally stop propagation.
///
/// Inputs:
/// - `ke`: Key event received from crossterm (code + modifiers)
/// - `app`: Mutable application state shared across panes and modals
/// - `details_tx`: Channel used to request package detail refreshes
/// - `pkgb_tx`: Channel used to request PKGBUILD content for the focused result
/// - `comments_tx`: Channel used to request comments content for the focused result
/// - `query_tx`: Channel to send search queries
///
/// Output:
/// - `Some(true)` when the caller should exit (e.g., global exit keybind triggered)
/// - `Some(false)` when a global keybind was handled (key should not be processed further)
/// - `None` when the key was not handled by global shortcuts
///
/// Details:
/// - Gives precedence to closing dropdown menus on `Esc` before other bindings.
/// - Routes configured global chords (help overlay, theme reload, exit, PKGBUILD toggle, comments toggle, sort cycle).
/// - When sort mode changes it persists the preference, re-sorts results, and refreshes details.
/// - Supports menu number shortcuts (1-9) for Options/Panels/Config dropdowns while they are open.
pub(super) fn handle_global_key(
    ke: KeyEvent,
    app: &mut AppState,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    pkgb_tx: &mpsc::UnboundedSender<PackageItem>,
    comments_tx: &mpsc::UnboundedSender<String>,
    query_tx: &mpsc::UnboundedSender<crate::state::QueryInput>,
    pkgb_check_tx: &mpsc::UnboundedSender<PkgbuildCheckRequest>,
) -> Option<bool> {
    // First: handle ESC to close dropdown menus
    if ke.code == KeyCode::Esc
        && let Some(result) = handle_escape(app)
    {
        return Some(result);
    }

    // Keep config-editor mode aligned with package mode for Shift+menu shortcuts.
    if let Some(result) = handle_config_editor_menu_toggle_shortcuts(&ke, app) {
        return Some(result);
    }

    // Second: handle global keybinds (help, theme reload, exit, PKGBUILD, comments, sort)
    if let Some(result) = handle_global_keybinds(
        &ke,
        app,
        details_tx,
        pkgb_tx,
        comments_tx,
        query_tx,
        pkgb_check_tx,
    ) {
        return Some(result);
    }

    // Third: handle numeric menu selection when dropdowns are open
    // Note: menu toggles (Shift+C/O/P) handled in Search Normal mode and not globally
    if let KeyCode::Char(ch) = ke.code
        && ch.is_ascii_digit()
        && ch != '0'
        && let Some(result) = handle_menu_numeric_selection(ch, app, details_tx, query_tx)
    {
        return Some(result);
    }

    None // Key not handled by global shortcuts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn new_app() -> AppState {
        AppState::default()
    }

    #[test]
    /// What: Confirm pressing `Esc` while dropdowns are open closes them without exiting.
    ///
    /// Inputs:
    /// - App state with Options and Sort menus flagged open.
    /// - Synthetic `Esc` key event.
    ///
    /// Output:
    /// - Handler returns `false` and menu flags reset to `false`.
    ///
    /// Details:
    /// - Ensures the early escape branch short-circuits before other global shortcuts.
    fn global_escape_closes_dropdowns() {
        let mut app = new_app();
        app.sort_menu_open = true;
        app.options_menu_open = true;
        app.panels_menu_open = true;
        app.config_menu_open = true;

        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        let (pkgb_check_tx, _pkgb_check_rx) =
            mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();

        let exit = handle_global_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()),
            &mut app,
            &details_tx,
            &pkgb_tx,
            &comments_tx,
            &query_tx,
            &pkgb_check_tx,
        );

        assert_eq!(exit, Some(false));
        assert!(!app.sort_menu_open);
        assert!(!app.options_menu_open);
        assert!(!app.panels_menu_open);
        assert!(!app.config_menu_open);
    }

    #[test]
    /// What: Verify the help overlay shortcut activates the Help modal.
    ///
    /// Inputs:
    /// - Default keymap with `?` as the sole help-overlay shortcut.
    /// - `?` key event with no modifiers.
    ///
    /// Output:
    /// - Handler returns `false` and sets `app.modal` to `Modal::Help`.
    ///
    /// Details:
    /// - Guards the discoverable printable shortcut and prevents stale `F1` defaults.
    fn global_help_overlay_opens_modal() {
        let mut app = new_app();
        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        let (pkgb_check_tx, _pkgb_check_rx) =
            mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();

        assert_eq!(app.keymap.help_overlay.len(), 1);
        assert_eq!(app.keymap.help_overlay[0].code, KeyCode::Char('?'));

        let exit = handle_global_key(
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::empty()),
            &mut app,
            &details_tx,
            &pkgb_tx,
            &comments_tx,
            &query_tx,
            &pkgb_check_tx,
        );

        assert_eq!(exit, Some(false));
        assert!(matches!(app.modal, crate::state::Modal::Help));
    }

    #[test]
    /// What: Ensure the PKGBUILD toggle opens the viewer and requests content.
    ///
    /// Inputs:
    /// - App state with a single selected result.
    /// - `Ctrl+X` key event matching the default `show_pkgbuild` chord.
    ///
    /// Output:
    /// - Handler returns `false`, sets `pkgb_visible`, and sends the selected item through `pkgb_tx`.
    ///
    /// Details:
    /// - Provides regression coverage for the channel send branch when the viewer becomes visible.
    fn global_show_pkgbuild_requests_content() {
        let mut app = new_app();
        app.results = vec![PackageItem {
            name: "ripgrep".into(),
            version: "14.0".into(),
            description: "fast search".into(),
            source: crate::state::Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }];
        app.selected = 0;

        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (pkgb_tx, mut pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        let (pkgb_check_tx, _pkgb_check_rx) =
            mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();

        let exit = handle_global_key(
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
            &mut app,
            &details_tx,
            &pkgb_tx,
            &comments_tx,
            &query_tx,
            &pkgb_check_tx,
        );

        assert_eq!(exit, Some(false));
        assert!(app.pkgb_visible);
        let sent = pkgb_rx.try_recv().expect("pkgb request dispatched");
        assert_eq!(sent.name, "ripgrep");
    }

    #[test]
    /// What: Validate the exit key chord signals the application loop to terminate.
    ///
    /// Inputs:
    /// - Default keymap with `Ctrl+C` bound to exit.
    /// - `Ctrl+C` key event routed through the handler.
    ///
    /// Output:
    /// - Handler returns `true`, indicating the caller should stop processing events.
    ///
    /// Details:
    /// - Provides regression coverage so global exit handling keeps matching the configured chord.
    fn global_exit_chord_requests_shutdown() {
        let mut app = new_app();
        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        let (pkgb_check_tx, _pkgb_check_rx) =
            mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();

        let exit = handle_global_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &mut app,
            &details_tx,
            &pkgb_tx,
            &comments_tx,
            &query_tx,
            &pkgb_check_tx,
        );

        assert_eq!(exit, Some(true));
    }

    /// What: The exit chord asks for confirmation while an operation is running.
    ///
    /// Inputs:
    /// - `executor_running = true`; Ctrl+C pressed twice, with and without a modal open.
    ///
    /// Output:
    /// - First press: no exit, warning toast shown. Second press: exit.
    ///
    /// Details:
    /// - Regression test for A.7: Ctrl+C quit immediately and interrupted pacman.
    #[test]
    fn exit_chord_needs_confirmation_while_operation_runs() {
        for modal_open in [false, true] {
            let mut app = new_app();
            app.executor_running = true;
            if modal_open {
                app.modal = crate::state::Modal::Alert {
                    message: "x".into(),
                };
            }
            let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
            let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
            let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
            let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
            let (pkgb_check_tx, _pkgb_check_rx) =
                mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();
            let press = |app: &mut AppState| {
                handle_global_key(
                    KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                    app,
                    &details_tx,
                    &pkgb_tx,
                    &comments_tx,
                    &query_tx,
                    &pkgb_check_tx,
                )
            };
            assert_eq!(press(&mut app), Some(false), "modal_open={modal_open}");
            assert!(app.toast_message.is_some());
            assert_eq!(press(&mut app), Some(true), "modal_open={modal_open}");
        }
    }

    #[test]
    fn config_editor_allows_config_menu_toggle_shortcut() {
        let mut app = new_app();
        app.app_mode = crate::state::types::AppMode::ConfigEditor;
        let toggle = *app
            .keymap
            .config_menu_toggle
            .first()
            .expect("config_menu_toggle keybind");
        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        let (pkgb_check_tx, _pkgb_check_rx) =
            mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();

        let handled = handle_global_key(
            KeyEvent::new(toggle.code, toggle.mods),
            &mut app,
            &details_tx,
            &pkgb_tx,
            &comments_tx,
            &query_tx,
            &pkgb_check_tx,
        );
        assert_eq!(handled, Some(false));
        assert!(app.config_menu_open);
    }

    #[test]
    fn config_editor_accepts_shift_uppercase_menu_toggle_variant() {
        let mut app = new_app();
        app.app_mode = crate::state::types::AppMode::ConfigEditor;
        let toggle = *app
            .keymap
            .config_menu_toggle
            .first()
            .expect("config_menu_toggle keybind");
        let KeyCode::Char(cfg_ch) = toggle.code else {
            return;
        };
        if !toggle.mods.contains(KeyModifiers::SHIFT) {
            return;
        }
        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        let (pkgb_check_tx, _pkgb_check_rx) =
            mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();

        // Some terminals emit Shift+char as uppercase char without the Shift flag.
        let handled = handle_global_key(
            KeyEvent::new(
                KeyCode::Char(cfg_ch.to_ascii_uppercase()),
                KeyModifiers::NONE,
            ),
            &mut app,
            &details_tx,
            &pkgb_tx,
            &comments_tx,
            &query_tx,
            &pkgb_check_tx,
        );
        assert_eq!(handled, Some(false));
        assert!(app.config_menu_open);
    }

    /// What: Verify the Options menu opens the Pi Scan workspace from Package and News modes.
    ///
    /// Inputs:
    /// - Package-mode item index 4 and News-mode item index 3.
    ///
    /// Output:
    /// - Both selections switch to `AppMode::PiScan` and close the Options menu.
    ///
    /// Details:
    /// - Guards the numbered-key path for the new mode-independent workspace entry.
    #[test]
    fn options_menu_numeric_opens_pi_scan_from_package_and_news() {
        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        for (mode, index) in [
            (crate::state::types::AppMode::Package, 4),
            (crate::state::types::AppMode::News, 3),
        ] {
            let mut app = new_app();
            app.app_mode = mode;
            app.options_menu_open = true;

            let handled = handle_options_menu_numeric(index, &mut app, &details_tx, &query_tx);

            assert_eq!(handled, Some(false));
            assert!(matches!(app.app_mode, crate::state::types::AppMode::PiScan));
            assert!(!app.options_menu_open);
        }
    }

    /// What: Leaving the installed-only view re-runs the query shown in the search box.
    ///
    /// Inputs:
    /// - Installed-only view with query `fd`; the saved all-view list holds results of
    ///   another query (`bat`).
    ///
    /// Output:
    /// - A new query with text `fd` is sent and becomes the latest query id, so the
    ///   saved `bat` list cannot stay on screen as the result of `fd`.
    ///
    /// Details:
    /// - Regression test for A.10. Only the disable path is exercised; enabling runs
    ///   `pacman -Qe` and writes `installed_packages.txt`.
    #[test]
    fn leaving_installed_view_requeries_current_input() {
        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (query_tx, mut query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        let mut app = new_app();
        app.installed_only_mode = true;
        app.input = "fd".into();
        app.results_backup_for_toggle = Some(vec![PackageItem {
            name: "bat".into(),
            version: "1".into(),
            description: String::new(),
            source: crate::state::Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }]);
        let before = app.latest_query_id;

        handle_options_installed_only_toggle(&mut app, &details_tx, &query_tx);

        assert!(!app.installed_only_mode);
        let query = query_rx.try_recv().expect("toggle must re-run the query");
        assert_eq!(query.text, "fd");
        assert_eq!(query.id, app.latest_query_id);
        assert_ne!(app.latest_query_id, before);
        assert!(!crate::logic::results_match_query(&app));
    }

    #[test]
    fn options_menu_numeric_in_config_editor_switches_to_package_mode() {
        let mut app = new_app();
        app.app_mode = crate::state::types::AppMode::ConfigEditor;
        app.options_menu_open = true;
        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        let (pkgb_check_tx, _pkgb_check_rx) =
            mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();

        let handled = handle_global_key(
            KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE),
            &mut app,
            &details_tx,
            &pkgb_tx,
            &comments_tx,
            &query_tx,
            &pkgb_check_tx,
        );

        assert_eq!(handled, Some(false));
        assert!(matches!(
            app.app_mode,
            crate::state::types::AppMode::Package
        ));
    }

    #[test]
    fn options_menu_numeric_in_config_editor_switches_to_news_mode() {
        let mut app = new_app();
        app.app_mode = crate::state::types::AppMode::ConfigEditor;
        app.options_menu_open = true;
        let (details_tx, _details_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel::<PackageItem>();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let (query_tx, _query_rx) = mpsc::unbounded_channel::<crate::state::QueryInput>();
        let (pkgb_check_tx, _pkgb_check_rx) =
            mpsc::unbounded_channel::<crate::state::PkgbuildCheckRequest>();

        let handled = handle_global_key(
            KeyEvent::new(KeyCode::Char('5'), KeyModifiers::NONE),
            &mut app,
            &details_tx,
            &pkgb_tx,
            &comments_tx,
            &query_tx,
            &pkgb_check_tx,
        );

        assert_eq!(handled, Some(false));
        assert!(matches!(app.app_mode, crate::state::types::AppMode::News));
    }
}
