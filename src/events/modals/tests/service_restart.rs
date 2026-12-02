//! Tests for the post-transaction service restart dialog (A.16 wave 1).

use crossterm::event::{KeyCode, KeyModifiers};
use tokio::sync::mpsc;

use crate::logic::services::restart::{
    CriticalReason, DiscoveryError, ExcludedReason, ServiceCandidate, ServiceClass,
    ServiceDiscovery,
};
use crate::logic::summary::Coverage;
use crate::state::modal::PasswordPurpose;
use crate::state::{AppState, Modal, PackageItem, PreflightAction};

use super::common::{key_event, new_app};
use super::handle_modal_key;

/// What: Build a candidate row.
///
/// Inputs:
/// - `unit`, `package`, `class`, `preselected`: Row data.
///
/// Output:
/// - [`ServiceCandidate`].
///
/// Details:
/// - Test helper.
fn candidate(
    unit: &str,
    package: &str,
    class: ServiceClass,
    preselected: bool,
) -> ServiceCandidate {
    ServiceCandidate {
        unit: unit.into(),
        package: package.into(),
        class,
        preselected,
    }
}

/// What: Discovery with two Normal units (one deferred), one Critical and one Excluded.
///
/// Inputs: None.
///
/// Output:
/// - Candidates in discovery order; `web.service` is not preselected (preflight Defer).
///
/// Details:
/// - Mirrors what `discover_restart_candidates` produces.
fn discovery() -> ServiceDiscovery {
    ServiceDiscovery {
        candidates: vec![
            candidate("nginx.service", "nginx", ServiceClass::Normal, true),
            candidate("web.service", "web", ServiceClass::Normal, false),
            candidate(
                "sshd.service",
                "openssh",
                ServiceClass::Critical(CriticalReason::RemoteSession),
                false,
            ),
            candidate(
                "user@1000.service",
                "systemd",
                ServiceClass::Excluded(ExcludedReason::CoreSystem),
                false,
            ),
        ],
        coverage: Coverage::Full,
    }
}

/// What: A post-summary modal with the given discovery result.
///
/// Inputs:
/// - `services`: Discovery result.
///
/// Output:
/// - `Modal::PostSummary`.
///
/// Details:
/// - Counts are irrelevant to these tests.
fn summary(services: Result<ServiceDiscovery, DiscoveryError>) -> Modal {
    Modal::PostSummary {
        success: true,
        changed_files: 1,
        pacnew_count: 0,
        pacsave_count: 0,
        services,
        snapshot_label: None,
        coverage: Coverage::Full,
    }
}

/// What: Press a key on the active modal.
///
/// Inputs:
/// - `app`: State.
/// - `code`: Key.
///
/// Output: None.
///
/// Details:
/// - Routes through the real modal dispatcher.
fn press(app: &mut AppState, code: KeyCode) {
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    handle_modal_key(key_event(code, KeyModifiers::empty()), app, &add_tx);
}

/// What: Open the restart dialog from a summary with [`discovery`].
///
/// Inputs: None.
///
/// Output:
/// - App with `Modal::ServiceRestart` open.
///
/// Details:
/// - Presses `s` on the summary.
fn open_dialog() -> AppState {
    let mut app = new_app();
    app.modal = summary(Ok(discovery()));
    press(&mut app, KeyCode::Char('s'));
    app
}

/// What: Selection flags of the open dialog.
///
/// Inputs:
/// - `app`: State with `Modal::ServiceRestart`.
///
/// Output:
/// - Flags, or empty when another modal is open.
///
/// Details:
/// - Test helper.
fn selection(app: &AppState) -> Vec<bool> {
    match &app.modal {
        Modal::ServiceRestart { selected, .. } => selected.clone(),
        _ => Vec::new(),
    }
}

/// What: Force the prompt auth mode for tests that go through authentication.
///
/// Inputs: None.
///
/// Output:
/// - Sets the integration-test auth overrides.
///
/// Details:
/// - Keeps the result independent of the host's `settings.conf` (tests run single-threaded).
fn force_prompt_auth() {
    // SAFETY: tests run with --test-threads=1; no other thread reads the environment.
    unsafe {
        std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
        std::env::set_var("PACSEA_TEST_AUTH_MODE", "prompt");
    }
}

/// What: Undo [`force_prompt_auth`].
///
/// Inputs: None.
///
/// Output:
/// - Removes the overrides.
///
/// Details:
/// - Called at the end of each test that set them.
fn clear_auth_override() {
    // SAFETY: see `force_prompt_auth`.
    unsafe {
        std::env::remove_var("PACSEA_INTEGRATION_TEST");
        std::env::remove_var("PACSEA_TEST_AUTH_MODE");
    }
}

#[test]
/// What: `s` opens the dialog with preflight Defer honored and Critical unselected.
///
/// Inputs:
/// - Summary whose discovery marks `web.service` deferred.
///
/// Output:
/// - nginx selected; web, sshd and the excluded unit not selected.
///
/// Details:
/// - Preselection comes from discovery (Normal and not deferred).
fn s_opens_dialog_with_preselection() {
    let app = open_dialog();
    assert_eq!(selection(&app), vec![true, false, false, false]);
}

#[test]
/// What: `s` with nothing to offer or a failed discovery shows a toast, not the dialog.
///
/// Inputs:
/// - Empty discovery, missing systemd, failed discovery.
///
/// Output:
/// - The summary stays open with the matching toast.
///
/// Details:
/// - "Discovery failed" must never read as "no services".
fn s_without_candidates_shows_toast() {
    let cases = [
        (
            Ok(ServiceDiscovery {
                candidates: Vec::new(),
                coverage: Coverage::Full,
            }),
            "app.toasts.no_services_to_restart",
        ),
        (
            Err(DiscoveryError::SystemdMissing),
            "app.toasts.systemd_missing",
        ),
        (
            Err(DiscoveryError::Failed("boom".into())),
            "app.modals.service_restart.discovery_failed",
        ),
    ];
    for (services, toast) in cases {
        let mut app = new_app();
        app.modal = summary(services);
        press(&mut app, KeyCode::Char('s'));
        assert!(matches!(app.modal, Modal::PostSummary { .. }));
        assert_eq!(app.toast_message.as_deref(), Some(toast));
    }
}

#[test]
/// What: Space toggles the row under the cursor; Excluded rows cannot be selected.
///
/// Inputs:
/// - Space on row 0, then `j` to row 1 and Space, then `j` twice to the excluded row and Space.
///
/// Output:
/// - nginx off, web on, the excluded row stays off.
///
/// Details:
/// - `j` moves down, `k` moves up.
fn space_toggles_and_skips_excluded() {
    let mut app = open_dialog();
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Char('j'));
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    assert_eq!(selection(&app), vec![false, true, false, false]);
    press(&mut app, KeyCode::Char('k'));
    press(&mut app, KeyCode::Char(' '));
    assert_eq!(selection(&app), vec![false, true, true, false]);
}

#[test]
/// What: `a` toggles all Normal units and never selects Critical ones.
///
/// Inputs:
/// - `a` twice.
///
/// Output:
/// - First press selects both Normal units only; second clears them.
///
/// Details:
/// - Plan: "`a` never selects them".
fn a_toggles_only_normal_units() {
    let mut app = open_dialog();
    press(&mut app, KeyCode::Char('a'));
    assert_eq!(selection(&app), vec![true, true, false, false]);
    press(&mut app, KeyCode::Char('a'));
    assert_eq!(selection(&app), vec![false, false, false, false]);
}

#[test]
/// What: Enter with nothing selected sends no request.
///
/// Inputs:
/// - Clear the selection, then Enter.
///
/// Output:
/// - Dialog stays open, a toast, no executor request.
///
/// Details:
/// - Guards against an empty `systemctl try-restart`.
fn enter_with_nothing_selected_sends_nothing() {
    let mut app = open_dialog();
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.modal, Modal::ServiceRestart { .. }));
    assert_eq!(
        app.toast_message.as_deref(),
        Some("app.modals.service_restart.none_selected")
    );
    assert!(app.pending_executor_request.is_none());
}

#[test]
/// What: A selected Critical unit needs two Enters; Esc on the second screen goes back.
///
/// Inputs:
/// - Select sshd, Enter, Esc, Enter, Enter.
///
/// Output:
/// - First Enter shows the confirmation; Esc returns to the list; the second pair reaches
///   authentication (password prompt for restart services).
///
/// Details:
/// - Auth mode forced to prompt so the result does not depend on the host settings.
fn critical_unit_needs_second_enter() {
    force_prompt_auth();
    let mut app = open_dialog();
    press(&mut app, KeyCode::Char('j'));
    press(&mut app, KeyCode::Char('j'));
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        app.modal,
        Modal::ServiceRestart {
            confirm_critical: true,
            ..
        }
    ));
    press(&mut app, KeyCode::Esc);
    assert!(matches!(
        app.modal,
        Modal::ServiceRestart {
            confirm_critical: false,
            ..
        }
    ));
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Enter);
    clear_auth_override();
    assert!(matches!(
        app.modal,
        Modal::PasswordPrompt {
            purpose: PasswordPurpose::RestartServices,
            ..
        }
    ));
    assert_eq!(
        app.pending_service_restart_units,
        Some(vec![
            "nginx.service".to_string(),
            "sshd.service".to_string()
        ])
    );
}

#[test]
/// What: Esc in the dialog restores the saved summary.
///
/// Inputs:
/// - Open the dialog, Esc.
///
/// Output:
/// - `Modal::PostSummary` with the same discovery.
///
/// Details:
/// - The summary is not recomputed.
fn esc_restores_post_summary() {
    let mut app = open_dialog();
    press(&mut app, KeyCode::Esc);
    match &app.modal {
        Modal::PostSummary { services, .. } => assert_eq!(services, &Ok(discovery())),
        other => panic!("expected PostSummary, got {other:?}"),
    }
}

#[test]
/// What: Full dry-run flow: summary → dialog → password → progress window → summary.
///
/// Inputs:
/// - `dry_run = true`; Enter on the preselected nginx unit; an empty password submit;
///   Enter on the finished window.
///
/// Output:
/// - A `RestartServices` request for nginx with `dry_run`; its command starts with
///   `echo DRY RUN:`; closing the window shows the saved summary again.
///
/// Details:
/// - The empty password skips `sudo` validation, so nothing runs on the host.
fn dry_run_flow_queues_request_and_returns_to_summary() {
    force_prompt_auth();
    let mut app = open_dialog();
    app.dry_run = true;
    press(&mut app, KeyCode::Enter);
    clear_auth_override();
    assert!(matches!(
        app.modal,
        Modal::PasswordPrompt {
            purpose: PasswordPurpose::RestartServices,
            ..
        }
    ));
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        app.modal,
        Modal::PreflightExec {
            action: PreflightAction::RestartServices,
            ..
        }
    ));
    let Some(crate::install::ExecutorRequest::RestartServices {
        units,
        password,
        dry_run,
    }) = app.pending_executor_request.take()
    else {
        panic!("expected a RestartServices request");
    };
    assert_eq!(units, vec!["nginx.service".to_string()]);
    assert!(password.is_none());
    assert!(dry_run);
    let command = crate::install::build_service_restart_command(
        crate::logic::privilege::PrivilegeTool::Sudo,
        &units,
        false,
        dry_run,
    )
    .expect("command");
    assert!(command.starts_with("echo DRY RUN:"), "{command}");
    if let Modal::PreflightExec { success, .. } = &mut app.modal {
        *success = Some(true);
    }
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.modal, Modal::PostSummary { .. }));
    assert!(app.service_restart_return.is_none());
    assert!(app.pending_post_summary_items.is_none());
}

#[test]
/// What: Esc on the restart password prompt returns to the summary.
///
/// Inputs:
/// - Open dialog, Enter (password prompt), Esc.
///
/// Output:
/// - `Modal::PostSummary`; pending units cleared; no request.
///
/// Details:
/// - Cancelling authentication must not lose the summary.
fn password_esc_returns_to_summary() {
    force_prompt_auth();
    let mut app = open_dialog();
    press(&mut app, KeyCode::Enter);
    clear_auth_override();
    press(&mut app, KeyCode::Esc);
    assert!(matches!(app.modal, Modal::PostSummary { .. }));
    assert!(app.pending_service_restart_units.is_none());
    assert!(app.pending_executor_request.is_none());
}

#[test]
/// What: Up/Down scroll the critical confirmation without moving the list cursor.
///
/// Inputs:
/// - Three selected Critical units; Enter, `j` four times, `k`, Esc.
///
/// Output:
/// - The scroll offset stops at the last unit (2), `k` moves it back to 1, Esc resets it
///   to 0 and the list cursor is still on the first row.
///
/// Details:
/// - Lets the user read every Critical unit before the second Enter (A.16 review fix).
fn confirm_screen_scrolls_and_resets() {
    let mut app = new_app();
    let critical = ServiceClass::Critical(CriticalReason::Unknown);
    app.modal = summary(Ok(ServiceDiscovery {
        candidates: vec![
            candidate("a.service", "a", critical, true),
            candidate("b.service", "b", critical, true),
            candidate("c.service", "c", critical, true),
        ],
        coverage: Coverage::Full,
    }));
    press(&mut app, KeyCode::Char('s'));
    press(&mut app, KeyCode::Enter);
    let scroll = |app: &AppState| match &app.modal {
        Modal::ServiceRestart {
            confirm_critical,
            confirm_scroll,
            cursor,
            ..
        } => Some((*confirm_critical, *confirm_scroll, *cursor)),
        _ => None,
    };
    for _ in 0..4 {
        press(&mut app, KeyCode::Char('j'));
    }
    assert_eq!(scroll(&app), Some((true, 2, 0)));
    press(&mut app, KeyCode::Char('k'));
    assert_eq!(scroll(&app), Some((true, 1, 0)));
    press(&mut app, KeyCode::Esc);
    assert_eq!(scroll(&app), Some((false, 0, 0)));
}

#[test]
/// What: Enter does nothing while the dialog is too small to show any unit.
///
/// Inputs:
/// - `service_restart_too_small` set; Enter on the list, then (after selecting sshd with
///   the flag cleared) Enter on the critical confirmation.
///
/// Output:
/// - The dialog stays on the same screen; no units are pending and no request is queued.
///
/// Details:
/// - Regression: on a short terminal the second Enter restarted units that were never
///   drawn. The renderer sets the flag (A.16 review fix).
fn enter_ignored_when_terminal_too_small() {
    force_prompt_auth();
    let mut app = open_dialog();
    app.service_restart_too_small = true;
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        app.modal,
        Modal::ServiceRestart {
            confirm_critical: false,
            ..
        }
    ));
    app.service_restart_too_small = false;
    press(&mut app, KeyCode::Char('j'));
    press(&mut app, KeyCode::Char('j'));
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Enter);
    app.service_restart_too_small = true;
    press(&mut app, KeyCode::Enter);
    clear_auth_override();
    assert!(matches!(
        app.modal,
        Modal::ServiceRestart {
            confirm_critical: true,
            ..
        }
    ));
    assert!(app.pending_service_restart_units.is_none());
    assert!(app.pending_executor_request.is_none());
    assert!(app.service_restart_return.is_none());
}
