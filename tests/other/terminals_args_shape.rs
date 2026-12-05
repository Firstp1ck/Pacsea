#![cfg(not(target_os = "windows"))]

use crossterm::event::{
    Event as CEvent, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use pacsea as crate_root;

#[test]
/// What: Test tilix terminal argument shape for system update command.
///
/// Inputs:
/// - Fake tilix executable on PATH.
/// - `SystemUpdate` Enter key event.
///
/// Output:
/// - First three args are `["--", "bash", "-lc"]`.
///
/// Details:
/// - Verifies tilix terminal emulator uses "--", "bash", "-lc" argument pattern.
/// - Tests terminal argument shape detection for system update operations.
fn ui_options_update_system_enter_triggers_tilix_args_shape() {
    let _env_lock = crate::env_guard::acquire();
    let fixture = crate::terminal_fixture::TerminalFixture::new("tilix");

    let mut app = crate_root::state::AppState::default();
    let (qtx, _qrx) = tokio::sync::mpsc::unbounded_channel();
    let (dtx, _drx) = tokio::sync::mpsc::unbounded_channel();
    let (ptx, _prx) = tokio::sync::mpsc::unbounded_channel();
    let (atx, _arx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_tx, _pkgb_rx) = tokio::sync::mpsc::unbounded_channel();
    let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_check_tx, _pkgb_check_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate_root::state::PkgbuildCheckRequest>();
    app.options_button_rect = Some((5, 5, 10, 1));
    let click_options = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 5,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_options,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    app.options_menu_rect = Some((5, 6, 20, 3));
    let click_menu_update = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 7,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_menu_update,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
    let _ = crate_root::events::handle_event(
        &enter,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let body = fixture.read_args();
    let lines: Vec<&str> = body.lines().collect();
    assert!(lines.len() >= 3, "expected at least 3 args, got: {body}");
    assert_eq!(lines[0], "--");
    assert_eq!(lines[1], "bash");
    assert_eq!(lines[2], "-lc");
}

#[test]
/// What: Test mate-terminal argument shape for system update command.
///
/// Inputs:
/// - Fake mate-terminal executable on PATH.
/// - `SystemUpdate` Enter key event.
///
/// Output:
/// - First three args are `["--", "bash", "-lc"]`.
///
/// Details:
/// - Verifies mate-terminal uses "--", "bash", "-lc" argument pattern.
/// - Tests terminal argument shape detection for system update operations.
fn ui_options_update_system_enter_triggers_mate_terminal_args_shape() {
    let _env_lock = crate::env_guard::acquire();
    let fixture = crate::terminal_fixture::TerminalFixture::new("mate-terminal");

    let mut app = crate_root::state::AppState::default();
    let (qtx, _qrx) = tokio::sync::mpsc::unbounded_channel();
    let (dtx, _drx) = tokio::sync::mpsc::unbounded_channel();
    let (ptx, _prx) = tokio::sync::mpsc::unbounded_channel();
    let (atx, _arx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_tx, _pkgb_rx) = tokio::sync::mpsc::unbounded_channel();
    let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_check_tx, _pkgb_check_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate_root::state::PkgbuildCheckRequest>();
    app.options_button_rect = Some((5, 5, 10, 1));
    let click_options = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 5,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_options,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    app.options_menu_rect = Some((5, 6, 20, 3));
    let click_menu_update = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 7,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_menu_update,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
    let _ = crate_root::events::handle_event(
        &enter,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let body = fixture.read_args();
    let lines: Vec<&str> = body.lines().collect();
    assert!(lines.len() >= 3, "expected at least 3 args, got: {body}");
    assert_eq!(lines[0], "--");
    assert_eq!(lines[1], "bash");
    assert_eq!(lines[2], "-lc");
}

#[test]
/// What: Test gnome-terminal argument shape for system update command.
///
/// Inputs:
/// - Fake gnome-terminal executable with PATH isolated.
/// - `SystemUpdate` Enter key event.
///
/// Output:
/// - First three args are `["--", "bash", "-lc"]`.
///
/// Details:
/// - Verifies gnome-terminal uses "--", "bash", "-lc" argument pattern.
/// - Tests terminal argument shape detection for system update operations.
fn ui_options_update_system_enter_triggers_gnome_terminal_args_shape() {
    let _env_lock = crate::env_guard::acquire();
    let fixture = crate::terminal_fixture::TerminalFixture::new("gnome-terminal");

    let mut app = crate_root::state::AppState::default();
    let (qtx, _qrx) = tokio::sync::mpsc::unbounded_channel();
    let (dtx, _drx) = tokio::sync::mpsc::unbounded_channel();
    let (ptx, _prx) = tokio::sync::mpsc::unbounded_channel();
    let (atx, _arx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_tx, _pkgb_rx) = tokio::sync::mpsc::unbounded_channel();
    let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_check_tx, _pkgb_check_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate_root::state::PkgbuildCheckRequest>();
    app.options_button_rect = Some((5, 5, 10, 1));
    let click_options = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 5,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_options,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    app.options_menu_rect = Some((5, 6, 20, 3));
    let click_menu_update = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 7,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_menu_update,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
    let _ = crate_root::events::handle_event(
        &enter,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let body = fixture.read_args();
    let lines: Vec<&str> = body.lines().collect();
    assert!(lines.len() >= 3, "expected at least 3 args, got: {body}");
    assert_eq!(lines[0], "--");
    assert_eq!(lines[1], "bash");
    assert_eq!(lines[2], "-lc");
}

#[test]
/// What: Test konsole terminal argument shape for system update command.
///
/// Inputs:
/// - Fake konsole executable with PATH isolated.
/// - `SystemUpdate` Enter key event.
///
/// Output:
/// - First three args are `["-e", "bash", "-lc"]`.
///
/// Details:
/// - Verifies konsole uses "-e", "bash", "-lc" argument pattern.
/// - Tests terminal argument shape detection for system update operations.
fn ui_options_update_system_enter_triggers_konsole_args_shape() {
    let _env_lock = crate::env_guard::acquire();
    let fixture = crate::terminal_fixture::TerminalFixture::new("konsole");

    let mut app = crate_root::state::AppState::default();
    let (qtx, _qrx) = tokio::sync::mpsc::unbounded_channel();
    let (dtx, _drx) = tokio::sync::mpsc::unbounded_channel();
    let (ptx, _prx) = tokio::sync::mpsc::unbounded_channel();
    let (atx, _arx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_tx, _pkgb_rx) = tokio::sync::mpsc::unbounded_channel();
    let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_check_tx, _pkgb_check_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate_root::state::PkgbuildCheckRequest>();
    app.options_button_rect = Some((5, 5, 10, 1));
    let click_options = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 5,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_options,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    app.options_menu_rect = Some((5, 6, 20, 3));
    let click_menu_update = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 7,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_menu_update,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
    let _ = crate_root::events::handle_event(
        &enter,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let body = fixture.read_args();
    let lines: Vec<&str> = body.lines().collect();
    assert!(lines.len() >= 3, "expected at least 3 args, got: {body}");
    assert_eq!(lines[0], "-e");
    assert_eq!(lines[1], "bash");
    assert_eq!(lines[2], "-lc");
}

#[test]
/// What: Test alacritty terminal argument shape for system update command.
///
/// Inputs:
/// - Fake alacritty executable with PATH isolated.
/// - `SystemUpdate` Enter key event.
///
/// Output:
/// - First three args are `["-e", "bash", "-lc"]`.
///
/// Details:
/// - Verifies alacritty uses "-e", "bash", "-lc" argument pattern.
/// - Tests terminal argument shape detection for system update operations.
fn ui_options_update_system_enter_triggers_alacritty_args_shape() {
    let _env_lock = crate::env_guard::acquire();
    let fixture = crate::terminal_fixture::TerminalFixture::new("alacritty");

    let mut app = crate_root::state::AppState::default();
    let (qtx, _qrx) = tokio::sync::mpsc::unbounded_channel();
    let (dtx, _drx) = tokio::sync::mpsc::unbounded_channel();
    let (ptx, _prx) = tokio::sync::mpsc::unbounded_channel();
    let (atx, _arx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_tx, _pkgb_rx) = tokio::sync::mpsc::unbounded_channel();
    let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_check_tx, _pkgb_check_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate_root::state::PkgbuildCheckRequest>();
    app.options_button_rect = Some((5, 5, 10, 1));
    let click_options = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 5,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_options,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    app.options_menu_rect = Some((5, 6, 20, 3));
    let click_menu_update = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 7,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_menu_update,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
    let _ = crate_root::events::handle_event(
        &enter,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let body = fixture.read_args();
    let lines: Vec<&str> = body.lines().collect();
    assert!(lines.len() >= 3, "expected at least 3 args, got: {body}");
    assert_eq!(lines[0], "-e");
    assert_eq!(lines[1], "bash");
    assert_eq!(lines[2], "-lc");
}

#[test]
/// What: Test kitty terminal argument shape for system update command.
///
/// Inputs:
/// - Fake kitty executable with PATH isolated.
/// - `SystemUpdate` Enter key event.
///
/// Output:
/// - First two args are `["bash", "-lc"]`.
///
/// Details:
/// - Verifies kitty uses "bash", "-lc" argument pattern (no prefix flags).
/// - Tests terminal argument shape detection for system update operations.
fn ui_options_update_system_enter_triggers_kitty_args_shape() {
    let _env_lock = crate::env_guard::acquire();
    let fixture = crate::terminal_fixture::TerminalFixture::new("kitty");

    let mut app = crate_root::state::AppState::default();
    let (qtx, _qrx) = tokio::sync::mpsc::unbounded_channel();
    let (dtx, _drx) = tokio::sync::mpsc::unbounded_channel();
    let (ptx, _prx) = tokio::sync::mpsc::unbounded_channel();
    let (atx, _arx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_tx, _pkgb_rx) = tokio::sync::mpsc::unbounded_channel();
    let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_check_tx, _pkgb_check_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate_root::state::PkgbuildCheckRequest>();
    app.options_button_rect = Some((5, 5, 10, 1));
    let click_options = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 5,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_options,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    app.options_menu_rect = Some((5, 6, 20, 3));
    let click_menu_update = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 7,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_menu_update,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
    let _ = crate_root::events::handle_event(
        &enter,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let body = fixture.read_args();
    let lines: Vec<&str> = body.lines().collect();
    assert!(lines.len() >= 2, "expected at least 2 args, got: {body}");
    assert_eq!(lines[0], "bash");
    assert_eq!(lines[1], "-lc");
}

#[test]
/// What: Test xterm terminal argument shape for system update command.
///
/// Inputs:
/// - Fake xterm executable with PATH isolated.
/// - `SystemUpdate` Enter key event.
///
/// Output:
/// - First four args are `["-hold", "-e", "bash", "-lc"]`.
///
/// Details:
/// - Verifies xterm uses "-hold", "-e", "bash", "-lc" argument pattern.
/// - Tests terminal argument shape detection for system update operations.
fn ui_options_update_system_enter_triggers_xterm_args_shape() {
    let _env_lock = crate::env_guard::acquire();
    let fixture = crate::terminal_fixture::TerminalFixture::new("xterm");

    let mut app = crate_root::state::AppState::default();
    let (qtx, _qrx) = tokio::sync::mpsc::unbounded_channel();
    let (dtx, _drx) = tokio::sync::mpsc::unbounded_channel();
    let (ptx, _prx) = tokio::sync::mpsc::unbounded_channel();
    let (atx, _arx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_tx, _pkgb_rx) = tokio::sync::mpsc::unbounded_channel();
    let (comments_tx, _comments_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pkgb_check_tx, _pkgb_check_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate_root::state::PkgbuildCheckRequest>();
    app.options_button_rect = Some((5, 5, 10, 1));
    let click_options = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 5,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_options,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    app.options_menu_rect = Some((5, 6, 20, 3));
    let click_menu_update = CEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 7,
        modifiers: KeyModifiers::empty(),
    });
    let _ = crate_root::events::handle_event(
        &click_menu_update,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let enter = CEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()));
    let _ = crate_root::events::handle_event(
        &enter,
        &mut app,
        &qtx,
        &dtx,
        &ptx,
        &atx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
    let body = fixture.read_args();
    let lines: Vec<&str> = body.lines().collect();
    assert!(lines.len() >= 4, "expected at least 4 args, got: {body}");
    assert_eq!(lines[0], "-hold");
    assert_eq!(lines[1], "-e");
    assert_eq!(lines[2], "bash");
    assert_eq!(lines[3], "-lc");
}
