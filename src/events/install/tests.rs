use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;

use crate::state::types::{AppMode, NewsBookmark, NewsFeedItem, NewsFeedSource};
use crate::state::{AppState, PackageItem, Source};

use super::handle_install_key;

/// What: Produce a baseline `AppState` tailored for install-pane tests without repeating setup boilerplate.
///
/// Inputs:
/// - None (relies on `Default::default()` for deterministic initial state).
///
/// Output:
/// - Fresh `AppState` ready for mutation inside individual test cases.
///
/// Details:
/// - Keeps test bodies concise while ensuring each case starts from a clean copy.
fn new_app() -> AppState {
    AppState::default()
}

/// What: Create a test package item with specified source.
///
/// Inputs:
/// - `name`: Package name
/// - `source`: Package source (Official or AUR)
///
/// Output:
/// - `PackageItem` ready for testing
///
/// Details:
/// - Helper to create test packages with consistent structure
fn create_test_package(name: &str, source: Source) -> PackageItem {
    PackageItem {
        name: name.into(),
        version: "1.0.0".into(),
        description: String::new(),
        source,
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }
}

#[test]
/// What: Confirm pressing Enter opens the preflight modal when installs are pending.
///
/// Inputs:
/// - Install list seeded with a single package and `Enter` key event.
///
/// Output:
/// - Modal transitions to `Preflight` with one item, `Install` action, and `Summary` tab active.
///
/// Details:
/// - Uses mock channels to satisfy handler requirements without observing downstream messages.
/// - Sets up temporary config directory to ensure `skip_preflight = false` regardless of user config.
fn install_enter_opens_confirm_install() {
    let _guard = crate::theme::test_mutex()
        .lock()
        .expect("Test mutex poisoned");
    let orig_home = std::env::var_os("HOME");
    let orig_xdg = std::env::var_os("XDG_CONFIG_HOME");
    let base = std::env::temp_dir().join(format!(
        "pacsea_test_install_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("System time is before UNIX epoch")
            .as_nanos()
    ));
    let cfg = base.join(".config").join("pacsea");
    let _ = std::fs::create_dir_all(&cfg);
    unsafe { std::env::set_var("HOME", base.display().to_string()) };
    crate::theme::set_home_config_enabled(true);
    unsafe { std::env::remove_var("XDG_CONFIG_HOME") };

    // Write settings.conf with skip_preflight = false
    let settings_path = cfg.join("settings.conf");
    std::fs::write(&settings_path, "skip_preflight = false\n")
        .expect("Failed to write test settings file");

    let mut app = new_app();
    app.install_list = vec![create_test_package("rg", Source::Aur)];
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    match app.modal {
        crate::state::Modal::Preflight {
            ref items,
            action,
            tab,
            summary: _,
            summary_scroll: _,
            header_chips: _,
            dependency_info: _,
            dep_selected: _,
            dep_tree_expanded: _,
            deps_error: _,
            file_info: _,
            file_selected: _,
            file_tree_expanded: _,
            files_error: _,
            service_info: _,
            service_selected: _,
            services_loaded: _,
            services_error: _,
            sandbox_info: _,
            sandbox_selected: _,
            sandbox_tree_expanded: _,
            sandbox_loaded: _,
            sandbox_error: _,
            selected_optdepends: _,
            cascade_mode: _,
            cached_reverse_deps_report: _,
        } => {
            assert_eq!(items.len(), 1);
            assert_eq!(action, crate::state::PreflightAction::Install);
            assert_eq!(tab, crate::state::PreflightTab::Summary);
        }
        _ => panic!("Preflight modal not opened"),
    }

    crate::theme::set_home_config_enabled(false);
    unsafe {
        if let Some(v) = orig_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
        if let Some(v) = orig_xdg {
            std::env::set_var("XDG_CONFIG_HOME", v);
        } else {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
/// What: Placeholder ensuring default behaviour still opens the preflight modal when `skip_preflight` remains false.
///
/// Inputs:
/// - Single official package queued for install with `Enter` key event.
///
/// Output:
/// - Modal remains `Preflight`, matching current default configuration.
///
/// Details:
/// - Documents intent for future skip-preflight support while asserting existing flow stays intact.
/// - Sets up temporary config directory to ensure `skip_preflight = false` regardless of user config.
fn install_enter_bypasses_preflight_with_skip_flag() {
    let _guard = crate::theme::test_mutex()
        .lock()
        .expect("Test mutex poisoned");
    let orig_home = std::env::var_os("HOME");
    let orig_xdg = std::env::var_os("XDG_CONFIG_HOME");
    let base = std::env::temp_dir().join(format!(
        "pacsea_test_install_skip_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("System time is before UNIX epoch")
            .as_nanos()
    ));
    let cfg = base.join(".config").join("pacsea");
    let _ = std::fs::create_dir_all(&cfg);
    unsafe { std::env::set_var("HOME", base.display().to_string()) };
    crate::theme::set_home_config_enabled(true);
    unsafe { std::env::remove_var("XDG_CONFIG_HOME") };

    // Write settings.conf with skip_preflight = false
    let settings_path = cfg.join("settings.conf");
    std::fs::write(&settings_path, "skip_preflight = false\n")
        .expect("Failed to write test settings file");

    // Verify the setting is false
    assert!(
        !crate::theme::settings().skip_preflight,
        "skip_preflight unexpectedly true by default"
    );

    let mut app = new_app();
    app.install_list = vec![create_test_package(
        "ripgrep",
        Source::Official {
            repo: "core".into(),
            arch: "x86_64".into(),
        },
    )];
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    // Behavior remains preflight when flag false; placeholder ensures future refactor retains compatibility.
    match app.modal {
        crate::state::Modal::Preflight { .. } => {}
        _ => panic!("Expected Preflight when skip_preflight=false"),
    }

    crate::theme::set_home_config_enabled(false);
    unsafe {
        if let Some(v) = orig_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
        if let Some(v) = orig_xdg {
            std::env::set_var("XDG_CONFIG_HOME", v);
        } else {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
/// What: Ensure loading a bookmark without cached content resets loading state and clears stale content.
///
/// Inputs:
/// - Bookmark with no cached content or HTML path, stale content pre-set, and loading flag true.
///
/// Output:
/// - `news_content_loading` becomes false and `news_content` is cleared.
///
/// Details:
/// - Prevents a stuck loading flag that would block future fetch requests.
fn load_news_bookmark_without_cached_content_clears_loading_flag() {
    let mut app = new_app();
    app.app_mode = AppMode::News;
    app.news_content_loading = true;
    app.news_content = Some("stale".into());
    app.news_bookmarks.clear();
    app.news_results.clear();
    app.news_content_cache.clear();

    let bookmark = NewsBookmark {
        item: NewsFeedItem {
            id: "id-1".into(),
            date: "2024-01-01".into(),
            title: "Example".into(),
            summary: None,
            url: Some("https://example.com/news".into()),
            source: NewsFeedSource::ArchNews,
            severity: None,
            packages: Vec::new(),
        },
        content: None,
        html_path: None,
    };
    app.news_bookmarks.push(bookmark);
    let last_idx = app.news_bookmarks.len().saturating_sub(1);
    app.install_state.select(Some(last_idx));

    super::load_news_bookmark(&mut app);

    assert!(!app.news_content_loading, "loading flag should reset");
    assert!(
        app.news_content.is_none(),
        "stale content should be cleared when bookmark has no cache, got {:?}",
        app.news_content
    );
}

#[test]
/// What: Verify the Delete key removes the selected install item.
///
/// Inputs:
/// - Install list with two entries, selection on the first, and `Delete` key event.
///
/// Output:
/// - List shrinks to one entry, confirming removal logic.
///
/// Details:
/// - Channels are stubbed to satisfy handler signature while focusing on list mutation.
fn install_delete_removes_item() {
    let mut app = new_app();
    app.install_list = vec![
        create_test_package("rg", Source::Aur),
        create_test_package("fd", Source::Aur),
    ];
    app.install_state.select(Some(0));
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Delete, KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    assert_eq!(app.install_list.len(), 1);
}

#[test]
/// What: Verify navigation down (j/Down) moves selection correctly.
///
/// Inputs:
/// - Install list with three entries, selection on first, and `j` key event.
///
/// Output:
/// - Selection moves to second item.
///
/// Details:
/// - Tests basic navigation functionality in install pane.
fn install_navigation_down() {
    let mut app = new_app();
    app.install_list = vec![
        create_test_package("rg", Source::Aur),
        create_test_package("fd", Source::Aur),
        create_test_package("bat", Source::Aur),
    ];
    app.install_state.select(Some(0));
    let (dtx, mut drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Char('j'), KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    assert_eq!(app.install_state.selected(), Some(1));
    // Drain channel to avoid blocking
    let _ = drx.try_recv();
}

#[test]
/// What: Verify navigation up (k/Up) moves selection correctly.
///
/// Inputs:
/// - Install list with three entries, selection on second, and `k` key event.
///
/// Output:
/// - Selection moves to first item.
///
/// Details:
/// - Tests basic navigation functionality in install pane.
fn install_navigation_up() {
    let mut app = new_app();
    app.install_list = vec![
        create_test_package("rg", Source::Aur),
        create_test_package("fd", Source::Aur),
        create_test_package("bat", Source::Aur),
    ];
    app.install_state.select(Some(1));
    let (dtx, mut drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Char('k'), KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    assert_eq!(app.install_state.selected(), Some(0));
    // Drain channel to avoid blocking
    let _ = drx.try_recv();
}

#[test]
/// What: Verify Esc returns focus to Search pane.
///
/// Inputs:
/// - Install pane focused, Esc key event.
///
/// Output:
/// - Focus returns to Search pane.
///
/// Details:
/// - Tests that Esc properly returns focus from Install pane.
fn install_esc_returns_to_search() {
    let mut app = new_app();
    app.focus = crate::state::Focus::Install;
    let (dtx, mut drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    assert_eq!(app.focus, crate::state::Focus::Search);
    assert!(app.search_normal_mode);
    // Drain channel to avoid blocking
    let _ = drx.try_recv();
}

#[test]
/// What: Verify Enter with empty install list does nothing.
///
/// Inputs:
/// - Empty install list, Enter key event.
///
/// Output:
/// - No modal opened, state unchanged.
///
/// Details:
/// - Tests that Enter is ignored when install list is empty.
fn install_enter_with_empty_list() {
    let mut app = new_app();
    app.install_list.clear();
    let initial_modal = app.modal.clone();
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    // Modal should remain unchanged when list is empty
    match (initial_modal, app.modal) {
        (crate::state::Modal::None, crate::state::Modal::None) => {}
        _ => panic!("Modal should not change with empty install list"),
    }
}

#[test]
/// What: Verify clear list functionality removes all items.
///
/// Inputs:
/// - Install list with multiple entries, clear key event.
///
/// Output:
/// - Install list is cleared, selection reset.
///
/// Details:
/// - Tests that clear list keybinding works correctly.
fn install_clear_list() {
    let mut app = new_app();
    app.install_list = vec![
        create_test_package("rg", Source::Aur),
        create_test_package("fd", Source::Aur),
        create_test_package("bat", Source::Aur),
    ];
    app.install_state.select(Some(1));

    app.install_list_names = ["rg", "fd", "bat"].into_iter().map(str::to_owned).collect();
    app.deps_resolving = true;
    let chord = app.keymap.install_clear[0];
    let (dtx, _) = mpsc::unbounded_channel();
    let (ptx, _) = mpsc::unbounded_channel();
    let (atx, _) = mpsc::unbounded_channel();
    handle_install_key(
        KeyEvent::new(chord.code, chord.mods),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    assert!(app.install_list_names.is_empty());
    assert!(!app.deps_resolving);
    assert!(app.install_list.is_empty());
    assert_eq!(app.install_state.selected(), None);
    assert!(app.install_dirty);
}

#[test]
/// What: Verify pane find mode can be entered with '/' key.
///
/// Inputs:
/// - Install pane focused, '/' key event.
///
/// Output:
/// - Pane find mode is activated.
///
/// Details:
/// - Tests that '/' enters find mode in install pane.
fn install_pane_find_mode_entry() {
    let mut app = new_app();
    assert!(app.pane_find.is_none());
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Char('/'), KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    assert!(app.pane_find.is_some());
    assert_eq!(
        app.pane_find.as_ref().expect("pane_find should be Some"),
        ""
    );
}

#[test]
/// What: Verify pane find mode can be cancelled with Esc.
///
/// Inputs:
/// - Pane find mode active, Esc key event.
///
/// Output:
/// - Pane find mode is cancelled.
///
/// Details:
/// - Tests that Esc cancels find mode.
fn install_pane_find_mode_cancel() {
    let mut app = new_app();
    app.pane_find = Some("test".to_string());
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    assert!(app.pane_find.is_none());
}

#[test]
/// What: Verify deletion of last item clears selection.
///
/// Inputs:
/// - Install list with one entry, selection on that entry, Delete key event.
///
/// Output:
/// - List is empty, selection is None.
///
/// Details:
/// - Tests edge case of deleting the only item in the list.
fn install_delete_last_item() {
    let mut app = new_app();
    app.install_list = vec![create_test_package("rg", Source::Aur)];
    app.install_state.select(Some(0));
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Delete, KeyModifiers::empty()),
        &mut app,
        &dtx,
        &ptx,
        &atx,
    );
    assert!(app.install_list.is_empty());
    assert_eq!(app.install_state.selected(), None);
}

/// What: Press `pane_next` (Tab) once in the Install pane.
///
/// Inputs:
/// - `app`: State to mutate.
///
/// Output:
/// - None; focus fields on `app` change.
///
/// Details:
/// - Uses throwaway channels; the B.11 tests only inspect focus.
fn press_tab_in_install(app: &mut AppState) {
    let (dtx, _drx) = mpsc::unbounded_channel::<PackageItem>();
    let (ptx, _prx) = mpsc::unbounded_channel::<PackageItem>();
    let (atx, _arx) = mpsc::unbounded_channel::<PackageItem>();
    let _ = handle_install_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::empty()),
        app,
        &dtx,
        &ptx,
        &atx,
    );
}

#[test]
/// What: Tab from the Downgrade subpane skips an empty Remove list and an empty Recent list.
///
/// Inputs:
/// - Installed-only mode focused on Downgrade; Remove empty; Recent empty, then non-empty.
///
/// Output:
/// - Focus lands on Search when Recent is empty, on Recent when it has an entry.
///
/// Details:
/// - B.11: Search is never skipped, so the cycle cannot get stuck.
fn tab_from_downgrade_skips_empty_remove_and_recent() {
    for recent_has_entry in [false, true] {
        let mut app = new_app();
        app.installed_only_mode = true;
        app.focus = crate::state::Focus::Install;
        app.right_pane_focus = crate::state::RightPaneFocus::Downgrade;
        app.downgrade_list
            .push(create_test_package("ripgrep", Source::Aur));
        if recent_has_entry {
            app.recent.put("rg".into(), "rg".into());
            app.history_state.select(Some(5));
        }
        press_tab_in_install(&mut app);
        if recent_has_entry {
            assert!(matches!(app.focus, crate::state::Focus::Recent));
        } else {
            assert!(matches!(app.focus, crate::state::Focus::Search));
        }
    }
}

#[test]
/// What: Tab from the Install list skips an empty Recent list back to Search.
///
/// Inputs:
/// - Normal (not installed-only) mode focused on Install with an empty Recent list.
///
/// Output:
/// - Focus lands on Search.
///
/// Details:
/// - B.11: empty panes are skipped in the `pane_next` cycle.
fn tab_from_install_skips_empty_recent() {
    let mut app = new_app();
    app.focus = crate::state::Focus::Install;
    app.install_list
        .push(create_test_package("ripgrep", Source::Aur));
    press_tab_in_install(&mut app);
    assert!(matches!(app.focus, crate::state::Focus::Search));
}
