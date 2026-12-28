//! Modularized state module.
//!
//! This splits the original monolithic `state.rs` into smaller files while
//! preserving the public API under `crate::state::*` via re-exports.

pub mod app_state;
pub mod config_editor;
pub mod main_vertical_pane;
/// Mirror drafts for System Update.
pub mod mirrors;
pub mod modal;
/// Cohesive persisted and in-memory state for optional Pi-backed AUR scanning.
pub mod pi_scan;
/// Draft state for the guided Pi Scan initial setup wizard.
pub mod pi_scan_setup;
/// Native workspace projection for optional Pi scan state.
pub mod pi_scan_ui;
pub mod types;

// Public re-exports to keep existing paths working
pub use app_state::AppState;
pub use config_editor::{
    ConfigEditorState, ConfigEditorTab, ConfigEditorView, EditPopupKind, EditPopupState,
};
pub use main_vertical_pane::{
    DEFAULT_MAIN_PANE_ORDER, MainVerticalPane, VerticalLayoutLimits, format_main_pane_order,
    parse_main_pane_order,
};
pub use modal::{Modal, PreflightAction, PreflightTab, SshSetupStep};
pub use pi_scan_setup::{
    PiScanSetupApplyStatus, PiScanSetupConfirmations, PiScanSetupStep, PiScanSetupVerifiedFacts,
    PiScanSetupWizardState,
};
pub use pi_scan_ui::{
    PiScanAvailability, PiScanDisplayResult, PiScanDryRunPreview, PiScanExecutionPhase,
    PiScanExecutionProgress, PiScanReadiness, PiScanTarget, PiScanTargetStatus, PiScanUiAction,
    PiScanView, PiScanWorkspaceState,
};
pub use types::{
    ArchStatusColor, AurSearchStatus, Focus, InstalledPackagesMode, NewsItem, PackageDetails,
    PackageItem, PkgbuildCheckRequest, PkgbuildCheckResponse, QueryInput, RightPaneFocus,
    SearchResults, SecureString, SortMode, Source,
};

#[cfg(test)]
static TEST_MUTEX: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();

#[cfg(test)]
/// What: Provide a shared mutex so state tests can run without stepping on
/// shared environment variables.
///
/// - Input: None; invoked by tests prior to mutating global state.
/// - Output: Reference to a lazily-initialized `Mutex<()>` used for guarding
///   shared setup/teardown.
/// - Details: Ensures tests that modify `HOME` or other global process state
///   run serially and remain deterministic across platforms.
pub(crate) fn test_mutex() -> &'static std::sync::Mutex<()> {
    TEST_MUTEX.get_or_init(|| std::sync::Mutex::new(()))
}
