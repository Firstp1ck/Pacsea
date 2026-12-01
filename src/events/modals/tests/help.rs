//! Tests for Help modal key event handling.

use crossterm::event::{KeyCode, KeyModifiers};
use tokio::sync::mpsc;

use crate::state::PackageItem;

use super::common::{key_event, new_app};
use super::handle_modal_key;

#[test]
/// What: Verify Esc key closes Help modal.
///
/// Inputs:
/// - Help modal
/// - Esc key event
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Tests that Esc closes Help modal correctly
fn help_esc_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::Help;

    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Esc, KeyModifiers::empty());

    handle_modal_key(ke, &mut app, &add_tx);

    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify Enter key closes Help modal.
///
/// Inputs:
/// - Help modal
/// - Enter key event
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Tests that Enter also closes Help modal
fn help_enter_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::Help;

    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Enter, KeyModifiers::empty());

    handle_modal_key(ke, &mut app, &add_tx);

    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify numpad Enter (carriage return) closes Help modal like main Enter.
///
/// Inputs:
/// - Help modal
/// - `KeyCode::Char`('\r')
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Ensures numpad Enter handling does not break Help; same outcome as main Enter
fn help_numpad_enter_carriage_return_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::Help;
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Char('\r'), KeyModifiers::empty());
    handle_modal_key(ke, &mut app, &add_tx);
    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify numpad Enter (newline) closes Help modal like main Enter.
///
/// Inputs:
/// - Help modal
/// - `KeyCode::Char`('\n')
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Ensures numpad Enter handling does not break Help; same outcome as main Enter
fn help_numpad_enter_newline_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::Help;
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Char('\n'), KeyModifiers::empty());
    handle_modal_key(ke, &mut app, &add_tx);
    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Scroll keys move the Help overlay and keep it open.
///
/// Inputs:
/// - Help modal; `j`, `Down`, `PageDown`, `k`, `PageUp`, then an unrelated key (`x`).
///
/// Output:
/// - Scroll goes 1, 2, 12, 11, 1 and stays 1; Help is still open after every key.
///
/// Details:
/// - Regression test for A.14: every key except Esc/Enter used to close Help, so
///   content below the first screen was unreachable from the keyboard.
fn help_scroll_keys_keep_modal_open() {
    let mut app = new_app();
    app.modal = crate::state::Modal::Help;
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let steps = [
        (KeyCode::Char('j'), 1),
        (KeyCode::Down, 2),
        (KeyCode::PageDown, 12),
        (KeyCode::Char('k'), 11),
        (KeyCode::PageUp, 1),
        (KeyCode::Char('x'), 1),
    ];
    for (code, expected) in steps {
        handle_modal_key(key_event(code, KeyModifiers::empty()), &mut app, &add_tx);
        assert!(
            matches!(app.modal, crate::state::Modal::Help),
            "{code:?} closed Help"
        );
        assert_eq!(app.help_scroll, expected, "after {code:?}");
    }
    handle_modal_key(
        key_event(KeyCode::Home, KeyModifiers::empty()),
        &mut app,
        &add_tx,
    );
    assert_eq!(app.help_scroll, 0);
}

#[test]
/// What: `q` closes Help and resets its scroll.
///
/// Inputs:
/// - Help modal scrolled to 5; `q`.
///
/// Output:
/// - Modal is None and `help_scroll` is 0.
///
/// Details:
/// - `q` is the usual close key in other Pacsea modals.
fn help_q_closes_and_resets_scroll() {
    let mut app = new_app();
    app.modal = crate::state::Modal::Help;
    app.help_scroll = 5;
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    handle_modal_key(
        key_event(KeyCode::Char('q'), KeyModifiers::empty()),
        &mut app,
        &add_tx,
    );
    assert!(matches!(app.modal, crate::state::Modal::None));
    assert_eq!(app.help_scroll, 0);
}

#[test]
/// What: Scrolling an announcement ("What's New") keeps it open.
///
/// Inputs:
/// - Announcement modal at scroll 0; Down.
///
/// Output:
/// - Still the same announcement, scroll 1.
///
/// Details:
/// - Regression test for A.14: the announcement was only restored if `app.modal` still
///   held it, which is never the case after dispatch takes it out, so Down closed it.
fn announcement_down_scrolls_and_stays_open() {
    let mut app = new_app();
    app.modal = crate::state::Modal::Announcement {
        title: "What's New".into(),
        content: "line\n".repeat(50),
        id: "v-test".into(),
        scroll: 0,
    };
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    handle_modal_key(
        key_event(KeyCode::Down, KeyModifiers::empty()),
        &mut app,
        &add_tx,
    );
    match &app.modal {
        crate::state::Modal::Announcement { id, scroll, .. } => {
            assert_eq!(id, "v-test");
            assert_eq!(*scroll, 1);
        }
        other => panic!("announcement closed: {other:?}"),
    }
}
