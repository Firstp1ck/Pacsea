//! Theme system for Pacsea.
//!
//! Split from a monolithic file into submodules for maintainability. Public
//! re-exports keep the `crate::theme::*` API stable.

/// Configuration file management and migration.
mod config;
/// Configuration parsing utilities.
mod parsing;
/// Path resolution for config directories.
mod paths;
/// Unified theme resolution logic.
mod resolve;
/// Settings access and management.
mod settings;
/// Theme store and caching.
mod store;
/// Terminal detection for theme fallback.
mod terminal_detect;
/// Terminal color query and theme derivation.
mod terminal_query;
/// Theme type definitions.
mod types;

pub use config::{
    ConfigFile, ConfigWriteError, EDITABLE_KEYBINDS, EDITABLE_SETTINGS, EDITABLE_THEME,
    EditableSetting, PatchOutcome, PatchRequest, REPOS_SKELETON_CONTENT, ReloadBehavior,
    Sensitivity, THEME_SKELETON_CONTENT, ValueKind, ensure_settings_keys_present,
    ensure_theme_keys_present, find_setting, keybind_scope, maybe_migrate_legacy_confs, patch_key,
    resolved_config_path, save_app_start_mode, save_fuzzy_search, save_mirror_count,
    save_news_filter_installed_only, save_news_filter_show_advisories,
    save_news_filter_show_arch_news, save_news_filter_show_aur_comments,
    save_news_filter_show_aur_updates, save_news_filter_show_pkg_updates,
    save_news_filters_collapsed, save_news_max_age_days, save_results_filter_show_canonical,
    save_scan_do_clamav, save_scan_do_custom, save_scan_do_semgrep, save_scan_do_shellcheck,
    save_scan_do_sleuth, save_scan_do_trivy, save_scan_do_virustotal, save_selected_countries,
    save_show_install_pane, save_show_keybinds_footer, save_show_recent_pane, save_sort_mode,
    save_startup_news_configured, save_startup_news_max_age_days,
    save_startup_news_show_advisories, save_startup_news_show_arch_news,
    save_startup_news_show_aur_comments, save_startup_news_show_aur_updates,
    save_startup_news_show_pkg_updates, save_virustotal_api_key, settings_for,
    take_settings_save_error_notice, try_load_theme_from_content, write_full_content,
};
#[cfg(test)]
pub(crate) use paths::config_dir_override;
pub use paths::{
    config_dir, home_config_enabled, lists_dir, logs_dir, resolve_repos_config_path,
    set_config_dir_override, set_home_config_enabled,
};
pub use resolve::default_theme;
pub use settings::settings;
pub use store::{reload_theme, theme};
pub(crate) use types::format_pi_scan_budget_microusd;
pub use types::{
    KeyChord, KeyMap, PackageMarker, PiScanSettings, Settings, Theme, parse_pi_scan_cost_microusd,
};

pub(crate) use config::patch::atomic_write;

#[cfg(test)]
pub(crate) use config::patch::fail_next_parent_directory_sync_after_rename;

#[cfg(test)]
static TEST_MUTEX: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();

#[cfg(test)]
/// What: Provide a process-wide mutex to serialize filesystem-mutating tests in this module.
///
/// Inputs:
/// - None
///
/// Output:
/// - Shared reference to a lazily-initialized `Mutex<()>`.
///
/// Details:
/// - Uses `OnceLock` to ensure the mutex is constructed exactly once per process.
/// - Callers should lock the mutex to guard environment-variable or disk state changes.
pub(crate) fn test_mutex() -> &'static std::sync::Mutex<()> {
    TEST_MUTEX.get_or_init(|| std::sync::Mutex::new(()))
}
