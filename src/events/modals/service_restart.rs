//! Post-transaction service restart selection and auth flow (A.16 wave 1).

use crossterm::event::{KeyCode, KeyEvent};

use crate::logic::services::restart::{
    DiscoveryError, ServiceCandidate, ServiceClass, ServiceDiscovery,
};
use crate::state::{AppState, Modal};

/// What: React to `s` in the post-transaction summary.
///
/// Inputs:
/// - `app`: Application state.
/// - `services`: Discovery result shown in the summary.
/// - `summary`: The summary modal, saved so the restart flow can return to it.
///
/// Output:
/// - Opens `Modal::ServiceRestart`, or shows a toast when there is nothing to offer.
///
/// Details:
/// - No candidates → `no_services_to_restart`; no systemd → `systemd_missing`; failed
///   discovery → `discovery_failed` with the reason (never "no services").
pub(super) fn open_from_summary(
    app: &mut AppState,
    services: &Result<ServiceDiscovery, DiscoveryError>,
    summary: Modal,
) {
    match services {
        Ok(discovery) if discovery.has_selectable() => {
            let selected = discovery.candidates.iter().map(|c| c.preselected).collect();
            app.modal = Modal::ServiceRestart {
                candidates: discovery.candidates.clone(),
                selected,
                cursor: 0,
                confirm_critical: false,
                confirm_scroll: 0,
                return_to: Box::new(summary),
            };
        }
        Ok(_) => {
            app.toast_message = Some(crate::i18n::t(app, "app.toasts.no_services_to_restart"));
            app.modal = summary;
        }
        Err(DiscoveryError::SystemdMissing) => {
            app.toast_message = Some(crate::i18n::t(app, "app.toasts.systemd_missing"));
            app.modal = summary;
        }
        Err(DiscoveryError::Failed(reason)) => {
            app.toast_message = Some(crate::i18n::t_fmt1(
                app,
                "app.modals.service_restart.discovery_failed",
                reason,
            ));
            app.modal = summary;
        }
    }
}

/// What: Whether a candidate row can be selected.
///
/// Inputs:
/// - `candidate`: Row.
///
/// Output:
/// - `false` for Excluded units.
///
/// Details:
/// - Excluded rows are shown for transparency only.
const fn is_selectable(candidate: &ServiceCandidate) -> bool {
    !matches!(candidate.class, ServiceClass::Excluded(_))
}

/// What: Toggle every Normal unit at once.
///
/// Inputs:
/// - `candidates`: Rows.
/// - `selected`: Selection flags (same length).
///
/// Output:
/// - Selects all Normal units, or clears them when all were selected.
///
/// Details:
/// - Never touches Critical or Excluded rows (`a` never selects a Critical unit).
fn toggle_all_normal(candidates: &[ServiceCandidate], selected: &mut [bool]) {
    let normal = || {
        candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.class == ServiceClass::Normal)
            .map(|(i, _)| i)
    };
    let all_selected = normal().all(|i| selected.get(i).copied().unwrap_or(false));
    for i in normal() {
        if let Some(flag) = selected.get_mut(i) {
            *flag = !all_selected;
        }
    }
}

/// What: Selected, selectable units in display order.
///
/// Inputs:
/// - `candidates`: Rows.
/// - `selected`: Selection flags.
///
/// Output:
/// - `(units, any_critical)`.
///
/// Details:
/// - Excluded rows are ignored even if a flag were set.
fn selected_units(candidates: &[ServiceCandidate], selected: &[bool]) -> (Vec<String>, bool) {
    let chosen: Vec<&ServiceCandidate> = candidates
        .iter()
        .zip(selected)
        .filter(|(c, s)| **s && is_selectable(c))
        .map(|(c, _)| c)
        .collect();
    let any_critical = chosen
        .iter()
        .any(|c| matches!(c.class, ServiceClass::Critical(_)));
    (
        chosen.into_iter().map(|c| c.unit.clone()).collect(),
        any_critical,
    )
}

/// What: Number of selected Critical units (rows on the confirmation screen).
///
/// Inputs:
/// - `candidates`: Rows.
/// - `selected`: Selection flags.
///
/// Output:
/// - Count of selected rows whose class is Critical.
///
/// Details:
/// - Bounds the confirmation screen's scroll offset.
fn selected_critical_count(candidates: &[ServiceCandidate], selected: &[bool]) -> usize {
    candidates
        .iter()
        .zip(selected)
        .filter(|(c, s)| **s && matches!(c.class, ServiceClass::Critical(_)))
        .count()
}

/// What: Handle a key in `Modal::ServiceRestart`.
///
/// Inputs:
/// - `ke`: Key event.
/// - `app`: Application state (the modal was taken out of `app.modal`).
/// - `modal`: The `ServiceRestart` modal.
///
/// Output:
/// - `true` (the modal consumes every key).
///
/// Details:
/// - `j`/`k`/Up/Down move, Space toggles, `a` toggles all Normal units, Enter confirms
///   (a second Enter when a Critical unit is selected), Esc goes back (to the list from the
///   critical screen, else to the saved summary).
/// - On the critical confirmation screen `j`/`k`/Up/Down scroll the list of Critical units,
///   so every unit can be read before the second Enter.
/// - Enter is ignored while `app.service_restart_too_small` is set by the renderer.
pub(super) fn handle_service_restart_modal(ke: KeyEvent, app: &mut AppState, modal: Modal) -> bool {
    let Modal::ServiceRestart {
        candidates,
        mut selected,
        mut cursor,
        mut confirm_critical,
        mut confirm_scroll,
        return_to,
    } = modal
    else {
        app.modal = modal;
        return false;
    };
    match ke.code {
        KeyCode::Esc if confirm_critical => {
            confirm_critical = false;
            confirm_scroll = 0;
        }
        KeyCode::Down | KeyCode::Char('j') if confirm_critical => {
            let critical_count = selected_critical_count(&candidates, &selected);
            confirm_scroll = (confirm_scroll + 1).min(critical_count.saturating_sub(1));
        }
        KeyCode::Up | KeyCode::Char('k') if confirm_critical => {
            confirm_scroll = confirm_scroll.saturating_sub(1);
        }
        KeyCode::Esc => {
            app.modal = *return_to;
            return true;
        }
        KeyCode::Down | KeyCode::Char('j') if !confirm_critical => {
            cursor = (cursor + 1).min(candidates.len().saturating_sub(1));
        }
        KeyCode::Up | KeyCode::Char('k') if !confirm_critical => cursor = cursor.saturating_sub(1),
        KeyCode::Char(' ') if !confirm_critical => {
            if let (Some(c), Some(flag)) = (candidates.get(cursor), selected.get_mut(cursor))
                && is_selectable(c)
            {
                *flag = !*flag;
            }
        }
        KeyCode::Char('a') if !confirm_critical => toggle_all_normal(&candidates, &mut selected),
        // The last frame showed no unit row, so nothing may be confirmed unseen.
        KeyCode::Enter | KeyCode::Char('\n' | '\r') if app.service_restart_too_small => {}
        KeyCode::Enter | KeyCode::Char('\n' | '\r') => {
            let (units, any_critical) = selected_units(&candidates, &selected);
            if units.is_empty() {
                app.toast_message = Some(crate::i18n::t(
                    app,
                    "app.modals.service_restart.none_selected",
                ));
            } else if any_critical && !confirm_critical {
                confirm_critical = true;
                confirm_scroll = 0;
            } else {
                app.service_restart_return = Some(*return_to);
                begin_restart_auth(app, units);
                return true;
            }
        }
        _ => {}
    }
    app.modal = Modal::ServiceRestart {
        candidates,
        selected,
        cursor,
        confirm_critical,
        confirm_scroll,
        return_to,
    };
    true
}

/// What: Authenticate for the restart, mirroring the Remove flow.
///
/// Inputs:
/// - `app`: Application state (`service_restart_return` already set).
/// - `units`: Units to restart.
///
/// Output:
/// - Starts the restart, shows the password prompt, or shows an alert.
///
/// Details:
/// - Order: faillock check, interactive handoff (doas is coerced to it), passwordless sudo,
///   then the password prompt (`PasswordPurpose::RestartServices`).
/// - Dry-run still goes through auth like every other action; the command is only echoed.
pub(super) fn begin_restart_auth(app: &mut AppState, units: Vec<String>) {
    let username = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
    if let Some(lockout_msg) = crate::logic::faillock::get_lockout_message_if_locked(&username, app)
    {
        app.service_restart_return = None;
        app.modal = Modal::Alert {
            message: lockout_msg,
        };
        return;
    }
    let settings = crate::theme::settings();
    if crate::logic::password::should_use_interactive_auth_handoff(&settings) {
        match crate::events::try_interactive_auth_handoff() {
            Ok(true) => start_restart_execution(app, units, None),
            Ok(false) => {
                app.service_restart_return = None;
                app.modal = Modal::Alert {
                    message: crate::i18n::t(app, "app.errors.authentication_failed"),
                };
            }
            Err(e) => {
                app.service_restart_return = None;
                app.modal = Modal::Alert { message: e };
            }
        }
    } else if crate::logic::password::resolve_auth_mode(&settings)
        == crate::logic::privilege::AuthMode::PasswordlessOnly
        && crate::logic::password::should_use_passwordless_sudo(&settings)
    {
        start_restart_execution(app, units, None);
    } else {
        app.pending_service_restart_units = Some(units);
        app.modal = Modal::PasswordPrompt {
            purpose: crate::state::modal::PasswordPurpose::RestartServices,
            items: Vec::new(),
            input: crate::state::SecureString::default(),
            cursor: 0,
            error: None,
        };
    }
}

/// What: Open the progress window and queue the restart request.
///
/// Inputs:
/// - `app`: Application state.
/// - `units`: Units to restart.
/// - `password`: Password from the prompt, if any.
///
/// Output:
/// - `Modal::PreflightExec` with `PreflightAction::RestartServices` and a queued
///   `ExecutorRequest::RestartServices`.
///
/// Details:
/// - The tick handler dispatches the request; the executor worker re-checks `is-active`
///   right before building the command.
pub(super) fn start_restart_execution(
    app: &mut AppState,
    units: Vec<String>,
    password: Option<crate::state::SecureString>,
) {
    tracing::info!(
        unit_count = units.len(),
        dry_run = app.dry_run,
        password_provided = password.is_some(),
        "[ServiceRestart] Starting service restart"
    );
    let log_lines = units.iter().map(|u| format!("• {u}")).collect();
    app.modal = Modal::PreflightExec {
        items: Vec::new(),
        action: crate::state::PreflightAction::RestartServices,
        tab: crate::state::PreflightTab::Summary,
        verbose: false,
        log_lines,
        abortable: false,
        header_chips: crate::state::modal::PreflightHeaderChips::default(),
        success: None,
    };
    app.pending_executor_request = Some(crate::install::ExecutorRequest::RestartServices {
        units,
        password,
        dry_run: app.dry_run,
    });
}

/// What: Continue the restart after the password prompt was submitted.
///
/// Inputs:
/// - `app`: Application state.
/// - `password`: Validated password, if any.
///
/// Output:
/// - Starts the restart, or returns to the saved summary when no units are pending.
///
/// Details:
/// - Called from the password prompt handler for `PasswordPurpose::RestartServices`.
pub(super) fn resume_after_password(
    app: &mut AppState,
    password: Option<crate::state::SecureString>,
) {
    match app.pending_service_restart_units.take() {
        Some(units) if !units.is_empty() => start_restart_execution(app, units, password),
        _ => return_to_summary(app),
    }
}

/// What: Show the saved post-summary again (or close the modal when none is saved).
///
/// Inputs:
/// - `app`: Application state.
///
/// Output:
/// - `app.modal` becomes the saved summary; pending restart state is cleared.
///
/// Details:
/// - Used when the password prompt is cancelled and when the restart window closes.
pub(super) fn return_to_summary(app: &mut AppState) {
    app.pending_service_restart_units = None;
    app.modal = app.service_restart_return.take().unwrap_or(Modal::None);
}
