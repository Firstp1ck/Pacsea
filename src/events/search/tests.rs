use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;

use crate::state::{AppState, PackageItem, QueryInput};
use crate::theme::KeyChord;

use super::super::utils::matches_any;
use super::handle_search_key;
use super::helpers::navigate_pane;

/// What: Provide a baseline `AppState` tailored for search-pane tests without repeating setup boilerplate.
///
/// Inputs:
/// - None (relies on `Default::default()` for deterministic initial state).
///
/// Output:
/// - Fresh `AppState` ready for mutation inside individual test cases.
///
/// Details:
/// - Keeps search tests concise by centralizing the default application setup in one helper.
fn new_app() -> AppState {
    AppState::default()
}

/// What: Build an `AppState` preloaded with a shipped locale for vote-message assertions.
///
/// Inputs:
/// - `locale`: Shipped locale code such as `en-US` or `zh-CN`.
///
/// Output:
/// - `AppState` with that locale loaded into the primary translation map.
///
/// Details:
/// - Keeps the vote tests deterministic without relying on the host locale.
fn localized_app(locale: &str) -> AppState {
    let mut app = AppState::default();
    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    let translations = crate::i18n::load_locale_file(locale, &locales)
        .unwrap_or_else(|error| panic!("{locale} locale failed: {error}"));
    app.translations = translations.clone();
    app.translations_fallback = translations;
    app
}

#[test]
/// What: Insert-mode typing should update the search input, caret, and emit query messages.
///
/// Inputs:
/// - Key events for `'r'`, `'g'`, and `Backspace` applied in sequence while in insert mode.
///
/// Output:
/// - `app.input` transitions `"" -> "r" -> "rg" -> "r"`, and at least one query arrives on `qrx`.
///
/// Details:
/// - Validates caret/anchor bookkeeping indirectly by observing the query channel after each keystroke.
fn search_insert_typing_and_backspace() {
    let mut app = new_app();
    let (qtx, mut qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    assert_eq!(app.input, "r");
    // At least one query should have been sent
    assert!(qrx.try_recv().ok().is_some());
}

#[test]
/// What: Normal-mode selection commands should set the anchor and adjust the caret within bounds.
///
/// Inputs:
/// - Escape key to enter normal mode, followed by `'l'` (select-right) and `'h'` (select-left).
///
/// Output:
/// - `search_select_anchor` becomes `Some` and the caret remains within the valid input character range.
///
/// Details:
/// - Confirms the keymap translation respects the default bindings for navigation-style selection.
fn search_normal_mode_selection() {
    let mut app = new_app();
    app.input = "rip".into();
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    // Toggle into normal mode (Esc by default per KeyMap)
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    // Select right (default 'l')
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('l'), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    assert!(app.search_select_anchor.is_some());
    // Select left (default 'h')
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    assert!(app.search_caret <= crate::events::utils::char_count(&app.input));
}

#[test]
/// What: Verify `matches_any` correctly handles Shift+char edge cases across different terminal behaviors.
///
/// Inputs:
/// - Key events with and without Shift modifier, matched against configured chords with Shift.
///
/// Output:
/// - Returns `true` when the key event matches the configured chord, handling terminal inconsistencies.
///
/// Details:
/// - Tests that uppercase chars match Shift+lowercase configs even if terminal doesn't report Shift.
/// - Tests that lowercase chars with Shift modifier match Shift+lowercase configs.
/// - Tests exact matches without Shift handling.
fn helpers_matches_any_shift_handling() {
    use crossterm::event::KeyCode;

    // Test exact match (no Shift involved)
    let ke1 = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
    let chord1 = vec![KeyChord {
        code: KeyCode::Char('r'),
        mods: KeyModifiers::CONTROL,
    }];
    assert!(matches_any(&ke1, &chord1));

    // Test Shift+char config matching uppercase char (terminal may not report Shift)
    let ke2 = KeyEvent::new(KeyCode::Char('R'), KeyModifiers::empty());
    let chord2 = vec![KeyChord {
        code: KeyCode::Char('r'),
        mods: KeyModifiers::SHIFT,
    }];
    assert!(matches_any(&ke2, &chord2));

    // Test Shift+char config matching lowercase char with Shift modifier
    let ke3 = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::SHIFT);
    let chord3 = vec![KeyChord {
        code: KeyCode::Char('r'),
        mods: KeyModifiers::SHIFT,
    }];
    assert!(matches_any(&ke3, &chord3));

    // Test non-match case
    let ke4 = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::empty());
    let chord4 = vec![KeyChord {
        code: KeyCode::Char('r'),
        mods: KeyModifiers::SHIFT,
    }];
    assert!(!matches_any(&ke4, &chord4));
}

#[test]
/// What: Normal mode deletion (default: 'd') should remove selected text range and trigger query.
///
/// Inputs:
/// - Enter normal mode, set selection anchor, move caret, then press 'd' to delete.
///
/// Output:
/// - Selected text is removed from input, caret moves to start of deleted range, query is sent.
///
/// Details:
/// - Validates that deletion respects anchor and caret positions, removing the range between them.
fn search_normal_mode_deletion() {
    let mut app = new_app();
    app.input = "hello world".into();
    app.search_caret = 6; // After "hello "
    let (qtx, mut qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    // Enter normal mode
    app.search_normal_mode = true;
    // Set anchor at start
    app.search_select_anchor = Some(0);
    // Move caret to position 5 (after "hello")
    app.search_caret = 5;

    // Delete selection (default 'd')
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    // Should have deleted "hello"
    assert_eq!(app.input, " world");
    assert_eq!(app.search_caret, 0);
    assert!(app.search_select_anchor.is_none());
    // Query should have been sent
    assert!(qrx.try_recv().ok().is_some());
}

#[test]
/// What: Normal mode clear (default: Shift+Del) should clear entire input and trigger query.
///
/// Inputs:
/// - Enter normal mode with non-empty input, then press Shift+Del.
///
/// Output:
/// - Input is cleared, caret reset to 0, selection anchor cleared, query is sent.
///
/// Details:
/// - Validates that clear operation resets all input-related state.
fn search_normal_mode_clear() {
    let mut app = new_app();
    app.input = "test query".into();
    app.search_caret = 5;
    app.search_select_anchor = Some(3);
    let (qtx, mut qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    // Enter normal mode
    app.search_normal_mode = true;
    // Configure clear keybinding
    app.keymap.search_normal_clear = vec![KeyChord {
        code: KeyCode::Delete,
        mods: KeyModifiers::SHIFT,
    }];

    // Clear input
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Delete, KeyModifiers::SHIFT),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    assert_eq!(app.input, "");
    assert_eq!(app.search_caret, 0);
    assert!(app.search_select_anchor.is_none());
    // Query should have been sent
    assert!(qrx.try_recv().ok().is_some());
}

#[test]
/// What: Mode toggle should switch between insert and normal mode.
///
/// Inputs:
/// - Start in insert mode, press toggle key (default: Esc), then toggle again.
///
/// Output:
/// - Mode toggles between false (insert) and true (normal), selection anchor cleared on exit.
///
/// Details:
/// - Validates that mode toggle correctly updates `search_normal_mode` state.
fn search_mode_toggle() {
    let mut app = new_app();
    app.search_normal_mode = false;
    app.search_select_anchor = Some(5);
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    // Configure toggle key (default Esc)
    app.keymap.search_normal_toggle = vec![KeyChord {
        code: KeyCode::Esc,
        mods: KeyModifiers::empty(),
    }];

    // Toggle to normal mode
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    assert!(app.search_normal_mode);

    // Toggle back to insert mode
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    assert!(!app.search_normal_mode);
    // Note: Selection anchor is cleared when entering insert mode via search_normal_insert key,
    // but not when toggling mode. This is expected behavior.
}

#[test]
/// What: Pane navigation should correctly switch focus and update selection state.
///
/// Inputs:
/// - Call `navigate_pane` with "right" direction in different modes.
///
/// Output:
/// - Focus changes appropriately, selection state initialized if needed.
///
/// Details:
/// - Tests that right navigation targets Install/Downgrade based on `installed_only_mode`.
/// - Left navigation test is skipped as it requires Tokio runtime for preview trigger.
fn helpers_navigate_pane_directions() {
    let mut app = new_app();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();

    // Test right navigation in normal mode
    app.installed_only_mode = false;
    app.install_list.push(crate::state::PackageItem {
        name: "test-pkg".to_string(),
        version: "1.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Official {
            repo: "extra".to_string(),
            arch: "x86_64".to_string(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    });
    navigate_pane(&mut app, "right", &dtx, &ptx);
    assert!(matches!(app.focus, crate::state::Focus::Install));

    // Test right navigation in installed-only mode
    app.installed_only_mode = true;
    app.downgrade_list.push(crate::state::PackageItem {
        name: "downgrade-pkg".to_string(),
        version: "1.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Official {
            repo: "extra".to_string(),
            arch: "x86_64".to_string(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    });
    navigate_pane(&mut app, "right", &dtx, &ptx);
    assert!(matches!(app.focus, crate::state::Focus::Install));
    assert!(matches!(
        app.right_pane_focus,
        crate::state::RightPaneFocus::Downgrade
    ));
}

#[test]
/// What: Space key in insert mode should add items to appropriate lists based on mode.
///
/// Inputs:
/// - Press Space with a selected item in normal and installed-only modes.
///
/// Output:
/// - Items are sent to `add_tx` in normal mode, or added to `remove_list` in installed-only mode.
///
/// Details:
/// - Validates that Space correctly routes items based on `installed_only_mode` flag.
fn search_insert_mode_space_adds_items() {
    let mut app = new_app();
    let test_item = crate::state::PackageItem {
        name: "test-package".to_string(),
        version: "1.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Official {
            repo: "extra".to_string(),
            arch: "x86_64".to_string(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    };
    app.results.push(test_item.clone());
    app.selected = 0;

    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, mut arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    // Test normal mode: should send to add_tx
    app.installed_only_mode = false;
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    let received = arx.try_recv().ok();
    assert!(received.is_some());
    assert_eq!(
        received
            .expect("received should be Some after is_some() check")
            .name,
        "test-package"
    );

    // Test installed-only mode: should add to remove_list
    app.installed_only_mode = true;
    app.results.push(test_item);
    app.selected = 0;
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    assert!(app.remove_list.iter().any(|p| p.name == "test-package"));
}

#[test]
/// What: Normal mode navigation keys (j/k) should move selection within bounds.
///
/// Inputs:
/// - Enter normal mode, press 'j' to move down, 'k' to move up.
///
/// Output:
/// - Selection index changes appropriately, staying within results bounds.
///
/// Details:
/// - Validates that j/k navigation respects result list boundaries.
fn search_normal_mode_navigation() {
    let mut app = new_app();
    app.results = vec![
        crate::state::PackageItem {
            name: "pkg1".to_string(),
            version: "1.0".to_string(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "extra".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        },
        crate::state::PackageItem {
            name: "pkg2".to_string(),
            version: "1.0".to_string(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "extra".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        },
        crate::state::PackageItem {
            name: "pkg3".to_string(),
            version: "1.0".to_string(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "extra".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        },
    ];
    app.selected = 1;
    app.search_normal_mode = true;

    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    // Move down (j)
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('j'), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    assert_eq!(app.selected, 2);

    // Move up (k)
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('k'), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    assert_eq!(app.selected, 1);

    // Move up at top should stay at 0
    app.selected = 0;
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('k'), KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
    assert_eq!(app.selected, 0);
}

#[test]
/// What: Ensure AUR vote action is rejected for non-AUR packages.
///
/// Inputs:
/// - Search normal mode with selected official package and `Ctrl+e` key press.
///
/// Output:
/// - Vote request is not queued and a toast explains availability.
///
/// Details:
/// - Guards phase-3 vote action from running on non-AUR selections.
fn search_normal_mode_vote_rejects_non_aur_package() {
    let mut app = localized_app("en-US");
    app.search_normal_mode = true;
    app.results = vec![crate::state::PackageItem {
        name: "ripgrep".to_string(),
        version: "14.1.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Official {
            repo: "extra".to_string(),
            arch: "x86_64".to_string(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    assert!(app.pending_aur_vote_intent.is_none());
    assert!(app.pending_aur_vote_request.is_none());
    let toast = app
        .toast_message
        .as_ref()
        .expect("non-AUR vote should produce toast");
    assert!(toast.contains("only available for AUR packages"));
}

#[test]
/// What: Ensure AUR vote action opens confirmation flow when feature is enabled.
///
/// Inputs:
/// - Search normal mode with selected AUR package and `Ctrl+e` key press.
///
/// Output:
/// - Vote intent is stored and confirm modal is shown.
///
/// Details:
/// - Default settings enable AUR voting, so action should enter confirmation flow.
fn search_normal_mode_vote_opens_confirmation_when_enabled() {
    let mut app = localized_app("en-US");
    app.search_normal_mode = true;
    app.dry_run = true;
    let pkgbase = "pkg-vote-default-normal";
    app.results = vec![crate::state::PackageItem {
        name: pkgbase.to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Aur,
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    assert_eq!(
        app.pending_aur_vote_intent,
        Some((pkgbase.to_string(), crate::sources::VoteAction::Vote))
    );
    assert!(app.pending_aur_vote_request.is_none());
    match app.modal {
        crate::state::Modal::ConfirmAurVote {
            pkgbase,
            action,
            message,
        } => {
            assert!(message.contains("Dry-run enabled"));
            assert_eq!(pkgbase, "pkg-vote-default-normal");
            assert_eq!(action, crate::sources::VoteAction::Vote);
        }
        other => panic!("expected confirm modal, got {other:?}"),
    }
}

#[test]
/// What: Ensure vote confirmation text uses the active Chinese locale.
///
/// Inputs:
/// - Search normal mode with a selected AUR package, dry-run enabled, and `zh-CN` loaded.
///
/// Output:
/// - Confirmation modal message contains localized vote, dry-run, and key-hint text.
///
/// Details:
/// - Guards the locale lookup keys used by the shared Search vote handler.
fn search_vote_confirmation_uses_selected_locale() {
    let mut app = localized_app("zh-CN");
    app.search_normal_mode = true;
    app.dry_run = true;
    app.results = vec![crate::state::PackageItem {
        name: "pacsea-bin".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Aur,
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    match app.modal {
        crate::state::Modal::ConfirmAurVote { message, .. } => {
            assert!(message.contains("确认为“pacsea-bin”投 AUR 票？"));
            assert!(message.contains("演练模式已启用"));
            assert!(message.contains("按 Enter 继续"));
        }
        other => panic!("expected confirm modal, got {other:?}"),
    }
}

#[test]
/// What: Ensure AUR vote key works in insert mode and opens confirmation.
///
/// Inputs:
/// - Search insert mode with selected AUR package and `Ctrl+e` key press.
///
/// Output:
/// - Vote intent is stored and confirm modal is shown.
///
/// Details:
/// - Guards against silent no-op behavior in insert mode.
fn search_insert_mode_vote_opens_confirmation_when_enabled() {
    let mut app = new_app();
    app.search_normal_mode = false;
    let pkgbase = "pkg-vote-default-insert";
    app.results = vec![crate::state::PackageItem {
        name: pkgbase.to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Aur,
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    assert_eq!(
        app.pending_aur_vote_intent,
        Some((pkgbase.to_string(), crate::sources::VoteAction::Vote))
    );
    assert!(app.pending_aur_vote_request.is_none());
    match app.modal {
        crate::state::Modal::ConfirmAurVote {
            pkgbase, action, ..
        } => {
            assert_eq!(pkgbase, "pkg-vote-default-insert");
            assert_eq!(action, crate::sources::VoteAction::Vote);
        }
        other => panic!("expected confirm modal, got {other:?}"),
    }
}

#[test]
/// What: Ensure `Ctrl+e` toggles to unvote when cache says package is already voted.
///
/// Inputs:
/// - Search normal mode with selected AUR package and cached `Voted` state.
///
/// Output:
/// - Confirmation intent/modal uses `VoteAction::Unvote`.
///
/// Details:
/// - Verifies single-keybind toggle behavior from persisted vote-state.
fn search_normal_mode_vote_toggles_to_unvote_when_cached_voted() {
    let mut app = new_app();
    app.search_normal_mode = true;
    app.results = vec![crate::state::PackageItem {
        name: "pacsea-bin".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Aur,
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    app.aur_vote_state_by_pkgbase.insert(
        "pacsea-bin".to_string(),
        crate::state::app_state::AurVoteStateUi::Voted,
    );
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    assert_eq!(
        app.pending_aur_vote_intent,
        Some(("pacsea-bin".to_string(), crate::sources::VoteAction::Unvote))
    );
}

#[test]
/// What: Ensure selecting an AUR package queues live checks when feature is enabled.
///
/// Inputs:
/// - Insert mode with two AUR results and Down key navigation.
///
/// Output:
/// - `pending_aur_vote_state_request` is queued for the selected package.
///
/// Details:
/// - Default settings enable AUR voting, so live vote-state checks should activate.
fn search_selection_vote_state_check_queues_when_feature_enabled() {
    let mut app = new_app();
    app.results = vec![
        crate::state::PackageItem {
            name: "pkg-a".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            source: crate::state::Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        },
        crate::state::PackageItem {
            name: "pkg-b".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            source: crate::state::Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        },
    ];
    app.selected = 0;
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    assert_eq!(app.selected, 1);
    assert_eq!(
        app.pending_aur_vote_state_request,
        Some("pkg-b".to_string())
    );
    assert!(matches!(
        app.aur_vote_state_by_pkgbase.get("pkg-b"),
        Some(crate::state::app_state::AurVoteStateUi::Loading)
    ));
}

#[test]
/// What: Ensure selecting a non-AUR package does not queue vote-state checks.
///
/// Inputs:
/// - Insert mode with official package selection and Down key navigation.
///
/// Output:
/// - `pending_aur_vote_state_request` remains `None`.
///
/// Details:
/// - Guards live check behavior so only AUR sources trigger SSH requests.
fn search_selection_does_not_queue_vote_state_check_for_official_package() {
    let mut app = new_app();
    app.results = vec![
        crate::state::PackageItem {
            name: "pkg-a".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "core".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        },
        crate::state::PackageItem {
            name: "pkg-b".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "extra".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        },
    ];
    app.selected = 0;
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    assert_eq!(app.selected, 1);
    assert!(app.pending_aur_vote_state_request.is_none());
}

#[test]
/// What: Enter on a result in installed-only mode opens remove preflight (normal mode).
///
/// Inputs:
/// - Temporary `HOME` with `skip_preflight=false`, search normal mode, one selected result, Enter.
///
/// Output:
/// - `Modal::Preflight` with `PreflightAction::Remove` and that single package.
///
/// Details:
/// - Uses `theme::test_mutex` so settings reload does not race other tests.
fn installed_only_enter_opens_remove_preflight_normal_mode() {
    let _theme_guard = crate::theme::test_mutex()
        .lock()
        .expect("theme test mutex poisoned");
    let orig_home = std::env::var_os("HOME");
    let base = std::env::temp_dir().join(format!(
        "pacsea_test_io_enter_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("System time is before UNIX epoch")
            .as_nanos()
    ));
    let cfg = base.join(".config").join("pacsea");
    std::fs::create_dir_all(&cfg).expect("create test config dir");
    unsafe {
        std::env::set_var("HOME", base.display().to_string());
    }
    crate::theme::set_home_config_enabled(true);
    std::fs::write(cfg.join("settings.conf"), "skip_preflight=false\n").expect("write settings");
    std::fs::write(cfg.join("keybinds.conf"), "").expect("write keybinds");

    let mut app = new_app();
    app.search_normal_mode = true;
    app.installed_only_mode = true;
    app.focus = crate::state::Focus::Search;
    app.results = vec![crate::state::PackageItem {
        name: "rm-me".to_string(),
        version: "1.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Official {
            repo: "extra".to_string(),
            arch: "x86_64".to_string(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    app.selected = 0;

    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    match &app.modal {
        crate::state::Modal::Preflight {
            action: crate::state::PreflightAction::Remove,
            items,
            ..
        } => {
            assert_eq!(
                items.len(),
                1,
                "expected exactly one package in remove preflight"
            );
            assert_eq!(items[0].name, "rm-me");
        }
        other => panic!("expected remove preflight for rm-me, got {other:?}"),
    }

    crate::theme::set_home_config_enabled(false);
    unsafe {
        if let Some(v) = orig_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
/// What: Enter on a result in installed-only mode opens remove preflight (insert mode).
fn installed_only_enter_opens_remove_preflight_insert_mode() {
    let _theme_guard = crate::theme::test_mutex()
        .lock()
        .expect("theme test mutex poisoned");
    let orig_home = std::env::var_os("HOME");
    let base = std::env::temp_dir().join(format!(
        "pacsea_test_io_enter_ins_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("System time is before UNIX epoch")
            .as_nanos()
    ));
    let cfg = base.join(".config").join("pacsea");
    std::fs::create_dir_all(&cfg).expect("create test config dir");
    unsafe {
        std::env::set_var("HOME", base.display().to_string());
    }
    crate::theme::set_home_config_enabled(true);
    std::fs::write(cfg.join("settings.conf"), "skip_preflight=false\n").expect("write settings");
    std::fs::write(cfg.join("keybinds.conf"), "").expect("write keybinds");

    let mut app = new_app();
    app.search_normal_mode = false;
    app.installed_only_mode = true;
    app.focus = crate::state::Focus::Search;
    app.results = vec![crate::state::PackageItem {
        name: "rm-insert".to_string(),
        version: "2.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Official {
            repo: "extra".to_string(),
            arch: "x86_64".to_string(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    app.selected = 0;

    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();

    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        &mut app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );

    match &app.modal {
        crate::state::Modal::Preflight {
            action: crate::state::PreflightAction::Remove,
            items,
            ..
        } => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].name, "rm-insert");
        }
        other => panic!("expected remove preflight for rm-insert, got {other:?}"),
    }

    crate::theme::set_home_config_enabled(false);
    unsafe {
        if let Some(v) = orig_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
/// What: Enter is ignored while the results still belong to a previous query.
///
/// Inputs:
/// - Results for `nano` displayed; the user types `x` (new query sent, no results yet), then Enter.
///
/// Output:
/// - No preflight opens and a "results updating" toast is shown; once the new results
///   are displayed Enter is accepted again.
///
/// Details:
/// - Regression test for A.9: Enter used to open a preflight for the stale `nano` row.
fn enter_ignored_until_results_match_query() {
    let mut app = new_app();
    app.focus = crate::state::Focus::Search;
    app.search_normal_mode = false;
    app.input = "nano".into();
    app.results = vec![crate::state::PackageItem {
        name: "nano".to_string(),
        version: "1.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Official {
            repo: "core".to_string(),
            arch: "x86_64".to_string(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    app.selected = 0;
    app.displayed_query_id = app.latest_query_id;

    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
    for code in [KeyCode::Char('x'), KeyCode::Enter] {
        let _ = handle_search_key(
            KeyEvent::new(code, KeyModifiers::empty()),
            &mut app,
            &qtx,
            &dtx,
            &atx,
            &ptx,
            &comments_tx,
        );
    }
    assert!(
        matches!(app.modal, crate::state::Modal::None),
        "Enter acted on a stale selection: {:?}",
        app.modal
    );
    assert!(app.toast_message.is_some());
    assert!(!crate::logic::results_match_query(&app));

    app.displayed_query_id = app.latest_query_id;
    assert!(crate::logic::results_match_query(&app));
}

/// What: Press `pane_next` (Tab) once in the Search pane, in insert or normal mode.
///
/// Inputs:
/// - `app`: State to mutate; `search_normal_mode` selects the handler.
///
/// Output:
/// - None; focus fields on `app` change.
///
/// Details:
/// - Uses throwaway channels; the B.11 tests only inspect focus.
fn press_tab_in_search(app: &mut AppState) {
    let (qtx, _qrx) = mpsc::unbounded_channel::<QueryInput>();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel::<String>();
    let _ = handle_search_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::empty()),
        app,
        &qtx,
        &dtx,
        &atx,
        &ptx,
        &comments_tx,
    );
}

/// What: Build an official test package for the pane-cycle tests.
///
/// Inputs:
/// - `name`: Package name.
///
/// Output:
/// - `PackageItem` from `core`.
///
/// Details:
/// - Only the list length matters to the pane cycle.
fn pane_cycle_pkg(name: &str) -> PackageItem {
    PackageItem {
        name: name.to_string(),
        version: "1.0".to_string(),
        description: String::new(),
        source: crate::state::Source::Official {
            repo: "core".to_string(),
            arch: "x86_64".to_string(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }
}

#[test]
/// What: Tab from Search skips an empty Downgrade list in installed-only mode.
///
/// Inputs:
/// - Installed-only mode, empty Downgrade list, one Remove entry; Tab in insert and normal mode.
///
/// Output:
/// - Focus lands on the Remove subpane in both modes.
///
/// Details:
/// - B.11: Tab used to land on the empty Downgrade list.
fn tab_from_search_skips_empty_downgrade_list() {
    for normal_mode in [false, true] {
        let mut app = new_app();
        app.installed_only_mode = true;
        app.search_normal_mode = normal_mode;
        app.remove_list.push(pane_cycle_pkg("ripgrep"));
        press_tab_in_search(&mut app);
        assert!(matches!(app.focus, crate::state::Focus::Install));
        assert_eq!(app.right_pane_focus, crate::state::RightPaneFocus::Remove);
    }
}

#[test]
/// What: Tab from Search lands on Recent when every right-hand list is empty.
///
/// Inputs:
/// - Installed-only mode (empty Downgrade and Remove) and normal mode (empty Install), one
///   Recent entry.
///
/// Output:
/// - Focus moves to Recent.
///
/// Details:
/// - The Recent selection is pre-set out of range so no preview fetch is spawned.
fn tab_from_search_skips_empty_right_lists_to_recent() {
    for installed_only in [false, true] {
        let mut app = new_app();
        app.installed_only_mode = installed_only;
        app.recent.put("rg".into(), "rg".into());
        app.history_state.select(Some(5));
        press_tab_in_search(&mut app);
        assert!(matches!(app.focus, crate::state::Focus::Recent));
    }
}

#[test]
/// What: Tab from Search keeps focus on Search when every other pane is empty.
///
/// Inputs:
/// - Installed-only and normal mode with empty Install, Downgrade, Remove and Recent lists.
///
/// Output:
/// - Focus stays on Search.
///
/// Details:
/// - Search holds the query input, so it is never skipped and is the fallback target.
fn tab_from_search_stays_when_all_other_panes_empty() {
    for installed_only in [false, true] {
        let mut app = new_app();
        app.installed_only_mode = installed_only;
        press_tab_in_search(&mut app);
        assert!(matches!(app.focus, crate::state::Focus::Search));
    }
}

#[test]
/// What: Tab from Search still enters a non-empty Downgrade list first.
///
/// Inputs:
/// - Installed-only mode with one Downgrade entry.
///
/// Output:
/// - Focus lands on the Downgrade subpane with the first row selected.
///
/// Details:
/// - Guards the unchanged order: Search -> Downgrade -> Remove -> Recent.
fn tab_from_search_enters_non_empty_downgrade_list() {
    let mut app = new_app();
    app.installed_only_mode = true;
    app.downgrade_list.push(pane_cycle_pkg("ripgrep"));
    press_tab_in_search(&mut app);
    assert!(matches!(app.focus, crate::state::Focus::Install));
    assert_eq!(
        app.right_pane_focus,
        crate::state::RightPaneFocus::Downgrade
    );
    assert_eq!(app.downgrade_state.selected(), Some(0));
}
