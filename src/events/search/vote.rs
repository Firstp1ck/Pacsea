//! AUR vote action handling shared by Search input modes.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::state::AppState;

/// What: Show a short-lived vote-flow toast.
///
/// Inputs:
/// - `app`: Mutable application state.
/// - `message`: Localized toast message.
///
/// Output:
/// - None (updates `app.toast_message` and `app.toast_expires_at`).
///
/// Details:
/// - Uses the same three-second expiry as the other vote guards.
fn show_vote_toast(app: &mut AppState, message: String) {
    app.toast_message = Some(message);
    app.toast_expires_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
}

/// What: Handle AUR vote/unvote key actions in Search insert and normal modes.
///
/// Inputs:
/// - `ke`: Key event from terminal.
/// - `app`: Mutable application state.
///
/// Output:
/// - `true` when the key was consumed for the vote flow; otherwise `false`.
///
/// Details:
/// - `Ctrl+E` opens a localized vote/unvote confirmation based on cached vote state.
/// - Only available for selected AUR items in package mode.
/// - Uses the runtime dry-run indicator in the confirmation notice.
pub(super) fn handle_aur_vote_action(ke: &KeyEvent, app: &mut AppState) -> bool {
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
    let pkgbase = item.name.clone();
    if !matches!(item.source, crate::state::Source::Aur) {
        let message = crate::i18n::t(app, "app.aur_vote.not_available");
        show_vote_toast(app, message);
        return true;
    }
    let action = match app.aur_vote_state_by_pkgbase.get(&pkgbase) {
        Some(crate::state::app_state::AurVoteStateUi::Voted) => crate::sources::VoteAction::Unvote,
        _ => crate::sources::VoteAction::Vote,
    };

    let settings = crate::theme::settings();
    if !settings.aur_vote_enabled {
        app.modal = crate::state::Modal::Alert {
            message: crate::i18n::t(app, "app.aur_vote.disabled"),
        };
        return true;
    }

    if app.pending_aur_vote_request.is_some() {
        let message = crate::i18n::t(app, "app.aur_vote.request_queued");
        show_vote_toast(app, message);
        return true;
    }
    if app.pending_aur_vote_intent.is_some() {
        let message = crate::i18n::t(app, "app.aur_vote.confirmation_open");
        show_vote_toast(app, message);
        return true;
    }

    let confirm_key = match action {
        crate::sources::VoteAction::Vote => "app.aur_vote.confirm_vote",
        crate::sources::VoteAction::Unvote => "app.aur_vote.confirm_unvote",
    };
    let notice = if app.dry_run {
        crate::i18n::t(app, "app.aur_vote.dry_run_notice")
    } else {
        crate::i18n::t(app, "app.aur_vote.ssh_notice")
    };
    let message = format!(
        "{}\n\n{}\n\n{}",
        crate::i18n::t_fmt1(app, confirm_key, &pkgbase),
        notice,
        crate::i18n::t(app, "app.aur_vote.key_hint"),
    );
    app.pending_aur_vote_intent = Some((pkgbase.clone(), action));
    app.modal = crate::state::Modal::ConfirmAurVote {
        pkgbase,
        action,
        message,
    };
    true
}
