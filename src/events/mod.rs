//! Event handling layer for Pacsea's TUI (modularized).
//!
//! This module re-exports `handle_event` and delegates pane-specific logic
//! and mouse handling to submodules to keep files small and maintainable.

use crossterm::event::{Event as CEvent, KeyCode, KeyEventKind, KeyModifiers};
use tokio::sync::mpsc;

use crate::state::{
    AppState, Focus, PackageItem, PkgbuildCheckRequest, QueryInput, types::AppMode,
};

mod global;
/// TUI-side guardrail helpers (pacman db-lock alerts).
mod guardrails;
/// Install pane event handling.
mod install;
mod modals;
mod mouse;
/// `pane_next` focus cycle that skips empty panes.
mod pane_cycle;
/// Bracketed-paste routing to focused text fields.
mod paste;
/// Optional Pi Scan workspace input handling.
pub mod pi_scan;
mod preflight;
/// Recent packages event handling module.
mod recent;
mod search;
/// Utility functions for event handling.
pub mod utils;

// Re-export open_preflight_modal for use in tests and other modules
pub use search::open_preflight_modal;

// Re-export start_execution for use in install/direct.rs and other modules
pub use preflight::start_execution;

/// What: Perform interactive privilege-tool authentication with a TUI terminal handoff.
///
/// Inputs:
/// - None (resolves the active privilege tool from settings).
///
/// Output:
/// - `Ok(true)` if the user authenticated successfully.
/// - `Ok(false)` if authentication was denied or cancelled.
///
/// # Errors
///
/// Returns `Err` if the terminal cannot be restored/setup or the tool cannot be resolved.
///
/// Details:
/// - Temporarily restores the terminal (leave alternate screen, disable raw mode)
///   so the user can interact with the privilege tool's native prompt (password, fingerprint).
/// - For sudo: runs `sudo -v` which refreshes the credential cache.
/// - For doas: runs `doas true`; works seamlessly with `persist` in `doas.conf`.
///   Without `persist`, the initial auth succeeds but subsequent PTY commands may re-prompt.
/// - Re-enters TUI (alternate screen, raw mode) regardless of auth outcome.
pub fn try_interactive_auth_handoff() -> Result<bool, String> {
    let tool = crate::logic::privilege::active_tool()?;

    crate::app::terminal::restore_terminal()
        .map_err(|e| format!("Failed to restore terminal for interactive auth: {e}"))?;

    let auth_result = crate::logic::privilege::run_interactive_auth(tool);

    if let Err(e) = crate::app::terminal::setup_terminal() {
        tracing::error!(error = %e, "Failed to re-setup terminal after interactive auth");
        return Err(format!("Failed to re-setup terminal: {e}"));
    }

    auth_result
}

/// What: Spawn the `downgrade` tool in an external terminal without Pacsea-managed password piping.
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `items`: Packages to downgrade.
///
/// Output:
/// - `true` if the downgrade was spawned (or an error modal shown); `false` otherwise.
///
/// Details:
/// - Used in interactive auth mode where the external terminal handles privilege authentication.
/// - Builds a `{tool} downgrade <packages>` command (no password piping).
/// - Clears downgrade state and shows a toast message.
pub fn spawn_downgrade_in_terminal(app: &mut AppState, items: &[PackageItem]) -> bool {
    let names: Vec<String> = items.iter().map(|p| p.name.clone()).collect();
    let joined = names.join(" ");

    let tool = match crate::logic::privilege::active_tool() {
        Ok(t) => t,
        Err(msg) => {
            app.modal = crate::state::Modal::Alert { message: msg };
            return true;
        }
    };

    let downgrade_cmd =
        crate::logic::privilege::build_privilege_command(tool, &format!("downgrade {joined}"));
    let cmd = if app.dry_run {
        let quoted = crate::install::shell_single_quote(&downgrade_cmd);
        format!("echo DRY RUN: {quoted}")
    } else {
        format!(
            "if (command -v downgrade >/dev/null 2>&1) || pacman -Qi downgrade >/dev/null 2>&1; then {downgrade_cmd}; else echo 'downgrade tool not found. Install \"downgrade\" package.'; fi"
        )
    };

    if crate::events::utils::refuse_without_terminal(app) {
        return true;
    }

    app.downgrade_list.clear();
    app.downgrade_list_names.clear();
    app.downgrade_state.select(None);

    crate::install::spawn_shell_commands_in_terminal(&[cmd]);

    app.toast_message = Some(crate::i18n::t(app, "app.toasts.downgrade_started"));
    app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));

    true
}

/// What: Dispatch a single terminal event (keyboard/mouse) and mutate the [`AppState`].
///
/// Inputs:
/// - `ev`: Terminal event (key or mouse)
/// - `app`: Mutable application state
/// - `query_tx`: Channel to send search queries
/// - `details_tx`: Channel to request package details
/// - `preview_tx`: Channel to request preview details for Recent
/// - `add_tx`: Channel to enqueue items into the install list
/// - `pkgb_tx`: Channel to request PKGBUILD content for the current selection
/// - `comments_tx`: Channel to request AUR comments for the current selection
/// - `pkgb_check_tx`: Channel to enqueue PKGBUILD check requests (must match a long-lived receiver, e.g. the runtime worker)
///
/// Output:
/// - `true` to signal the application should exit; otherwise `false`.
///
/// Details:
/// - Thin wrapper around [`handle_event_with_pkgbuild_checks`]; callers must pass the same `pkgb_check_tx` wired to the consumer as the interactive app uses.
/// - Handles active modal interactions first (Alert/SystemUpdate/ConfirmInstall/ConfirmRemove/Help/News).
/// - Supports global shortcuts (help overlay, theme reload, exit, PKGBUILD viewer toggle, change sort).
/// - Delegates pane-specific handling to `search`, `recent`, and `install` submodules.
#[allow(clippy::too_many_arguments)]
pub fn handle_event(
    ev: &CEvent,
    app: &mut AppState,
    query_tx: &mpsc::UnboundedSender<QueryInput>,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    preview_tx: &mpsc::UnboundedSender<PackageItem>,
    add_tx: &mpsc::UnboundedSender<PackageItem>,
    pkgb_tx: &mpsc::UnboundedSender<PackageItem>,
    comments_tx: &mpsc::UnboundedSender<String>,
    pkgb_check_tx: &mpsc::UnboundedSender<PkgbuildCheckRequest>,
) -> bool {
    handle_event_with_pkgbuild_checks(
        ev,
        app,
        query_tx,
        details_tx,
        preview_tx,
        add_tx,
        pkgb_tx,
        comments_tx,
        pkgb_check_tx,
    )
}

/// What: Disarm double-x on every key except a plain x or shifted X.
///
/// Inputs: Key event and active workspace state.
///
/// Output: Clears the pending cancellation for other keys.
///
/// Details: Runs before global and modal routing, so keys consumed by Help still disarm it.
fn disarm_pi_scan_cancel_on_other_key(ke: &crossterm::event::KeyEvent, app: &mut AppState) {
    if app.app_mode == AppMode::PiScan
        && !matches!(
            (ke.code, ke.modifiers),
            (KeyCode::Char('x'), crossterm::event::KeyModifiers::NONE)
                | (KeyCode::Char('X'), crossterm::event::KeyModifiers::SHIFT)
        )
    {
        app.pi_scan.cancel_armed = None;
    }
}

/// What: Report whether a focused Pi Scan text field owns one printable key.
///
/// Inputs:
/// - `ke`: Pressed terminal key.
/// - `app`: Current application and wizard focus state.
///
/// Output:
/// - `true` when the key must reach wizard editing before global printable chords.
///
/// Details:
/// - This gives field text precedence over the global `?` help chord without affecting
///   non-printable global exit or reload shortcuts.
fn pi_scan_text_field_owns_printable_key(ke: &crossterm::event::KeyEvent, app: &AppState) -> bool {
    matches!(app.app_mode, AppMode::PiScan)
        && matches!(app.modal, crate::state::Modal::None)
        && app
            .pi_scan
            .wizard
            .as_ref()
            .is_some_and(crate::state::PiScanSetupWizardState::focuses_text_field)
        && matches!(ke.code, KeyCode::Char(character) if !character.is_control())
        && (ke.modifiers.is_empty() || ke.modifiers == KeyModifiers::SHIFT)
}

/// What: Give an open config popup precedence over printable global shortcuts.
///
/// Inputs: Key event and current application/editor state.
///
/// Output: Whether the popup owns this printable key.
///
/// Details: Recording remains intercepted earlier; list/search global shortcuts are unchanged.
fn config_editor_popup_owns_printable_key(ke: &crossterm::event::KeyEvent, app: &AppState) -> bool {
    matches!(app.app_mode, AppMode::ConfigEditor)
        && matches!(app.modal, crate::state::Modal::None)
        && app.config_editor_state.popup.is_some()
        && matches!(ke.code, KeyCode::Char(ch) if !ch.is_control())
        && (ke.modifiers.is_empty() || ke.modifiers == KeyModifiers::SHIFT)
}

#[allow(clippy::too_many_arguments)]
/// What: Event dispatcher variant that includes PKGBUILD checks channel wiring.
pub fn handle_event_with_pkgbuild_checks(
    ev: &CEvent,
    app: &mut AppState,
    query_tx: &mpsc::UnboundedSender<QueryInput>,
    details_tx: &mpsc::UnboundedSender<PackageItem>,
    preview_tx: &mpsc::UnboundedSender<PackageItem>,
    add_tx: &mpsc::UnboundedSender<PackageItem>,
    pkgb_tx: &mpsc::UnboundedSender<PackageItem>,
    comments_tx: &mpsc::UnboundedSender<String>,
    pkgb_check_tx: &mpsc::UnboundedSender<PkgbuildCheckRequest>,
) -> bool {
    if let CEvent::Key(ke) = ev {
        if ke.kind != KeyEventKind::Press {
            return false;
        }

        // Log Ctrl+T for debugging
        if ke.code == KeyCode::Char('t') && ke.modifiers.contains(KeyModifiers::CONTROL) {
            tracing::debug!(
                "[Event] Ctrl+T key event: code={:?}, mods={:?}, modal={:?}, focus={:?}",
                ke.code,
                ke.modifiers,
                app.modal,
                app.focus
            );
        }

        // While the config editor's key-chord popup is recording, the next
        // key event must reach the capture handler verbatim — including
        // chords that normally match global shortcuts (help, exit, menus).
        if matches!(app.app_mode, AppMode::ConfigEditor)
            && app.config_editor_state.popup.as_ref().is_some_and(|p| {
                matches!(
                    p.kind,
                    crate::state::EditPopupKind::KeyChord { capturing: true }
                )
            })
        {
            modals::handle_config_editor_mode_key(*ke, app);
            return false;
        }

        if config_editor_popup_owns_printable_key(ke, app) {
            modals::handle_config_editor_mode_key(*ke, app);
            return false;
        }

        disarm_pi_scan_cancel_on_other_key(ke, app);

        // A focused Pi Scan text field owns printable input before the global
        // help chord so `?` remains ordinary field content.
        if pi_scan_text_field_owns_printable_key(ke, app) {
            pi_scan::handle_key(*ke, app);
            return false;
        }

        // Check for global keybinds first (even when preflight is open)
        // This allows global shortcuts like Ctrl+T to work regardless of modal state
        if let Some(should_exit) = global::handle_global_key(
            *ke,
            app,
            details_tx,
            pkgb_tx,
            comments_tx,
            query_tx,
            pkgb_check_tx,
        ) {
            if ke.code == KeyCode::Char('t') && ke.modifiers.contains(KeyModifiers::CONTROL) {
                tracing::debug!(
                    "[Event] Global handler returned should_exit={}",
                    should_exit
                );
            }
            if should_exit {
                return true; // Exit requested
            }
            // Key was handled by global shortcuts, don't process further
            return false;
        }

        // Log if Ctrl+T wasn't handled by global handler
        if ke.code == KeyCode::Char('t') && ke.modifiers.contains(KeyModifiers::CONTROL) {
            tracing::warn!(
                "[Event] Ctrl+T was NOT handled by global handler, continuing to other handlers"
            );
        }

        // Handle Preflight modal (it's the largest)
        if matches!(app.modal, crate::state::Modal::Preflight { .. }) {
            return preflight::handle_preflight_key(*ke, app);
        }

        // Handle all other modals
        if modals::handle_modal_key(*ke, app, add_tx) {
            return false;
        }

        // If any modal remains open after handling above, consume the key to prevent main window interaction
        if !matches!(app.modal, crate::state::Modal::None) {
            return false;
        }

        // Pi Scan is a first-class keyboard workspace.
        if matches!(app.app_mode, AppMode::PiScan) {
            pi_scan::handle_key(*ke, app);
            return false;
        }

        // Config editor is now a first-class app mode (not a modal wrapper).
        if matches!(app.app_mode, AppMode::ConfigEditor) {
            modals::handle_config_editor_mode_key(*ke, app);
            return false;
        }

        // Pane-specific handling (Search, Recent, Install)
        // Recent pane focused
        if matches!(app.focus, Focus::Recent) {
            let should_exit =
                recent::handle_recent_key(*ke, app, query_tx, details_tx, preview_tx, add_tx);
            return should_exit;
        }

        // Install pane focused
        if matches!(app.focus, Focus::Install) {
            let should_exit = install::handle_install_key(*ke, app, details_tx, preview_tx, add_tx);
            return should_exit;
        }

        // Search pane focused (delegated)
        if matches!(app.focus, Focus::Search) {
            let should_exit = search::handle_search_key(
                *ke,
                app,
                query_tx,
                details_tx,
                add_tx,
                preview_tx,
                comments_tx,
            );
            return should_exit;
        }

        // Fallback: not handled
        return false;
    }

    // Bracketed paste: insert as text into a focused field, never as keys (A.3).
    if let CEvent::Paste(text) = ev {
        paste::handle_paste(text, app, query_tx);
        return false;
    }

    // Mouse handling delegated
    if let CEvent::Mouse(m) = ev {
        return mouse::handle_mouse_event_with_pkgbuild_checks(
            *m,
            app,
            details_tx,
            preview_tx,
            add_tx,
            pkgb_tx,
            comments_tx,
            query_tx,
            pkgb_check_tx,
        );
    }
    false
}

#[cfg(all(test, not(target_os = "windows")))]
mod tests {
    use super::*;

    /// A `ClosingPiScan` modal captures printable keys even when a wizard field has focus.
    #[test]
    fn closing_pi_scan_prevents_wizard_text_editing() {
        let mut app = AppState {
            app_mode: AppMode::PiScan,
            ..AppState::default()
        };
        app.pi_scan.begin_setup_wizard(true);
        let wizard = app.pi_scan.wizard.as_mut().expect("wizard");
        wizard.step = crate::state::PiScanSetupStep::PiReadiness;
        wizard.focus = 0;
        wizard.candidate.binary.clear();
        app.modal = crate::state::Modal::ClosingPiScan;
        let (qtx, _qrx) = mpsc::unbounded_channel();
        let (dtx, _drx) = mpsc::unbounded_channel();
        let (ptx, _prx) = mpsc::unbounded_channel();
        let (atx, _arx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel();
        let (pkgb_check_tx, _pkgb_check_rx) = mpsc::unbounded_channel();
        assert!(!handle_event_with_pkgbuild_checks(
            &CEvent::Key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)),
            &mut app,
            &qtx,
            &dtx,
            &ptx,
            &atx,
            &pkgb_tx,
            &comments_tx,
            &pkgb_check_tx,
        ));
        assert_eq!(
            app.pi_scan
                .wizard
                .as_ref()
                .expect("wizard")
                .candidate
                .binary,
            ""
        );
        assert!(matches!(app.modal, crate::state::Modal::ClosingPiScan));
    }

    /// What: A bracketed paste reaches the search box as text through the dispatcher.
    ///
    /// Inputs:
    /// - Search insert mode with query `nano`; `Event::Paste("zz\n")`.
    ///
    /// Output:
    /// - Query `nanozz`, no modal opened, no exit requested.
    ///
    /// Details:
    /// - Regression test for A.3: paste events were dropped, and without
    ///   bracketed paste the newline opened the install preflight.
    #[test]
    fn paste_event_is_inserted_as_text() {
        let mut app = AppState {
            focus: Focus::Search,
            search_normal_mode: false,
            input: "nano".into(),
            ..AppState::default()
        };
        let (qtx, _qrx) = mpsc::unbounded_channel();
        let (dtx, _drx) = mpsc::unbounded_channel();
        let (ptx, _prx) = mpsc::unbounded_channel();
        let (atx, _arx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel();
        let (pkgb_check_tx, _pkgb_check_rx) = mpsc::unbounded_channel();
        assert!(!handle_event_with_pkgbuild_checks(
            &CEvent::Paste("zz\n".into()),
            &mut app,
            &qtx,
            &dtx,
            &ptx,
            &atx,
            &pkgb_tx,
            &comments_tx,
            &pkgb_check_tx,
        ));
        assert_eq!(app.input, "nanozz");
        assert!(matches!(app.modal, crate::state::Modal::None));
    }

    /// Only plain x and shifted X retain a pending scan cancellation through global routing.
    #[test]
    fn modified_cancel_key_and_other_key_disarm() {
        let mut app = AppState {
            app_mode: AppMode::PiScan,
            ..AppState::default()
        };
        app.pi_scan.cancel_armed = Some(77);
        disarm_pi_scan_cancel_on_other_key(
            &KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT),
            &mut app,
        );
        assert!(app.pi_scan.cancel_armed.is_none());
        app.pi_scan.cancel_armed = Some(77);
        disarm_pi_scan_cancel_on_other_key(
            &KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT),
            &mut app,
        );
        assert_eq!(app.pi_scan.cancel_armed, Some(77));
        disarm_pi_scan_cancel_on_other_key(
            &KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
            &mut app,
        );
        assert!(app.pi_scan.cancel_armed.is_none());
    }
    use crossterm::event::{
        Event as CEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    };
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    #[test]
    /// What: Ensure the system update action invokes `xfce4-terminal` with the expected command separator.
    ///
    /// Inputs:
    /// - Shimmed `xfce4-terminal` placed on `PATH`, mouse clicks to open Options → Update System, and `Enter` key event.
    ///
    /// Output:
    /// - Captured arguments begin with `--command` followed by `bash -lc ...`.
    ///
    /// Details:
    /// - Uses environment overrides plus a fake terminal script to observe the spawn command safely.
    fn ui_options_update_system_enter_triggers_xfce4_args_shape() {
        let _guard = crate::global_test_mutex_lock();
        // fake xfce4-terminal
        let mut dir: PathBuf = std::env::temp_dir();
        dir.push(format!(
            "pacsea_test_term_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create test directory");
        let mut out_path = dir.clone();
        out_path.push("args.txt");
        let mut term_path = dir.clone();
        term_path.push("xfce4-terminal");
        let script = "#!/bin/sh\n: > \"$PACSEA_TEST_OUT\"\nfor a in \"$@\"; do printf '%s\n' \"$a\" >> \"$PACSEA_TEST_OUT\"; done\n";
        fs::write(&term_path, script.as_bytes()).expect("Failed to write test terminal script");
        let mut perms = fs::metadata(&term_path)
            .expect("Failed to read test terminal script metadata")
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&term_path, perms)
            .expect("Failed to set test terminal script permissions");
        let orig_path = std::env::var_os("PATH");
        // Prepend our fake terminal directory to PATH to ensure xfce4-terminal is found first
        let combined_path = std::env::var("PATH").map_or_else(
            |_| dir.display().to_string(),
            |p| format!("{}:{p}", dir.display()),
        );
        unsafe {
            std::env::set_var("PATH", combined_path);
            std::env::set_var("PACSEA_TEST_OUT", out_path.display().to_string());
            std::env::set_var("PACSEA_TEST_HEADLESS", "1");
        }

        let mut app = AppState::default();
        let (qtx, _qrx) = mpsc::unbounded_channel();
        let (dtx, _drx) = mpsc::unbounded_channel();
        let (ptx, _prx) = mpsc::unbounded_channel();
        let (atx, _arx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (pkgb_check_tx, _pkgb_check_rx) = mpsc::unbounded_channel::<PkgbuildCheckRequest>();
        app.options_button_rect = Some((5, 5, 10, 1));
        let click_options = CEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 6,
            row: 5,
            modifiers: KeyModifiers::empty(),
        });
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let _ = super::handle_event(
            &click_options,
            &mut app,
            &qtx,
            &dtx,
            &ptx,
            &atx,
            &pkgb_tx,
            &comments_tx,
            &pkgb_check_tx,
        );
        assert!(app.options_menu_open);
        app.options_menu_rect = Some((5, 6, 20, 3));
        let click_menu_update = CEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 6,
            row: 7,
            modifiers: KeyModifiers::empty(),
        });
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let _ = super::handle_event(
            &click_menu_update,
            &mut app,
            &qtx,
            &dtx,
            &ptx,
            &atx,
            &pkgb_tx,
            &comments_tx,
            &pkgb_check_tx,
        );
        let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let _ = super::handle_event(
            &enter,
            &mut app,
            &qtx,
            &dtx,
            &ptx,
            &atx,
            &pkgb_tx,
            &comments_tx,
            &pkgb_check_tx,
        );
        // Wait for file to be created with retries
        let mut attempts = 0;
        while !out_path.exists() && attempts < 50 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            attempts += 1;
        }
        // Give the process time to complete writing to avoid race conditions with other tests
        std::thread::sleep(std::time::Duration::from_millis(100));
        let body = fs::read_to_string(&out_path).expect("fake terminal args file written");
        let lines: Vec<&str> = body.lines().collect();
        // Verify that xfce4-terminal was actually used by checking for --command argument
        // (xfce4-terminal is the only terminal that uses --command format)
        // Find the last --command to handle cases where multiple spawns might have occurred
        let command_idx = lines.iter().rposition(|&l| l == "--command");
        if command_idx.is_none() {
            // If --command wasn't found, xfce4-terminal wasn't used (another terminal was chosen)
            // This can happen when other terminals are on PATH and chosen first
            eprintln!(
                "Warning: xfce4-terminal was not used (no --command found, got: {lines:?}), skipping xfce4-specific assertion"
            );
            unsafe {
                if let Some(v) = orig_path {
                    std::env::set_var("PATH", v);
                } else {
                    std::env::remove_var("PATH");
                }
                std::env::remove_var("PACSEA_TEST_OUT");
            }
            return;
        }
        let command_idx = command_idx.expect("command_idx should be Some after is_none() check");
        assert!(
            command_idx + 1 < lines.len(),
            "--command found at index {command_idx} but no following argument. Lines: {lines:?}"
        );
        assert!(
            lines[command_idx + 1].starts_with("bash -lc "),
            "Expected argument after --command to start with 'bash -lc ', got: '{}'. All lines: {:?}",
            lines[command_idx + 1],
            lines
        );
        unsafe {
            if let Some(v) = orig_path {
                std::env::set_var("PATH", v);
            } else {
                std::env::remove_var("PATH");
            }
            std::env::remove_var("PACSEA_TEST_OUT");
        }
    }

    #[test]
    /// What: Validate optional dependency rows reflect installed editors/terminals and X11-specific tooling.
    ///
    /// Inputs:
    /// - Temporary `PATH` exposing `nvim` and `kitty`, with `WAYLAND_DISPLAY` cleared to emulate X11.
    ///
    /// Output:
    /// - Optional deps list shows installed entries as non-selectable and missing tooling as selectable rows for clipboard/mirror/AUR helpers.
    ///
    /// Details:
    /// - Drives the Options menu to render optional dependencies while observing row attributes.
    fn optional_deps_rows_reflect_installed_and_x11_and_reflector() {
        let _guard = crate::global_test_mutex_lock();
        let (dir, orig_path, orig_wl) = setup_test_executables();
        let (mut app, channels) = setup_app_with_translations();
        open_optional_deps_modal(&mut app, &channels);

        verify_optional_deps_rows(&app.modal);
        teardown_test_environment(orig_path, orig_wl, &dir);
    }

    /// What: Setup test executables and environment for optional deps test.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Returns (`temp_dir`, `original_path`, `original_wayland_display`) for cleanup.
    ///
    /// Details:
    /// - Creates `nvim` and `kitty` executables, sets `PATH`, clears `WAYLAND_DISPLAY`.
    fn setup_test_executables() -> (
        std::path::PathBuf,
        Option<std::ffi::OsString>,
        Option<std::ffi::OsString>,
    ) {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::path::PathBuf;

        let mut dir: PathBuf = std::env::temp_dir();
        dir.push(format!(
            "pacsea_test_optional_deps_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&dir);

        let make_exec = |name: &str| {
            let mut p = dir.clone();
            p.push(name);
            fs::write(&p, b"#!/bin/sh\nexit 0\n").expect("Failed to write test executable stub");
            let mut perms = fs::metadata(&p)
                .expect("Failed to read test executable stub metadata")
                .permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).expect("Failed to set test executable stub permissions");
        };

        make_exec("nvim");
        make_exec("kitty");

        let orig_path = std::env::var_os("PATH");
        unsafe {
            std::env::set_var("PATH", dir.display().to_string());
            std::env::set_var("PACSEA_TEST_HEADLESS", "1");
        };
        let orig_wl = std::env::var_os("WAYLAND_DISPLAY");
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
        (dir, orig_path, orig_wl)
    }

    /// Type alias for application communication channels tuple.
    ///
    /// Contains 7 `UnboundedSender` channels for query, details, preview, add, pkgbuild, comments, and PKGBUILD checks.
    type AppChannels = (
        tokio::sync::mpsc::UnboundedSender<QueryInput>,
        tokio::sync::mpsc::UnboundedSender<PackageItem>,
        tokio::sync::mpsc::UnboundedSender<PackageItem>,
        tokio::sync::mpsc::UnboundedSender<PackageItem>,
        tokio::sync::mpsc::UnboundedSender<PackageItem>,
        tokio::sync::mpsc::UnboundedSender<String>,
        tokio::sync::mpsc::UnboundedSender<PkgbuildCheckRequest>,
    );

    /// Type alias for setup app result tuple.
    ///
    /// Contains `AppState` and `AppChannels`.
    type SetupAppResult = (AppState, AppChannels);

    /// What: Setup app state with translations and return channels.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Returns (`app_state`, `channels` tuple).
    ///
    /// Details:
    /// - Initializes translations for optional deps categories.
    fn setup_app_with_translations() -> SetupAppResult {
        use std::collections::HashMap;
        let mut app = AppState::default();
        let mut translations = HashMap::new();
        translations.insert(
            "app.optional_deps.categories.editor".to_string(),
            "Editor".to_string(),
        );
        translations.insert(
            "app.optional_deps.categories.terminal".to_string(),
            "Terminal".to_string(),
        );
        translations.insert(
            "app.optional_deps.categories.clipboard".to_string(),
            "Clipboard".to_string(),
        );
        translations.insert(
            "app.optional_deps.categories.aur_helper".to_string(),
            "AUR Helper".to_string(),
        );
        translations.insert(
            "app.optional_deps.categories.security".to_string(),
            "Security".to_string(),
        );
        app.translations.clone_from(&translations);
        app.translations_fallback = translations;
        let (qtx, _qrx) = mpsc::unbounded_channel();
        let (dtx, _drx) = mpsc::unbounded_channel();
        let (ptx, _prx) = mpsc::unbounded_channel();
        let (atx, _arx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel();
        let (pkgb_check_tx, _pkgb_check_rx) = mpsc::unbounded_channel::<PkgbuildCheckRequest>();
        (
            app,
            (qtx, dtx, ptx, atx, pkgb_tx, comments_tx, pkgb_check_tx),
        )
    }

    /// What: Open optional deps modal via UI interactions.
    ///
    /// Inputs:
    /// - `app`: Mutable application state
    /// - `channels`: Tuple of channel senders for event handling
    ///
    /// Output: None (modifies app state).
    ///
    /// Details:
    /// - Clicks options button, then presses '4' to open Optional Deps.
    fn open_optional_deps_modal(app: &mut AppState, channels: &AppChannels) {
        app.options_button_rect = Some((5, 5, 12, 1));
        let click_options = CEvent::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 6,
            row: 5,
            modifiers: KeyModifiers::empty(),
        });
        let _ = super::handle_event(
            &click_options,
            app,
            &channels.0,
            &channels.1,
            &channels.2,
            &channels.3,
            &channels.4,
            &channels.5,
            &channels.6,
        );
        assert!(app.options_menu_open);

        // In Package mode, TUI Optional Deps is at index 3 (key '3')
        // In News mode, TUI Optional Deps is at index 2 (key '2')
        // Since tests default to Package mode, use '3'
        let mut key_three_event =
            crossterm::event::KeyEvent::new(KeyCode::Char('3'), KeyModifiers::empty());
        key_three_event.kind = KeyEventKind::Press;
        let key_three = CEvent::Key(key_three_event);
        let _ = super::handle_event(
            &key_three,
            app,
            &channels.0,
            &channels.1,
            &channels.2,
            &channels.3,
            &channels.4,
            &channels.5,
            &channels.6,
        );
    }

    /// What: Verify optional deps rows match expected state.
    ///
    /// Inputs:
    /// - `modal`: Modal state to verify
    ///
    /// Output: None (panics on assertion failure).
    ///
    /// Details:
    /// - Checks editor, terminal, clipboard, mirrors, and AUR helper rows.
    fn verify_optional_deps_rows(modal: &crate::state::Modal) {
        match modal {
            crate::state::Modal::OptionalDeps { rows, .. } => {
                let find = |prefix: &str| rows.iter().find(|r| r.label.starts_with(prefix));

                let ed = find("Editor: nvim").expect("editor row nvim");
                assert!(ed.installed, "nvim should be marked installed");
                assert!(!ed.selectable, "installed editor should not be selectable");

                let term = find("Terminal: kitty").expect("terminal row kitty");
                assert!(term.installed, "kitty should be marked installed");
                assert!(
                    !term.selectable,
                    "installed terminal should not be selectable"
                );

                let clip = find("Clipboard: xclip").expect("clipboard xclip row");
                assert!(
                    !clip.installed,
                    "xclip should not appear installed by default"
                );
                assert!(
                    clip.selectable,
                    "xclip should be selectable when not installed"
                );
                assert_eq!(clip.note.as_deref(), Some("X11"));

                let mirrors = find("Mirrors: reflector").expect("reflector row");
                assert!(
                    !mirrors.installed,
                    "reflector should not be installed by default"
                );
                assert!(mirrors.selectable, "reflector should be selectable");

                let paru = find("AUR Helper: paru").expect("paru row");
                assert!(!paru.installed);
                assert!(paru.selectable);
                let yay = find("AUR Helper: yay").expect("yay row");
                assert!(!yay.installed);
                assert!(yay.selectable);
            }
            other => panic!("Expected OptionalDeps modal, got {other:?}"),
        }
    }

    /// What: Restore environment and cleanup test directory.
    ///
    /// Inputs:
    /// - `orig_path`: Original `PATH` value to restore
    /// - `orig_wl`: Original `WAYLAND_DISPLAY` value to restore
    /// - `dir`: Temporary directory to remove
    ///
    /// Output: None.
    ///
    /// Details:
    /// - Restores `PATH` and `WAYLAND_DISPLAY`, removes temp directory.
    fn teardown_test_environment(
        orig_path: Option<std::ffi::OsString>,
        orig_wl: Option<std::ffi::OsString>,
        dir: &std::path::PathBuf,
    ) {
        unsafe {
            if let Some(v) = orig_path {
                std::env::set_var("PATH", v);
            } else {
                std::env::remove_var("PATH");
            }
            if let Some(v) = orig_wl {
                std::env::set_var("WAYLAND_DISPLAY", v);
            } else {
                std::env::remove_var("WAYLAND_DISPLAY");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    /// What: Optional Deps shows Wayland clipboard (`wl-clipboard`) when `WAYLAND_DISPLAY` is set
    ///
    /// - Setup: Empty PATH; set `WAYLAND_DISPLAY`
    /// - Expect: A row "Clipboard: wl-clipboard" with note "Wayland", not installed and selectable
    fn optional_deps_rows_wayland_shows_wl_clipboard() {
        use std::collections::HashMap;
        use std::fs;
        use std::path::PathBuf;
        let _guard = crate::global_test_mutex_lock();

        // Temp PATH directory (empty)
        let mut dir: PathBuf = std::env::temp_dir();
        dir.push(format!(
            "pacsea_test_optional_deps_wl_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&dir);

        let orig_path = std::env::var_os("PATH");
        unsafe {
            std::env::set_var("PATH", dir.display().to_string());
            std::env::set_var("PACSEA_TEST_HEADLESS", "1");
        };
        let orig_wl = std::env::var_os("WAYLAND_DISPLAY");
        unsafe { std::env::set_var("WAYLAND_DISPLAY", "1") };

        let mut app = AppState::default();
        // Initialize i18n translations for optional deps
        let mut translations = HashMap::new();
        translations.insert(
            "app.optional_deps.categories.editor".to_string(),
            "Editor".to_string(),
        );
        translations.insert(
            "app.optional_deps.categories.terminal".to_string(),
            "Terminal".to_string(),
        );
        translations.insert(
            "app.optional_deps.categories.clipboard".to_string(),
            "Clipboard".to_string(),
        );
        translations.insert(
            "app.optional_deps.categories.aur_helper".to_string(),
            "AUR Helper".to_string(),
        );
        translations.insert(
            "app.optional_deps.categories.security".to_string(),
            "Security".to_string(),
        );
        app.translations.clone_from(&translations);
        app.translations_fallback = translations;
        let (qtx, _qrx) = mpsc::unbounded_channel();
        let (dtx, _drx) = mpsc::unbounded_channel();
        let (ptx, _prx) = mpsc::unbounded_channel();
        let (atx, _arx) = mpsc::unbounded_channel();
        let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
        let (pkgb_check_tx, _pkgb_check_rx) = mpsc::unbounded_channel::<PkgbuildCheckRequest>();

        // Open Options via click
        app.options_button_rect = Some((5, 5, 12, 1));
        let click_options = CEvent::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 6,
            row: 5,
            modifiers: KeyModifiers::empty(),
        });
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let _ = super::handle_event(
            &click_options,
            &mut app,
            &qtx,
            &dtx,
            &ptx,
            &atx,
            &pkgb_tx,
            &comments_tx,
            &pkgb_check_tx,
        );
        assert!(app.options_menu_open);

        // Press '3' to open Optional Deps (Package mode: List installed=1, Update system=2, TUI Optional Deps=3, News management=4)
        let mut key_three_event =
            crossterm::event::KeyEvent::new(KeyCode::Char('3'), KeyModifiers::empty());
        key_three_event.kind = KeyEventKind::Press;
        let key_three = CEvent::Key(key_three_event);
        let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
        let _ = super::handle_event(
            &key_three,
            &mut app,
            &qtx,
            &dtx,
            &ptx,
            &atx,
            &pkgb_tx,
            &comments_tx,
            &pkgb_check_tx,
        );

        match &app.modal {
            crate::state::Modal::OptionalDeps { rows, .. } => {
                let clip = rows
                    .iter()
                    .find(|r| r.label.starts_with("Clipboard: wl-clipboard"))
                    .expect("wl-clipboard row");
                assert_eq!(clip.note.as_deref(), Some("Wayland"));
                assert!(!clip.installed);
                assert!(clip.selectable);
                // Ensure xclip is not presented when Wayland is active
                assert!(
                    !rows.iter().any(|r| r.label.starts_with("Clipboard: xclip")),
                    "xclip should not be listed on Wayland"
                );
            }
            other => panic!("Expected OptionalDeps modal, got {other:?}"),
        }

        // Restore env and cleanup
        unsafe {
            if let Some(v) = orig_path {
                std::env::set_var("PATH", v);
            } else {
                std::env::remove_var("PATH");
            }
            if let Some(v) = orig_wl {
                std::env::set_var("WAYLAND_DISPLAY", v);
            } else {
                std::env::remove_var("WAYLAND_DISPLAY");
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    /// What: Without a terminal emulator, a downgrade keeps its queued packages.
    ///
    /// Inputs:
    /// - `PATH` with only a fake `sudo`; one package in the downgrade list.
    ///
    /// Output:
    /// - The downgrade list still holds the package and the "no terminal" toast shows.
    ///
    /// Details:
    /// - Regression test for the Sol review of A.11: nothing runs without a terminal, but
    ///   the queue used to be cleared anyway.
    fn downgrade_without_terminal_keeps_queue() {
        let _guard = crate::global_test_mutex_lock();
        let dir = std::env::temp_dir().join(format!(
            "pacsea_test_downgrade_no_term_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create test directory");
        std::os::unix::fs::symlink("/usr/bin/true", dir.join("sudo")).expect("link sudo");
        let orig_path = std::env::var_os("PATH");
        unsafe {
            std::env::set_var("PATH", dir.display().to_string());
            std::env::set_var("PACSEA_TEST_OUT", dir.join("unused").display().to_string());
        }
        let item = PackageItem {
            name: "nano".to_string(),
            version: "1".to_string(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "core".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };
        let mut app = AppState {
            downgrade_list: vec![item.clone()],
            ..AppState::default()
        };
        let handled = super::spawn_downgrade_in_terminal(&mut app, &[item]);
        unsafe {
            if let Some(v) = orig_path {
                std::env::set_var("PATH", v);
            } else {
                std::env::remove_var("PATH");
            }
            std::env::remove_var("PACSEA_TEST_OUT");
        }
        let _ = crate::install::take_no_terminal_notice();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(handled);
        assert_eq!(app.downgrade_list.len(), 1, "queue was cleared");
        assert!(app.toast_message.is_some(), "missing no-terminal toast");
    }
}
