//! Unit tests for `render_header_chips` function.

use super::render_header_chips;
use crate::state::AppState;
use crate::state::modal::{PreflightHeaderChips, RiskLevel};

/// What: Load the shipped English translations for header assertions.
///
/// Inputs:
/// - None.
///
/// Output:
/// - An application state with English translations.
///
/// Details:
/// - Uses the same locale files shipped with the application.
fn english_app() -> AppState {
    let mut app = AppState::default();
    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    app.translations = crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
    app
}

/// What: Test `render_header_chips` with minimal data.
///
/// Inputs:
/// - `app`: Default `AppState`
/// - `chips`: Minimal `PreflightHeaderChips` with zero values
///
/// Output:
/// - Returns a Line containing styled spans
///
/// Details:
/// - Verifies that header chips render without panicking with minimal data.
#[test]
fn test_render_header_chips_minimal() {
    let app = AppState::default();
    let chips = PreflightHeaderChips {
        package_count: 0,
        aur_count: 0,
        download_bytes: 0,
        install_delta_bytes: 0,
        risk_level: RiskLevel::Low,
        risk_score: 0,
    };
    let line = render_header_chips(&app, &chips, crate::state::PreflightAction::Install);
    assert_ne!(line.spans, [] as [ratatui::prelude::Span<'_>; 0]);
}

/// What: Test `render_header_chips` with AUR packages.
///
/// Inputs:
/// - `app`: Default `AppState`
/// - `chips`: `PreflightHeaderChips` with AUR count > 0
///
/// Output:
/// - Returns a Line containing AUR package count in chips
///
/// Details:
/// - Verifies that AUR count is included in the package count chip when > 0.
#[test]
fn test_render_header_chips_with_aur() {
    let app = english_app();
    let chips = PreflightHeaderChips {
        package_count: 5,
        aur_count: 2,
        download_bytes: 1_048_576,
        install_delta_bytes: 512_000,
        risk_level: RiskLevel::Medium,
        risk_score: 5,
    };
    let line = render_header_chips(&app, &chips, crate::state::PreflightAction::Install);
    assert_ne!(line.spans, [] as [ratatui::prelude::Span<'_>; 0]);
    // Verify AUR count is mentioned in the output
    let line_text: String = line
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect::<String>();
    // The AUR count should be included in the package count chip
    assert!(line_text.contains("[5 (2 AUR)]"));
}

/// What: Test `render_header_chips` with positive install delta.
///
/// Inputs:
/// - `app`: Default `AppState`
/// - `chips`: `PreflightHeaderChips` with positive `install_delta_bytes`
///
/// Output:
/// - Returns a Line with green delta color
///
/// Details:
/// - Verifies that positive install delta uses green color.
#[test]
fn test_render_header_chips_positive_delta() {
    let app = english_app();
    let chips = PreflightHeaderChips {
        package_count: 1,
        aur_count: 0,
        download_bytes: 0,
        install_delta_bytes: 1_048_576, // Positive
        risk_level: RiskLevel::Low,
        risk_score: 1,
    };
    let line = render_header_chips(&app, &chips, crate::state::PreflightAction::Install);
    assert_ne!(line.spans, [] as [ratatui::prelude::Span<'_>; 0]);
    assert!(
        line.spans
            .iter()
            .any(|s| s.content == "[Size: +1.0 MiB]" && s.style.fg == Some(super::theme().green))
    );
}

/// What: Test `render_header_chips` with negative install delta.
///
/// Inputs:
/// - `app`: Default `AppState`
/// - `chips`: `PreflightHeaderChips` with negative `install_delta_bytes`
///
/// Output:
/// - Returns a Line with red delta color
///
/// Details:
/// - Verifies that negative install delta uses red color.
#[test]
fn test_render_header_chips_negative_delta() {
    let app = english_app();
    let chips = PreflightHeaderChips {
        package_count: 1,
        aur_count: 0,
        download_bytes: 0,
        install_delta_bytes: -1_048_576, // Negative
        risk_level: RiskLevel::Low,
        risk_score: 1,
    };
    let line = render_header_chips(&app, &chips, crate::state::PreflightAction::Install);
    assert_ne!(line.spans, [] as [ratatui::prelude::Span<'_>; 0]);
    assert!(
        line.spans
            .iter()
            .any(|s| s.content == "[Size: -1.0 MiB]" && s.style.fg == Some(super::theme().red))
    );
}

/// What: Test `render_header_chips` with zero install delta.
///
/// Inputs:
/// - `app`: Default `AppState`
/// - `chips`: `PreflightHeaderChips` with zero `install_delta_bytes`
///
/// Output:
/// - Returns a Line with neutral delta color
///
/// Details:
/// - Verifies that zero install delta uses neutral color.
#[test]
fn test_render_header_chips_zero_delta() {
    let app = english_app();
    let chips = PreflightHeaderChips {
        package_count: 1,
        aur_count: 0,
        download_bytes: 0,
        install_delta_bytes: 0, // Zero
        risk_level: RiskLevel::Low,
        risk_score: 1,
    };
    let line = render_header_chips(&app, &chips, crate::state::PreflightAction::Install);
    assert_ne!(line.spans, [] as [ratatui::prelude::Span<'_>; 0]);
    assert!(
        line.spans
            .iter()
            .any(|s| s.content == "[Size: 0 B]" && s.style.fg == Some(super::theme().overlay1))
    );
}

/// What: Test `render_header_chips` with different risk levels.
///
/// Inputs:
/// - `app`: Default `AppState`
/// - `chips`: `PreflightHeaderChips` with Low, Medium, and High risk levels
///
/// Output:
/// - Returns Lines with appropriate risk colors
///
/// Details:
/// - Verifies that different risk levels render with correct color coding.
#[test]
fn test_render_header_chips_risk_levels() {
    let app = english_app();

    // Test Low risk
    let chips_low = PreflightHeaderChips {
        package_count: 1,
        aur_count: 0,
        download_bytes: 0,
        install_delta_bytes: 0,
        risk_level: RiskLevel::Low,
        risk_score: 1,
    };
    let line_low = render_header_chips(&app, &chips_low, crate::state::PreflightAction::Install);
    assert_ne!(line_low.spans, [] as [ratatui::prelude::Span<'_>; 0]);
    assert!(
        line_low
            .spans
            .iter()
            .any(|s| s.content == "[Risk: Low (1)]" && s.style.fg == Some(super::theme().green))
    );

    // Test Medium risk
    let chips_medium = PreflightHeaderChips {
        package_count: 1,
        aur_count: 0,
        download_bytes: 0,
        install_delta_bytes: 0,
        risk_level: RiskLevel::Medium,
        risk_score: 5,
    };
    let line_medium =
        render_header_chips(&app, &chips_medium, crate::state::PreflightAction::Install);
    assert_ne!(line_medium.spans, [] as [ratatui::prelude::Span<'_>; 0]);
    assert!(line_medium.spans.iter().any(|s| s.content == "[Risk: Medium (5)]" && s.style.fg == Some(super::theme().yellow)));

    // Test High risk
    let chips_high = PreflightHeaderChips {
        package_count: 1,
        aur_count: 0,
        download_bytes: 0,
        install_delta_bytes: 0,
        risk_level: RiskLevel::High,
        risk_score: 10,
    };
    let line_high = render_header_chips(&app, &chips_high, crate::state::PreflightAction::Install);
    assert_ne!(line_high.spans, [] as [ratatui::prelude::Span<'_>; 0]);
    assert!(
        line_high
            .spans
            .iter()
            .any(|s| s.content == "[Risk: High (10)]" && s.style.fg == Some(super::theme().red))
    );
}

/// What: A removal shows no download chip; an install does.
///
/// Inputs:
/// - Chips with 2 MiB of download bytes, rendered for Remove and for Install.
///
/// Output:
/// - "DL" appears only for the install.
///
/// Details:
/// - Regression test for A.22 ("[DL: 1.2 MiB]" on a removal).
#[test]
fn test_render_header_chips_remove_has_no_download() {
    let mut app = AppState::default();
    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
    app.translations = crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
    let chips = PreflightHeaderChips {
        package_count: 1,
        aur_count: 0,
        download_bytes: 2_097_152,
        install_delta_bytes: -1_048_576,
        risk_level: RiskLevel::Low,
        risk_score: 0,
    };
    let text = |action| -> String {
        render_header_chips(&app, &chips, action)
            .spans
            .iter()
            .map(|span| span.content.to_string())
            .collect()
    };
    assert!(!text(crate::state::PreflightAction::Remove).contains("2.0 MiB"));
    assert!(text(crate::state::PreflightAction::Install).contains("2.0 MiB"));
}
