//! Workflow contracts driven through production dispatch, rendering and command builders.

#![cfg(unix)]

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use pacsea::install::{self, ExecutorRequest};
use pacsea::logic::privilege::AuthMode;
use pacsea::state::modal::{CascadeMode, PasswordPurpose, PreflightHeaderChips};
use pacsea::state::{AppState, Modal, PackageItem, PreflightAction, PreflightTab, Source};
use ratatui::{Terminal, backend::TestBackend};
use tokio::sync::mpsc;

#[path = "common/privilege.rs"]
mod privilege;
use privilege::PrivilegeFixture;

/// What: Build an official package fixture.
///
/// Inputs: A package name.
///
/// Output: A package without machine-specific metadata.
///
/// Details: The package is never installed by these tests.
fn package(name: &str) -> PackageItem {
    PackageItem {
        name: name.into(),
        version: "1.0".into(),
        description: String::new(),
        source: Source::Official {
            repo: "extra".into(),
            arch: "x86_64".into(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }
}

/// What: Send a key through the public event dispatcher.
///
/// Inputs: Application state and one key.
///
/// Output: State mutated by the production modal handler.
///
/// Details: Disconnected background channels prevent network or executor work.
fn press(app: &mut AppState, code: KeyCode) {
    let (query, _) = mpsc::unbounded_channel();
    let (details, _) = mpsc::unbounded_channel();
    let (preview, _) = mpsc::unbounded_channel();
    let (add, _) = mpsc::unbounded_channel();
    let (pkgbuild, _) = mpsc::unbounded_channel();
    let (comments, _) = mpsc::unbounded_channel();
    let (checks, _) = mpsc::unbounded_channel();
    let _ = pacsea::events::handle_event(
        &Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
        app,
        &query,
        &details,
        &preview,
        &add,
        &pkgbuild,
        &comments,
        &checks,
    );
}

/// What: Render the actual UI into a terminal buffer.
///
/// Inputs: State containing the modal to render.
///
/// Output: Visible terminal text.
///
/// Details: No terminal emulator or desktop window is opened.
fn render(app: &mut AppState) -> String {
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("test terminal");
    terminal
        .draw(|frame| pacsea::ui::ui(frame, app))
        .expect("render UI");
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect()
}

/// What: Create a system-update selection.
///
/// Inputs: Whether any update action is selected.
///
/// Output: Modal with a known initial cursor and country.
///
/// Details: Execution is only queued, never dispatched to an executor.
fn update_modal(selected: bool) -> Modal {
    Modal::SystemUpdate {
        do_mirrors: false,
        do_pacman: selected,
        force_sync: false,
        do_aur: false,
        do_cache: false,
        mirrors: Default::default(),
        mirror_count: 10,
        cursor: 0,
    }
}

/// What: Exercise update navigation, toggling and cancellation.
/// Inputs: Down, Space and Escape on the real modal.
/// Output: Selected pacman option toggles, then the modal closes.
/// Details: Would fail if event dispatch stopped calling the update handler.
#[test]
fn system_update_navigation_toggle_and_cancel() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState {
        modal: update_modal(false),
        dry_run: true,
        ..Default::default()
    };
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    assert!(matches!(
        app.modal,
        Modal::SystemUpdate {
            cursor: 1,
            do_pacman: true,
            ..
        }
    ));
    press(&mut app, KeyCode::Esc);
    assert!(matches!(app.modal, Modal::None));
    assert!(app.pending_executor_request.is_none());
}

/// What: Reject an update selection with no actions.
/// Inputs: Enter with every checkbox disabled.
/// Output: An alert and no pending update command.
/// Details: Checks the result of the handler rather than the input flags.
#[test]
fn system_update_without_actions_does_not_queue_work() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState {
        modal: update_modal(false),
        dry_run: true,
        ..Default::default()
    };
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.modal, Modal::Alert { .. }));
    assert!(app.pending_update_commands.is_none());
    assert!(app.pending_executor_request.is_none());
}

/// What: Route an official update through authentication to its executor request.
/// Inputs: Enter on an update selection, then a fixture-validated password.
/// Output: The real pacman update command and dry-run flag reach the executor request.
/// Details: PATH contains inert privilege tools; no host authentication occurs.
#[test]
fn system_update_password_submission_queues_actual_command() {
    let _fixture = {
        let fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
        fixture.accept_password("fixture-password");
        fixture
    };
    let mut app = AppState {
        modal: update_modal(true),
        dry_run: true,
        ..Default::default()
    };
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        app.modal,
        Modal::PasswordPrompt {
            purpose: PasswordPurpose::Update,
            ..
        }
    ));
    for ch in "fixture-password".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    press(&mut app, KeyCode::Enter);
    let Some(ExecutorRequest::Update {
        commands,
        password,
        dry_run,
        ..
    }) = &app.pending_executor_request
    else {
        panic!("update request missing: {:?}", app.modal);
    };
    assert!(*dry_run);
    assert_eq!(password.as_deref(), Some("fixture-password"));
    assert_eq!(commands.len(), 1);
    assert!(commands[0].contains("pacman -Syu --noconfirm"));
    assert!(matches!(
        app.modal,
        Modal::PreflightExec {
            action: PreflightAction::Install,
            ..
        }
    ));
}

/// What: Cancel an update password prompt.
/// Inputs: A queued update and Escape.
/// Output: The prompt closes and queued update commands are discarded.
/// Details: Verifies cancellation cleanup performed by the real handler.
#[test]
fn cancelling_update_password_discards_pending_commands() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState {
        modal: update_modal(true),
        dry_run: true,
        ..Default::default()
    };
    press(&mut app, KeyCode::Enter);
    assert!(app.pending_update_commands.is_some());
    press(&mut app, KeyCode::Esc);
    assert!(matches!(app.modal, Modal::None));
    assert!(app.pending_update_commands.is_none());
    assert!(app.pending_executor_request.is_none());
}

/// What: Edit a password through production key handling.
/// Inputs: Multibyte characters, navigation, Backspace and Escape.
/// Output: Character-based cursor editing and cancellation preserve package context.
/// Details: Replaces tests that only initialized the expected password state.
#[test]
fn password_editing_and_cancellation_use_real_dispatch() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState {
        dry_run: true,
        ..Default::default()
    };
    install::start_integrated_install(&mut app, &package("test-package"), true);
    for code in [
        KeyCode::Char('é'),
        KeyCode::Char('a'),
        KeyCode::Left,
        KeyCode::Char('ß'),
        KeyCode::End,
        KeyCode::Backspace,
    ] {
        press(&mut app, code);
    }
    let Modal::PasswordPrompt {
        input,
        cursor,
        items,
        error,
        ..
    } = &app.modal
    else {
        panic!("password prompt missing");
    };
    assert_eq!(input.as_str(), "éß");
    assert_eq!(*cursor, 2);
    assert_eq!(items[0].name, "test-package");
    assert!(error.is_none());
    press(&mut app, KeyCode::Esc);
    assert!(matches!(app.modal, Modal::None));
    assert!(app.pending_executor_request.is_none());
}

/// What: Hand off an install password to the executor.
/// Inputs: Two packages and a password containing shell punctuation.
/// Output: The real handler preserves package names, password and dry-run mode.
/// Details: The inert sudo fixture validates credentials without executing packages.
#[test]
fn install_password_submission_preserves_context() {
    let _fixture = {
        let fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
        fixture.accept_password("pass'\"$`\\word");
        fixture
    };
    let mut app = AppState {
        dry_run: true,
        ..Default::default()
    };
    install::start_integrated_install_all(&mut app, &[package("one"), package("two")], true);
    for ch in "pass'\"$`\\word".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    press(&mut app, KeyCode::Enter);
    let Some(ExecutorRequest::Install {
        items,
        password,
        dry_run,
        refresh_sync_db,
    }) = &app.pending_executor_request
    else {
        panic!("install request missing: {:?}", app.modal);
    };
    assert_eq!(
        items.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["one", "two"]
    );
    assert_eq!(password.as_deref(), Some("pass'\"$`\\word"));
    assert!(*dry_run);
    assert!(!refresh_sync_db);
}

/// What: Preserve preflight action, targets, cascade and authentication at execution handoff.
/// Inputs: Install, remove and downgrade actions with two packages.
/// Output: Production creates the corresponding executor request and execution modal.
/// Details: Exercises request creation rather than constructing requests in the test.
#[test]
fn preflight_handoff_preserves_action_and_targets() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    for action in [
        PreflightAction::Install,
        PreflightAction::Remove,
        PreflightAction::Downgrade,
    ] {
        let items = vec![package("one"), package("two")];
        let mut app = AppState {
            dry_run: true,
            remove_cascade_mode: CascadeMode::CascadeWithConfigs,
            ..Default::default()
        };
        pacsea::events::start_execution(
            &mut app,
            &items,
            action,
            PreflightHeaderChips::default(),
            Some("fixture".into()),
        );
        assert!(
            matches!(app.modal, Modal::PreflightExec { action: actual, .. } if actual == action)
        );
        match app.pending_executor_request.expect("request") {
            ExecutorRequest::Install {
                items: actual,
                password,
                dry_run,
                ..
            } => {
                assert_eq!(action, PreflightAction::Install);
                assert_eq!(
                    actual.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
                    ["one", "two"]
                );
                assert_eq!(password.as_deref(), Some("fixture"));
                assert!(dry_run);
            }
            ExecutorRequest::Remove {
                names,
                password,
                dry_run,
                cascade,
            } => {
                assert_eq!(action, PreflightAction::Remove);
                assert_eq!(names, ["one", "two"]);
                assert_eq!(cascade, CascadeMode::CascadeWithConfigs);
                assert_eq!(password.as_deref(), Some("fixture"));
                assert!(dry_run);
            }
            ExecutorRequest::Downgrade {
                names,
                password,
                dry_run,
            } => {
                assert_eq!(action, PreflightAction::Downgrade);
                assert_eq!(names, ["one", "two"]);
                assert_eq!(password.as_deref(), Some("fixture"));
                assert!(dry_run);
            }
            other => panic!("wrong request: {other:?}"),
        }
    }
}

/// What: Render execution errors and package names through the real terminal UI.
/// Inputs: Failed install progress with a network diagnostic.
/// Output: The diagnostic and package name are visible to the user.
/// Details: Tests the presentation boundary without manufacturing executor events.
#[test]
fn execution_modal_renders_package_and_network_error() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState {
        modal: Modal::PreflightExec {
            items: vec![package("contract-package")],
            action: PreflightAction::Install,
            tab: PreflightTab::Summary,
            verbose: true,
            log_lines: vec!["Network error: could not resolve host".into()],
            abortable: false,
            header_chips: PreflightHeaderChips::default(),
            success: Some(false),
        },
        ..Default::default()
    };
    let text = render(&mut app);
    assert!(
        text.contains("Network error: could not resolve host"),
        "{text}"
    );
    assert!(text.contains("contract-package"), "{text}");
}

/// What: Keep a password out of the rendered prompt.
/// Inputs: A secret password and a validation error.
/// Output: The error is visible and the secret is absent.
/// Details: Checks actual rendering rather than inspecting the modal's fields.
#[test]
fn password_prompt_renders_error_without_exposing_secret() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState {
        modal: Modal::PasswordPrompt {
            purpose: PasswordPurpose::Install,
            items: vec![package("contract-package")],
            input: "never-display-this-secret".into(),
            cursor: 25,
            error: Some("Fixture authentication failed".into()),
        },
        ..Default::default()
    };
    let text = render(&mut app);
    assert!(text.contains("Fixture authentication failed"), "{text}");
    assert!(!text.contains("never-display-this-secret"), "{text}");
}

/// What: Verify credential validation against a controlled executable boundary.
/// Inputs: A known valid password, an invalid password and an empty password.
/// Output: Only the valid password is accepted, including literal shell punctuation.
/// Details: Positive control detects validators that reject every input; no host sudo is used.
#[test]
fn password_validation_accepts_only_fixture_password() {
    let _fixture = {
        let fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
        fixture.accept_password("pass'\"$`\\word");
        fixture
    };
    assert_eq!(
        pacsea::logic::password::validate_sudo_password("pass'\"$`\\word"),
        Ok(true)
    );
    assert_eq!(
        pacsea::logic::password::validate_sudo_password("incorrect"),
        Ok(false)
    );
    assert_eq!(
        pacsea::logic::password::validate_sudo_password(""),
        Ok(false)
    );
}

/// What: Run picker input through the outer event router, including j/k text.
/// Inputs: A dry-run mirror refresh with two entries and an opt-in save.
/// Output: The pending command includes both names but cannot save preferences.
/// Details: No executor is launched. The privilege tool is a fixture.
#[test]
fn mirror_country_picker_reaches_auth_with_a_complete_dry_run() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState {
        modal: update_modal(false),
        dry_run: true,
        ..Default::default()
    };
    for key in [
        KeyCode::Right,
        KeyCode::Char('j'),
        KeyCode::Char('p'),
        KeyCode::Enter,
        KeyCode::Char('c'),
        KeyCode::Char('n'),
        KeyCode::Enter,
        KeyCode::Enter,
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Enter,
    ] {
        press(&mut app, key);
    }
    assert!(matches!(
        app.modal,
        Modal::PasswordPrompt {
            purpose: PasswordPurpose::Update,
            ..
        }
    ));
    let commands = app
        .pending_update_commands
        .as_ref()
        .expect("queued mirror command");
    assert_eq!(commands.len(), 1);
    assert!(commands[0].contains("--country 'Japan,China'"));
    assert!(app.pending_mirror_defaults.is_none());
    press(&mut app, KeyCode::Esc);
    assert!(app.pending_update_commands.is_none());
}

/// What: Confirm a saved multi-country draft reaches the authentication boundary intact.
/// Inputs: A prompt-only privilege fixture, enabled mirrors, an adjusted count and a custom country.
/// Output: Both preferences are pending until cancellation, which drops both.
/// Details: Never authenticate or dispatch an executor request.
#[test]
fn mirror_defaults_are_pending_only_until_auth_cancellation() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState {
        modal: update_modal(false),
        dry_run: false,
        ..Default::default()
    };
    let Modal::SystemUpdate { mirrors, .. } = &mut app.modal else {
        unreachable!()
    };
    mirrors.scope = pacsea::state::mirrors::Scope::parse("Japan, China, Local Region");
    for key in [
        KeyCode::Char(' '),
        KeyCode::Char('+'),
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Enter,
    ] {
        press(&mut app, key);
    }
    assert_eq!(
        app.pending_mirror_defaults,
        Some(("Japan, China, Local Region".to_string(), 11))
    );
    press(&mut app, KeyCode::Esc);
    assert!(app.pending_mirror_defaults.is_none());
    assert!(app.pending_executor_request.is_none());
}

/// What: Send an opted-in refresh through the fixture-backed authentication path.
/// Inputs: Multi-country update with cache cleanup following the mirror command.
/// Output: The executor receives the full preferences and a grouped cache fallback.
/// Details: The receiver is never run. A failed earlier command must bypass every cache alternative.
#[test]
fn mirror_defaults_follow_the_authenticated_request() {
    let fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    fixture.accept_password("fixture-password");
    let mut app = AppState {
        modal: update_modal(true),
        dry_run: false,
        ..Default::default()
    };
    let Modal::SystemUpdate {
        mirrors,
        do_cache,
        do_mirrors,
        ..
    } = &mut app.modal
    else {
        unreachable!()
    };
    mirrors.scope = pacsea::state::mirrors::Scope::parse("China, Japan");
    *do_cache = true;
    *do_mirrors = true;
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Enter);
    for ch in "fixture-password".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    press(&mut app, KeyCode::Enter);
    let Some(ExecutorRequest::Update {
        commands,
        mirror_defaults,
        ..
    }) = &app.pending_executor_request
    else {
        panic!("missing authenticated request")
    };
    assert_eq!(
        mirror_defaults.as_ref(),
        Some(&("China, Japan".to_owned(), 10))
    );
    assert!(commands[0].contains("--country 'China,Japan'"));
    let cleanup = commands.last().expect("cache cleanup");
    assert!(cleanup.starts_with("{ ") && cleanup.ends_with("true; }"));
    assert!(app.pending_mirror_defaults.is_none());
}
