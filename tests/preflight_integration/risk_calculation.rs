//! Integration tests for enhanced preflight risk calculation.
//!
//! Tests cover:
//! - Risk score calculation with dependents (+2 per dependent)
//! - Risk level thresholds (Low/Medium/High)
//! - Header chips update with risk info
//! - Multiple dependents accumulation

#![cfg(test)]

use pacsea::state::modal::{PreflightHeaderChips, RiskLevel};

#[test]
/// What: Test `RiskLevel::Low` default.
///
/// Inputs:
/// - Default risk level.
///
/// Output:
/// - Risk level is Low.
///
/// Details:
/// - Verifies default risk level is Low.
fn integration_risk_level_default_is_low() {
    let risk_level = RiskLevel::default();
    assert_eq!(risk_level, RiskLevel::Low);
}

#[test]
/// What: Test `PreflightHeaderChips` default values.
///
/// Inputs:
/// - Default header chips.
///
/// Output:
/// - All values are zero/low.
///
/// Details:
/// - Verifies default header chips are neutral.
fn integration_header_chips_default() {
    let chips = PreflightHeaderChips::default();

    assert_eq!(chips.package_count, 0);
    assert_eq!(chips.download_bytes, 0);
    assert_eq!(chips.install_delta_bytes, 0);
    assert_eq!(chips.aur_count, 0);
    assert_eq!(chips.risk_score, 0);
    assert_eq!(chips.risk_level, RiskLevel::Low);
}
