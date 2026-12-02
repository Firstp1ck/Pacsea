//! Tests for `PostSummary` modal key event handling.

use crossterm::event::{KeyCode, KeyModifiers};
use tokio::sync::mpsc;

use crate::state::PackageItem;

use super::common::{key_event, new_app};
use super::handle_modal_key;

#[test]
/// What: Verify Esc key closes `PostSummary` modal and doesn't restore it.
///
/// Inputs:
/// - `PostSummary` modal
/// - Esc key event
///
/// Output:
/// - Modal is set to None and remains None (not restored)
///
/// Details:
/// - Tests the bug fix where Esc was being immediately restored
fn post_summary_esc_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::PostSummary {
        success: true,
        changed_files: 0,
        pacnew_count: 0,
        pacsave_count: 0,
        services: Ok(crate::logic::services::restart::ServiceDiscovery {
            candidates: Vec::new(),
            coverage: crate::logic::summary::Coverage::Full,
        }),
        snapshot_label: None,
        coverage: crate::logic::summary::Coverage::Full,
    };

    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Esc, KeyModifiers::empty());

    handle_modal_key(ke, &mut app, &add_tx);

    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify Enter key closes `PostSummary` modal and doesn't restore it.
///
/// Inputs:
/// - `PostSummary` modal
/// - Enter key event
///
/// Output:
/// - Modal is set to None and remains None (not restored)
///
/// Details:
/// - Tests that Enter also works to close the modal
fn post_summary_enter_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::PostSummary {
        success: true,
        changed_files: 0,
        pacnew_count: 0,
        pacsave_count: 0,
        services: Ok(crate::logic::services::restart::ServiceDiscovery {
            candidates: Vec::new(),
            coverage: crate::logic::summary::Coverage::Full,
        }),
        snapshot_label: None,
        coverage: crate::logic::summary::Coverage::Full,
    };

    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Enter, KeyModifiers::empty());

    handle_modal_key(ke, &mut app, &add_tx);

    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify numpad Enter (carriage return) closes `PostSummary` modal like main Enter.
///
/// Inputs:
/// - `PostSummary` modal
/// - `KeyCode::Char`('\r')
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Ensures numpad Enter handling does not break `PostSummary`; same outcome as main Enter
fn post_summary_numpad_enter_carriage_return_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::PostSummary {
        success: true,
        changed_files: 0,
        pacnew_count: 0,
        pacsave_count: 0,
        services: Ok(crate::logic::services::restart::ServiceDiscovery {
            candidates: Vec::new(),
            coverage: crate::logic::summary::Coverage::Full,
        }),
        snapshot_label: None,
        coverage: crate::logic::summary::Coverage::Full,
    };
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Char('\r'), KeyModifiers::empty());
    handle_modal_key(ke, &mut app, &add_tx);
    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify numpad Enter (newline) closes `PostSummary` modal like main Enter.
///
/// Inputs:
/// - `PostSummary` modal
/// - `KeyCode::Char`('\n')
///
/// Output:
/// - Modal is set to None
///
/// Details:
/// - Ensures numpad Enter handling does not break `PostSummary`; same outcome as main Enter
fn post_summary_numpad_enter_newline_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::PostSummary {
        success: true,
        changed_files: 0,
        pacnew_count: 0,
        pacsave_count: 0,
        services: Ok(crate::logic::services::restart::ServiceDiscovery {
            candidates: Vec::new(),
            coverage: crate::logic::summary::Coverage::Full,
        }),
        snapshot_label: None,
        coverage: crate::logic::summary::Coverage::Full,
    };
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Char('\n'), KeyModifiers::empty());
    handle_modal_key(ke, &mut app, &add_tx);
    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: `r` on the post-transaction summary does nothing visible (wave 0).
///
/// Inputs:
/// - `PostSummary` modal of a successful run, `r` key.
///
/// Output:
/// - No toast, no queued executor request, the summary stays open.
///
/// Details:
/// - Rollback is not implemented yet; the key used to show a placeholder toast that made
///   users think an undo existed (A.16).
fn post_summary_r_is_silent_noop() {
    let mut app = new_app();
    app.modal = crate::state::Modal::PostSummary {
        success: true,
        changed_files: 0,
        pacnew_count: 0,
        pacsave_count: 0,
        services: Ok(crate::logic::services::restart::ServiceDiscovery {
            candidates: Vec::new(),
            coverage: crate::logic::summary::Coverage::Full,
        }),
        snapshot_label: None,
        coverage: crate::logic::summary::Coverage::Full,
    };
    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    handle_modal_key(
        key_event(KeyCode::Char('r'), KeyModifiers::empty()),
        &mut app,
        &add_tx,
    );
    assert!(app.toast_message.is_none());
    assert!(app.pending_executor_request.is_none());
    assert!(matches!(app.modal, crate::state::Modal::PostSummary { .. }));
}
