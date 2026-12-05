//! Integration tests for security scan process.
//!
//! Tests cover:
//! - Scan configuration modal
//! - Scan command building
//! - Different scanner options
//! - Integrated scan process (``ExecutorRequest::Scan``)
//! - aur-sleuth terminal spawning

#![cfg(test)]

#[test]
/// What: Test sleuth command building for terminal.
///
/// Inputs:
/// - Package name for aur-sleuth scan.
///
/// Output:
/// - Command string contains package name.
///
/// Details:
/// - Verifies aur-sleuth terminal command structure.
#[cfg(not(target_os = "windows"))]
fn integration_sleuth_command_building() {
    let package = "test-aur-package";
    let sleuth_command = pacsea::install::build_sleuth_command_for_terminal(package);

    assert!(sleuth_command.contains(package));
    assert!(sleuth_command.contains("aur-sleuth") || sleuth_command.contains("sleuth"));
}
