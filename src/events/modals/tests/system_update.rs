//! Tests for `SystemUpdate` modal key event handling.

use crossterm::event::{KeyCode, KeyModifiers};
use tokio::sync::mpsc;

use crate::state::PackageItem;

use super::common::{key_event, new_app};
use super::handle_modal_key;

#[test]
/// What: Verify Esc key closes `SystemUpdate` modal and doesn't restore it.
///
/// Inputs:
/// - `SystemUpdate` modal with default settings
/// - Esc key event
///
/// Output:
/// - Modal is set to None and remains None (not restored)
///
/// Details:
/// - Tests the bug fix where Esc was being immediately restored
fn system_update_esc_closes_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::SystemUpdate {
        do_mirrors: false,
        do_pacman: false,
        force_sync: false,
        do_aur: false,
        do_cache: false,
        mirrors: Default::default(),
        mirror_count: 10,
        cursor: 0,
    };

    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Esc, KeyModifiers::empty());

    handle_modal_key(ke, &mut app, &add_tx);

    assert!(matches!(app.modal, crate::state::Modal::None));
}

#[test]
/// What: Verify navigation keys in `SystemUpdate` modal don't close it.
///
/// Inputs:
/// - `SystemUpdate` modal
/// - Up/Down key events
///
/// Output:
/// - Modal remains open and cursor position changes
///
/// Details:
/// - Ensures other keys still work correctly after the Esc fix
fn system_update_navigation_preserves_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::SystemUpdate {
        do_mirrors: false,
        do_pacman: false,
        force_sync: false,
        do_aur: false,
        do_cache: false,
        mirrors: Default::default(),
        mirror_count: 10,
        cursor: 0,
    };

    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();

    // Press Down - should move cursor and keep modal open
    let ke_down = key_event(KeyCode::Down, KeyModifiers::empty());
    handle_modal_key(ke_down, &mut app, &add_tx);

    match &app.modal {
        crate::state::Modal::SystemUpdate { cursor, .. } => {
            assert_eq!(*cursor, 1);
        }
        _ => panic!("Modal should remain SystemUpdate after Down key"),
    }

    // Press Up - should move cursor back and keep modal open
    let ke_up = key_event(KeyCode::Up, KeyModifiers::empty());
    handle_modal_key(ke_up, &mut app, &add_tx);

    match &app.modal {
        crate::state::Modal::SystemUpdate { cursor, .. } => {
            assert_eq!(*cursor, 0);
        }
        _ => panic!("Modal should remain SystemUpdate after Up key"),
    }
}

#[test]
/// What: Verify unhandled keys in `SystemUpdate` modal don't break state.
///
/// Inputs:
/// - `SystemUpdate` modal
/// - Unhandled key event (e.g., 'z')
///
/// Output:
/// - Modal remains open with unchanged state
///
/// Details:
/// - Ensures unhandled keys don't cause issues
fn system_update_unhandled_key_preserves_modal() {
    let mut app = new_app();
    app.modal = crate::state::Modal::SystemUpdate {
        do_mirrors: false,
        do_pacman: false,
        force_sync: false,
        do_aur: false,
        do_cache: false,
        mirrors: Default::default(),
        mirror_count: 10,
        cursor: 0,
    };

    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let ke = key_event(KeyCode::Char('z'), KeyModifiers::empty());

    handle_modal_key(ke, &mut app, &add_tx);

    // Modal should remain open since 'z' is not handled
    match &app.modal {
        crate::state::Modal::SystemUpdate { cursor, .. } => {
            assert_eq!(*cursor, 0);
        }
        _ => panic!("Modal should remain SystemUpdate for unhandled key"),
    }
}

#[test]
/// What: Verify toggle keys in `SystemUpdate` modal work correctly.
///
/// Inputs:
/// - `SystemUpdate` modal
/// - Space key event to toggle options
///
/// Output:
/// - Modal remains open and flags are toggled
///
/// Details:
/// - Ensures toggle functionality still works after the Esc fix
fn system_update_toggle_works() {
    let mut app = new_app();
    app.modal = crate::state::Modal::SystemUpdate {
        do_mirrors: false,
        do_pacman: false,
        force_sync: false,
        do_aur: false,
        do_cache: false,
        mirrors: Default::default(),
        mirror_count: 10,
        cursor: 0,
    };

    let (add_tx, _add_rx) = mpsc::unbounded_channel::<PackageItem>();

    // Press Space to toggle the first option (do_mirrors)
    let ke_space = key_event(KeyCode::Char(' '), KeyModifiers::empty());
    handle_modal_key(ke_space, &mut app, &add_tx);

    match &app.modal {
        crate::state::Modal::SystemUpdate {
            do_mirrors, cursor, ..
        } => {
            assert!(*do_mirrors);
            assert_eq!(*cursor, 0);
        }
        _ => panic!("Modal should remain SystemUpdate after Space key"),
    }
}

/// What: Typing a country code in the picker must not move the update cursor.
///
/// Inputs: Right on the mirrors row, followed by j and p.
///
/// Output: The enclosing dialog stays on its mirror row.
///
/// Details: Outside the picker j still navigates.
#[test]
fn mirror_picker_keeps_j_as_text() {
    let mut app = new_app();
    crate::events::global::handle_options_system_update(&mut app);
    let (tx, _rx) = mpsc::unbounded_channel();
    for key in [KeyCode::Right, KeyCode::Char('j'), KeyCode::Char('p')] {
        handle_modal_key(key_event(key, KeyModifiers::empty()), &mut app, &tx);
    }
    assert!(matches!(
        app.modal,
        crate::state::Modal::SystemUpdate { cursor: 0, .. }
    ));
}

/// What: Exercise real modal dispatch with a deterministic selection.
/// Inputs: Existing settings, possibly including unknown country names.
/// Output: System Update with the mirrors row focused.
/// Details: No command is run and no host configuration is loaded.
fn with_countries(csv: &str) -> crate::state::AppState {
    let mut app = new_app();
    app.modal = crate::state::Modal::SystemUpdate {
        do_mirrors: false,
        do_pacman: false,
        force_sync: false,
        do_aur: false,
        do_cache: false,
        mirrors: crate::state::mirrors::Mirrors {
            scope: crate::state::mirrors::Scope::parse(csv),
            ..Default::default()
        },
        mirror_count: 20,
        cursor: 0,
    };
    app
}

/// Send a sequence to the real modal router.
fn send(app: &mut crate::state::AppState, keys: impl IntoIterator<Item = KeyCode>) {
    let (tx, _rx) = mpsc::unbounded_channel();
    for key in keys {
        handle_modal_key(key_event(key, KeyModifiers::empty()), app, &tx);
    }
}

/// Read the active dialog and fail if input unexpectedly closed it.
fn choices(app: &crate::state::AppState) -> &crate::state::mirrors::Mirrors {
    let crate::state::Modal::SystemUpdate { mirrors, .. } = &app.modal else {
        panic!("missing update dialog")
    };
    mirrors
}

/// All exact codes must win over substring matches, including DE, CH and US.
#[test]
fn every_code_can_be_selected_without_a_search_prefix() {
    for &(code, name) in crate::logic::mirror_countries::COUNTRIES {
        let mut app = with_countries("Worldwide");
        send(&mut app, [KeyCode::Right]);
        send(&mut app, code.to_lowercase().chars().map(KeyCode::Char));
        send(&mut app, [KeyCode::Enter]);
        assert_eq!(
            choices(&app)
                .picker
                .as_ref()
                .expect("still editing")
                .draft
                .csv(),
            name
        );
        send(&mut app, [KeyCode::Enter]);
        assert_eq!(choices(&app).scope.csv(), name);
        assert!(matches!(
            app.modal,
            crate::state::Modal::SystemUpdate {
                do_mirrors: true,
                ..
            }
        ));
    }
}

/// A missed query never accepts a hidden country or erases the session.
#[test]
fn no_matches_remain_editable_and_escape_unwinds_the_draft() {
    let mut app = with_countries("Germany, Japan, My Region");
    send(
        &mut app,
        [
            KeyCode::Right,
            KeyCode::Char('z'),
            KeyCode::Char('z'),
            KeyCode::Up,
            KeyCode::PageUp,
            KeyCode::Down,
            KeyCode::PageDown,
            KeyCode::Enter,
        ],
    );
    let picker = choices(&app).picker.as_ref().expect("empty search");
    assert!(picker.editing && picker.matches().is_empty());
    send(
        &mut app,
        [
            KeyCode::Esc,
            KeyCode::Char('j'),
            KeyCode::Char('p'),
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Esc,
        ],
    );
    assert!(choices(&app).picker.is_none());
    assert_eq!(choices(&app).scope.csv(), "Germany, Japan, My Region");
    send(&mut app, [KeyCode::Char('j')]);
    assert!(matches!(
        app.modal,
        crate::state::Modal::SystemUpdate { cursor: 1, .. }
    ));
    send(&mut app, [KeyCode::Char('k')]);
    assert!(matches!(
        app.modal,
        crate::state::Modal::SystemUpdate { cursor: 0, .. }
    ));
}

/// Custom values must be searchable, removable and recoverable like known entries.
#[test]
fn custom_entries_survive_edits_and_worldwide_is_explicit() {
    let mut app = with_countries("China, Japan, My Region");
    send(&mut app, [KeyCode::Right, KeyCode::Tab]);
    let p = choices(&app).picker.as_ref().expect("selected");
    assert_eq!(p.matches().len(), 3);
    send(
        &mut app,
        [
            KeyCode::Esc,
            KeyCode::Char('m'),
            KeyCode::Char('y'),
            KeyCode::Char(' '),
            KeyCode::Char('r'),
            KeyCode::Enter,
        ],
    );
    assert_eq!(
        choices(&app)
            .picker
            .as_ref()
            .expect("custom removed")
            .draft
            .csv(),
        "China, Japan"
    );
    send(&mut app, [KeyCode::Char(' '), KeyCode::Enter]);
    assert_eq!(choices(&app).scope.csv(), "China, Japan, My Region");
    send(
        &mut app,
        [
            KeyCode::Right,
            KeyCode::Tab,
            KeyCode::Up,
            KeyCode::Char(' '),
            KeyCode::Enter,
        ],
    );
    assert_eq!(choices(&app).scope.csv(), "Worldwide");
}

/// What: Click the real renderer’s edit, custom-country and Apply targets.
/// Inputs: A wide terminal and a custom entry outside the shipped catalog.
/// Output: Only the clicked country is removed from this run.
/// Details: Stale clicks after a view change must not toggle unrelated operations.
#[test]
fn mirror_picker_mouse_uses_rendered_rows() {
    use crate::state::mirrors::Hit;
    let mut app = with_countries("China, Japan, My Region");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    app.translations = crate::i18n::load_locale_file("en-US", &dir).expect("English");
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 32)).expect("terminal");
    for step in 0..3 {
        terminal
            .draw(|frame| crate::ui::ui(frame, &mut app))
            .expect("draw");
        let rect = choices(&app)
            .hits
            .iter()
            .find(|(_, hit)| match step {
                0 => matches!(hit, Hit::Edit(0)),
                1 => matches!(hit,Hit::Country(n) if n=="My Region"),
                _ => matches!(hit, Hit::Apply),
            })
            .expect("clickable control")
            .0;
        crate::events::modals::system_update::mouse(&mut app, rect.x, rect.y, None);
        assert!(choices(&app).hits.is_empty());
    }
    assert_eq!(choices(&app).scope.csv(), "China, Japan");
    assert!(choices(&app).picker.is_none());
}

/// Removing the only selected match leaves the query focused for correction.
#[test]
fn mirror_picker_selected_empty_search_keeps_focus() {
    let mut app = with_countries("China, Japan");
    send(
        &mut app,
        [
            KeyCode::Right,
            KeyCode::Tab,
            KeyCode::Char('j'),
            KeyCode::Char('p'),
            KeyCode::Enter,
        ],
    );
    let p = choices(&app).picker.as_ref().expect("search");
    assert_eq!(p.draft.csv(), "China");
    assert!(p.matches().is_empty() && p.editing);
    send(&mut app, [KeyCode::Enter, KeyCode::Char(' ')]);
    let p = choices(&app).picker.as_ref().expect("no match");
    assert_eq!(p.draft.csv(), "China");
}

/// A blank search never selects the first catalog row, even with terminal Enter aliases.
#[test]
fn mirror_picker_blank_search_keeps_selection() {
    let mut app = with_countries("Japan, China");
    send(
        &mut app,
        [KeyCode::Right, KeyCode::Char('/'), KeyCode::Char('\r')],
    );
    let p = choices(&app).picker.as_ref().expect("list");
    assert!(!p.editing);
    assert_eq!(p.draft.csv(), "Japan, China");
    send(
        &mut app,
        [
            KeyCode::Char('d'),
            KeyCode::Char('e'),
            KeyCode::Char('\n'),
            KeyCode::Enter,
        ],
    );
    assert_eq!(choices(&app).scope.csv(), "Japan, China, Germany");
}
