//! TUI-side guardrail helpers for pre-transaction checks.

use crate::logic::preflight::guardrails::{GuardrailContext, GuardrailIssue, check_db_lock};
use crate::state::AppState;

/// What: Build an actionable alert message when the pacman database is locked.
///
/// Inputs:
/// - `app`: Application state (used for i18n lookup).
///
/// Output:
/// - `Some(message)` when the database is locked; `None` when the transaction may start.
///
/// Details:
/// - A held lock (package manager running) advises waiting; a stale lock advises
///   removing the lock file.
/// - Reuses the CLI guardrail translations so wording stays consistent.
/// - While Pacsea's own operation runs, its pacman holds the lock; the message names that
///   operation instead of blaming another package manager (A.17).
#[must_use]
pub fn db_lock_alert_message(app: &AppState) -> Option<String> {
    if app.executor_running {
        return Some(crate::i18n::t(app, "app.toasts.operation_already_running"));
    }
    let ctx = GuardrailContext::default();
    let Some(GuardrailIssue::DbLocked {
        lock_path,
        pacman_running,
    }) = check_db_lock(&ctx)
    else {
        return None;
    };

    let mut message = crate::i18n::t_fmt1(app, "app.cli.guardrails.db_locked", lock_path.display());
    message.push('\n');
    if pacman_running {
        message.push_str(&crate::i18n::t(app, "app.cli.guardrails.db_locked_running"));
    } else {
        message.push_str(&crate::i18n::t_fmt1(
            app,
            "app.cli.guardrails.db_locked_stale",
            lock_path.display(),
        ));
    }
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::db_lock_alert_message;
    use crate::state::AppState;

    #[test]
    /// What: A running Pacsea operation blocks a new one with its own message.
    ///
    /// Inputs:
    /// - `executor_running = true`.
    ///
    /// Output:
    /// - The alert names Pacsea's running operation, not another package manager.
    ///
    /// Details:
    /// - Regression test for A.17 (wrong blame for Pacsea's own lock).
    fn running_operation_names_pacsea_not_other_manager() {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        app.executor_running = true;
        let message = db_lock_alert_message(&app).expect("blocked while running");
        assert!(message.contains("Pacsea is still running"), "{message}");
        assert!(!message.contains("Another package manager"), "{message}");
    }
}
