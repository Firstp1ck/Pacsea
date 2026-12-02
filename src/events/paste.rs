//! Bracketed-paste handling.
//!
//! With bracketed paste enabled the terminal delivers a paste as one
//! `Event::Paste` instead of keystrokes. Pasted text is only ever inserted as
//! text into a focused text field; it never acts as Enter or as a command key.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tokio::sync::mpsc;

use crate::state::{AppState, EditPopupKind, Focus, Modal, QueryInput, types::AppMode};

/// What: Strip characters that must never come from a paste.
///
/// Inputs:
/// - `text`: Raw pasted text.
///
/// Output:
/// - The text without control characters (newlines, carriage returns, tabs, escapes).
///
/// Details:
/// - Every target is a single-line field, and a pasted newline must not submit it (A.3).
fn sanitize_paste(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_control()).collect()
}

/// What: Build a plain key-press event for one pasted character.
///
/// Inputs:
/// - `ch`: Printable character.
///
/// Output:
/// - A `KeyEvent` press with no modifiers.
///
/// Details:
/// - Used only for Pi Scan text fields, whose handler treats printable keys as text.
const fn char_key(ch: char) -> KeyEvent {
    let mut ke = KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
    ke.kind = KeyEventKind::Press;
    ke
}

/// What: Whether the config editor has a free-text popup open.
///
/// Inputs:
/// - `app`: Application state.
///
/// Output:
/// - `true` for an open `Text`, `Int` or `Secret` popup in config-editor mode.
///
/// Details:
/// - Bool, enum and key-chord popups use printable keys as commands, so a
///   paste must not reach them.
fn config_text_popup_open(app: &AppState) -> bool {
    matches!(app.app_mode, AppMode::ConfigEditor)
        && matches!(app.modal, Modal::None)
        && app.config_editor_state.popup.as_ref().is_some_and(|popup| {
            matches!(
                popup.kind,
                EditPopupKind::Text | EditPopupKind::Int { .. } | EditPopupKind::Secret { .. }
            )
        })
}

/// What: Whether the Pi Scan wizard has a text field focused.
///
/// Inputs:
/// - `app`: Application state.
///
/// Output:
/// - `true` when a Pi Scan wizard text field owns typed input.
///
/// Details:
/// - Mirrors the key dispatcher's ownership check for printable keys.
fn pi_scan_text_field_focused(app: &AppState) -> bool {
    matches!(app.app_mode, AppMode::PiScan)
        && matches!(app.modal, Modal::None)
        && app
            .pi_scan
            .wizard
            .as_ref()
            .is_some_and(crate::state::PiScanSetupWizardState::focuses_text_field)
}

/// What: Whether the search box is in insert mode and owns typed input.
///
/// Inputs:
/// - `app`: Application state.
///
/// Output:
/// - `true` for the package or news search box in insert mode with no modal open.
///
/// Details:
/// - In normal mode printable keys are commands, so a paste is ignored there.
const fn search_input_focused(app: &AppState) -> bool {
    matches!(app.app_mode, AppMode::Package | AppMode::News)
        && matches!(app.modal, Modal::None)
        && matches!(app.focus, Focus::Search)
        && !app.search_normal_mode
}

/// What: Insert pasted text into the password prompt at the cursor.
///
/// Inputs:
/// - `text`: Sanitized pasted text.
/// - `app`: Application state with an open password prompt.
///
/// Output:
/// - `true` if a password prompt was open and received the text.
///
/// Details:
/// - Uses the same cursor rules as typed characters; never submits.
fn insert_into_password_prompt(text: &str, app: &mut AppState) -> bool {
    let Modal::PasswordPrompt { input, cursor, .. } = &mut app.modal else {
        return false;
    };
    for ch in text.chars() {
        let at = (*cursor).min(input.char_len());
        input.insert_char(at, ch);
        *cursor = at + 1;
    }
    true
}

/// What: Route a bracketed paste to the focused text field.
///
/// Inputs:
/// - `text`: Raw pasted text from `Event::Paste`.
/// - `app`: Mutable application state.
/// - `query_tx`: Channel for search queries.
///
/// Output:
/// - None; the paste is inserted as text or ignored.
///
/// Details:
/// - Control characters are stripped, so a paste can never submit a field.
/// - Targets: the password prompt, the search box in insert mode, Pi Scan
///   text fields, and config-editor text popups. Anywhere else the paste is
///   dropped, because printable keys there are commands (for example `p`
///   proceeds in the preflight modal).
pub(super) fn handle_paste(
    text: &str,
    app: &mut AppState,
    query_tx: &mpsc::UnboundedSender<QueryInput>,
) {
    let text = sanitize_paste(text);
    if text.is_empty() || insert_into_password_prompt(&text, app) {
        return;
    }
    if search_input_focused(app) {
        super::search::insert_text(&text, app, query_tx);
    } else if pi_scan_text_field_focused(app) {
        for ch in text.chars() {
            super::pi_scan::handle_key(char_key(ch), app);
        }
    } else if config_text_popup_open(app) {
        // Edit the buffer directly: the popup's key handler treats `+`/`-` in integer
        // fields as increment/decrement commands.
        if let Some(popup) = app.config_editor_state.popup.as_mut() {
            for ch in text.chars() {
                popup.edit_buffer(KeyCode::Char(ch));
            }
        }
    } else {
        tracing::debug!(
            chars = text.chars().count(),
            "ignored paste: no text field focused"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::modal::PasswordPurpose;
    use crate::state::{PackageItem, SecureString, Source};

    /// What: Build an app with one search result selected.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - App in search insert mode with `nano` as the selected result.
    ///
    /// Details:
    /// - Matches the A.3 reproduction (a stale selection under the query).
    fn app_with_selected_result() -> AppState {
        let mut app = AppState {
            focus: Focus::Search,
            search_normal_mode: false,
            ..AppState::default()
        };
        app.results = vec![PackageItem {
            name: "nano".into(),
            version: "1".into(),
            description: String::new(),
            source: Source::Official {
                repo: "core".into(),
                arch: "x86_64".into(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }];
        app.selected = 0;
        app
    }

    #[test]
    /// What: A multi-line paste in the search box is text only.
    ///
    /// Inputs:
    /// - Paste `zzqqxx-nonexistent\n` after typing `nano`, as in the report.
    ///
    /// Output:
    /// - The query holds the pasted text without the newline; no modal opens.
    ///
    /// Details:
    /// - Regression test for A.3: the newline used to open the install
    ///   preflight for the stale `nano` selection.
    fn paste_in_search_does_not_open_preflight() {
        let mut app = app_with_selected_result();
        app.input = "nano".into();
        let (query_tx, mut query_rx) = mpsc::unbounded_channel();
        handle_paste("zzqqxx-nonexistent\n", &mut app, &query_tx);
        assert_eq!(app.input, "nanozzqqxx-nonexistent");
        assert!(matches!(app.modal, Modal::None));
        assert!(query_rx.try_recv().is_ok());
    }

    #[test]
    /// What: A paste in the password prompt fills the field without submitting.
    ///
    /// Inputs:
    /// - Password prompt open; paste `python\nmore\r\n`.
    ///
    /// Output:
    /// - The prompt is still open and holds `pythonmore`.
    ///
    /// Details:
    /// - Regression test for A.3: pasted text used to be submitted as the
    ///   sudo password, costing faillock attempts.
    fn paste_in_password_prompt_never_submits() {
        let mut app = AppState {
            modal: Modal::PasswordPrompt {
                purpose: PasswordPurpose::Install,
                items: Vec::new(),
                input: SecureString::default(),
                cursor: 0,
                error: None,
            },
            ..AppState::default()
        };
        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        handle_paste("python\nmore\r\n", &mut app, &query_tx);
        let Modal::PasswordPrompt { input, cursor, .. } = &app.modal else {
            panic!("password prompt closed");
        };
        assert_eq!(input.as_str(), "pythonmore");
        assert_eq!(*cursor, 10);
    }

    #[test]
    /// What: Pasting non-ASCII text into the password prompt does not panic.
    ///
    /// Inputs:
    /// - Empty password prompt; paste `éa`.
    ///
    /// Output:
    /// - Input `éa`, cursor 2.
    ///
    /// Details:
    /// - Regression test for the Sol review of A.3 (byte vs character cursor).
    fn paste_non_ascii_password() {
        let mut app = AppState {
            modal: Modal::PasswordPrompt {
                purpose: PasswordPurpose::Install,
                items: Vec::new(),
                input: SecureString::default(),
                cursor: 0,
                error: None,
            },
            ..AppState::default()
        };
        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        handle_paste("éa", &mut app, &query_tx);
        let Modal::PasswordPrompt { input, cursor, .. } = &app.modal else {
            panic!("password prompt closed");
        };
        assert_eq!(input.as_str(), "éa");
        assert_eq!(*cursor, 2);
    }

    #[test]
    /// What: A paste while a command-key modal is open is ignored.
    ///
    /// Inputs:
    /// - Search in normal mode (printable keys are commands); paste `python\n`.
    ///
    /// Output:
    /// - Query unchanged and no modal opened.
    ///
    /// Details:
    /// - The `p` in a paste must never act as a command such as "proceed".
    fn paste_ignored_outside_text_fields() {
        let mut app = app_with_selected_result();
        app.search_normal_mode = true;
        app.input = "nano".into();
        let (query_tx, mut query_rx) = mpsc::unbounded_channel();
        handle_paste("python\n", &mut app, &query_tx);
        assert_eq!(app.input, "nano");
        assert!(matches!(app.modal, Modal::None));
        assert!(query_rx.try_recv().is_err());
    }

    #[test]
    /// What: Pasting into an integer popup inserts text instead of running `+`/`-`.
    ///
    /// Inputs:
    /// - Empty `mirror_count` integer popup (min 1); paste `+5`.
    ///
    /// Output:
    /// - The edit buffer holds `+5`, left for normal validation on save.
    ///
    /// Details:
    /// - Regression test for the Sol review of A.3: `+` used to increment the value,
    ///   producing `25`.
    fn paste_into_int_popup_is_literal_text() {
        let setting = crate::state::config_editor::lookup_setting("mirror_count")
            .expect("mirror_count setting");
        let mut popup = crate::state::EditPopupState::from_current(setting, "");
        popup.kind = EditPopupKind::Int { min: 1, max: 100 };
        popup.buffer.clear();
        popup.caret = 0;
        let mut app = AppState {
            app_mode: AppMode::ConfigEditor,
            ..AppState::default()
        };
        app.config_editor_state.popup = Some(popup);
        let (query_tx, _query_rx) = mpsc::unbounded_channel();
        handle_paste("+5", &mut app, &query_tx);
        let popup = app.config_editor_state.popup.as_ref().expect("popup open");
        assert_eq!(popup.buffer, "+5");
    }

    #[test]
    /// What: Control characters are stripped from pastes.
    ///
    /// Inputs:
    /// - Text with newline, carriage return, tab and escape.
    ///
    /// Output:
    /// - Only the printable characters remain.
    ///
    /// Details:
    /// - Guards the sanitizer every paste target relies on.
    fn sanitize_strips_control_characters() {
        assert_eq!(sanitize_paste("a\nb\r\tc\u{1b}d"), "abcd");
    }
}
