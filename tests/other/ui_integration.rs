//! Integration tests for UI rendering using ratatui's `TestBackend`.
//!
//! These tests verify that the TUI renders correctly across different application states
//! without requiring a real terminal. They focus on visual rendering correctness rather
//! than business logic.

use ratatui::{Terminal, backend::TestBackend};
use std::collections::HashMap;
use std::time::Instant;

use pacsea::state::{AppState, Modal, PackageItem, Source};
use pacsea::ui;

/// Initialize minimal English translations for tests.
///
/// Sets up only the translations needed for tests to pass.
fn init_test_translations(app: &mut AppState) {
    let mut translations = HashMap::new();

    // Details
    translations.insert("app.details.fields.url".to_string(), "URL".to_string());
    translations.insert("app.details.url_label".to_string(), "URL:".to_string());

    // Results
    translations.insert("app.results.title".to_string(), "Results".to_string());
    translations.insert("app.results.buttons.sort".to_string(), "Sort".to_string());
    translations.insert(
        "app.results.buttons.options".to_string(),
        "Options".to_string(),
    );
    translations.insert(
        "app.results.buttons.panels".to_string(),
        "Panels".to_string(),
    );
    translations.insert(
        "app.results.buttons.config_lists".to_string(),
        "Config/Lists".to_string(),
    );
    translations.insert("app.results.buttons.menu".to_string(), "Menu".to_string());
    translations.insert("app.results.filters.aur".to_string(), "AUR".to_string());
    translations.insert("app.results.filters.core".to_string(), "core".to_string());
    translations.insert("app.results.filters.extra".to_string(), "extra".to_string());
    translations.insert(
        "app.results.filters.multilib".to_string(),
        "multilib".to_string(),
    );
    translations.insert("app.results.filters.eos".to_string(), "EOS".to_string());
    translations.insert(
        "app.results.filters.cachyos".to_string(),
        "CachyOS".to_string(),
    );
    translations.insert("app.results.filters.artix".to_string(), "Artix".to_string());
    translations.insert(
        "app.results.filters.artix_omniverse".to_string(),
        "OMNI".to_string(),
    );
    translations.insert(
        "app.results.filters.artix_universe".to_string(),
        "UNI".to_string(),
    );
    translations.insert(
        "app.results.filters.artix_lib32".to_string(),
        "LIB32".to_string(),
    );
    translations.insert(
        "app.results.filters.artix_galaxy".to_string(),
        "GALAXY".to_string(),
    );
    translations.insert(
        "app.results.filters.artix_world".to_string(),
        "WORLD".to_string(),
    );
    translations.insert(
        "app.results.filters.artix_system".to_string(),
        "SYSTEM".to_string(),
    );
    translations.insert(
        "app.results.filters.blackarch".to_string(),
        "BlackArch".to_string(),
    );
    translations.insert(
        "app.results.filters.manjaro".to_string(),
        "Manjaro".to_string(),
    );

    // Toasts
    translations.insert(
        "app.toasts.copied_to_clipboard".to_string(),
        "Copied to clipboard".to_string(),
    );
    translations.insert(
        "app.toasts.title_clipboard".to_string(),
        "Clipboard".to_string(),
    );
    translations.insert("app.toasts.title_news".to_string(), "News".to_string());

    // Middle row
    translations.insert(
        "app.middle.recent.title".to_string(),
        "Search history".to_string(),
    );
    translations.insert(
        "app.middle.install.title".to_string(),
        "Install".to_string(),
    );
    translations.insert(
        "app.middle.downgrade.title".to_string(),
        "Downgrade".to_string(),
    );
    translations.insert("app.middle.remove.title".to_string(), "Remove".to_string());

    // Modals
    translations.insert("app.modals.alert.title".to_string(), "Alert".to_string());
    translations.insert("app.modals.help.title".to_string(), "Help".to_string());
    translations.insert(
        "app.modals.news.title".to_string(),
        "Arch Linux News".to_string(),
    );

    app.translations.clone_from(&translations);
    app.translations_fallback = translations;
}

/// Create a minimal `AppState` for testing.
fn create_test_app_state() -> AppState {
    let mut app = AppState {
        last_input_change: Instant::now(),
        ..Default::default()
    };
    init_test_translations(&mut app);
    app
}

/// Create a `TestBackend` with standard size for testing.
fn create_test_backend() -> TestBackend {
    TestBackend::new(120, 40)
}

/// Create a `TestBackend` with custom size.
fn create_test_backend_size(width: u16, height: u16) -> TestBackend {
    TestBackend::new(width, height)
}

/// Render UI to a `TestBackend` and return the terminal for assertions.
fn render_ui_to_backend(backend: TestBackend, app: &mut AppState) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(backend).expect("failed to create test terminal");
    terminal
        .draw(|f| ui::ui(f, app))
        .expect("failed to draw test terminal");
    terminal
}

// Core UI Rendering Tests

#[test]
/// What: Test UI rendering of middle row components (Recent and Install panes).
///
/// Inputs:
/// - `AppState` with recent search history and install list items.
///
/// Output:
/// - Recent pane renders correctly.
/// - Install pane renders correctly.
/// - Both rects are set in app state.
///
/// Details:
/// - Verifies middle row layout with multiple panes.
/// - Tests list state management for history and install lists.
fn test_ui_renders_middle_row() {
    let backend = create_test_backend();
    let mut app = create_test_app_state();

    // Add some recent searches and install list items
    app.load_recent_items(&["vim".to_string(), "git".to_string()]);
    app.history_state.select(Some(0));

    app.install_list = vec![PackageItem {
        name: "install-pkg".to_string(),
        version: "1.0.0".to_string(),
        description: "To install".to_string(),
        source: Source::Aur,
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    app.install_state.select(Some(0));

    let _terminal = render_ui_to_backend(backend, &mut app);

    // Verify middle row components rendered
    assert!(app.recent_rect.is_some());
    assert!(app.install_rect.is_some());
}

// Layout Tests

// Modal Tests

#[test]
/// What: Test Preflight modal rendering.
///
/// Inputs:
/// - `AppState` with `Modal::Preflight` containing package items and action.
///
/// Output:
/// - Preflight modal renders correctly.
/// - Preflight content rect is set in app state.
///
/// Details:
/// - Verifies preflight modal with all tabs and summary data.
/// - Tests complex modal state initialization.
fn test_modal_preflight_renders() {
    let backend = create_test_backend();
    let mut app = create_test_app_state();

    app.modal = Modal::Preflight {
        items: vec![PackageItem {
            name: "test-pkg".to_string(),
            version: "1.0.0".to_string(),
            description: "Test".to_string(),
            source: Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }],
        action: pacsea::state::modal::PreflightAction::Install,
        tab: pacsea::state::modal::PreflightTab::Summary,
        summary: None,
        summary_scroll: 0,
        header_chips: pacsea::state::modal::PreflightHeaderChips::default(),
        dependency_info: vec![],
        dep_selected: 0,
        dep_tree_expanded: std::collections::HashSet::new(),
        deps_error: None,
        file_info: vec![],
        file_selected: 0,
        file_tree_expanded: std::collections::HashSet::new(),
        files_error: None,
        service_info: vec![],
        service_selected: 0,
        services_loaded: false,
        services_error: None,
        sandbox_info: vec![],
        sandbox_selected: 0,
        sandbox_tree_expanded: std::collections::HashSet::new(),
        sandbox_loaded: false,
        sandbox_error: None,
        selected_optdepends: std::collections::HashMap::new(),
        cascade_mode: pacsea::state::modal::CascadeMode::Basic,
        cached_reverse_deps_report: None,
    };

    let _terminal = render_ui_to_backend(backend, &mut app);

    // Verify preflight modal rendered
    assert!(app.preflight_content_rect.is_some());
}

#[test]
/// What: Test `ConfirmInstall` modal rendering.
///
/// Inputs:
/// - `AppState` with `Modal::ConfirmInstall` containing package items.
///
/// Output:
/// - Confirm modal renders correctly.
/// - Buffer dimensions are valid.
///
/// Details:
/// - Verifies installation confirmation dialog display.
/// - Tests modal rendering with package list.
fn test_modal_confirm_renders() {
    let backend = create_test_backend();
    let mut app = create_test_app_state();

    app.modal = Modal::ConfirmInstall {
        items: vec![PackageItem {
            name: "test-pkg".to_string(),
            version: "1.0.0".to_string(),
            description: "Test".to_string(),
            source: Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }],
    };

    let terminal = render_ui_to_backend(backend, &mut app);

    // Verify confirm modal rendered (check buffer)
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer.area.width, 120);
    assert_eq!(buffer.area.height, 40);
}

// Component State Tests

#[test]
/// What: Test dropdown menu rendering (sort and options menus).
///
/// Inputs:
/// - `AppState` with `sort_menu_open` and `options_menu_open` flags set.
///
/// Output:
/// - Sort dropdown renders when open.
/// - Options dropdown renders when open.
/// - Respective rects are set in app state.
///
/// Details:
/// - Verifies dropdown menu display and positioning.
/// - Tests menu state toggling and rendering.
fn test_dropdowns_render() {
    let backend = create_test_backend();
    let mut app = create_test_app_state();

    // Test sort dropdown
    app.sort_menu_open = true;
    let _terminal = render_ui_to_backend(backend, &mut app);
    assert!(app.sort_menu_rect.is_some());

    // Test options dropdown
    let backend = create_test_backend();
    app.sort_menu_open = false;
    app.options_menu_open = true;
    let _terminal = render_ui_to_backend(backend, &mut app);
    assert!(app.options_menu_rect.is_some());
}

// Edge Cases and Error States

#[test]
/// What: Test UI rendering with very large terminal size.
///
/// Inputs:
/// - `TestBackend` with very large size (300x100) and package results.
///
/// Output:
/// - UI renders correctly.
/// - Buffer dimensions match input size.
///
/// Details:
/// - Verifies UI scales properly to very large terminal dimensions.
/// - Tests layout calculations with maximum space.
fn test_ui_very_large_terminal() {
    // Test with very large terminal
    let backend = create_test_backend_size(300, 100);
    let mut app = create_test_app_state();

    app.results = vec![PackageItem {
        name: "test".to_string(),
        version: "1.0".to_string(),
        description: "Test".to_string(),
        source: Source::Aur,
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }];
    app.selected = 0;
    app.list_state.select(Some(0));

    let terminal = render_ui_to_backend(backend, &mut app);

    // Verify layout handles large sizes
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer.area.width, 300);
    assert_eq!(buffer.area.height, 100);
}
