//! System update modal handling.
use crate::logic::distro;
use crate::state::{
    AppState,
    mirrors::{Hit, Mirrors, Picker},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// What: Handle a key in the System Update checklist.
/// Inputs: The active key, app and mutable session choices.
/// Output: True on submission, false on navigation, None for an unrecognized key.
/// Details: All printable letters, including j/k/q, belong to search inside the picker.
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_system_update(
    ke: KeyEvent,
    app: &mut AppState,
    do_mirrors: &mut bool,
    do_pacman: &mut bool,
    force_sync: &mut bool,
    do_aur: &mut bool,
    do_cache: &mut bool,
    mirrors: &mut Mirrors,
    mirror_count: &mut u16,
    cursor: &mut usize,
) -> Option<bool> {
    mirrors.hits.clear();
    if let Some(picker) = &mut mirrors.picker {
        if let Some(action) = picker_key(picker, ke) {
            picker_action(mirrors, do_mirrors, action);
        }
        return Some(false);
    }
    match ke.code {
        KeyCode::Esc | KeyCode::Char('q') => app.modal = crate::state::Modal::None,
        KeyCode::Up | KeyCode::Char('k') => *cursor = move_cursor(*cursor, *do_mirrors, false),
        KeyCode::Down | KeyCode::Char('j') => *cursor = move_cursor(*cursor, *do_mirrors, true),
        KeyCode::Right | KeyCode::Tab if *cursor == 0 => mirrors.open(),
        KeyCode::Left | KeyCode::Right | KeyCode::Tab if *cursor == 1 => *force_sync = !*force_sync,
        KeyCode::Char(' ') => {
            let value = match *cursor {
                0 => do_mirrors,
                1 => do_pacman,
                2 => do_aur,
                3 => do_cache,
                4 => &mut mirrors.remember,
                _ => return None,
            };
            *value = !*value;
        }
        KeyCode::Char('+' | '-') if *cursor == 0 && *do_mirrors && mirrors.uses_count() => {
            let delta = if ke.code == KeyCode::Char('+') { 1 } else { -1 };
            *mirror_count = mirror_count.saturating_add_signed(delta).clamp(1, 200);
        }
        KeyCode::Enter | KeyCode::Char('\n' | '\r') => {
            handle_system_update_enter(
                app,
                *do_mirrors,
                *do_pacman,
                *force_sync,
                *do_aur,
                *do_cache,
                mirrors,
                *mirror_count,
            );
            return Some(true);
        }
        _ => return None,
    }
    Some(false)
}

/// The optional save checkbox follows Mirrors without changing the other action IDs.
fn move_cursor(row: usize, enabled: bool, down: bool) -> usize {
    match (row, enabled, down) {
        (0, true, true) | (1, true, false) => 4,
        (4, _, true) => 1,
        (4, _, false) => 0,
        (_, _, true) => (row + 1).min(3),
        (_, _, false) => row.saturating_sub(1),
    }
}

/// What: Process keys locally to the picker.
/// Inputs: Picker draft and keyboard event.
/// Output: An enclosing action when needed.
/// Details: Search Enter toggles only the match. A second Enter applies the draft.
fn picker_key(p: &mut Picker, key: KeyEvent) -> Option<Hit> {
    match key.code {
        KeyCode::Esc => return Some(Hit::Back),
        KeyCode::Enter | KeyCode::Char('\n' | '\r') if !p.editing => return Some(Hit::Apply),
        KeyCode::Enter | KeyCode::Char('\n' | '\r') => p.toggle_current(),
        KeyCode::Char(' ') if !p.editing => p.toggle_current(),
        KeyCode::Up => p.navigate(-1),
        KeyCode::Down => p.navigate(1),
        KeyCode::PageDown => p.navigate(isize::try_from(p.page).unwrap_or(isize::MAX)),
        KeyCode::PageUp => p.navigate(-isize::try_from(p.page).unwrap_or(isize::MAX)),
        KeyCode::Tab => return Some(Hit::Selected),
        KeyCode::Backspace => p.filter(None),
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && (c.is_alphanumeric() || " -_.'/".contains(c)) =>
        {
            p.filter(Some(c));
        }
        _ => {}
    }
    None
}

/// What: Apply keyboard and pointer actions to one draft.
/// Inputs: Session, enable flag and target from the current frame.
/// Output: Updates the draft or returns to System Update.
/// Details: No settings are written and an empty draft cannot broaden the filter.
fn picker_action(mirrors: &mut Mirrors, enabled: &mut bool, hit: Hit) {
    let Some(p) = &mut mirrors.picker else { return };
    match hit {
        Hit::Back if p.back() => mirrors.picker = None,
        Hit::Apply if p.draft.valid() && !p.unsupported(mirrors.provider) => {
            mirrors.scope = p.draft.clone();
            *enabled = true;
            mirrors.picker = None;
        }
        Hit::Country(name) => {
            if let Some(index) = p.matches().iter().position(|n| **n == name) {
                p.row = index + 1;
            }
            p.toggle(name);
        }
        Hit::Worldwide => p.worldwide(),
        Hit::Search => p.filter(Some('/')),
        Hit::Current => p.toggle_current(),
        Hit::Selected => p.switch_list(),
        _ => {}
    }
}

/// What: Dispatch pointer input using the same handlers as keyboard navigation.
/// Inputs: The current modal, click location, or wheel direction.
/// Output: Mutates only the active System Update dialog.
/// Details: Targets are cleared after changes and rebuilt on the next frame.
pub(in crate::events) fn mouse(app: &mut AppState, x: u16, y: u16, wheel: Option<KeyCode>) {
    let crate::state::Modal::SystemUpdate {
        cursor,
        mirrors,
        do_mirrors,
        ..
    } = &mut app.modal
    else {
        return;
    };
    let key = if let Some(code) = wheel {
        code
    } else {
        let Some((_, hit)) = mirrors
            .hits
            .iter()
            .rev()
            .find(|(r, _)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
            .cloned()
        else {
            return;
        };
        mirrors.hits.clear();
        match hit {
            Hit::Toggle(i) => {
                *cursor = i;
                KeyCode::Char(' ')
            }
            Hit::Edit(i) => {
                *cursor = i;
                KeyCode::Right
            }
            Hit::Count(delta) => {
                *cursor = 0;
                KeyCode::Char(if delta > 0 { '+' } else { '-' })
            }
            other => {
                picker_action(mirrors, do_mirrors, other);
                return;
            }
        }
    };
    let modal = std::mem::take(&mut app.modal);
    super::handlers::handle_system_update_modal(
        KeyEvent::new(key, KeyModifiers::empty()),
        app,
        modal,
    );
}

#[cfg(test)]
mod tests;

/// What: Build and execute system update commands using executor pattern.
///
/// Inputs:
/// - `app`: Mutable application state
/// - `do_mirrors`: Whether to update mirrors
/// - `do_pacman`: Whether to update pacman packages
/// - `force_sync`: Whether to force sync databases (use -Syyu instead of -Syu)
/// - `do_aur`: Whether to update AUR packages
/// - `do_cache`: Whether to clean cache
/// - `mirrors`: Chosen countries and explicit save preference.
/// - `mirror_count`: Number of mirrors to use
///
/// Output:
/// - Stores commands in `pending_update_commands` and transitions to `PasswordPrompt` modal,
///   or `Modal::Alert` if no actions selected
///
/// Details:
/// - Builds command list based on selected options
/// - Shows `PasswordPrompt` modal to get sudo password
/// - Actual execution happens after password is validated in password handler
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
fn handle_system_update_enter(
    app: &mut AppState,
    do_mirrors: bool,
    do_pacman: bool,
    force_sync: bool,
    do_aur: bool,
    do_cache: bool,
    mirrors: &Mirrors,
    mirror_count: u16,
) {
    maybe_show_long_run_auth_preflight_warning(app);

    // Guardrail: refuse to start while the pacman database is locked (dry-run executes nothing)
    if !app.dry_run
        && let Some(message) = crate::events::guardrails::db_lock_alert_message(app)
    {
        tracing::warn!("[SystemUpdate] Blocking update: pacman database is locked");
        app.modal = crate::state::Modal::Alert { message };
        return;
    }

    let mut cmds: Vec<String> = Vec::new();
    let mirror_defaults = (do_mirrors && mirrors.remember && !app.dry_run)
        .then(|| (mirrors.scope.csv(), mirror_count));
    if do_mirrors {
        match distro::mirror_update_command(&mirrors.scope.csv(), mirror_count) {
            Ok(cmd) => cmds.push(cmd),
            Err(msg) => {
                app.modal = crate::state::Modal::Alert { message: msg };
                return;
            }
        }
    }
    if do_pacman {
        let tool = match crate::logic::privilege::active_tool() {
            Ok(t) => t,
            Err(msg) => {
                app.modal = crate::state::Modal::Alert { message: msg };
                return;
            }
        };
        let plan = crate::integrations::arch_toolkit::install::official_update(force_sync);
        cmds.push(crate::logic::privilege::build_privilege_command(
            tool, &plan,
        ));
    }

    // Build AUR command separately so Pacsea preserves conditional execution after pacman.
    let aur_command = do_aur.then(crate::integrations::arch_toolkit::install::aur_update);

    // If both pacman and AUR are selected, store AUR command separately for conditional execution
    // If only AUR is selected, add it to the main command list
    if let Some(aur_cmd) = aur_command {
        if do_pacman {
            // Store AUR command separately - will be executed after pacman if user confirms
            app.pending_aur_update_command = Some(aur_cmd);
        } else {
            // Only AUR selected, add to main command list
            cmds.push(aur_cmd);
        }
    }
    if do_cache {
        let tool = match crate::logic::privilege::active_tool() {
            Ok(t) => t,
            Err(msg) => {
                app.modal = crate::state::Modal::Alert { message: msg };
                return;
            }
        };
        let bin = tool.binary_name();
        cmds.push(crate::logic::privilege::build_privilege_command(
            tool,
            "pacman -Sc --noconfirm",
        ));
        cmds.push(format!("{{ ((command -v paru >/dev/null 2>&1 || {bin} pacman -Qi paru >/dev/null 2>&1) && paru -Sc --noconfirm) || ((command -v yay >/dev/null 2>&1 || {bin} pacman -Qi yay >/dev/null 2>&1) && yay -Sc --noconfirm) || true; }}"));
    }
    if cmds.is_empty() {
        app.modal = crate::state::Modal::Alert {
            message: "No actions selected".to_string(),
        };
        return;
    }

    // In test mode with PACSEA_TEST_OUT, spawn terminal directly to allow tests to verify terminal argument shapes
    // This bypasses the executor pattern which runs commands in PTY
    #[cfg(debug_assertions)]
    if std::env::var("PACSEA_TEST_OUT").is_ok() {
        crate::install::spawn_shell_commands_in_terminal(&cmds);
        app.modal = crate::state::Modal::None;
        return;
    }

    let settings = crate::theme::settings();
    if crate::logic::password::should_use_interactive_auth_handoff(&settings) {
        match crate::events::try_interactive_auth_handoff() {
            Ok(true) => {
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
                app.pending_executor_request = Some(crate::install::ExecutorRequest::Update {
                    commands: cmds,
                    mirror_defaults,
                    password: None,
                    dry_run: app.dry_run,
                    continues_window: false,
                });
            }
            Ok(false) => {
                app.modal = crate::state::Modal::Alert {
                    message: crate::i18n::t(app, "app.errors.authentication_failed"),
                };
            }
            Err(e) => {
                app.modal = crate::state::Modal::Alert { message: e };
            }
        }
        return;
    }

    if crate::logic::password::resolve_auth_mode(&settings)
        == crate::logic::privilege::AuthMode::PasswordlessOnly
        && crate::logic::password::should_use_passwordless_sudo(&settings)
    {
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
        app.pending_executor_request = Some(crate::install::ExecutorRequest::Update {
            commands: cmds,
            mirror_defaults,
            password: None,
            dry_run: app.dry_run,
            continues_window: false,
        });
        return;
    }

    // Store update commands for processing after password prompt.
    app.pending_update_commands = Some(cmds);
    app.pending_mirror_defaults = mirror_defaults;

    // Prompt mode with stdin-capable tools still uses in-app password entry.
    app.modal = crate::state::Modal::PasswordPrompt {
        purpose: crate::state::modal::PasswordPurpose::Update,
        items: Vec::new(), // System update doesn't have package items
        input: crate::state::SecureString::default(),
        cursor: 0,
        error: None,
    };
}

/// What: Show one-time long-run auth preflight guidance for system update flows.
///
/// Inputs:
/// - `app`: Mutable application state.
///
/// Output:
/// - Sets a warning toast and latches the session guard when guidance should be shown.
///
/// Details:
/// - Uses long-run auth readiness evaluation from current settings.
/// - Warning is only shown once per session via `long_run_auth_preflight_warned`.
fn maybe_show_long_run_auth_preflight_warning(app: &mut AppState) {
    let settings = crate::theme::settings();
    let readiness = crate::logic::long_run_auth::evaluate_long_run_auth_readiness(&settings);
    if readiness.should_warn && !app.long_run_auth_preflight_warned {
        app.long_run_auth_preflight_warned = true;
        app.toast_message = Some(crate::logic::long_run_auth::build_long_run_warning_message(
            app,
        ));
        app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(8));
    }
}
