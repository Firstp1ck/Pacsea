//! Integration tests for edge cases.
//!
//! Tests cover:
//! - Cascade removal modes: flags, descriptions and cycling

#![cfg(test)]

use pacsea::state::modal::CascadeMode;

#[test]
/// What: Test cascade mode flags.
///
/// Inputs:
/// - All cascade mode variants.
///
/// Output:
/// - Correct flags for each mode.
///
/// Details:
/// - Verifies cascade mode `flag()` method.
fn integration_edge_case_cascade_mode_flags() {
    assert_eq!(CascadeMode::Basic.flag(), "-R");
    assert_eq!(CascadeMode::Cascade.flag(), "-Rs");
    assert_eq!(CascadeMode::CascadeWithConfigs.flag(), "-Rns");
}

#[test]
/// What: Test cascade mode descriptions.
///
/// Inputs:
/// - All cascade mode variants.
///
/// Output:
/// - Correct description for each mode.
///
/// Details:
/// - Verifies cascade mode `description()` method.
fn integration_edge_case_cascade_mode_descriptions() {
    assert!(CascadeMode::Basic.description().contains("targets"));
    assert!(CascadeMode::Cascade.description().contains("dependents"));
    assert!(
        CascadeMode::CascadeWithConfigs
            .description()
            .contains("configs")
    );
}

#[test]
/// What: Test cascade mode cycling.
///
/// Inputs:
/// - Cascade mode `next()` calls.
///
/// Output:
/// - Modes cycle correctly.
///
/// Details:
/// - Verifies cascade mode `next()` method.
fn integration_edge_case_cascade_mode_cycling() {
    assert_eq!(CascadeMode::Basic.next(), CascadeMode::Cascade);
    assert_eq!(CascadeMode::Cascade.next(), CascadeMode::CascadeWithConfigs);
    assert_eq!(CascadeMode::CascadeWithConfigs.next(), CascadeMode::Basic);
}
