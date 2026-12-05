//! Integration tests for direct install/remove operations (bypassing preflight).
//!
//! Tests cover:
//! - Direct install flow for single package
//! - Direct install flow for multiple packages
//! - Direct remove flow
//! - Password prompt handling
//! - Executor request handling
//! - Reinstall/batch update confirmation

#![cfg(test)]

use pacsea::state::{
    AppState, Modal, PackageItem, Source, modal::CascadeMode, modal::PasswordPurpose,
};

use crate::privilege_fixture::PrivilegeFixture;
use pacsea::logic::privilege::AuthMode;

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
/// What: Test direct install for single official package (requires password).
///
/// Inputs:
/// - Official package item
///
/// Output:
/// - Password prompt modal is shown
///
/// Details:
/// - Verifies that official packages trigger password prompt
fn integration_direct_install_single_official() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState::default();
    let item = create_test_package(
        "ripgrep",
        Source::Official {
            repo: "extra".into(),
            arch: "x86_64".into(),
        },
    );

    pacsea::install::start_integrated_install(&mut app, &item, true);

    // Verify password prompt is shown
    match app.modal {
        Modal::PasswordPrompt { purpose, items, .. } => {
            assert_eq!(purpose, PasswordPurpose::Install);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].name, "ripgrep");
        }
        _ => panic!("Expected PasswordPrompt modal for official package"),
    }
}

#[test]
/// What: Test direct install for single AUR package (password prompt shown).
///
/// Inputs:
/// - AUR package item
///
/// Output:
/// - `PasswordPrompt` modal is shown
///
/// Details:
/// - Verifies that AUR packages now also show password prompt (needed for sudo cache)
fn integration_direct_install_single_aur() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState::default();
    let item = create_test_package("yay-bin", Source::Aur);

    pacsea::install::start_integrated_install(&mut app, &item, true);

    // Verify PasswordPrompt modal is shown (AUR packages now also need password for sudo cache)
    match app.modal {
        Modal::PasswordPrompt { items, purpose, .. } => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].name, "yay-bin");
            assert!(matches!(
                purpose,
                pacsea::state::modal::PasswordPurpose::Install
            ));
        }
        _ => panic!("Expected PasswordPrompt modal for AUR package"),
    }
}

#[test]
/// What: Test direct install for multiple packages with official packages.
///
/// Inputs:
/// - Multiple package items including official packages
///
/// Output:
/// - Password prompt modal is shown
///
/// Details:
/// - Verifies that batch install with official packages triggers password prompt
fn integration_direct_install_multiple_with_official() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState::default();
    let items = vec![
        create_test_package(
            "ripgrep",
            Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
        ),
        create_test_package("yay-bin", Source::Aur),
    ];

    pacsea::install::start_integrated_install_all(&mut app, &items, true);

    // Verify password prompt is shown
    match app.modal {
        Modal::PasswordPrompt {
            purpose,
            items: modal_items,
            ..
        } => {
            assert_eq!(purpose, PasswordPurpose::Install);
            assert_eq!(modal_items.len(), 2);
        }
        _ => panic!("Expected PasswordPrompt modal for packages with official"),
    }
}

#[test]
/// What: Test direct remove flow.
///
/// Inputs:
/// - Package names to remove
///
/// Output:
/// - Password prompt modal is shown
///
/// Details:
/// - Verifies that remove always shows password prompt
fn integration_direct_remove() {
    let _fixture = PrivilegeFixture::new(AuthMode::Prompt, false);
    let mut app = AppState::default();
    let names = vec!["test-package-1".to_string(), "test-package-2".to_string()];

    pacsea::install::start_integrated_remove_all(&mut app, &names, true, CascadeMode::Basic);

    // Verify password prompt is shown
    match app.modal {
        Modal::PasswordPrompt { purpose, items, .. } => {
            assert_eq!(purpose, PasswordPurpose::Remove);
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].name, "test-package-1");
            assert_eq!(items[1].name, "test-package-2");
        }
        _ => panic!("Expected PasswordPrompt modal for remove"),
    }

    // Verify cascade mode is stored
    assert_eq!(app.remove_cascade_mode, CascadeMode::Basic);
}
