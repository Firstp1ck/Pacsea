//! Tests for other modal key event handling (`GnomeTerminalPrompt`, `ImportHelp`).

use crossterm::event::{KeyCode, KeyModifiers};
use tokio::sync::mpsc;

use crate::state::PackageItem;

use super::common::{key_event, new_app};
use super::handle_modal_key;

#[test]
/// What: Verify numpad Enter (carriage return) closes `GnomeTerminalPrompt` like main Enter.
///
/// Inputs:
/// - `GnomeTerminalPrompt` modal
/// - `KeyCode::Char`('\r')
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Ensures numpad Enter handling does not break `GnomeTerminalPrompt`; same outcome as main Enter
fn gnome_terminal_prompt_numpad_enter_carriage_return_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::GnomeTerminalPrompt;
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Char('\r'), KeyModifiers::empty());
    handle_modal_key(ke, &mut app, &add_tx);
    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify numpad Enter (newline) closes `GnomeTerminalPrompt` like main Enter.
///
/// Inputs:
/// - `GnomeTerminalPrompt` modal
/// - `KeyCode::Char`('\n')
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Ensures numpad Enter handling does not break `GnomeTerminalPrompt`; same outcome as main Enter
fn gnome_terminal_prompt_numpad_enter_newline_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::GnomeTerminalPrompt;
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Char('\n'), KeyModifiers::empty());
    handle_modal_key(ke, &mut app, &add_tx);
    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify numpad Enter (carriage return) closes `ImportHelp` modal like main Enter.
///
/// Inputs:
/// - `ImportHelp` modal
/// - `KeyCode::Char`('\r')
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Ensures numpad Enter handling does not break `ImportHelp`; same outcome as main Enter
fn import_help_numpad_enter_carriage_return_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::ImportHelp;
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Char('\r'), KeyModifiers::empty());
    handle_modal_key(ke, &mut app, &add_tx);
    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify numpad Enter (newline) closes `ImportHelp` modal like main Enter.
///
/// Inputs:
/// - `ImportHelp` modal
/// - `KeyCode::Char`('\n')
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Ensures numpad Enter handling does not break `ImportHelp`; same outcome as main Enter
fn import_help_numpad_enter_newline_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::ImportHelp;
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Char('\n'), KeyModifiers::empty());
    handle_modal_key(ke, &mut app, &add_tx);
    assert!(matches!(app.modal, crate::state::Modal::None));
}
