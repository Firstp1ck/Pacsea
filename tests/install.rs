//! Integration and UI tests for install operations.

#[path = "install/direct_install_integration.rs"]
mod direct_install_integration;
#[path = "install/editor_config_integration.rs"]
mod editor_config_integration;
#[path = "install/migration_regression.rs"]
mod migration_regression;

/// Inert privilege tools shared by install scenarios.
#[path = "common/privilege.rs"]
mod privilege_fixture;

/// Bounded execution for the editor fixture.
#[cfg(unix)]
#[path = "common/command.rs"]
mod command_fixture;
