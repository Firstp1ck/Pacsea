//! Integration tests for single package update process.
//!
//! Tests cover:
//! - Updates modal handling
//! - Single package update flow
//! - Preflight modal for updates
//!
//! Note: These tests verify the update flow structure.

#![cfg(test)]

use crossterm::event::{
    Event as CEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use pacsea::state::{AppState, Modal, PackageItem};
use pacsea::{events, state::PkgbuildCheckRequest};
use tokio::sync::mpsc;

/// What: Shared sender bundle for invoking `events::handle_event` in integration tests.
///
/// Inputs:
/// - None
///
/// Output:
/// - Type alias used by `make_event_channels`.
///
/// Details:
/// - Reduces signature complexity while keeping channel wiring explicit in tests.
type EventChannels = (
    mpsc::UnboundedSender<pacsea::state::QueryInput>,
    mpsc::UnboundedSender<PackageItem>,
    mpsc::UnboundedSender<PackageItem>,
    mpsc::UnboundedSender<PackageItem>,
    mpsc::UnboundedSender<PackageItem>,
    mpsc::UnboundedSender<String>,
    mpsc::UnboundedSender<PkgbuildCheckRequest>,
);

/// What: Create a full channel set required by `events::handle_event`.
///
/// Inputs:
/// - None
///
/// Output:
/// - Tuple of channels matching the public event dispatcher signature.
///
/// Details:
/// - Keeps integration tests focused on modal flow assertions instead of channel boilerplate.
fn make_event_channels() -> EventChannels {
    let (query_tx, _query_rx) = mpsc::unbounded_channel();
    let (details_tx, _details_rx) = mpsc::unbounded_channel();
    let (preview_tx, _preview_rx) = mpsc::unbounded_channel();
    let (add_tx, _add_rx) = mpsc::unbounded_channel();
    let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel();
    let (pkgb_check_tx, _pkgb_check_rx) = mpsc::unbounded_channel();
    (
        query_tx,
        details_tx,
        preview_tx,
        add_tx,
        pkgb_tx,
        comments_tx,
        pkgb_check_tx,
    )
}

#[test]
/// What: Validate keyboard-driven updates modal flow reaches a transition state.
///
/// Inputs:
/// - Updates modal, slash filter keys, multi-select toggle, and Enter.
///
/// Output:
/// - Modal transitions away from `Updates` after Enter.
///
/// Details:
/// - Asserts only state transitions and leaves selected-set precedence semantics flexible.
fn integration_updates_modal_keyboard_flow_filter_multiselect_enter() {
    let entries = vec![
        (
            "alpha".to_string(),
            "1.0.0".to_string(),
            "1.1.0".to_string(),
        ),
        ("beta".to_string(), "2.0.0".to_string(), "2.1.0".to_string()),
    ];
    let mut app = AppState {
        modal: Modal::Updates {
            entries,
            scroll: 0,
            selected: 0,
            filter_active: false,
            filter_query: String::new(),
            filter_caret: 0,
            last_selected_pkg_name: None,
            filtered_indices: vec![0, 1],
            selected_pkg_names: std::collections::HashSet::new(),
        },
        ..Default::default()
    };
    app.updates_modal_content_rect = Some((0, 0, 80, 5));
    app.updates_modal_entry_line_starts = vec![0, 1];
    app.updates_modal_total_lines = 2;

    let (query_tx, details_tx, preview_tx, add_tx, pkgb_tx, comments_tx, pkgb_check_tx) =
        make_event_channels();

    // Enter filter mode and type a query, then exit filter mode.
    let slash = CEvent::Key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::empty()));
    let mut a_key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::empty());
    a_key.kind = KeyEventKind::Press;
    let mut l_key = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::empty());
    l_key.kind = KeyEventKind::Press;
    let esc = CEvent::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()));
    let _ = events::handle_event(
        &slash,
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let _ = events::handle_event(
        &CEvent::Key(a_key),
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let _ = events::handle_event(
        &CEvent::Key(l_key),
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let _ = events::handle_event(
        &esc,
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );

    // Toggle selected focused row, then submit.
    let space = CEvent::Key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::empty()));
    let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
    let _ = events::handle_event(
        &space,
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let _ = events::handle_event(
        &enter,
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );

    assert!(!matches!(app.modal, Modal::Updates { .. }));
}

#[test]
/// What: Validate mouse + keyboard interop in updates modal before Enter transition.
///
/// Inputs:
/// - Mouse click to choose a row followed by keyboard toggle/navigation and Enter.
///
/// Output:
/// - Combined interactions preserve valid updates state and then transition away on Enter.
///
/// Details:
/// - Ensures row selection from mouse input interoperates with keyboard multi-select workflow.
fn integration_updates_modal_mouse_keyboard_interop() {
    let entries = vec![
        (
            "alpha".to_string(),
            "1.0.0".to_string(),
            "1.1.0".to_string(),
        ),
        ("beta".to_string(), "2.0.0".to_string(), "2.1.0".to_string()),
        (
            "gamma".to_string(),
            "3.0.0".to_string(),
            "3.1.0".to_string(),
        ),
    ];
    let mut app = AppState {
        modal: Modal::Updates {
            entries,
            scroll: 0,
            selected: 0,
            filter_active: false,
            filter_query: String::new(),
            filter_caret: 0,
            last_selected_pkg_name: None,
            filtered_indices: vec![0, 1, 2],
            selected_pkg_names: std::collections::HashSet::new(),
        },
        ..Default::default()
    };
    app.updates_modal_rect = Some((10, 4, 80, 15));
    app.updates_modal_content_rect = Some((12, 7, 70, 8));
    app.updates_modal_entry_line_starts = vec![0, 1, 2];
    app.updates_modal_total_lines = 3;

    let (query_tx, details_tx, preview_tx, add_tx, pkgb_tx, comments_tx, pkgb_check_tx) =
        make_event_channels();

    let click_second_row = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 14,
        row: 8,
        modifiers: KeyModifiers::empty(),
    });
    let _ = events::handle_event(
        &click_second_row,
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );

    match &app.modal {
        Modal::Updates { selected, .. } => assert_eq!(*selected, 1),
        _ => panic!("Expected Updates modal after mouse selection"),
    }

    let space = CEvent::Key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::empty()));
    let down = CEvent::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::empty()));
    let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
    let _ = events::handle_event(
        &space,
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let _ = events::handle_event(
        &down,
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let _ = events::handle_event(
        &enter,
        &mut app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );

    assert!(!matches!(app.modal, Modal::Updates { .. }));
}
