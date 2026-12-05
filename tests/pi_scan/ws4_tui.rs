//! Deterministic WS4 settings, keyflow, state, and narrow-render coverage.

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use pacsea::logic::pi_scan::identity::{CommitOid, PackageBase};
use pacsea::logic::pi_scan::result::{
    Coverage, ExpectedIdentity, MergedFinding, MergedScanResult, Severity,
};
use pacsea::state::types::AppMode;
use pacsea::state::{
    AppState, Focus, PackageItem, PiScanAvailability, PiScanDisplayResult, PiScanExecutionPhase,
    PiScanExecutionProgress, PiScanUiAction, PiScanView, PkgbuildCheckRequest, Source,
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, style::Color};
use tokio::sync::mpsc;

/// Load one shipped locale into application state for render assertions.
fn load_locale(app: &mut AppState, locale: &str) {
    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    app.translations = pacsea::i18n::load_locale_file(locale, &locales).expect("requested locale");
    app.translations_fallback =
        pacsea::i18n::load_locale_file("en-US", &locales).expect("English fallback locale");
}

/// Load the shipped English locale into an application state for render assertions.
fn load_english(app: &mut AppState) {
    load_locale(app, "en-US");
}

/// Render one full application frame and return its final terminal buffer.
fn render_buffer(app: &mut AppState, width: u16, height: u16) -> Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| pacsea::ui::ui(frame, app))
        .expect("test render");
    terminal.backend().buffer().clone()
}

/// Render one full application frame and return its visible terminal text.
fn render_text(app: &mut AppState, width: u16, height: u16) -> String {
    render_buffer(app, width, height)
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect::<String>()
}

/// Locate the first terminal cell containing one rendered text fragment.
fn position_for_text(buffer: &Buffer, needle: &str) -> Option<(u16, u16)> {
    for y in buffer.area.y..buffer.area.bottom() {
        let mut line = String::new();
        let mut cell_starts = Vec::new();
        for x in buffer.area.x..buffer.area.right() {
            cell_starts.push((line.len(), x));
            line.push_str(buffer[(x, y)].symbol());
        }
        if let Some(byte_index) = line.find(needle) {
            let x = cell_starts
                .iter()
                .rev()
                .find_map(|(start, x)| (*start <= byte_index).then_some(*x))?;
            return Some((x, y));
        }
    }
    None
}

/// Return the foreground color of the first cell in one rendered text fragment.
fn foreground_for_text(buffer: &Buffer, needle: &str) -> Color {
    for y in buffer.area.y..buffer.area.bottom() {
        let mut line = String::new();
        let mut cell_starts = Vec::new();
        for x in buffer.area.x..buffer.area.right() {
            cell_starts.push((line.len(), x));
            line.push_str(buffer[(x, y)].symbol());
        }
        if let Some(byte_index) = line.find(needle) {
            let x = cell_starts
                .iter()
                .rev()
                .find_map(|(start, x)| (*start <= byte_index).then_some(*x))
                .expect("rendered cell position");
            return buffer[(x, y)].fg;
        }
    }
    panic!("rendered text fragment not found: {needle:?}");
}

/// Render and click one visible wizard label, scrolling until the label enters the viewport.
fn click_wizard_label(
    step: pacsea::state::PiScanSetupStep,
    width: u16,
    label: &str,
    expected_index: usize,
) -> (AppState, u16) {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.begin_setup_wizard(true);
    let wizard = app.pi_scan.wizard.as_mut().expect("wizard");
    wizard.step = step;
    wizard.focus = (expected_index + 1) % wizard.focus_count();
    if step == pacsea::state::PiScanSetupStep::Route {
        wizard.candidate.provider = "provider-one".to_string();
        wizard.candidate.model = "model-one".to_string();
        wizard.verified = Some(pacsea::state::PiScanSetupVerifiedFacts {
            routes: vec![
                ("provider-one".to_string(), "model-one".to_string()),
                ("provider-two".to_string(), "model-two".to_string()),
            ],
            ..pacsea::state::PiScanSetupVerifiedFacts::default()
        });
    }
    for scroll in 0..=30 {
        app.pi_scan.wizard.as_mut().expect("wizard").body_scroll = scroll;
        let buffer = render_buffer(&mut app, width, 24);
        let Some((column, row)) = position_for_text(&buffer, label) else {
            continue;
        };
        assert!(pacsea::events::pi_scan::handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            },
            &mut app,
        ));
        assert_eq!(
            app.pi_scan.wizard.as_ref().expect("wizard").focus,
            expected_index,
            "clicking {label:?} at width {width} and scroll {scroll} selected the wrong control"
        );
        return (app, scroll);
    }
    panic!("wizard label {label:?} was not visible at width {width}");
}

/// Build one deterministic validated display result for list and details regressions.
fn display_result(name: &str, finding_count: usize) -> PiScanDisplayResult {
    let commit_oid = format!("{name:0<40}");
    let findings = (0..finding_count)
        .map(|index| MergedFinding {
            fingerprint: format!("fingerprint-{name}-{index}"),
            severity: Severity::Medium,
            snapshot: "recipe".to_string(),
            path: format!("path/{index}"),
            evidence: format!("evidence {name} line {index}"),
            assessments: Vec::new(),
            disagreement: false,
        })
        .collect();
    PiScanDisplayResult {
        validated: MergedScanResult {
            identity: ExpectedIdentity {
                scan_id: format!("scan-{name}"),
                package_base: name.to_string(),
                commit_oid: commit_oid.clone(),
            },
            coverage: Coverage::Complete,
            limitations: Vec::new(),
            findings,
        },
        observed_head_oid: commit_oid,
        stale: false,
        mutable_sources: Vec::new(),
    }
}

/// Build one deterministic foreground request for active/progress render assertions.
fn scan_request() -> pacsea::state::pi_scan::PiScanJobRequest {
    pacsea::state::pi_scan::PiScanJobRequest {
        request_id: 7,
        key: pacsea::state::pi_scan::PiScanQueueKey {
            package_base: PackageBase::new("demo").expect("package base"),
            commit_oid: CommitOid::new("a".repeat(40)).expect("commit oid"),
        },
        priority: pacsea::state::pi_scan::PiScanPriority::Foreground,
        reservation: pacsea::state::pi_scan::PiScanReservation {
            tokens: 12_345,
            cost_microusd: 125_000,
            per_scan_unlimited: false,
        },
        manual_budget_override_confirmed: true,
    }
}

/// Build deterministic queued background work that exceeds finite token and cost limits.
fn budget_blocked_request() -> pacsea::state::pi_scan::PiScanJobRequest {
    let mut request = scan_request();
    request.priority = pacsea::state::pi_scan::PiScanPriority::Background;
    request.reservation.tokens = 501;
    request.reservation.cost_microusd = 11;
    request.manual_budget_override_confirmed = false;
    request
}

/// Channel tuple used by the public event dispatcher test.
type EventChannels = (
    mpsc::UnboundedSender<pacsea::state::QueryInput>,
    mpsc::UnboundedSender<PackageItem>,
    mpsc::UnboundedSender<PackageItem>,
    mpsc::UnboundedSender<PackageItem>,
    mpsc::UnboundedSender<PackageItem>,
    mpsc::UnboundedSender<String>,
    mpsc::UnboundedSender<PkgbuildCheckRequest>,
);

/// Build all channels required by the public event dispatcher.
fn event_channels() -> EventChannels {
    let (query, _) = mpsc::unbounded_channel();
    let (details, _) = mpsc::unbounded_channel();
    let (preview, _) = mpsc::unbounded_channel();
    let (add, _) = mpsc::unbounded_channel();
    let (pkgbuild, _) = mpsc::unbounded_channel();
    let (comments, _) = mpsc::unbounded_channel();
    let (checks, _) = mpsc::unbounded_channel();
    (query, details, preview, add, pkgbuild, comments, checks)
}

/// Verify conservative runtime defaults and actionable upper-bound validation.
#[test]
fn pi_scan_settings_are_conservative_and_report_raised_limits() {
    let mut settings = pacsea::theme::PiScanSettings::default();
    assert!(!settings.enabled);
    assert!(!settings.background_enabled);
    assert_eq!(settings.binary, "pi");
    assert_eq!(settings.thinking, "medium");
    assert_eq!(settings.observation_interval_seconds, 900);
    assert_eq!(settings.background_cost_cap_24h, "0.00");
    assert!(!settings.show_raw_output);
    assert_eq!(settings.validation_issues(), [] as [std::string::String; 0]);

    settings.head_query_timeout_seconds = 16;
    settings.background_token_cap_24h = 500_001;
    assert_eq!(settings.validation_issues().len(), 1);
}

/// Verify Shift+A opens Pi Scan globally with the selected AUR context.
#[test]
fn shift_a_from_install_insert_mode_opens_contextual_pi_scan() {
    let mut app = AppState {
        focus: Focus::Install,
        search_normal_mode: false,
        ..AppState::default()
    };
    app.results.push(PackageItem {
        name: "demo-bin".to_string(),
        version: "1".to_string(),
        description: String::new(),
        source: Source::Aur,
        popularity: None,
        out_of_date: None,
        orphaned: false,
    });
    let channels = event_channels();
    let event = Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::SHIFT));
    let exited = pacsea::events::handle_event(
        &event,
        &mut app,
        &channels.0,
        &channels.1,
        &channels.2,
        &channels.3,
        &channels.4,
        &channels.5,
        &channels.6,
    );
    assert!(!exited);
    assert_eq!(app.app_mode, AppMode::PiScan);
    assert_eq!(app.pi_scan.view, PiScanView::Setup);
    assert_eq!(app.pi_scan.targets[0].package_name, "demo-bin");
}

/// Pi Scan `BackTab` must navigate backward without mutating hidden Package sort state.
#[test]
fn pi_scan_backtab_navigates_without_hidden_package_mutation() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    app.pi_scan.view = PiScanView::Targets;
    let original_sort = app.sort_mode;
    let channels = event_channels();

    let exited = pacsea::events::handle_event(
        &Event::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
        &mut app,
        &channels.0,
        &channels.1,
        &channels.2,
        &channels.3,
        &channels.4,
        &channels.5,
        &channels.6,
    );

    assert!(!exited);
    assert_eq!(
        app.pi_scan.view,
        PiScanView::Setup,
        "BackTab wraps from the first tab"
    );
    assert_eq!(app.sort_mode, original_sort);
}

/// Printable help chords must edit the focused wizard text field before opening Help.
#[test]
fn wizard_text_field_question_mark_wins_over_global_help() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    app.pi_scan.begin_setup_wizard(true);
    let wizard = app.pi_scan.wizard.as_mut().expect("wizard");
    wizard.step = pacsea::state::PiScanSetupStep::PiReadiness;
    wizard.focus = 0;
    let original_binary = wizard.candidate.binary.clone();
    let channels = event_channels();

    pacsea::events::handle_event(
        &Event::Key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT)),
        &mut app,
        &channels.0,
        &channels.1,
        &channels.2,
        &channels.3,
        &channels.4,
        &channels.5,
        &channels.6,
    );

    assert!(matches!(app.modal, pacsea::state::Modal::None));
    assert_eq!(
        app.pi_scan
            .wizard
            .as_ref()
            .expect("wizard")
            .candidate
            .binary,
        format!("{original_binary}?")
    );
}

/// A reload that closes guided setup must report the localized warning.
#[test]
fn settings_reload_closes_wizard_with_localized_warning() {
    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        translations: pacsea::i18n::load_locale_file("de-DE", &locales).expect("German locale"),
        translations_fallback: pacsea::i18n::load_locale_file("en-US", &locales)
            .expect("English locale"),
        ..AppState::default()
    };
    app.pi_scan.begin_setup_wizard(false);
    let mut settings = pacsea::theme::Settings::default();
    settings.pi_scan = app.pi_scan.settings.clone();
    settings.pi_scan.binary = "different-pi".to_string();

    pacsea::app::apply_settings_to_app_state(&mut app, &settings);

    assert!(app.pi_scan.wizard.is_none());
    assert_eq!(
        app.pi_scan.notices.foreground_text(),
        Some(
            "Die Pi-Scan-Einstellungen wurden beim Neuladen geändert; die geführte Einrichtung wurde geschlossen, damit Sie die neuen Werte prüfen können."
        )
    );
}

/// Settings reload must preserve Pi Scan mode and live runtime-connected truth.
#[test]
fn settings_reload_preserves_pi_scan_mode_and_runtime_truth() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    app.pi_scan.availability = PiScanAvailability::RuntimeConnected;
    app.pi_scan.begin_setup_wizard(false);
    let mut settings = pacsea::theme::Settings::default();
    settings.pi_scan = app.pi_scan.settings.clone();

    pacsea::app::apply_settings_to_app_state(&mut app, &settings);

    assert_eq!(app.app_mode, AppMode::PiScan);
    assert_eq!(
        app.pi_scan.availability,
        PiScanAvailability::RuntimeConnected
    );
    assert!(app.pi_scan.wizard.is_some());
}

/// The config editor must open Pi Scan setup through the configured chord.
#[test]
fn config_editor_uses_configured_pi_scan_setup_chord() {
    let mut app = AppState {
        app_mode: AppMode::ConfigEditor,
        ..AppState::default()
    };
    app.keymap.config_editor_pi_scan_setup = vec![pacsea::theme::KeyChord {
        code: KeyCode::Char('p'),
        mods: KeyModifiers::ALT,
    }];
    app.config_editor_state.selected_file = pacsea::theme::ConfigFile::Settings;
    app.config_editor_state.view = pacsea::state::ConfigEditorView::KeyList;
    app.config_editor_state.query = "pi_scan_binary".to_string();
    app.config_editor_state.clamp_key_cursor();
    let channels = event_channels();

    pacsea::events::handle_event(
        &Event::Key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT)),
        &mut app,
        &channels.0,
        &channels.1,
        &channels.2,
        &channels.3,
        &channels.4,
        &channels.5,
        &channels.6,
    );

    assert_eq!(app.app_mode, AppMode::PiScan);
    assert!(app.pi_scan.wizard.is_some());
}

/// Package-only global chords must not mutate hidden panes while Pi Scan owns input.
#[test]
fn pi_scan_blocks_package_only_global_chords() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    app.pi_scan.view = PiScanView::Overview;
    let channels = event_channels();

    for (code, modifiers) in [
        (KeyCode::Char('x'), KeyModifiers::CONTROL),
        (KeyCode::Char('t'), KeyModifiers::CONTROL),
        (KeyCode::Char('k'), KeyModifiers::CONTROL),
        (KeyCode::Char('d'), KeyModifiers::CONTROL),
    ] {
        pacsea::events::handle_event(
            &Event::Key(KeyEvent::new(code, modifiers)),
            &mut app,
            &channels.0,
            &channels.1,
            &channels.2,
            &channels.3,
            &channels.4,
            &channels.5,
            &channels.6,
        );
    }

    assert!(!app.pkgb_visible);
    assert!(!app.comments_visible);
    assert_eq!(app.pi_scan.view, PiScanView::Overview);
}

/// Help remains global when no wizard text field owns the printable chord.
#[test]
fn wizard_non_text_focus_question_mark_opens_help() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    app.pi_scan.begin_setup_wizard(true);
    let channels = event_channels();

    pacsea::events::handle_event(
        &Event::Key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE)),
        &mut app,
        &channels.0,
        &channels.1,
        &channels.2,
        &channels.3,
        &channels.4,
        &channels.5,
        &channels.6,
    );

    assert!(matches!(app.modal, pacsea::state::Modal::Help));
}

/// Typed notice slots expire transient messages without dropping persistent errors.
#[test]
fn typed_notice_slots_expire_monotonically_and_remain_independent() {
    let mut slots = pacsea::state::pi_scan_ui::PiScanNoticeSlots::default();
    let now = std::time::Instant::now();
    slots.set_foreground_at(
        "queued",
        pacsea::state::pi_scan_ui::PiScanNoticeSeverity::Info,
        now,
    );
    slots.set_background_at(
        "background failed",
        pacsea::state::pi_scan_ui::PiScanNoticeSeverity::Error,
        now,
    );

    slots.expire_at(now + std::time::Duration::from_secs(7));

    assert!(slots.foreground.is_none());
    assert_eq!(
        slots.background.as_ref().map(|notice| notice.text.as_str()),
        Some("background failed")
    );
}

/// Independent target/result selection, queue intent, and no-list navigation stay isolated.
#[test]
fn workspace_state_foundations_preserve_independent_intent_and_navigation() {
    let mut app = AppState::default();
    app.pi_scan.targets.extend([
        pacsea::state::PiScanTarget {
            package_name: "zeta-bin".to_string(),
            package_base: "zeta".to_string(),
            commit_oid: None,
            newer_version_of: None,
            selected: true,
            status: pacsea::state::PiScanTargetStatus::Unbaselined,
        },
        pacsea::state::PiScanTarget {
            package_name: "alpha-bin".to_string(),
            package_base: "alpha".to_string(),
            commit_oid: None,
            newer_version_of: None,
            selected: true,
            status: pacsea::state::PiScanTargetStatus::Unbaselined,
        },
    ]);
    app.pi_scan.settings.background_token_cap_24h = 42;
    app.pi_scan.settings.background_cost_cap_24h = "1.25".to_string();
    app.pi_scan.snapshot_queue_intent();
    let intent = app.pi_scan.pending_queue_intent.as_ref().expect("intent");
    assert_eq!(intent.package_names, ["alpha-bin", "zeta-bin"]);
    assert_eq!(intent.reservation_tokens, 42);
    assert_eq!(intent.reservation_cost_cap, "1.25");

    app.pi_scan.selected_target = 1;
    app.pi_scan.selected_result = 4;
    app.pi_scan.set_view(PiScanView::Targets);
    assert_eq!(app.pi_scan.selected, 1);
    app.pi_scan.set_view(PiScanView::Results);
    assert_eq!(app.pi_scan.selected_result, 4);
    app.pi_scan.clamp_selection();
    assert_eq!(app.pi_scan.selected_result, 0);

    app.pi_scan.set_view(PiScanView::Overview);
    assert!(!pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
        &mut app,
    ));

    app.pi_scan.record_result_inserted();
    assert_eq!(app.pi_scan.unseen_result_count, 1);
    app.pi_scan.set_view(PiScanView::Results);
    assert_eq!(app.pi_scan.unseen_result_count, 0);

    app.pi_scan
        .set_target_row_rects(vec![pacsea::state::pi_scan_ui::PiScanListHitRect {
            index: 1,
            x: 4,
            y: 8,
            width: 10,
            height: 1,
        }]);
    assert_eq!(app.pi_scan.target_hit_test(5, 8), Some(1));
    assert_eq!(app.pi_scan.target_hit_test(14, 8), None);
}

/// Cancel cannot be armed without an active correlation.
#[test]
fn cancel_without_active_scan_is_inert() {
    let mut app = AppState::default();
    load_english(&mut app);
    app.pi_scan.view = PiScanView::Progress;

    assert!(!pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &mut app,
    ));
    assert!(app.pi_scan.cancel_armed.is_none());
    assert!(app.pi_scan.pending_action.is_none());
}

/// Raw details start collapsed and `t` changes only session state, not persisted settings.
#[test]
fn details_raw_output_starts_collapsed_and_toggle_is_session_only() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.settings.show_raw_output = true;
    app.pi_scan.results.push(display_result("raw-demo", 1));
    app.pi_scan.set_view(PiScanView::Details);
    assert!(app.pi_scan.settings.show_raw_output);

    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut app,
    ));
    assert!(app.pi_scan.is_result_expanded(0));
    let hidden = render_text(&mut app, 120, 30);
    assert!(hidden.contains("Technical details"), "{hidden:?}");
    assert!(hidden.contains("hidden · press t to show"), "{hidden:?}");
    assert!(!hidden.contains("\"scan_id\""), "{hidden:?}");

    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &mut app,
    ));

    assert!(app.pi_scan.show_raw_output);
    assert!(app.pi_scan.settings.show_raw_output);
    let shown = render_text(&mut app, 120, 42);
    assert!(shown.contains("shown · press t to hide"), "{shown:?}");
    assert!(shown.contains("\"scan_id\""), "{shown:?}");
}

/// Details keep every package header visible while hiding collapsed package content.
#[test]
fn details_render_package_headers_and_collapsed_content() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.results.push(display_result("first", 1));
    app.pi_scan.results.push(display_result("second", 1));
    app.pi_scan.set_view(PiScanView::Details);

    let collapsed = render_text(&mut app, 120, 24);
    assert!(collapsed.contains("▸ first  [selected]"), "{collapsed:?}");
    assert!(collapsed.contains("▸ second"), "{collapsed:?}");
    assert!(
        !collapsed.contains("evidence first line 0"),
        "{collapsed:?}"
    );
    assert!(
        !collapsed.contains("evidence second line 0"),
        "{collapsed:?}"
    );

    assert!(app.pi_scan.toggle_result_expansion(1));
    let second_expanded = render_text(&mut app, 120, 24);
    assert!(second_expanded.contains("▸ first  [selected]"));
    assert!(second_expanded.contains("▾ second"));
    assert!(!second_expanded.contains("evidence first line 0"));
    assert!(second_expanded.contains("evidence second line 0"));
}

/// Details keep the primary continuation action visible and mouse-accessible at narrow widths.
#[test]
fn details_continue_action_is_fixed_clickable_and_narrow() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.results.push(display_result("clickable", 0));
    app.pi_scan.set_view(PiScanView::Details);
    assert!(app.pi_scan.toggle_result_expansion(0));

    let buffer = render_buffer(&mut app, 26, 12);
    let rendered = buffer
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect::<String>();
    assert!(rendered.contains("[c] Review & continue"), "{rendered:?}");
    let rect = app
        .pi_scan
        .details_continue_action_rect
        .expect("rendered continuation action rectangle");
    assert!(rect.width > 0);
    assert!(rect.x.saturating_add(rect.width) <= buffer.area.right());
    assert!(rect.y < buffer.area.bottom());

    assert!(pacsea::events::pi_scan::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut app,
    ));
    assert!(matches!(
        &app.modal,
        pacsea::state::Modal::ConfirmPiScanContinuation { confirmation, .. }
            if confirmation.package_base == "clickable"
    ));
    assert!(app.pi_scan.pending_action.is_none());
}

/// Compact continuation controls use the active locale rather than English literals.
#[test]
fn german_continuation_compact_hints_are_localized() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        modal: pacsea::state::Modal::ConfirmPiScanContinuation {
            confirmation: pacsea::state::modal::PiScanContinuationConfirmation {
                result_binding: "binding".to_string(),
                package_base: "demo".to_string(),
                finding_acknowledgement_required: false,
                stale_acknowledgement_required: false,
            },
            scroll: 0,
        },
        ..AppState::default()
    };
    load_locale(&mut app, "de-DE");
    let compact = render_text(&mut app, 40, 12);
    assert!(compact.contains("j/k Bild↑/Bild↓"), "{compact:?}");
    assert!(compact.contains("Enter/y · Esc/q/n"), "{compact:?}");
}

/// The continuation popup discloses exact acknowledgements and every guarded next step.
#[test]
fn continuation_popup_renders_steps_and_conditional_acknowledgements() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.modal = pacsea::state::Modal::ConfirmPiScanContinuation {
        confirmation: pacsea::state::modal::PiScanContinuationConfirmation {
            result_binding: "binding".to_string(),
            package_base: "aur-demo".to_string(),
            finding_acknowledgement_required: true,
            stale_acknowledgement_required: true,
        },
        scroll: 0,
    };

    let rendered = render_text(&mut app, 100, 28);
    for expected in [
        "Review & continue",
        "Package: aur-demo",
        "I reviewed the high/critical findings for this exact scan result.",
        "I accept that this scan result uses an older package identity.",
        "Pacsea rechecks the current AUR HEAD and all mutable-source identities.",
        "If any identity changed, continuation stops so you can review or rescan.",
        "the package returns to the normal install/update list.",
        "Normal preflight and user confirmation still apply; this action installs nothing.",
        "j/k or PgUp/PgDn Scroll · Enter/y Confirm · Esc/q/n Cancel",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?}: {rendered:?}"
        );
    }

    app.modal = pacsea::state::Modal::ConfirmPiScanContinuation {
        confirmation: pacsea::state::modal::PiScanContinuationConfirmation {
            result_binding: "binding".to_string(),
            package_base: "aur-demo".to_string(),
            finding_acknowledgement_required: false,
            stale_acknowledgement_required: false,
        },
        scroll: 0,
    };
    let no_acknowledgements = render_text(&mut app, 100, 28);
    assert!(
        no_acknowledgements.contains("No additional risk acknowledgement is required."),
        "{no_acknowledgements:?}"
    );
    assert!(
        !no_acknowledgements.contains("I reviewed the high/critical findings"),
        "{no_acknowledgements:?}"
    );
    let compact = render_text(&mut app, 40, 12);
    assert!(
        compact.contains("[ Enter Confirm ]  [ Esc Cancel ]"),
        "{compact:?}"
    );
    assert!(compact.contains("Enter/y Esc/q/n"), "{compact:?}");
    let mut narrow_reachable = String::new();
    for offset in [0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48] {
        if let pacsea::state::Modal::ConfirmPiScanContinuation { scroll, .. } = &mut app.modal {
            *scroll = offset;
        }
        narrow_reachable.push_str(&render_text(&mut app, 20, 10));
    }
    for expected in [
        "Package:",
        "Pacsea",
        "continuation",
        "install/update",
        "Enter/y",
        "[Enter] [Esc]",
    ] {
        assert!(
            narrow_reachable.contains(expected),
            "narrow popup never exposed {expected:?}: {narrow_reachable:?}"
        );
    }
}

/// Expanded Details use readable sections and keep exact scanner messages hidden by default.
#[test]
fn single_details_section_is_package_labeled_and_readable() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    let mut result = display_result("single", 1);
    result.validated.coverage = Coverage::Incomplete;
    result.validated.limitations = vec![
        "Recipe and source snapshot tools were unavailable, so recipe files could not be inspected."
            .to_string(),
        "The recipe tree contains an incomplete archive entry: pax_global_header.".to_string(),
        "The source snapshot is empty and has documented incomplete archive coverage."
            .to_string(),
        "recipe tree is incomplete: archive special or unknown entry `pax_global_header`"
            .to_string(),
        "source `package.xml` is incomplete: package.xml is unsupported: malformed URL: relative URL without a base"
            .to_string(),
        "source `platform-37.0_r02.zip` is incomplete: at least one strong checksum matched; archive entry-count limit exceeded"
            .to_string(),
        "source package.xml is malformed due to a relative URL without a base.".to_string(),
        "source platform-37.0_r02.zip exceeded the archive entry-count limit.".to_string(),
    ];
    app.pi_scan.results.push(result);
    app.pi_scan.set_view(PiScanView::Details);
    assert!(app.pi_scan.toggle_result_expansion(0));

    let rendered = render_text(&mut app, 160, 45);
    for expected in [
        "▾ single  [selected]",
        "Review summary",
        "1 finding needs review",
        "Some files could not be checked",
        "What could not be checked (5)",
        "Some package files could not be inspected",
        "The package archive contains an unsupported entry: `pax_global_header`.",
        "No source files were available to inspect.",
        "`package.xml` could not be inspected because its download address is incomplete.",
        "`platform-37.0_r02.zip` was only partially checked",
        "Findings (1)",
        "Location: recipe / path/0",
        "Evidence: evidence single line 0",
        "Technical details",
        "hidden · press t to show",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?}: {rendered:?}"
        );
    }
    assert!(
        !rendered.contains("relative URL without a base"),
        "{rendered:?}"
    );
    assert!(
        !rendered.contains("archive entry-count limit exceeded"),
        "{rendered:?}"
    );
}

/// What: Verify local-source limitations render in plain language.
///
/// Inputs:
/// - Coverage limitations for a local source missing from the recipe and one escaping it.
///
/// Output:
/// - Details name each file with a readable explanation and hide the raw scanner wording.
#[test]
fn local_source_limitations_are_readable() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    let mut result = display_result("local", 1);
    result.validated.coverage = Coverage::Incomplete;
    result.validated.limitations = vec![
        "source `fix.patch` is Incomplete: `fix.patch` is listed as a local recipe file but the recipe does not contain it"
            .to_string(),
        "source `escape.patch` is Incomplete: ../escape.patch is unsupported: local source path points outside the recipe"
            .to_string(),
    ];
    app.pi_scan.results.push(result);
    app.pi_scan.set_view(PiScanView::Details);
    assert!(app.pi_scan.toggle_result_expansion(0));

    let rendered = render_text(&mut app, 160, 45);
    for expected in [
        "`fix.patch` is named as a file in the package recipe, but the recipe does not include it.",
        "`escape.patch` points to a file outside the package recipe, so it was not inspected.",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?}: {rendered:?}"
        );
    }
    assert!(!rendered.contains("is unsupported"), "{rendered:?}");
}

/// Verify dry-run queue action requests bounded acquisition without local queue mutation.
#[test]
fn dry_run_target_action_creates_preview_without_queue_mutation() {
    let mut app = AppState {
        dry_run: true,
        ..AppState::default()
    };
    app.pi_scan.settings.enabled = true;
    app.pi_scan.open_context(Some("demo"), true);
    app.pi_scan.view = PiScanView::Targets;
    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut app,
    ));
    assert!(app.pi_scan.dry_run_preview.is_some());
    assert!(app.pi_scan.runtime.queue.is_empty());
    assert_eq!(
        app.pi_scan.pending_action,
        Some(pacsea::state::PiScanUiAction::QueueSelected)
    );
}

/// Budget-only external reloads preserve consent while the connected owner stays authoritative.
#[test]
fn budget_only_pi_scan_reload_preserves_connected_runtime_limits() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.availability = PiScanAvailability::RuntimeConnected;
    app.pi_scan.setup_facts_verified = true;
    app.pi_scan.disclosure_confirmed = true;
    app.pi_scan.fallback_confirmed = true;
    app.pi_scan.background_paid_execution_confirmed = true;
    app.pi_scan.readiness_warning_confirmed = true;
    app.pi_scan.runtime.consent.background_observation = true;
    app.pi_scan.runtime.consent.paid_execution = true;
    app.pi_scan.readiness = pacsea::state::PiScanReadiness::Confirmed;
    app.pi_scan.runtime.budget_limits = pacsea::state::pi_scan::PiScanBudgetLimits {
        starts_per_hour: 5,
        tokens_per_24h: 500_000,
        cost_microusd_per_24h: 50,
    };
    app.pi_scan.begin_setup_wizard(false);
    let mut settings = pacsea::theme::Settings::default();
    settings.pi_scan = app.pi_scan.settings.clone();
    settings.pi_scan.background_starts_per_hour = 0;
    settings.pi_scan.background_token_cap_24h = 1_000_001;
    settings.pi_scan.background_cost_cap_24h = "18446744073709.551615".to_string();

    pacsea::app::apply_settings_to_app_state(&mut app, &settings);

    assert!(app.pi_scan.setup_facts_verified);
    assert!(app.pi_scan.disclosure_confirmed);
    assert!(app.pi_scan.fallback_confirmed);
    assert!(app.pi_scan.background_paid_execution_confirmed);
    assert!(app.pi_scan.readiness_warning_confirmed);
    assert!(app.pi_scan.runtime.consent.background_observation);
    assert!(app.pi_scan.runtime.consent.paid_execution);
    assert_eq!(
        app.pi_scan.readiness,
        pacsea::state::PiScanReadiness::Confirmed
    );
    assert!(app.pi_scan.wizard.is_some());
    assert_eq!(
        app.pi_scan.runtime.budget_limits,
        pacsea::state::pi_scan::PiScanBudgetLimits {
            starts_per_hour: 5,
            tokens_per_24h: 500_000,
            cost_microusd_per_24h: 50,
        }
    );
    assert_eq!(app.pi_scan.settings.background_starts_per_hour, 0);
    assert_eq!(app.pi_scan.settings.background_token_cap_24h, 1_000_001);
    assert_eq!(
        app.pi_scan.notices.foreground_text(),
        Some(
            "Pi Scan budget settings changed outside the live runtime. The connected runtime keeps its current limits; restart Pacsea to apply the edited values, or press b on the Status or Progress page while a limit blocks a scan."
        )
    );
}

/// Material Pi Scan reload changes close the wizard and reset verified consent state.
#[test]
fn material_pi_scan_reload_closes_wizard_with_typed_notice() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.availability = PiScanAvailability::RuntimeConnected;
    app.pi_scan.begin_setup_wizard(false);
    app.pi_scan.setup_facts_verified = true;
    app.pi_scan.disclosure_confirmed = true;
    app.pi_scan.fallback_confirmed = true;
    app.pi_scan.background_paid_execution_confirmed = true;
    app.pi_scan.readiness_warning_confirmed = true;
    app.pi_scan.runtime.consent.background_observation = true;
    app.pi_scan.runtime.consent.paid_execution = true;
    app.pi_scan.readiness = pacsea::state::PiScanReadiness::Confirmed;
    let mut settings = pacsea::theme::Settings::default();
    settings.pi_scan = app.pi_scan.settings.clone();
    settings.pi_scan.provider = "changed-provider".to_string();

    pacsea::app::apply_settings_to_app_state(&mut app, &settings);

    assert_eq!(app.app_mode, AppMode::PiScan);
    assert_eq!(
        app.pi_scan.availability,
        PiScanAvailability::RuntimeConnected
    );
    assert!(app.pi_scan.wizard.is_none());
    assert!(!app.pi_scan.setup_facts_verified);
    assert!(!app.pi_scan.disclosure_confirmed);
    assert!(!app.pi_scan.fallback_confirmed);
    assert!(!app.pi_scan.background_paid_execution_confirmed);
    assert!(!app.pi_scan.readiness_warning_confirmed);
    assert!(!app.pi_scan.runtime.consent.background_observation);
    assert!(!app.pi_scan.runtime.consent.paid_execution);
    assert_eq!(
        app.pi_scan.readiness,
        pacsea::state::PiScanReadiness::Unchecked
    );
    let notice = app
        .pi_scan
        .notices
        .foreground
        .as_ref()
        .expect("reload notice");
    assert_eq!(
        notice.severity,
        pacsea::state::pi_scan_ui::PiScanNoticeSeverity::Warning
    );
    assert!(notice.text.contains("settings changed"));
}

/// Verify material consent keys first request exact setup facts and require a second press.
#[test]
fn setup_consent_requires_verified_pi_and_pricing_facts() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.view = PiScanView::Setup;
    app.pi_scan.selected_setup = 5;

    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        &mut app,
    ));
    assert!(!app.pi_scan.runtime.consent.paid_execution);
    assert_eq!(app.pi_scan.pending_action, Some(PiScanUiAction::ProbeSetup));
    assert_eq!(app.pi_scan.pending_setup_consent, Some(5));
    let pending = render_text(&mut app, 90, 24);
    assert!(
        pending.contains("Allow scans I start to use the paid AI model"),
        "{pending:?}"
    );
    assert!(render_text(&mut app, 90, 24).contains("…"));
    let narrow = render_buffer(&mut app, 40, 24);
    let row = app.pi_scan.setup_row_rects[5].expect("pending consent row");
    let visible = (0..40)
        .map(|x| narrow[(x, row.1)].symbol())
        .collect::<String>();
    assert!(
        visible.contains("[…]"),
        "pending indicator must precede the truncated label: {visible:?}"
    );

    app.pi_scan.setup_facts_verified = true;
    app.pi_scan.pending_action = None;
    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        &mut app,
    ));
    assert!(app.pi_scan.runtime.consent.paid_execution);
    assert!(app.pi_scan.pending_setup_consent.is_none());
    assert_eq!(
        app.pi_scan.pending_action,
        Some(PiScanUiAction::UpdateConsent)
    );
}

/// Verify high/critical and stale acknowledgements are separate and exact-result-bound.
#[test]
fn acknowledgements_are_separate_and_bound_to_validated_result() {
    let result = MergedScanResult {
        identity: ExpectedIdentity {
            scan_id: "scan-1".to_string(),
            package_base: "demo".to_string(),
            commit_oid: "0123456789012345678901234567890123456789".to_string(),
        },
        coverage: Coverage::Incomplete,
        limitations: vec!["mutable source remained".to_string()],
        findings: vec![MergedFinding {
            fingerprint: "fingerprint-1".to_string(),
            severity: Severity::High,
            snapshot: "recipe".to_string(),
            path: "PKGBUILD".to_string(),
            evidence: "curl example".to_string(),
            assessments: Vec::new(),
            disagreement: false,
        }],
    };
    let mut app = AppState::default();
    app.pi_scan.results.push(PiScanDisplayResult {
        observed_head_oid: result.identity.commit_oid.clone(),
        validated: result,
        stale: true,
        mutable_sources: Vec::new(),
    });
    app.pi_scan.view = PiScanView::Details;
    assert!(!app.pi_scan.selected_result_acknowledged());
    pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &mut app,
    );
    assert!(!app.pi_scan.selected_result_acknowledged());
    pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut app,
    );
    assert!(app.pi_scan.selected_result_acknowledged());
    pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut app,
    );
    assert!(app.pi_scan.pending_action.is_none());
    assert!(matches!(
        app.modal,
        pacsea::state::Modal::ConfirmPiScanContinuation { .. }
    ));

    let channels = event_channels();
    assert!(!pacsea::events::handle_event(
        &Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        &mut app,
        &channels.0,
        &channels.1,
        &channels.2,
        &channels.3,
        &channels.4,
        &channels.5,
        &channels.6,
    ));
    assert_eq!(
        app.pi_scan.pending_action,
        Some(PiScanUiAction::ContinueSelected)
    );
}

/// Verify every shipped locale carries the Pi Scan workspace keys directly.
#[test]
fn all_locales_include_pi_scan_workspace_translations() {
    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    for locale in ["en-US", "de-DE", "hu-HU"] {
        let translations = pacsea::i18n::load_locale_file(locale, &locales)
            .unwrap_or_else(|error| panic!("{locale} locale failed: {error}"));
        for key in [
            "app.pi_scan.title",
            "app.pi_scan.tabs.setup",
            "app.pi_scan.setup.privacy_cost",
            "app.pi_scan.setup.pricing_binding",
            "app.pi_scan.setup.validation_issue.executable",
            "app.pi_scan.setup.validation_issue.at_least",
            "app.pi_scan.setup.validation_issue.between",
            "app.pi_scan.setup.validation_issue.cannot_exceed",
            "app.pi_scan.setup.validation_issue.native_integer",
            "app.pi_scan.setup.validation_issue.exact_decimal",
            "app.pi_scan.setup.validation_issue.exact_cost_maximum",
            "app.pi_scan.setup.validation_issue.https_proxy",
            "app.pi_scan.wizard.pricing.selected_route",
            "app.pi_scan.wizard.pricing.worst_case",
            "app.pi_scan.wizard.pricing.tokens",
            "app.pi_scan.wizard.pricing.provenance",
            "app.pi_scan.wizard.pricing.provenance_value",
            "app.pi_scan.wizard.in_flight",
            "app.pi_scan.wizard.failure.controller_unavailable",
            "app.pi_scan.wizard.failure_timeout.probe",
            "app.pi_scan.wizard.failure_timeout.validation",
            "app.pi_scan.wizard.failure_timeout.activation",
            "app.pi_scan.wizard.failure_timeout.persistence",
            "app.pi_scan.targets.dry_run_disclosure",
            "app.pi_scan.progress.running_for",
            "app.pi_scan.progress.reservation",
            "app.pi_scan.progress.current_step",
            "app.pi_scan.progress.working",
            "app.pi_scan.progress.phase.preparing",
            "app.pi_scan.progress.phase.resolving_metadata",
            "app.pi_scan.progress.phase.waiting_to_retry",
            "app.pi_scan.progress.phase.acquiring_sources",
            "app.pi_scan.progress.phase.running_model",
            "app.pi_scan.progress.phase.rechecking_identity",
            "app.pi_scan.progress.phase.validating_result",
            "app.pi_scan.progress.phase.finalizing",
            "app.pi_scan.results.completion.complete_no_findings",
            "app.pi_scan.results.completion.incomplete_no_findings",
            "app.pi_scan.results.completion.one_finding",
            "app.pi_scan.results.completion.many_findings",
            "app.pi_scan.continuation.action",
            "app.pi_scan.continuation.title",
            "app.pi_scan.continuation.package",
            "app.pi_scan.continuation.acknowledgements",
            "app.pi_scan.continuation.ack_findings",
            "app.pi_scan.continuation.ack_stale",
            "app.pi_scan.continuation.ack_none",
            "app.pi_scan.continuation.next_steps",
            "app.pi_scan.continuation.step_recheck",
            "app.pi_scan.continuation.step_stop",
            "app.pi_scan.continuation.step_return",
            "app.pi_scan.continuation.step_preflight",
            "app.pi_scan.continuation.keys",
            "app.pi_scan.continuation.open_requires_result",
            "app.pi_scan.continuation.result_missing",
            "app.pi_scan.continuation.result_changed",
            "app.pi_scan.budget_dialog.title",
            "app.pi_scan.budget_dialog.unlimited_warning",
            "app.pi_scan.notices.budget_applied_residual",
            "app.pi_scan.setup.verify_action",
            "app.pi_scan.footer.labels.next_field",
            "app.pi_scan.footer.labels.confirm_field",
            "app.pi_scan.footer.labels.activate",
            "app.pi_scan.footer.labels.adjust",
            "app.pi_scan.footer.labels.choose",
            "app.pi_scan.footer.labels.focus",
            "app.pi_scan.footer.labels.next",
            "app.pi_scan.footer.labels.back",
            "app.pi_scan.footer.labels.apply",
            "app.pi_scan.footer.labels.retry",
            "app.pi_scan.footer.labels.retry_failed",
            "app.pi_scan.footer.labels.previous_field",
            "app.pi_scan.footer.labels.wizard",
            "app.pi_scan.footer.labels.verify",
            "app.pi_scan.footer.labels.background",
            "app.pi_scan.footer.labels.pause",
            "app.pi_scan.footer.labels.resume",
            "app.pi_scan.footer.labels.cancel",
            "app.pi_scan.footer.labels.budget",
            "app.pi_scan.footer.labels.select",
            "app.pi_scan.footer.labels.queue",
            "app.pi_scan.footer.labels.details",
            "app.pi_scan.footer.labels.acknowledge",
            "app.pi_scan.footer.labels.stale",
            "app.pi_scan.footer.labels.continue",
            "app.pi_scan.footer.labels.baseline",
            "app.pi_scan.footer.labels.raw",
            "app.pi_scan.footer.labels.expand",
            "app.pi_scan.footer.labels.move",
            "app.pi_scan.footer.labels.pages",
            "app.pi_scan.footer.labels.scroll",
            "app.pi_scan.footer.labels.cancel_dialog",
            "app.pi_scan.footer.labels.back_workspace",
            "app.pi_scan.footer.labels.help",
            "app.pi_scan.budget_dialog.hint_navigation",
            "app.pi_scan.budget_dialog.hint_actions",
            "app.pi_scan.notices.verify_then_toggle",
            "app.pi_scan.notices.confirm_cancel",
            "app.pi_scan.top_bar.running",
            "app.pi_scan.top_bar.new_results",
            "app.pi_scan.notices.runtime_disconnected",
            "app.pi_scan.notices.non_aur_entry",
            "app.results.options_menu.open_pi_scan_workspace",
            "app.pi_scan.notices.settings_changed_reload",
            "app.pi_scan.notices.select_result_continue",
            "app.pi_scan.notices.select_result_baseline",
            "app.pi_scan.notices.resolving_queue_intent",
            "app.pi_scan.notices.queue_intent_unresolved",
            "app.pi_scan.notices.queue_intent_submitted",
            "app.pi_scan.notices.validated_complete",
            "app.pi_scan.notices.cancelled",
            "app.pi_scan.notices.baseline_persisted",
            "app.pi_scan.notices.baseline_binding_changed",
            "app.pi_scan.notices.continuation_complete",
            "app.pi_scan.notices.runtime_rejected",
            "app.pi_scan.notices.dry_run_acquired",
            "app.pi_scan.notices.setup_complete",
            "app.pi_scan.notices.setup_failed",
            "app.pi_scan.notices.setup_rollback_complete",
            "app.pi_scan.notices.setup_rollback_failed",
            "app.pi_scan.notices.setup_secondary_outcome",
            "app.pi_scan.notices.policy.pause.requesting",
            "app.pi_scan.notices.policy.pause.queued",
            "app.pi_scan.notices.policy.pause.persisted",
            "app.pi_scan.notices.policy.pause.failed",
            "app.pi_scan.notices.policy.resume.requesting",
            "app.pi_scan.notices.policy.resume.queued",
            "app.pi_scan.notices.policy.resume.persisted",
            "app.pi_scan.notices.policy.resume.failed",
            "app.modals.help.sections.pi_scan",
            "app.modals.help.pi_scan_lines",
            "app.modals.help.key_labels.pi_scan_setup",
        ] {
            assert!(translations.contains_key(key), "{locale} missing {key}");
        }
    }
}

/// German and Hungarian Pi Scan keys must not exist only outside the English source locale.
#[test]
fn pi_scan_locale_keys_are_present_in_english_source() {
    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    let english = pacsea::i18n::load_locale_file("en-US", &locales).expect("English locale");
    for locale in ["de-DE", "hu-HU"] {
        let translations = pacsea::i18n::load_locale_file(locale, &locales).expect("locale");
        for key in translations
            .keys()
            .filter(|key| key.starts_with("app.pi_scan."))
        {
            assert!(
                english.contains_key(key),
                "{locale} has Pi Scan key absent from en-US: {key}"
            );
        }
    }
}

/// Newly introduced Pi Scan locale keys exist in all three shipped languages.
#[test]
fn pi_scan_review_locale_keys_are_shipped() {
    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    for locale in ["en-US", "de-DE", "hu-HU"] {
        let translations = pacsea::i18n::load_locale_file(locale, &locales).expect("locale");
        for key in [
            "app.pi_scan.continuation.button_confirm",
            "app.pi_scan.continuation.button_cancel",
            "app.pi_scan.continuation.button_confirm_compact",
            "app.pi_scan.continuation.button_cancel_compact",
            "app.pi_scan.continuation.hint_compact_scroll",
            "app.pi_scan.continuation.hint_compact_actions",
            "app.pi_scan.notices.select_failed_target",
            "app.pi_scan.tabs_short.setup",
            "app.pi_scan.tabs_short.overview",
            "app.pi_scan.tabs_short.targets",
            "app.pi_scan.tabs_short.progress",
            "app.pi_scan.tabs_short.results",
            "app.pi_scan.tabs_short.details",
            "app.pi_scan.common.search_shortcut",
        ] {
            assert!(translations.contains_key(key), "{locale} missing {key}");
        }
    }
}

/// Help must document the complete Pi Scan workspace, wizard, and configured setup chord.
/// The section sits at the end of Help (package basics come first), so the view is
/// scrolled to the end as the End key does.
#[test]
fn pi_scan_help_renders_workspace_wizard_and_configured_chord() {
    let mut app = AppState {
        modal: pacsea::state::Modal::Help,
        help_scroll: u16::MAX,
        ..AppState::default()
    };
    load_english(&mut app);
    app.keymap.config_editor_pi_scan_setup = vec![pacsea::theme::KeyChord {
        code: KeyCode::Char('g'),
        mods: KeyModifiers::CONTROL,
    }];
    app.keymap.search_normal_pi_scan = vec![pacsea::theme::KeyChord {
        code: KeyCode::Char('p'),
        mods: KeyModifiers::CONTROL,
    }];

    let rendered = render_text(&mut app, 120, 60);

    assert!(rendered.contains("Pi Scan workspace"), "{rendered:?}");
    assert!(rendered.contains("c review & continue"), "{rendered:?}");
    assert!(rendered.contains("b raise"), "{rendered:?}");
    assert!(rendered.contains("p pause or resume · x x cancel scan"));
    assert!(rendered.contains("1 Scan · 2 Progress · 3 Results · 4 Status · 5 Settings"));
    assert!(rendered.contains("Wizard:"));
    assert!(rendered.contains("Ctrl+G"));
    assert!(rendered.contains("Open Pi Scan workspace  [Ctrl+P]"));
    assert!(!rendered.contains("Entry: Shift+A"));
    assert!(!rendered.contains("Detach"));
    assert!(!rendered.contains("Reopen"));
}

/// Progress footer advertises retry plus the eligible direct budget action and no removed controls.
#[test]
fn progress_footer_advertises_retry_and_budget_actions() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Progress);

    let rendered = render_text(&mut app, 120, 24);

    assert!(!rendered.contains("p Pause"));
    assert!(!rendered.contains("x x Cancel scan"));
    assert!(rendered.contains("Esc Close Pi Scan · ? Help"));
    assert!(!rendered.contains("detach"));
    assert!(!rendered.contains("reopen"));
    assert!(app.updates_button_rect.is_none());
    assert!(app.config_button_rect.is_none());
    assert!(app.panels_button_rect.is_none());
    assert!(app.options_button_rect.is_none());
}

/// Focused budget choice renders affected values, Unlimited warning, focus, and narrow layout.
#[test]
fn budget_dialog_renders_choices_warning_values_and_narrow_dimensions() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Overview);
    app.pi_scan
        .runtime
        .queue
        .push_back(budget_blocked_request());
    app.pi_scan.runtime.budget_limits.tokens_per_24h = 500;
    app.pi_scan.runtime.budget_limits.cost_microusd_per_24h = 10;
    app.pi_scan
        .runtime
        .pause_reasons
        .insert(pacsea::state::pi_scan::PiScanPauseReason::Budget);
    assert!(app.pi_scan.open_budget_dialog_at(1));

    let focused = render_text(&mut app, 100, 30);
    for expected in [
        "Adjust unattended budgets",
        "▶ Double affected limits",
        "Set affected limits to Unlimited",
        "500 → 1,000",
        "$0.00001 USD → $0.00002 USD",
        "Unlimited removes these spending ceilings",
        "Enter Apply · Esc Cancel",
    ] {
        assert!(
            focused.contains(expected),
            "missing {expected:?}: {focused:?}"
        );
    }

    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut app,
    ));
    let unlimited = render_text(&mut app, 100, 30);
    assert!(
        unlimited.contains("▶ Set affected limits to Unlimited"),
        "{unlimited:?}"
    );
    assert!(unlimited.contains("500 → Unlimited"), "{unlimited:?}");

    let narrow = render_text(&mut app, 20, 10);
    assert_ne!(narrow.trim(), "");
}

/// Guided setup formats all zero budgets as Unlimited in optional and review projections.
#[test]
fn guided_setup_renders_zero_budgets_as_unlimited_without_legacy_maxima() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.begin_setup_wizard(true);
    let wizard = app.pi_scan.wizard.as_mut().expect("wizard");
    wizard.candidate.background_starts_per_hour = 0;
    wizard.candidate.background_token_cap_24h = 0;
    wizard.candidate.background_cost_cap_24h = "0.00".to_string();
    wizard.step = pacsea::state::PiScanSetupStep::OptionalBehavior;

    let optional = render_text(&mut app, 160, 50);
    assert!(optional.matches("Unlimited").count() >= 3, "{optional:?}");
    assert!(!optional.contains("max 5"), "{optional:?}");
    assert!(!optional.contains("max 500000"), "{optional:?}");

    app.pi_scan.wizard.as_mut().expect("wizard").step = pacsea::state::PiScanSetupStep::Review;
    let review = render_text(&mut app, 160, 50);
    assert!(review.matches("Unlimited").count() >= 3, "{review:?}");
    assert!(!review.contains("starts≤5"), "{review:?}");
    assert!(!review.contains("tokens≤500000"), "{review:?}");
}

/// Shipped locale copy replaces legacy maxima and explains numeric-zero Unlimited semantics.
#[test]
fn budget_copy_is_localized_without_legacy_maxima() {
    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    for (locale, warning_fragment) in [
        ("en-US", "spending ceilings"),
        ("de-DE", "Ausgabenobergrenzen"),
        ("hu-HU", "költési plafonokat"),
    ] {
        let translations = pacsea::i18n::load_locale_file(locale, &locales)
            .unwrap_or_else(|error| panic!("{locale} locale failed: {error}"));
        let guidance = translations
            .get("app.pi_scan.progress.budget_solution")
            .expect("budget guidance");
        let warning = translations
            .get("app.pi_scan.budget_dialog.unlimited_warning")
            .expect("Unlimited warning");
        assert!(guidance.contains('b'), "{locale}: {guidance}");
        assert!(!guidance.contains("Setup (1)"), "{locale}: {guidance}");
        assert!(
            !guidance.contains("Einrichtung (1)"),
            "{locale}: {guidance}"
        );
        assert!(warning.contains(warning_fragment), "{locale}: {warning}");
        for key in [
            "app.pi_scan.setup.effective_values",
            "app.pi_scan.wizard.optional.starts",
            "app.pi_scan.wizard.optional.tokens",
            "app.pi_scan.wizard.optional.cost",
            "app.pi_scan.wizard.optional.defaults",
            "app.pi_scan.wizard.review.background",
            "app.pi_scan.wizard.review.limits",
            "app.pi_scan.wizard.review.compiled_values",
            "app.modals.config_editor.settings.pi_scan_background_starts_per_hour.summary",
            "app.modals.config_editor.settings.pi_scan_background_token_cap_24h.summary",
            "app.modals.config_editor.settings.pi_scan_background_cost_cap_24h.summary",
        ] {
            let text = translations
                .get(key)
                .unwrap_or_else(|| panic!("{locale} missing {key}"));
            assert!(
                text.contains('0') && text.to_lowercase().contains("unlimited")
                    || text.contains('0') && text.contains("Unbegrenzt")
                    || text.contains('0') && text.contains("Korlátlan")
                    || key.ends_with("compiled_values")
                        && !text.contains("starts")
                        && !text.contains("Starts")
                        && !text.contains("indítás"),
                "{locale} {key}: {text}"
            );
            assert!(!text.contains("starts≤5"), "{locale} {key}: {text}");
            assert!(!text.contains("Starts≤5"), "{locale} {key}: {text}");
            assert!(!text.contains("indítás≤5"), "{locale} {key}: {text}");
            assert!(!text.contains("tokens≤500000"), "{locale} {key}: {text}");
            assert!(!text.contains("Token≤500000"), "{locale} {key}: {text}");
            assert!(!text.contains("token≤500000"), "{locale} {key}: {text}");
        }
    }

    let settings = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/settings.conf"),
    )
    .expect("shipped settings");
    assert!(
        settings
            .contains("numeric zero means Unlimited for each of the following independent budgets"),
        "{settings}"
    );
}

/// Opening Pi Scan without an AUR package must explain how to add a target.
#[test]
fn non_aur_entry_sets_actionable_notice() {
    let mut app = AppState::default();
    load_english(&mut app);
    app.pi_scan.settings.enabled = true;
    app.pi_scan.setup_facts_verified = true;
    app.pi_scan.disclosure_confirmed = true;
    app.pi_scan.runtime.consent.paid_execution = true;
    app.results.push(PackageItem {
        name: "core-package".to_string(),
        version: "1".to_string(),
        description: String::new(),
        source: Source::Official {
            repo: "core".to_string(),
            arch: "x86_64".to_string(),
        },
        popularity: None,
        out_of_date: None,
        orphaned: false,
    });

    pacsea::events::pi_scan::open_from_search(&mut app);

    let notice = app.pi_scan.notices.foreground_text().expect("entry notice");
    assert!(notice.contains("analyzes AUR packages"));
    assert!(notice.contains("Shift+A"));
}

/// Package mode shows Pi Scan activity only when the feature is enabled.
#[test]
fn package_top_bar_appends_enabled_pi_scan_running_and_unseen_status() {
    let mut app = AppState::default();
    load_english(&mut app);
    app.pi_scan.settings.enabled = true;
    app.pi_scan.unseen_result_count = 2;

    let rendered = render_text(&mut app, 120, 24);
    assert!(rendered.contains("Pi Scan: 2 new results"));

    app.pi_scan.runtime.active = Some(pacsea::state::pi_scan::PiScanActiveItem {
        correlation_id: 7,
        request: scan_request(),
        started_at_unix: 1,
        cancellation_suppressed: false,
    });
    let rendered = render_text(&mut app, 120, 24);
    assert!(rendered.contains("Pi Scan: running"));

    app.pi_scan.settings.enabled = false;
    let rendered = render_text(&mut app, 120, 24);
    assert!(!rendered.contains("Pi Scan:"));
}

/// Details keys and wheel must reach long content without changing the selected result.
#[test]
fn long_details_scrolls_by_keys_and_wheel_while_preserving_selection() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    app.pi_scan.results.push(display_result("first", 100));
    app.pi_scan.results.push(display_result("second", 100));
    app.pi_scan.selected_result = 1;
    app.pi_scan.set_view(PiScanView::Details);
    assert!(app.pi_scan.toggle_result_expansion(0));
    assert!(app.pi_scan.toggle_result_expansion(1));

    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
        &mut app,
    ));
    assert!(pacsea::events::pi_scan::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 10,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        &mut app,
    ));

    assert!(app.pi_scan.view_scroll.details >= 4);
    assert_eq!(app.pi_scan.selected_result, 1);

    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT),
        &mut app,
    ));
    load_english(&mut app);
    let _ = render_text(&mut app, 100, 20);
    assert!(app.pi_scan.view_scroll.details > 0);
    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
        &mut app,
    ));
    assert_eq!(app.pi_scan.view_scroll.details, 0);
    assert_eq!(app.pi_scan.selected_result, 1);
}

/// Long target navigation must keep the selected row inside the rendered viewport.
#[test]
fn long_targets_navigation_keeps_selection_visible() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    app.pi_scan
        .targets
        .extend((0..40).map(|index| pacsea::state::PiScanTarget {
            package_name: format!("package-{index}"),
            package_base: format!("base-{index}"),
            commit_oid: Some(format!("{index:040}")),
            newer_version_of: None,
            selected: true,
            status: pacsea::state::PiScanTargetStatus::Queued,
        }));
    app.pi_scan.set_view(PiScanView::Targets);
    for _ in 0..30 {
        pacsea::events::pi_scan::handle_key(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            &mut app,
        );
    }
    load_english(&mut app);

    let rendered = render_text(&mut app, 90, 16);

    assert!(rendered.contains("package-30"), "{rendered:?}");
    assert!(app.pi_scan.view_scroll.targets > 0);
}

/// Clicking the second rendered Results row selects it, and entering Results clears unseen state.
#[test]
fn second_results_row_click_selects_it_and_render_does_not_clear_unseen() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.results.push(display_result("first", 0));
    app.pi_scan.results.push(display_result("second", 0));
    app.pi_scan.view = PiScanView::Results;
    app.pi_scan.unseen_result_count = 3;
    let _ = render_text(&mut app, 100, 24);
    assert_eq!(app.pi_scan.unseen_result_count, 3);
    let second = app
        .pi_scan
        .result_row_rects
        .get(1)
        .copied()
        .expect("second row");

    assert!(pacsea::events::pi_scan::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: second.x,
            row: second.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut app,
    ));
    assert_eq!(app.pi_scan.selected_result, 1);

    app.pi_scan.set_view(PiScanView::Overview);
    app.pi_scan.unseen_result_count = 2;
    app.pi_scan.set_view(PiScanView::Results);
    assert_eq!(app.pi_scan.unseen_result_count, 0);
}

/// Active progress and Overview budget accounting must render truthful elapsed/reservation usage.
#[test]
fn active_progress_and_overview_render_elapsed_reservation_and_consumed_usage() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    let request = scan_request();
    app.pi_scan.runtime.active = Some(pacsea::state::pi_scan::PiScanActiveItem {
        correlation_id: 7,
        request: request.clone(),
        started_at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs()
            .saturating_sub(65),
        cancellation_suppressed: false,
    });
    app.pi_scan.active_progress = Some(PiScanExecutionProgress {
        correlation_id: 7,
        phase: PiScanExecutionPhase::RunningModel,
    });
    app.pi_scan
        .runtime
        .budget
        .records
        .push(pacsea::state::pi_scan::PiScanBudgetRecord {
            correlation_id: 7,
            started_at_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_secs(),
            class: pacsea::state::pi_scan::PiScanAccountingClass::Background,
            reserved: request.reservation,
            consumed_tokens: Some(1_234),
            consumed_cost_microusd: Some(50_000),
        });
    app.pi_scan.set_view(PiScanView::Progress);
    let started = app
        .pi_scan
        .runtime
        .active
        .as_ref()
        .expect("active")
        .started_at_unix;
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let progress = render_text(&mut app, 120, 24);
    let after = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    assert!(
        (before.saturating_sub(started)..=after.saturating_sub(started))
            .any(|seconds| progress.contains(&format!("{:02}:{:02}", seconds / 60, seconds % 60))),
        "{progress:?}"
    );
    assert!(progress.contains("Current step"), "{progress:?}");
    assert!(
        progress.contains("Pi is analyzing the package and validating its response"),
        "{progress:?}"
    );
    assert!(progress.contains("12,345 tokens"));
    assert!(progress.contains("$0.125 USD"));

    app.pi_scan.set_view(PiScanView::Overview);
    let overview = render_text(&mut app, 120, 24);
    assert!(
        overview.contains("AI usage, last 24 h (tokens): 1,234"),
        "{overview:?}"
    );
    assert!(overview.contains("$0.05 USD"));
}

/// Queued paused work must use a static marker and explain every sticky pause reason.
#[test]
fn queued_progress_renders_static_pause_reasons_and_position() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.runtime.queue.push_back(scan_request());
    app.pi_scan
        .runtime
        .pause_reasons
        .insert(pacsea::state::pi_scan::PiScanPauseReason::User);
    app.pi_scan
        .runtime
        .pause_reasons
        .insert(pacsea::state::pi_scan::PiScanPauseReason::Budget);
    app.pi_scan.set_view(PiScanView::Progress);

    let progress = render_text(&mut app, 120, 24);

    assert!(
        progress.contains("Waiting for the next scan to start"),
        "{progress:?}"
    );
    assert!(progress.contains("Paused: you paused it, a spending limit was reached"));
    assert!(progress.contains("1 waiting"));
    assert!(progress.contains("1. demo — foreground · version: aaaaaaaaaaaa"));
    assert!(progress.contains('⏸'), "{progress:?}");
    for frame in ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"] {
        assert!(
            !progress.contains(frame),
            "paused UI contained {frame}: {progress:?}"
        );
    }
}

/// Mixed terminal outcomes must render summary counts and remain safe at narrow widths.
#[test]
fn progress_summary_renders_mixed_counts_and_narrow_active_layout() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    let request = scan_request();
    app.pi_scan.runtime.active = Some(pacsea::state::pi_scan::PiScanActiveItem {
        correlation_id: 9,
        request: request.clone(),
        started_at_unix: 1,
        cancellation_suppressed: false,
    });
    app.pi_scan.runtime.queue.push_back(request.clone());
    for (correlation_id, status) in [
        (7, pacsea::state::pi_scan::PiScanTerminalStatus::Completed),
        (8, pacsea::state::pi_scan::PiScanTerminalStatus::Failed),
    ] {
        app.pi_scan
            .runtime
            .terminal
            .push(pacsea::state::pi_scan::PiScanTerminalRecord {
                request: request.clone(),
                correlation_id,
                status,
                finished_at_unix: 2,
            });
    }
    app.pi_scan.set_view(PiScanView::Progress);

    let progress = render_text(&mut app, 120, 24);
    for expected in ["2/4", "1 scanning", "1 waiting", "1 done", "1 failed"] {
        assert!(
            progress.contains(expected),
            "missing {expected}: {progress:?}"
        );
    }

    app.pi_scan.view_scroll.progress = u16::MAX;
    let narrow = render_text(&mut app, 20, 10);
    assert_ne!(narrow.trim(), "");
    assert!(app.pi_scan.view_scroll.progress < u16::MAX);
}

/// Targets, Progress, and Results share hierarchy, short identities, and semantic styles.
#[test]
fn readability_tabs_render_hierarchy_short_identities_and_semantic_styles() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    let exact_target_oid = "0123456789abcdef0123456789abcdef01234567";
    for (name, status) in [
        (
            "selected-package",
            pacsea::state::PiScanTargetStatus::Queued,
        ),
        (
            "completed-package",
            pacsea::state::PiScanTargetStatus::Completed,
        ),
        ("failed-package", pacsea::state::PiScanTargetStatus::Failed),
    ] {
        app.pi_scan.targets.push(pacsea::state::PiScanTarget {
            package_name: name.to_string(),
            package_base: name.trim_end_matches("-package").to_string(),
            commit_oid: Some(exact_target_oid.to_string()),
            newer_version_of: None,
            selected: true,
            status,
        });
    }
    app.pi_scan.set_view(PiScanView::Targets);
    let target_buffer = render_buffer(&mut app, 160, 30);
    let target_text = target_buffer
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect::<String>();
    let th = pacsea::theme::theme();
    assert!(target_text.contains("Packages"), "{target_text:?}");
    assert!(target_text.contains("version: 0123456789ab"));
    assert!(!target_text.contains(exact_target_oid));
    assert_eq!(
        foreground_for_text(&target_buffer, "selected-package"),
        th.sapphire
    );
    assert_eq!(
        foreground_for_text(&target_buffer, "waiting · base"),
        th.yellow
    );
    assert_eq!(foreground_for_text(&target_buffer, "done · base"), th.green);
    assert_eq!(foreground_for_text(&target_buffer, "failed · base"), th.red);

    let request = scan_request();
    app.pi_scan.runtime.active = Some(pacsea::state::pi_scan::PiScanActiveItem {
        correlation_id: 7,
        request: request.clone(),
        started_at_unix: 1,
        cancellation_suppressed: false,
    });
    app.pi_scan.runtime.queue.push_back(request);
    app.pi_scan.set_view(PiScanView::Progress);
    let progress = render_text(&mut app, 160, 30);
    for heading in ["This session", "Now", "Waiting"] {
        assert!(
            progress.contains(heading),
            "missing {heading:?}: {progress:?}"
        );
    }
    assert!(progress.contains("version: aaaaaaaaaaaa"), "{progress:?}");
    assert!(!progress.contains("aaaaaaaaaaaaa"), "{progress:?}");

    let mut current = display_result("current-result", 0);
    current.validated.identity.commit_oid = "abcdefabcdefabcdefabcdefabcdefabcdefabcd".to_string();
    current.observed_head_oid = current.validated.identity.commit_oid.clone();
    let mut stale = display_result("stale-result", 1);
    stale.validated.coverage = Coverage::Incomplete;
    stale.validated.findings[0].severity = Severity::High;
    stale.stale = true;
    app.pi_scan.results.extend([current, stale]);
    app.pi_scan.set_view(PiScanView::Results);
    let result_buffer = render_buffer(&mut app, 160, 30);
    let result_text = result_buffer
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect::<String>();
    assert!(result_text.contains("Scanned packages"), "{result_text:?}");
    assert!(
        result_text.contains("version: abcdefabcdef"),
        "{result_text:?}"
    );
    assert!(result_text.contains("Up to date"), "{result_text:?}");
    assert!(
        result_text.contains("Package changed since scan"),
        "{result_text:?}"
    );
    assert!(result_text.contains("[high]"), "{result_text:?}");
    assert!(result_text.contains("✔ current-result"), "{result_text:?}");
    assert!(result_text.contains("✖ stale-result"), "{result_text:?}");
    assert_eq!(
        foreground_for_text(&result_buffer, "No problems found"),
        th.green
    );
    assert_eq!(
        foreground_for_text(&result_buffer, "1 finding to review"),
        th.red
    );
    assert_eq!(
        foreground_for_text(&result_buffer, "Package changed since scan"),
        th.red
    );
    assert_eq!(foreground_for_text(&result_buffer, "high"), th.red);
}

/// Wrapped wizard labels activate only their own page-local controls at common widths.
#[test]
fn wrapped_wizard_labels_activate_their_own_controls() {
    let mut narrow_pricing_scroll = 0;
    for width in [80, 48] {
        let (readiness_binary, _) = click_wizard_label(
            pacsea::state::PiScanSetupStep::PiReadiness,
            width,
            "Pi executable: pi_",
            0,
        );
        assert!(
            readiness_binary
                .pi_scan
                .wizard
                .as_ref()
                .expect("wizard")
                .pending_action
                .is_none()
        );
        let (readiness_verify, _) = click_wizard_label(
            pacsea::state::PiScanSetupStep::PiReadiness,
            width,
            "[Enter] Verify without",
            1,
        );
        assert!(matches!(
            readiness_verify
                .pi_scan
                .wizard
                .as_ref()
                .expect("wizard")
                .pending_action,
            Some(pacsea::state::pi_scan_setup::PiScanSetupDraftAction::Probe { .. })
        ));

        let (route_primary, _) = click_wizard_label(
            pacsea::state::PiScanSetupStep::Route,
            width,
            "← Primary route:",
            0,
        );
        let route_wizard = route_primary.pi_scan.wizard.as_ref().expect("wizard");
        assert_eq!(route_wizard.candidate.provider, "provider-two");
        assert_eq!(route_wizard.candidate.thinking, "medium");
        let (route_thinking, _) = click_wizard_label(
            pacsea::state::PiScanSetupStep::Route,
            width,
            "← Thinking:",
            1,
        );
        let thinking_wizard = route_thinking.pi_scan.wizard.as_ref().expect("wizard");
        assert_eq!(thinking_wizard.candidate.provider, "provider-one");
        assert_eq!(thinking_wizard.candidate.thinking, "high");

        for (label, expected_index) in [
            ("[Space] I reviewed privacy", 0),
            ("[Space] I separately allow", 1),
            ("[Space] I separately accept", 2),
        ] {
            let (pricing, scroll) = click_wizard_label(
                pacsea::state::PiScanSetupStep::PricingPrivacy,
                width,
                label,
                expected_index,
            );
            if width == 48 {
                narrow_pricing_scroll = narrow_pricing_scroll.max(scroll);
            }
            let confirmations = &pricing
                .pi_scan
                .wizard
                .as_ref()
                .expect("wizard")
                .confirmations;
            assert_eq!(
                [
                    confirmations.disclosure_confirmed,
                    confirmations.foreground_paid_confirmed,
                    confirmations.readiness_warning_confirmed,
                ],
                std::array::from_fn(|index| index == expected_index),
                "clicking {label:?} changed the wrong confirmation"
            );
        }
    }
    assert!(
        narrow_pricing_scroll > 0,
        "narrow Pricing regression did not exercise body scrolling"
    );
}

/// German Results rows localize zero, one, and multiple-finding completion wording.
#[test]
fn german_results_localize_completion_wording_by_finding_count() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_locale(&mut app, "de-DE");
    app.pi_scan.results.extend([
        display_result("keine-funde", 0),
        display_result("ein-fund", 1),
        display_result("mehrere-funde", 2),
    ]);
    app.pi_scan.set_view(PiScanView::Results);

    let rendered = render_text(&mut app, 180, 30);

    for expected in [
        "Keine Probleme gefunden",
        "1 Fund zu prüfen",
        "2 Funde zu prüfen",
    ] {
        assert!(
            rendered.contains(expected),
            "missing localized completion {expected:?}: {rendered:?}"
        );
    }
    assert!(!rendered.contains("finding(s) in analyzed scope"));
}

/// WS2 list pages remain renderable and keep bounded scroll state at 20x10.
#[test]
fn readability_tabs_render_at_twenty_by_ten() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.targets.push(pacsea::state::PiScanTarget {
        package_name: "narrow-target".to_string(),
        package_base: "narrow".to_string(),
        commit_oid: Some("a".repeat(40)),
        newer_version_of: None,
        selected: true,
        status: pacsea::state::PiScanTargetStatus::Paused,
    });
    app.pi_scan.runtime.queue.push_back(scan_request());
    app.pi_scan.results.push(display_result("narrow-result", 1));
    app.pi_scan.view_scroll.progress = u16::MAX;

    for view in [
        PiScanView::Targets,
        PiScanView::Progress,
        PiScanView::Results,
    ] {
        app.pi_scan.set_view(view);
        let buffer = render_buffer(&mut app, 20, 10);
        assert_eq!(buffer.area.width, 20);
        assert_eq!(buffer.area.height, 10);
        assert!(buffer.content.iter().any(|cell| cell.symbol() != " "));
        match view {
            PiScanView::Targets => {
                let rect = app.pi_scan.target_row_rects[0];
                assert_eq!(buffer[(rect.x, rect.y)].symbol(), "[");
            }
            PiScanView::Results => {
                let rect = app.pi_scan.result_row_rects[0];
                let row = (rect.x..rect.x.saturating_add(rect.width))
                    .map(|x| buffer[(x, rect.y)].symbol())
                    .collect::<String>();
                assert!(row.contains("narrow-result"), "{row:?}");
            }
            _ => {}
        }
    }
    assert!(app.pi_scan.view_scroll.progress < u16::MAX);
}

/// Target and result hit rectangles stay on exact one-row visual seams.
#[test]
fn target_and_result_hit_rectangles_match_visual_rows() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan
        .targets
        .extend((0..3).map(|index| pacsea::state::PiScanTarget {
            package_name: format!("target-{index}"),
            package_base: format!("base-{index}"),
            commit_oid: Some(format!("{index:040}")),
            newer_version_of: None,
            selected: index != 1,
            status: pacsea::state::PiScanTargetStatus::Queued,
        }));
    app.pi_scan.set_view(PiScanView::Targets);
    let target_buffer = render_buffer(&mut app, 100, 24);
    let target_rects = app.pi_scan.target_row_rects.clone();
    assert_eq!(target_rects.len(), 3);
    for (index, rect) in target_rects.iter().copied().enumerate() {
        assert_eq!(rect.index, index);
        assert_eq!(rect.height, 1);
        assert_eq!(target_buffer[(rect.x, rect.y)].symbol(), "[");
        assert_eq!(app.pi_scan.target_hit_test(rect.x, rect.y), Some(index));
        assert_eq!(
            app.pi_scan
                .target_hit_test(rect.x + rect.width.saturating_sub(1), rect.y),
            Some(index)
        );
        assert_eq!(
            app.pi_scan.target_hit_test(rect.x + rect.width, rect.y),
            None
        );
        if index > 0 {
            assert_eq!(rect.y, target_rects[index - 1].y + 1);
        }
    }

    app.pi_scan.results.extend([
        display_result("first-result", 0),
        display_result("second-result", 1),
        display_result("third-result", 0),
    ]);
    app.pi_scan.set_view(PiScanView::Results);
    let result_buffer = render_buffer(&mut app, 100, 24);
    let result_rects = app.pi_scan.result_row_rects.clone();
    assert_eq!(result_rects.len(), 3);
    for (index, rect) in result_rects.iter().copied().enumerate() {
        assert_eq!(rect.index, index);
        assert_eq!(rect.height, 1);
        let row_text = (rect.x..rect.x.saturating_add(rect.width))
            .map(|x| result_buffer[(x, rect.y)].symbol())
            .collect::<String>();
        assert!(row_text.contains(&format!("{}-result", ["first", "second", "third"][index])));
        assert_eq!(app.pi_scan.result_hit_test(rect.x, rect.y), Some(index));
        assert_eq!(
            app.pi_scan
                .result_hit_test(rect.x + rect.width.saturating_sub(1), rect.y),
            Some(index)
        );
        assert_eq!(
            app.pi_scan.result_hit_test(rect.x + rect.width, rect.y),
            None
        );
        if index > 0 {
            assert_eq!(rect.y, result_rects[index - 1].y + 1);
        }
    }
}

/// Verify approved no-findings wording and narrow terminal rendering remain deterministic.
#[test]
fn exact_completion_wording_and_narrow_rendering() {
    let validated = MergedScanResult {
        identity: ExpectedIdentity {
            scan_id: "scan-2".to_string(),
            package_base: "demo".to_string(),
            commit_oid: "abcdefabcdefabcdefabcdefabcdefabcdefabcd".to_string(),
        },
        coverage: Coverage::Complete,
        limitations: Vec::new(),
        findings: Vec::new(),
    };
    assert_eq!(
        validated.completion_wording(),
        "Complete — no findings in analyzed scope"
    );

    for (width, height) in [(36, 10), (20, 6)] {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = AppState {
            app_mode: AppMode::PiScan,
            ..AppState::default()
        };
        app.pi_scan.availability = PiScanAvailability::MissingBinary;
        app.pi_scan.results.push(PiScanDisplayResult {
            observed_head_oid: validated.identity.commit_oid.clone(),
            validated: validated.clone(),
            stale: false,
            mutable_sources: Vec::new(),
        });
        terminal
            .draw(|frame| pacsea::ui::ui(frame, &mut app))
            .expect("narrow Pi Scan render");
        assert_eq!(terminal.backend().buffer().area.width, width);
        assert_eq!(terminal.backend().buffer().area.height, height);
    }
}

/// Tab status placement is measured in display cells, not UTF-8 bytes.
#[test]
fn tab_status_fits_multibyte_display_width() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.translations
        .insert("app.pi_scan.status.disabled".to_string(), "界".to_string());
    render_buffer(&mut app, 140, 20);
    let last = app.pi_scan.tab_rects[4].expect("last tab");
    // Trailing tab gap, one separating space, then the "○ 界" pill (4 display cells).
    let width = last.0 + last.2 + 1 + 1 + 4;
    let buffer = render_buffer(&mut app, width, 20);
    let tabs = (0..width)
        .map(|x| buffer[(x, 1)].symbol())
        .collect::<String>();
    assert!(tabs.contains("界"), "{tabs:?}");
}

/// Unseen Results counts survive full, short, and digit-only tab layouts.
#[test]
fn results_badge_survives_all_tab_widths() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Overview);
    app.pi_scan.unseen_result_count = 3;
    for (width, expected) in [(140, "3 Results (3)"), (55, "3 Res (3)"), (20, "3•")] {
        let buffer = render_buffer(&mut app, width, 20);
        let tabs = (0..width)
            .map(|x| buffer[(x, 1)].symbol())
            .collect::<String>();
        assert!(tabs.contains(expected), "missing {expected:?}: {tabs:?}");
        assert!(app.pi_scan.tab_rects[2].is_some());
    }
}

/// Localized short tab names remain legible rather than using truncated full labels.
#[test]
fn german_short_tabs_use_localized_names() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_locale(&mut app, "de-DE");
    app.pi_scan.set_view(PiScanView::Overview);
    let buffer = render_buffer(&mut app, 48, 20);
    let tabs = (0..48).map(|x| buffer[(x, 1)].symbol()).collect::<String>();
    assert!(tabs.contains("4 Stat"), "{tabs:?}");
    assert!(tabs.contains("5 Einst"), "{tabs:?}");
    assert!(!tabs.contains("Einstellungen"), "{tabs:?}");
}

/// Mandatory German footer keys fit without clipping even at 20 columns.
#[test]
fn german_mandatory_footer_fits_20_columns() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_locale(&mut app, "de-DE");
    app.pi_scan.set_view(PiScanView::Overview);
    let buffer = render_buffer(&mut app, 20, 12);
    let footer = (0..20)
        .map(|x| buffer[(x, 11)].symbol())
        .collect::<String>();
    assert!(footer.contains("Esc · ?"), "{footer:?}");
}

/// Empty Targets and non-AUR entry guidance use the configured Search chord.
#[test]
fn search_entry_guidance_tracks_configured_chord() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.keymap.search_normal_pi_scan = vec![pacsea::theme::KeyChord {
        code: KeyCode::Char('p'),
        mods: KeyModifiers::CONTROL,
    }];
    app.pi_scan.set_view(PiScanView::Targets);
    let empty = render_text(&mut app, 120, 24);
    assert!(empty.contains("press Ctrl+P"), "{empty:?}");
    assert!(!empty.contains("Shift+A"));
    app.app_mode = AppMode::Package;
    pacsea::events::pi_scan::open_from_search(&mut app);
    let notice = app
        .pi_scan
        .notices
        .foreground_text()
        .expect("non-AUR notice");
    assert!(notice.contains("Ctrl+P"), "{notice:?}");
}

/// The narrow tab strip retains all five digit targets and the full active label on its second row.
#[test]
fn compact_tabs_keep_all_page_shortcuts_visible() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    for view in PiScanView::all() {
        app.pi_scan.set_view(view);
        let buffer = render_buffer(&mut app, 20, 12);
        let top = (0..20).map(|x| buffer[(x, 1)].symbol()).collect::<String>();
        for digit in '1'..='5' {
            assert!(top.contains(digit), "missing {digit} on {view:?}: {top:?}");
        }
        for rect in app.pi_scan.tab_rects {
            assert!(rect.is_some(), "tab clipped on {view:?}");
        }
        let active_label = pacsea::i18n::t(
            &app,
            &format!(
                "app.pi_scan.tabs.{}",
                PiScanView::tabs()[view.tab_position()].tab_key()
            ),
        );
        assert!(render_text(&mut app, 20, 12).contains(&active_label));
    }
}

/// Setup consent rows remain one visual line per hit target at narrow widths.
#[test]
fn narrow_setup_mouse_rows_match_rendered_lines() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Setup);
    app.pi_scan.setup_facts_verified = true;
    let buffer = render_buffer(&mut app, 24, 20);
    let row = app.pi_scan.setup_row_rects[3].expect("disclosure row");
    let text = (0..24)
        .map(|x| buffer[(x, row.1)].symbol())
        .collect::<String>();
    assert!(
        text.contains("I understand"),
        "row hit box points at wrong text: {text:?}"
    );
    assert!(pacsea::events::pi_scan::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row.0,
            row: row.1,
            modifiers: KeyModifiers::NONE,
        },
        &mut app
    ));
    assert_eq!(app.pi_scan.selected_setup, 3);
    assert!(pacsea::events::pi_scan::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row.0,
            row: row.1,
            modifiers: KeyModifiers::NONE,
        },
        &mut app
    ));
    assert!(app.pi_scan.disclosure_confirmed);
    app.pi_scan.selected_setup = 0;
    app.pi_scan.view_scroll.setup = 0;
    render_buffer(&mut app, 20, 12);
    for _ in 0..8 {
        assert!(pacsea::events::pi_scan::handle_key(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            &mut app
        ));
    }
    let narrow = render_buffer(&mut app, 20, 12);
    let row = app.pi_scan.setup_row_rects[8].expect("focused row remains visible");
    assert_eq!(narrow[(row.0, row.1)].symbol(), "▶");
}

/// Footer key segments reflect current scan state and do not split at narrow widths.
#[test]
fn footer_hints_are_stateful_and_drop_whole_segments() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Overview);
    let idle = render_text(&mut app, 120, 24);
    assert!(!idle.contains("p Pause"));
    assert!(!idle.contains("x x Cancel scan"));
    app.pi_scan.runtime.active = Some(pacsea::state::pi_scan::PiScanActiveItem {
        correlation_id: 7,
        request: budget_blocked_request(),
        started_at_unix: 1,
        cancellation_suppressed: false,
    });
    let running = render_text(&mut app, 120, 24);
    assert!(running.contains("p Pause"));
    assert!(running.contains("x x Cancel scan"));
    app.pi_scan
        .runtime
        .pause_reasons
        .insert(pacsea::state::pi_scan::PiScanPauseReason::User);
    let paused = render_text(&mut app, 120, 24);
    assert!(paused.contains("p Resume"));
    assert!(!paused.contains("u Resume"));
    assert!(!paused.contains("p Pause"));
    let narrow = render_text(&mut app, 20, 12);
    assert!(narrow.contains("Esc · ?"), "{narrow:?}");
    assert!(!narrow.contains("x x"));
}

/// Targets hints only advertise actions when a target row exists.
#[test]
fn empty_targets_footer_omits_inert_select_and_queue_hints() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Targets);
    let footer = |app: &mut AppState| {
        let buffer = render_buffer(app, 120, 24);
        (0..120)
            .map(|x| buffer[(x, 23)].symbol())
            .collect::<String>()
    };
    let empty = footer(&mut app);
    assert!(!empty.contains("Space Tick/untick"), "{empty:?}");
    assert!(!empty.contains("Enter Start scan"), "{empty:?}");
    app.pi_scan.targets.push(pacsea::state::PiScanTarget {
        package_name: "demo".to_string(),
        package_base: "demo".to_string(),
        commit_oid: None,
        newer_version_of: None,
        selected: true,
        status: pacsea::state::PiScanTargetStatus::Unbaselined,
    });
    let populated = footer(&mut app);
    assert!(populated.contains("Space Tick/untick"), "{populated:?}");
    assert!(populated.contains("Enter Start scan"), "{populated:?}");
}

/// Retry is offered when any selected target failed, without re-queueing successes.
#[test]
fn retry_hint_and_key_match_selected_dispatch_targets() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Progress);
    for (name, status, selected) in [
        ("failed", pacsea::state::PiScanTargetStatus::Failed, false),
        (
            "succeeded",
            pacsea::state::PiScanTargetStatus::Completed,
            true,
        ),
    ] {
        app.pi_scan.targets.push(pacsea::state::PiScanTarget {
            package_name: name.to_string(),
            package_base: name.to_string(),
            commit_oid: None,
            newer_version_of: None,
            selected,
            status,
        });
    }
    assert!(!render_text(&mut app, 120, 24).contains("r Retry"));
    assert!(!pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut app
    ));
    assert!(app.pi_scan.pending_action.is_none());
    app.pi_scan.targets[0].selected = true;
    app.pi_scan.targets[1].selected = false;
    assert!(render_text(&mut app, 120, 24).contains("r Retry failed"));
    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut app
    ));
    assert_eq!(app.pi_scan.pending_action, Some(PiScanUiAction::Retry));
    app.pi_scan.targets[1].selected = true;
    app.pi_scan.pending_action = None;
    assert!(render_text(&mut app, 120, 24).contains("r Retry failed"));
    assert!(pacsea::events::pi_scan::handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut app,
    ));
    assert_eq!(app.pi_scan.pending_action, Some(PiScanUiAction::Retry));
    load_locale(&mut app, "de-DE");
    assert!(render_text(&mut app, 160, 24).contains("r Fehlgeschlagene erneut"));
}

/// Wizard text fields advertise editing rather than stealing command letters.
#[test]
fn wizard_footer_tracks_focus_and_keeps_escape_and_help() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.begin_setup_wizard(true);
    let wizard = app.pi_scan.wizard.as_mut().expect("wizard");
    wizard.step = pacsea::state::PiScanSetupStep::PiReadiness;
    wizard.focus = 0;
    let text_buffer = render_buffer(&mut app, 120, 24);
    let text_focus = (0..120)
        .map(|x| text_buffer[(x, 23)].symbol())
        .collect::<String>();
    assert!(
        text_focus.contains("Tab Next field · Enter Confirm"),
        "{text_focus:?}"
    );
    assert!(text_focus.contains("Esc Cancel"));
    assert!(!text_focus.contains("? Help"));
    assert!(!text_focus.contains("n Next"));
    assert!(
        text_focus.contains("Shift+Tab Previous field"),
        "{text_focus:?}"
    );
    let narrow = render_text(&mut app, 20, 12);
    assert!(narrow.contains("Esc Cancel"), "{narrow:?}");
    assert!(!narrow.contains('?'), "{narrow:?}");
    app.pi_scan.wizard.as_mut().expect("wizard").focus = 1;
    let control_buffer = render_buffer(&mut app, 120, 24);
    let control_focus = (0..120)
        .map(|x| control_buffer[(x, 23)].symbol())
        .collect::<String>();
    assert!(control_focus.contains("n Next"));
    assert!(control_focus.contains("b Back"));
    assert!(
        control_focus.contains("Enter Check setup"),
        "{control_focus:?}"
    );
    assert!(control_focus.contains("? Help"));
}

/// Budget dialog footer advertises only dialog-owned keys, not workspace actions.
#[test]
fn budget_dialog_footer_uses_only_modal_actions() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Overview);
    app.pi_scan
        .runtime
        .queue
        .push_back(budget_blocked_request());
    app.pi_scan.runtime.budget_limits.tokens_per_24h = 500;
    assert!(app.pi_scan.open_budget_dialog_at(1));
    let buffer = render_buffer(&mut app, 120, 24);
    let footer = (0..120)
        .map(|x| buffer[(x, 23)].symbol())
        .collect::<String>();
    for expected in ["←→ Choose", "Enter Apply", "Esc Cancel", "? Help"] {
        assert!(
            footer.contains(expected),
            "missing {expected:?}: {footer:?}"
        );
    }
    for unexpected in ["Shift+B Background scans", "b Budget", "1–6/Tab", "p Pause"] {
        assert!(
            !footer.contains(unexpected),
            "inert {unexpected:?}: {footer:?}"
        );
    }
}

/// Budget captures all mouse input, while its pinned controls survive 40x12.
#[test]
fn budget_dialog_captures_mouse_and_keeps_choices_visible_at_40x12() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Overview);
    app.pi_scan
        .runtime
        .queue
        .push_back(budget_blocked_request());
    app.pi_scan.runtime.budget_limits.tokens_per_24h = 500;
    assert!(app.pi_scan.open_budget_dialog_at(1));
    let rendered = render_text(&mut app, 40, 12);
    for expected in [
        "Double affected",
        "Set affected limits",
        "Enter Apply · Esc Cancel",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?}: {rendered:?}"
        );
    }
    let view = app.pi_scan.view;
    let tab = app.pi_scan.tab_rects[2].expect("results tab");
    let click = |column, row| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    assert!(pacsea::events::pi_scan::handle_mouse(
        click(tab.0, tab.1),
        &mut app
    ));
    assert_eq!(app.pi_scan.view, view);
    assert!(pacsea::events::pi_scan::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: tab.0,
            row: tab.1,
            modifiers: KeyModifiers::NONE
        },
        &mut app
    ));
    assert!(app.pi_scan.budget_body_overflows);
    assert!(app.pi_scan.budget_body_scroll > 0);
    let rect = app.pi_scan.budget_dialog_rect.expect("budget rect");
    let second = rect.1 + rect.3 - 4;
    assert!(pacsea::events::pi_scan::handle_mouse(
        click(rect.0 + 2, second),
        &mut app
    ));
    assert_eq!(
        app.pi_scan
            .budget_dialog
            .as_ref()
            .expect("dialog")
            .selection,
        pacsea::state::pi_scan::PiScanBudgetAdjustment::Unlimited
    );
    assert!(pacsea::events::pi_scan::handle_mouse(
        click(rect.0 + 2, second),
        &mut app
    ));
    assert_eq!(
        app.pi_scan.pending_action,
        Some(PiScanUiAction::AdjustBudgets(
            pacsea::state::pi_scan::PiScanBudgetAdjustment::Unlimited
        ))
    );
}

/// Wrapped Details headers retain their own click regions even after a preceding wrapped header.
#[test]
fn narrow_wrapped_report_header_clicks_correct_package() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan
        .results
        .push(display_result("long-first-package", 0));
    app.pi_scan
        .results
        .push(display_result("second-package", 1));
    app.pi_scan.set_view(PiScanView::Details);
    render_buffer(&mut app, 20, 24);
    let header = app
        .pi_scan
        .details_header_rects
        .iter()
        .find(|rect| rect.index == 1)
        .expect("second header");
    let (x, y) = (header.x, header.y);
    assert!(pacsea::events::pi_scan::handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
        &mut app
    ));
    assert_eq!(app.pi_scan.selected_result, 1);
    assert!(app.pi_scan.is_result_expanded(1));
    assert!(!app.pi_scan.is_result_expanded(0));
}

/// Clicking targets and Details headers repeats the keyboard toggle transitions.
#[test]
fn mouse_target_and_report_header_toggles() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    for name in ["alpha", "beta"] {
        app.pi_scan.targets.push(pacsea::state::PiScanTarget {
            package_name: name.to_string(),
            package_base: name.to_string(),
            commit_oid: None,
            newer_version_of: None,
            selected: false,
            status: pacsea::state::PiScanTargetStatus::Unbaselined,
        });
    }
    app.pi_scan.set_view(PiScanView::Targets);
    render_buffer(&mut app, 90, 25);
    let row = app
        .pi_scan
        .target_row_rects
        .iter()
        .find(|r| r.index == 1)
        .expect("row");
    let (x, y) = (row.x, row.y);
    let click = |column, row| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    assert!(pacsea::events::pi_scan::handle_mouse(
        click(x + 6, y),
        &mut app
    ));
    assert_eq!(app.pi_scan.selected_target, 1);
    assert!(!app.pi_scan.targets[1].selected);
    assert!(pacsea::events::pi_scan::handle_mouse(
        click(x + 6, y),
        &mut app
    ));
    assert!(app.pi_scan.targets[1].selected);
    assert!(pacsea::events::pi_scan::handle_mouse(click(x, y), &mut app));
    assert!(!app.pi_scan.targets[1].selected);
    app.pi_scan.results.push(display_result("alpha", 0));
    app.pi_scan.set_view(PiScanView::Details);
    render_buffer(&mut app, 90, 25);
    let header = app.pi_scan.details_header_rects.first().expect("header");
    let (x, y) = (header.x, header.y);
    assert!(pacsea::events::pi_scan::handle_mouse(click(x, y), &mut app));
    assert!(app.pi_scan.is_result_expanded(0));
    assert!(pacsea::events::pi_scan::handle_mouse(click(x, y), &mut app));
    assert!(!app.pi_scan.is_result_expanded(0));
}

/// A pending newer AUR commit is visible in Targets, old Results/Details, and package mode.
#[test]
fn newer_aur_version_is_visible_across_workspace_and_top_bar() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.settings.enabled = true;
    app.pi_scan.results.push(display_result("demo", 0));
    app.pi_scan.targets.push(pacsea::state::PiScanTarget {
        package_name: "demo".to_string(),
        package_base: "demo".to_string(),
        commit_oid: Some("b".repeat(40)),
        newer_version_of: Some("a".repeat(40)),
        selected: false,
        status: pacsea::state::PiScanTargetStatus::Queued,
    });
    app.pi_scan.set_view(PiScanView::Targets);
    assert!(render_text(&mut app, 120, 24).contains("new version · rescan waiting"));
    app.pi_scan.set_view(PiScanView::Results);
    assert!(render_text(&mut app, 120, 24).contains("Newer version available"));
    app.pi_scan.set_view(PiScanView::Details);
    assert!(app.pi_scan.toggle_result_expansion(0));
    assert!(render_text(&mut app, 120, 30).contains("Newer version available"));
    app.app_mode = AppMode::Package;
    assert!(render_text(&mut app, 120, 24).contains("Pi: 1 rescans pending"));
}

/// Completed history does not mark old failed targets or the newest result as newer.
#[test]
fn result_freshness_uses_later_targets_not_prior_or_completed_badges() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.settings.enabled = true;
    for (index, oid) in ['a', 'b', 'c'].into_iter().enumerate() {
        let mut result = display_result("demo", 0);
        result.validated.identity.scan_id = format!("scan-{index}");
        result.validated.identity.commit_oid = oid.to_string().repeat(40);
        result.observed_head_oid = oid.to_string().repeat(40);
        app.pi_scan.results.push(result);
        app.pi_scan.targets.push(pacsea::state::PiScanTarget {
            package_name: "demo".into(),
            package_base: "demo".into(),
            commit_oid: Some(oid.to_string().repeat(40)),
            newer_version_of: None,
            selected: false,
            status: pacsea::state::PiScanTargetStatus::Completed,
        });
    }
    app.pi_scan.set_view(PiScanView::Results);
    let rendered = render_text(&mut app, 120, 28);
    assert_eq!(rendered.matches("Newer version available").count(), 2);
    assert_eq!(rendered.matches("Up to date").count(), 1);
    assert!(
        app.pi_scan
            .targets
            .iter()
            .all(|target| target.newer_version_of.is_none())
    );
    app.pi_scan.targets[0].status = pacsea::state::PiScanTargetStatus::Failed;
    app.pi_scan.results.remove(0);
    app.pi_scan.results.remove(1);
    app.pi_scan.targets.remove(2);
    let rendered = render_text(&mut app, 120, 28);
    assert!(!rendered.contains("Newer version available"));
    assert!(rendered.contains("Up to date"));
    assert!(
        app.pi_scan
            .targets
            .iter()
            .all(|target| target.newer_version_of.is_none())
    );
}

/// A retained result shows the newer-commit cue even when its historical target was pruned.
#[test]
fn stored_result_without_target_displays_newer_available() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.results.push(display_result("demo", 0));
    app.pi_scan.targets.push(pacsea::state::PiScanTarget {
        package_name: "demo".into(),
        package_base: "demo".into(),
        commit_oid: Some("b".repeat(40)),
        newer_version_of: Some("a".repeat(40)),
        selected: false,
        status: pacsea::state::PiScanTargetStatus::Queued,
    });
    app.pi_scan.set_view(PiScanView::Results);
    assert!(render_text(&mut app, 120, 24).contains("Newer version available"));
    app.pi_scan.targets[0].status = pacsea::state::PiScanTargetStatus::Completed;
    app.pi_scan.targets[0].newer_version_of = None;
    let mut newer_result = display_result("demo", 0);
    newer_result.validated.identity.scan_id = "scan-newer".to_string();
    newer_result.validated.identity.commit_oid = "b".repeat(40);
    newer_result.observed_head_oid = "b".repeat(40);
    app.pi_scan.results.push(newer_result);
    let rendered = render_text(&mut app, 120, 24);
    assert_eq!(rendered.matches("Newer version available").count(), 1);
    assert_eq!(rendered.matches("Up to date").count(), 1);
}

/// The report drill-in shows a breadcrumb back to Results and a matching Esc hint.
#[test]
fn report_breadcrumb_and_escape_hint_name_the_parent_page() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.results.push(display_result("crumb-demo", 0));
    app.pi_scan.set_view(PiScanView::Details);
    let rendered = render_text(&mut app, 120, 24);
    assert!(
        rendered.contains("Results › Report: crumb-demo"),
        "{rendered:?}"
    );
    assert!(rendered.contains("Esc Back to results"), "{rendered:?}");
    assert!(rendered.contains("▸3 Results"), "{rendered:?}");

    app.pi_scan.set_view(PiScanView::Results);
    let results = render_text(&mut app, 120, 24);
    assert!(results.contains("Esc Close Pi Scan"), "{results:?}");
}

/// The tab-bar status pill reports running and paused work from every page.
#[test]
fn tab_status_pill_reports_running_waiting_and_paused_work() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Results);
    assert!(render_text(&mut app, 120, 24).contains("○ Not set up"));

    app.pi_scan.runtime.queue.push_back(scan_request());
    assert!(render_text(&mut app, 120, 24).contains("… 1 waiting"));

    app.pi_scan.runtime.active = Some(pacsea::state::pi_scan::PiScanActiveItem {
        correlation_id: 3,
        request: scan_request(),
        started_at_unix: 1,
        cancellation_suppressed: false,
    });
    let running = render_text(&mut app, 120, 24);
    assert!(
        running.contains("⟳ Scanning demo · 1 waiting"),
        "{running:?}"
    );

    app.pi_scan
        .runtime
        .pause_reasons
        .insert(pacsea::state::pi_scan::PiScanPauseReason::User);
    let paused = render_text(&mut app, 120, 24);
    assert!(paused.contains("⏸ Paused"), "{paused:?}");
}

/// Empty pages tell the user which page or action fills them.
#[test]
fn footer_tips_point_empty_pages_to_the_next_step() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Results);
    let empty = render_text(&mut app, 140, 24);
    assert!(
        empty.contains("No results yet. Pick packages on the Scan page (1)"),
        "{empty:?}"
    );
    app.pi_scan.results.push(display_result("tip-demo", 0));
    let populated = render_text(&mut app, 140, 24);
    assert!(
        populated.contains("Highlight a package and press Enter to read its report."),
        "{populated:?}"
    );
    app.pi_scan.notices.foreground = None;
    app.pi_scan.set_foreground_notice(
        "app.pi_scan.notices.select_target",
        pacsea::state::pi_scan_ui::PiScanNoticeSeverity::Warning,
    );
    let noticed = render_text(&mut app, 140, 24);
    assert!(
        noticed.contains("Tick at least one package first"),
        "{noticed:?}"
    );
    assert!(!noticed.contains("Highlight a package and press Enter"));
}

/// Clean but incomplete scans use a distinct symbol rather than the success check mark.
#[test]
fn incomplete_clean_result_is_not_shown_as_plain_success() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    let mut partial = display_result("partial-demo", 0);
    partial.validated.coverage = Coverage::Incomplete;
    app.pi_scan.results.push(partial);
    app.pi_scan.set_view(PiScanView::Results);
    let buffer = render_buffer(&mut app, 140, 24);
    let text = buffer
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect::<String>();
    assert!(text.contains("◐ partial-demo"), "{text:?}");
    assert!(!text.contains("✔ partial-demo"), "{text:?}");
    assert_eq!(
        foreground_for_text(&buffer, "some files could not be checked"),
        pacsea::theme::theme().yellow
    );
}

/// The status pill survives common 80-column terminals by shortening tabs or its suffix.
#[test]
fn tab_status_pill_stays_visible_at_eighty_columns() {
    let mut app = AppState {
        app_mode: AppMode::PiScan,
        ..AppState::default()
    };
    load_english(&mut app);
    app.pi_scan.set_view(PiScanView::Progress);
    let mut request = scan_request();
    request.key.package_base = PackageBase::new("google-chrome-dev").expect("package base");
    app.pi_scan.runtime.active = Some(pacsea::state::pi_scan::PiScanActiveItem {
        correlation_id: 3,
        request,
        started_at_unix: 1,
        cancellation_suppressed: false,
    });
    app.pi_scan.runtime.queue.push_back(scan_request());
    app.pi_scan.runtime.queue.push_back(scan_request());
    for width in [80, 64] {
        let buffer = render_buffer(&mut app, width, 24);
        let tabs = (0..width)
            .map(|x| buffer[(x, 1)].symbol())
            .collect::<String>();
        assert!(
            tabs.contains("⟳ Scanning google-chrome-dev"),
            "{width}: {tabs:?}"
        );
    }
}
