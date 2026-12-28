//! Modal event handling module (excluding Preflight which is in preflight.rs).

mod common;
/// Key handling for the integrated TUI config editor modal.
mod config_editor;
pub(super) use config_editor::build_initial_state as build_config_editor_state;
pub(in crate::events) use config_editor::{
    handle_config_editor_mode_key, handle_config_editor_mouse,
};
/// Key handling for the optional doas persist setup wizard modal.
mod doas_persist_setup;
mod foreign_overlap;
mod handlers;

/// What: Route a continuation mouse button through the guarded keyboard path.
///
/// Inputs: Current application/modal and whether the clicked button confirms.
///
/// Output: Dispatches confirmation or cancels without changing authority checks.
///
/// Details: Reuses the exact-result binding validation used by Enter.
pub(in crate::events) fn activate_pi_scan_continuation_button(app: &mut AppState, confirm: bool) {
    let modal = app.modal.clone();
    handlers::handle_confirm_pi_scan_continuation_modal(
        crossterm::event::KeyEvent::new(
            if confirm {
                crossterm::event::KeyCode::Enter
            } else {
                crossterm::event::KeyCode::Esc
            },
            crossterm::event::KeyModifiers::NONE,
        ),
        app,
        &modal,
    );
}
mod import;
mod install;
mod optional_deps;
mod password;
mod repositories;
pub use repositories::repositories_modal_wheel_step;
mod restore;
mod scan;
mod service_restart;
mod sudo_timestamp_setup;
pub(super) mod system_update;

#[cfg(test)]
mod tests;

use crossterm::event::KeyEvent;
use tokio::sync::mpsc;

use crate::state::{AppState, Modal, PackageItem};

/// What: Handle key events for every modal except Preflight, mutating UI state as needed.
///
/// Inputs:
/// - `ke`: Key event delivered while a non-Preflight modal is active
/// - `app`: Mutable application state holding the active modal and related data
/// - `add_tx`: Channel used to enqueue packages into the install list from modal actions
///
/// Output:
/// - `true` if the event is fully handled and should not propagate to other handlers; otherwise `false`.
///
/// Details:
/// - Covers Alert, `PreflightExec`, `PostSummary`, `SystemUpdate`, `ConfirmInstall`/`Remove`, Help, News,
///   `OptionalDeps`, `Repositories`, `VirusTotalSetup`, `ScanConfig`, `ImportHelp`, and other lightweight modals.
/// - Each branch performs modal-specific mutations (toggles, list navigation, spawning commands) and
///   is responsible for clearing or restoring `app.modal` when exiting.
/// - When a modal should block further processing this function returns `true`, allowing callers to
///   short-circuit additional event handling.
pub(super) fn handle_modal_key(
    ke: KeyEvent,
    app: &mut AppState,
    add_tx: &mpsc::UnboundedSender<PackageItem>,
) -> bool {
    // Use a temporary to avoid borrow checker issues
    let modal = std::mem::take(&mut app.modal);
    match modal {
        Modal::Alert { .. } => handlers::handle_alert_modal(ke, app, &modal),
        Modal::PreflightExec { .. } => handlers::handle_preflight_exec_modal(ke, app, modal),
        Modal::PostSummary { .. } => handlers::handle_post_summary_modal(ke, app, &modal),
        Modal::ServiceRestart { .. } => {
            service_restart::handle_service_restart_modal(ke, app, modal)
        }
        Modal::SystemUpdate { .. } => handlers::handle_system_update_modal(ke, app, modal),
        Modal::ConfirmInstall { .. } => handlers::handle_confirm_install_modal(ke, app, &modal),
        Modal::ConfirmRemove { .. } => handlers::handle_confirm_remove_modal(ke, app, &modal),
        Modal::ConfirmReinstall { .. } => handlers::handle_confirm_reinstall_modal(ke, app, &modal),
        Modal::ConfirmBatchUpdate { .. } => {
            handlers::handle_confirm_batch_update_modal(ke, app, &modal)
        }
        Modal::ConfirmAurUpdate { .. } => {
            handlers::handle_confirm_aur_update_modal(ke, app, &modal)
        }
        Modal::ConfirmSyncRetry { .. } => {
            handlers::handle_confirm_sync_retry_modal(ke, app, &modal)
        }
        Modal::ConfirmAurVote { .. } => handlers::handle_confirm_aur_vote_modal(ke, app, &modal),
        Modal::ConfirmPiScanContinuation { .. } => {
            handlers::handle_confirm_pi_scan_continuation_modal(ke, app, &modal)
        }
        Modal::WarnAurRepoDuplicate { .. } => {
            handlers::handle_warn_aur_repo_duplicate_modal(ke, app, &modal)
        }
        Modal::ForeignRepoOverlap { .. } => {
            handlers::handle_foreign_repo_overlap_modal(ke, app, &modal)
        }
        Modal::Help => handlers::handle_help_modal(ke, app, modal),
        Modal::News { .. } => handlers::handle_news_modal(ke, app, modal),
        Modal::Announcement { .. } => handlers::handle_announcement_modal(ke, app, modal),
        Modal::Updates { .. } => handlers::handle_updates_modal(ke, app, modal),
        Modal::OptionalDeps { .. } => handlers::handle_optional_deps_modal(ke, app, modal),
        Modal::Repositories { .. } => handlers::handle_repositories_modal(ke, app, modal),
        Modal::SshAurSetup { .. } => handlers::handle_ssh_setup_modal(ke, app, modal),
        Modal::ScanConfig { .. } => handlers::handle_scan_config_modal(ke, app, modal),
        Modal::VirusTotalSetup { .. } => handlers::handle_virustotal_setup_modal(ke, app, modal),
        Modal::SudoTimestampSetup { .. } => {
            handlers::handle_sudo_timestamp_setup_modal(ke, app, modal)
        }
        Modal::DoasPersistSetup { .. } => handlers::handle_doas_persist_setup_modal(ke, app, modal),
        Modal::NewsSetup { .. } => handlers::handle_news_setup_modal(ke, app, modal),
        Modal::StartupSetupSelector { .. } => {
            handlers::handle_startup_setup_selector_modal(ke, app, modal)
        }
        Modal::PasswordPrompt { .. } => handlers::handle_password_prompt_modal(ke, app, modal),
        Modal::GnomeTerminalPrompt => handlers::handle_gnome_terminal_prompt_modal(ke, app, modal),
        Modal::ImportHelp => handlers::handle_import_help_modal(ke, app, add_tx, modal),
        Modal::None => false,
        Modal::Loading { .. } | Modal::ClosingPiScan => {
            // Non-interactive status modals ignore key input while work settles.
            app.modal = modal;
            true
        }
        Modal::Preflight { .. } => {
            // Preflight is handled separately in preflight.rs
            // Restore it - we shouldn't have gotten here, but be safe
            app.modal = modal;
            false
        }
    }
}

#[cfg(test)]
/// Test-only public wrapper for `handle_modal_key` to allow tests to access it
pub fn handle_modal_key_test(
    ke: KeyEvent,
    app: &mut AppState,
    add_tx: &mpsc::UnboundedSender<PackageItem>,
) -> bool {
    handle_modal_key(ke, app, add_tx)
}
