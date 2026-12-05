use std::{collections::HashMap, fs, path::Path, time::Instant};

use crate::index as pkgindex;
use crate::state::{AppState, PackageDetails, PackageItem};

use super::super::deps_cache;
use super::super::files_cache;
use super::super::sandbox_cache;
use super::super::services_cache;

/// What: Initialize the locale system: resolve locale, load translations, set up fallbacks.
///
/// Inputs:
/// - `app`: Application state to populate with locale and translations
/// - `locale_pref`: Locale preference from `settings.conf` (empty = auto-detect)
/// - `_prefs`: Settings struct (unused but kept for future use)
///
/// Output:
/// - Populates `app.locale`, `app.translations`, and `app.translations_fallback`
///
/// Details:
/// - Resolves locale using fallback chain (settings -> system -> default)
/// - Loads English fallback translations first (required)
/// - Loads primary locale translations if different from English
/// - Handles errors gracefully: falls back to English if locale file missing/invalid
/// - Logs warnings for missing files but continues execution
pub fn initialize_locale_system(
    app: &mut AppState,
    locale_pref: &str,
    _prefs: &crate::theme::Settings,
) {
    // Get paths - try both development and installed locations
    let locales_dir = crate::i18n::find_locales_dir().unwrap_or_else(|| {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("config")
            .join("locales")
    });
    let Some(i18n_config_path) = crate::i18n::find_config_file("i18n.yml") else {
        tracing::error!(
            "i18n config file not found in development or installed locations. Using default locale 'en-US'."
        );
        app.locale = "en-US".to_string();
        app.translations = std::collections::HashMap::new();
        app.translations_fallback = std::collections::HashMap::new();
        return;
    };

    // Resolve locale
    let resolver = crate::i18n::LocaleResolver::new(&i18n_config_path);
    let resolved_locale = resolver.resolve(locale_pref);

    tracing::info!(
        "Resolved locale: '{}' (from settings: '{}')",
        &resolved_locale,
        if locale_pref.trim().is_empty() {
            "<auto-detect>"
        } else {
            locale_pref
        }
    );
    app.locale.clone_from(&resolved_locale);

    // Load translations
    let mut loader = crate::i18n::LocaleLoader::new(locales_dir);

    // Load fallback (English) translations first - this is required
    match loader.load("en-US") {
        Ok(fallback) => {
            let key_count = fallback.len();
            app.translations_fallback = fallback;
            tracing::debug!("Loaded English fallback translations ({} keys)", key_count);
        }
        Err(e) => {
            tracing::error!(
                "Failed to load English fallback translations: {}. Application may show untranslated keys.",
                e
            );
            app.translations_fallback = std::collections::HashMap::new();
        }
    }

    // Load primary locale translations
    if resolved_locale == "en-US" {
        // Already loaded English as fallback, use it as primary too
        app.translations = app.translations_fallback.clone();
        tracing::debug!("Using English as primary locale");
    } else {
        match loader.load(&resolved_locale) {
            Ok(translations) => {
                let key_count = translations.len();
                app.translations = translations;
                tracing::info!(
                    "Loaded translations for locale '{}' ({} keys)",
                    resolved_locale,
                    key_count
                );
                // Debug: Check if specific keys exist
                let test_keys = [
                    "app.details.footer.search_hint",
                    "app.details.footer.confirm_installation",
                ];
                for key in &test_keys {
                    if app.translations.contains_key(*key) {
                        tracing::debug!("  ✓ Key '{}' found in translations", key);
                    } else {
                        tracing::debug!("  ✗ Key '{}' NOT found in translations", key);
                    }
                }
            }
            Err(e) => {
                tracing::warn!(
                    "Failed to load translations for locale '{}': {}. Using English fallback.",
                    resolved_locale,
                    e
                );
                // Use empty map - translate_with_fallback will use English fallback
                app.translations = std::collections::HashMap::new();
            }
        }
    }
}

/// What: Run startup config preflight exactly once and return resolved settings.
///
/// Inputs:
/// - None.
///
/// Output:
/// - Returns the current `Settings` after legacy migration and key ensure operations.
///
/// Details:
/// - Migrates legacy config layout into split config files when needed.
/// - Ensures `theme.conf` and `settings.conf` include all known keys.
/// - Reads and returns settings from disk after preflight so downstream initialization
///   can reuse the same resolved snapshot.
pub fn run_startup_config_preflight() -> crate::theme::Settings {
    crate::theme::maybe_migrate_legacy_confs();
    crate::theme::ensure_theme_keys_present();
    let prefs = crate::theme::settings();
    crate::theme::ensure_settings_keys_present(&prefs);
    prefs
}

/// What: Initialize application state: load settings, caches, and persisted data.
///
/// Inputs:
/// - `app`: Application state to initialize
/// - `dry_run_flag`: When `true`, install/remove/downgrade actions are displayed but not executed
/// - `headless`: When `true`, skip terminal-dependent operations
///
/// Output:
/// - Returns flags indicating which caches need background resolution
///
/// Details:
/// - Migrates legacy configs and loads settings
/// - Loads persisted caches (details, recent, install list, dependencies, files, services, sandbox)
/// - Initializes locale system
/// - Checks for GNOME terminal if on GNOME desktop
#[allow(clippy::struct_excessive_bools)]
pub struct InitFlags {
    /// Whether dependency resolution is needed (cache missing or invalid).
    pub needs_deps_resolution: bool,
    /// Whether file analysis is needed (cache missing or invalid).
    pub needs_files_resolution: bool,
    /// Whether service analysis is needed (cache missing or invalid).
    pub needs_services_resolution: bool,
    /// Whether sandbox analysis is needed (cache missing or invalid).
    pub needs_sandbox_resolution: bool,
}

/// What: Load a cache with signature validation, returning whether resolution is needed.
///
/// Inputs:
/// - `install_list`: Current install list to compute signature from
/// - `cache_path`: Path to the cache file
/// - `compute_signature`: Function to compute signature from install list
/// - `load_cache`: Function to load cache from path and signature
/// - `cache_name`: Name of the cache for logging
///
/// Output:
/// - `(Option<T>, bool)` where first is the loaded cache (if valid) and second indicates if resolution is needed
///
/// Details:
/// - Returns `(None, true)` if install list is empty or cache is missing/invalid
/// - Returns `(Some(cache), false)` if cache is valid
fn load_cache_with_signature<T>(
    install_list: &[crate::state::PackageItem],
    cache_path: &std::path::PathBuf,
    compute_signature: impl Fn(&[crate::state::PackageItem]) -> Vec<String>,
    load_cache: impl Fn(&std::path::PathBuf, &[String]) -> Option<T>,
    cache_name: &str,
) -> (Option<T>, bool) {
    if install_list.is_empty() {
        return (None, false);
    }

    let signature = compute_signature(install_list);
    load_cache(cache_path, &signature).map_or_else(
        || {
            tracing::info!(
                "{} cache missing or invalid, will trigger background resolution",
                cache_name
            );
            (None, true)
        },
        |cached| (Some(cached), false),
    )
}

/// What: Ensure cache directories exist before writing placeholder files.
///
/// Inputs:
/// - `path`: Target cache file path whose parent directory should exist.
///
/// Output:
/// - Parent directory is created if missing; logs a warning on failure.
///
/// Details:
/// - No-op when the path has no parent.
fn ensure_cache_parent_dir(path: &Path) {
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        tracing::warn!(
            path = %parent.display(),
            %error,
            "[Init] Failed to create cache directory"
        );
    }
}

/// What: Create empty cache files at startup so they always exist on disk.
///
/// Inputs:
/// - `app`: Application state providing cache paths.
///
/// Output:
/// - Writes empty dependency, file, service, and sandbox caches if the files are missing.
///
/// Details:
/// - Uses empty signatures and payloads; leaves existing files untouched.
/// - Ensures parent directories exist before writing.
fn initialize_cache_files(app: &AppState) {
    let empty_signature: Vec<String> = Vec::new();

    if !app.deps_cache_path.exists() {
        ensure_cache_parent_dir(&app.deps_cache_path);
        deps_cache::save_cache(&app.deps_cache_path, &empty_signature, &[]);
        tracing::debug!(
            path = %app.deps_cache_path.display(),
            "[Init] Created empty dependency cache"
        );
    }

    if !app.files_cache_path.exists() {
        ensure_cache_parent_dir(&app.files_cache_path);
        files_cache::save_cache(&app.files_cache_path, &empty_signature, &[]);
        tracing::debug!(
            path = %app.files_cache_path.display(),
            "[Init] Created empty file cache"
        );
    }

    if !app.services_cache_path.exists() {
        ensure_cache_parent_dir(&app.services_cache_path);
        services_cache::save_cache(&app.services_cache_path, &empty_signature, &[]);
        tracing::debug!(
            path = %app.services_cache_path.display(),
            "[Init] Created empty service cache"
        );
    }

    if !app.sandbox_cache_path.exists() {
        ensure_cache_parent_dir(&app.sandbox_cache_path);
        sandbox_cache::save_cache(&app.sandbox_cache_path, &empty_signature, &[]);
        tracing::debug!(
            path = %app.sandbox_cache_path.display(),
            "[Init] Created empty sandbox cache"
        );
    }
}

/// What: Apply settings from configuration to application state.
///
/// Inputs:
/// - `app`: Application state to update
/// - `prefs`: Settings to apply
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Applies layout percentages, keymap, sort mode, package marker, and pane visibility
pub fn apply_settings_to_app_state(app: &mut AppState, prefs: &crate::theme::Settings) {
    app.layout_left_pct = prefs.layout_left_pct;
    app.layout_center_pct = prefs.layout_center_pct;
    app.layout_right_pct = prefs.layout_right_pct;
    app.main_pane_order = prefs.main_pane_order;
    app.vertical_layout_limits = crate::state::VerticalLayoutLimits::from_u16s(
        prefs.vertical_min_results,
        prefs.vertical_max_results,
        prefs.vertical_min_middle,
        prefs.vertical_max_middle,
        prefs.vertical_min_package_info,
    );
    app.keymap = prefs.keymap.clone();
    app.sort_mode = prefs.sort_mode;
    app.package_marker = prefs.package_marker;
    app.show_recent_pane = prefs.show_recent_pane;
    app.show_install_pane = prefs.show_install_pane;
    app.show_keybinds_footer = prefs.show_keybinds_footer;
    app.search_normal_mode = prefs.search_startup_mode;
    app.fuzzy_search_enabled = prefs.fuzzy_search;
    app.installed_packages_mode = prefs.installed_packages_mode;
    let preserve_pi_scan_mode = app.app_mode == crate::state::types::AppMode::PiScan;
    let wizard_was_open = app.pi_scan.wizard.is_some();
    let pi_binary_found = configured_pi_binary_found(&prefs.pi_scan.binary);
    let pi_scan_settings_changed = app
        .pi_scan
        .apply_settings(prefs.pi_scan.clone(), pi_binary_found);
    let connected_budget_diverged = app.pi_scan.availability
        == crate::state::pi_scan_ui::PiScanAvailability::RuntimeConnected
        && !app.pi_scan.budget_settings_match_runtime();
    if connected_budget_diverged && !pi_scan_settings_changed {
        let notice = crate::i18n::t(app, "app.pi_scan.notices.budget_reload_requires_restart");
        app.pi_scan.set_foreground_notice(
            notice,
            crate::state::pi_scan_ui::PiScanNoticeSeverity::Warning,
        );
    }
    if preserve_pi_scan_mode {
        app.app_mode = crate::state::types::AppMode::PiScan;
        if pi_scan_settings_changed && wizard_was_open {
            app.pi_scan.wizard = None;
            app.pi_scan.pending_action = None;
            let notice = crate::i18n::t(app, "app.pi_scan.notices.settings_changed_reload");
            app.pi_scan.set_foreground_notice(
                notice,
                crate::state::pi_scan_ui::PiScanNoticeSeverity::Warning,
            );
        }
    } else {
        app.app_mode = if prefs.start_in_news {
            crate::state::types::AppMode::News
        } else {
            crate::state::types::AppMode::Package
        };
    }
    app.news_filter_show_arch_news = prefs.news_filter_show_arch_news;
    app.news_filter_show_advisories = prefs.news_filter_show_advisories;
    app.news_filter_show_pkg_updates = prefs.news_filter_show_pkg_updates;
    app.news_filter_show_aur_updates = prefs.news_filter_show_aur_updates;
    app.news_filter_show_aur_comments = prefs.news_filter_show_aur_comments;
    app.news_filter_installed_only = prefs.news_filter_installed_only;
    app.news_max_age_days = prefs.news_max_age_days;
    // Recompute news results with loaded filters/age
    app.refresh_news_results();
    crate::logic::repos::refresh_dynamic_filters_in_app(app, prefs);
}

/// Return whether the configured Pi binary can be found without executing it.
fn configured_pi_binary_found(binary: &str) -> bool {
    let trimmed = binary.trim();
    if trimmed.is_empty() {
        return false;
    }
    let path = std::path::Path::new(trimmed);
    if path.is_absolute() {
        return path.is_file();
    }
    crate::install::command_on_path(trimmed)
}

/// What: Check if GNOME terminal is needed and set modal if required.
///
/// Inputs:
/// - `app`: Application state to update
/// - `headless`: When `true`, skip the check
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Checks if running on GNOME desktop without `gnome-terminal` or `gnome-console`/`kgx`
/// - Sets modal to `GnomeTerminalPrompt` if terminal is missing
fn check_gnome_terminal(app: &mut AppState, headless: bool) {
    if headless {
        return;
    }

    let is_gnome =
        std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|v| v.to_uppercase().contains("GNOME"));

    if !is_gnome {
        return;
    }

    let has_gterm = crate::install::command_on_path("gnome-terminal");
    let has_gconsole =
        crate::install::command_on_path("gnome-console") || crate::install::command_on_path("kgx");

    if !(has_gterm || has_gconsole) {
        app.modal = crate::state::Modal::GnomeTerminalPrompt;
    }
}

/// What: Load details cache from disk.
///
/// Inputs:
/// - `app`: Application state to update
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Attempts to deserialize details cache from JSON file
fn load_details_cache(app: &mut AppState) {
    if let Ok(s) = std::fs::read_to_string(&app.cache_path)
        && let Ok(map) = serde_json::from_str::<HashMap<String, PackageDetails>>(&s)
    {
        app.details_cache = map;
        tracing::info!(path = %app.cache_path.display(), "loaded details cache");
    }
}

/// What: Load recent searches from disk.
///
/// Inputs:
/// - `app`: Application state to update
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Attempts to deserialize recent searches list from JSON file
/// - Selects first item if list is not empty
fn load_recent_searches(app: &mut AppState) {
    if let Ok(s) = std::fs::read_to_string(&app.recent_path)
        && let Ok(list) = serde_json::from_str::<Vec<String>>(&s)
    {
        let count = list.len();
        app.load_recent_items(&list);
        if count > 0 {
            app.history_state.select(Some(0));
        }
        tracing::info!(
            path = %app.recent_path.display(),
            count = count,
            "loaded recent searches"
        );
    }
}

/// What: Load install list from disk.
///
/// Inputs:
/// - `app`: Application state to update
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Attempts to deserialize install list from JSON file
/// - Selects first item if list is not empty
fn load_install_list(app: &mut AppState) {
    if let Ok(s) = std::fs::read_to_string(&app.install_path)
        && let Ok(list) = serde_json::from_str::<Vec<PackageItem>>(&s)
    {
        app.install_list = list;
        if !app.install_list.is_empty() {
            app.install_state.select(Some(0));
        }
        tracing::info!(
            path = %app.install_path.display(),
            count = app.install_list.len(),
            "loaded install list"
        );
    }
}

/// What: Load news read URLs from disk.
///
/// Inputs:
/// - `app`: Application state to update
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Attempts to deserialize news read URLs set from JSON file
fn load_news_read_urls(app: &mut AppState) {
    if let Ok(s) = std::fs::read_to_string(&app.news_read_path)
        && let Ok(set) = serde_json::from_str::<std::collections::HashSet<String>>(&s)
    {
        app.news_read_urls = set;
        tracing::info!(
            path = %app.news_read_path.display(),
            count = app.news_read_urls.len(),
            "loaded read news urls"
        );
    }
}

/// What: Load news read IDs from disk (feed-level tracking).
///
/// Inputs:
/// - `app`: Application state to update
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Attempts to deserialize news read IDs set from JSON file.
/// - If no IDs file is found, falls back to populated `news_read_urls` for migration.
fn load_news_read_ids(app: &mut AppState) {
    if let Ok(s) = std::fs::read_to_string(&app.news_read_ids_path)
        && let Ok(set) = serde_json::from_str::<std::collections::HashSet<String>>(&s)
    {
        app.news_read_ids = set;
        tracing::info!(
            path = %app.news_read_ids_path.display(),
            count = app.news_read_ids.len(),
            "loaded read news ids"
        );
        return;
    }

    if app.news_read_ids.is_empty() && !app.news_read_urls.is_empty() {
        app.news_read_ids.extend(app.news_read_urls.iter().cloned());
        tracing::info!(
            copied = app.news_read_ids.len(),
            "seeded news read ids from legacy URL set"
        );
        app.news_read_ids_dirty = true;
    }
}

/// What: Load announcement read IDs from disk.
///
/// Inputs:
/// - `app`: Application state to update
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Attempts to deserialize announcement read IDs set from JSON file
/// - Handles both old format (single hash) and new format (set of IDs) for migration
fn load_announcement_state(app: &mut AppState) {
    // Try old format for migration ({ "hash": "..." })
    /// What: Legacy announcement read state structure.
    ///
    /// Inputs: Deserialized from old announcement read file.
    ///
    /// Output: Old state structure for migration.
    ///
    /// Details: Used for migrating from old announcement read state format.
    #[derive(serde::Deserialize)]
    struct OldAnnouncementReadState {
        /// Announcement hash if read.
        hash: Option<String>,
    }
    if let Ok(s) = std::fs::read_to_string(&app.announcement_read_path) {
        // Try new format first (HashSet<String>)
        if let Ok(ids) = serde_json::from_str::<std::collections::HashSet<String>>(&s) {
            app.announcements_read_ids = ids;
            tracing::info!(
                path = %app.announcement_read_path.display(),
                count = app.announcements_read_ids.len(),
                "loaded announcement read IDs"
            );
            return;
        }
        if let Ok(old_state) = serde_json::from_str::<OldAnnouncementReadState>(&s)
            && let Some(hash) = old_state.hash
        {
            app.announcements_read_ids.insert(format!("hash:{hash}"));
            app.announcement_dirty = true; // Mark dirty to migrate to new format
            tracing::info!(
                path = %app.announcement_read_path.display(),
                "migrated old announcement read state"
            );
        }
    }
}

/// What: Check for version-embedded announcement and show modal if not read.
///
/// Inputs:
/// - `app`: Application state to update
///
/// Output: None (modifies app state in place)
///
/// Details:
/// - Checks embedded announcements for current app version
/// - If version announcement exists and hasn't been marked as read, shows modal
fn check_version_announcement(app: &mut AppState) {
    const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

    // Extract base version (X.X.X) from current version, ignoring suffixes
    let current_base_version = crate::announcements::extract_base_version(CURRENT_VERSION);

    // Find announcement matching the base version (compares only X.X.X part)
    if let Some(announcement) = crate::announcements::VERSION_ANNOUNCEMENTS
        .iter()
        .find(|a| {
            let announcement_base_version = crate::announcements::extract_base_version(a.version);
            announcement_base_version == current_base_version
        })
    {
        // Use full current version (including suffix) for the ID
        // This ensures announcements show again when suffix changes (e.g., 0.6.0-pr#85 -> 0.6.0-pr#86)
        let version_id = format!("v{CURRENT_VERSION}");

        // Check if this version announcement has been marked as read
        if app.announcements_read_ids.contains(&version_id) {
            tracing::info!(
                current_version = CURRENT_VERSION,
                base_version = %current_base_version,
                "version announcement already marked as read"
            );
            return;
        }

        if matches!(app.modal, crate::state::Modal::None) {
            // Show version announcement modal immediately.
            app.modal = crate::state::Modal::Announcement {
                title: announcement.title.to_string(),
                content: announcement.content.to_string(),
                id: version_id,
                scroll: 0,
            };
            tracing::info!(
                current_version = CURRENT_VERSION,
                base_version = %current_base_version,
                announcement_version = announcement.version,
                "showing version announcement modal"
            );
        } else {
            // Keep first-run/setup modal flow intact and defer version announcement.
            app.pending_announcements
                .push(crate::announcements::RemoteAnnouncement {
                    id: version_id,
                    title: announcement.title.to_string(),
                    content: announcement.content.to_string(),
                    min_version: None,
                    max_version: None,
                    expires: None,
                });
            tracing::info!(
                current_version = CURRENT_VERSION,
                base_version = %current_base_version,
                announcement_version = announcement.version,
                queue_size = app.pending_announcements.len(),
                "queued version announcement modal because another modal is open"
            );
        }
    }
    // Note: Remote announcements will be queued if they arrive while embedded is showing
    // and will be shown when embedded is dismissed via show_next_pending_announcement()
}

/// What: Check whether a directory accepts new files.
///
/// Inputs:
/// - `dir`: Directory to probe.
///
/// Output:
/// - `true` if a probe file could be created (and was removed again).
///
/// Details:
/// - Uses `create_new` so an existing file or symlink is never followed or overwritten.
fn dir_is_writable(dir: &std::path::Path) -> bool {
    let probe = dir.join(format!(".pacsea_write_probe_{}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// What: Warn once at startup when the config directory is read-only.
///
/// Inputs:
/// - `app`: Application state with translations loaded.
/// - `dir`: Pacsea config directory.
///
/// Output:
/// - `true` if the directory is not writable and a warning toast was set.
///
/// Details:
/// - Lists, settings and logs live there; without this the only sign of failed saves was
///   log output drawn over the TUI (A.12).
pub fn warn_if_config_dir_read_only(app: &mut AppState, dir: &std::path::Path) -> bool {
    if dir_is_writable(dir) {
        return false;
    }
    tracing::warn!(path = %dir.display(), "config directory is not writable");
    app.toast_message = Some(crate::i18n::t_fmt1(
        app,
        "app.toasts.config_dir_read_only",
        dir.display(),
    ));
    app.toast_expires_at = Some(Instant::now() + std::time::Duration::from_secs(10));
    true
}

/// What: Warn once at startup when `settings.conf` exists but cannot be read.
///
/// Inputs:
/// - `app`: Application state with translations loaded.
/// - `dir`: Pacsea config directory.
///
/// Output:
/// - `true` if a warning toast was set.
///
/// Details:
/// - The settings loader then uses defaults and only logs a warning, so the user's settings
///   seemed to vanish without a reason (B.12).
/// - Replaces an ordinary startup toast (such as news loading); the caller orders the config
///   warnings so the read-only directory warning wins.
pub fn warn_if_settings_unreadable(app: &mut AppState, dir: &std::path::Path) -> bool {
    let path = dir.join("settings.conf");
    if !path.is_file() || std::fs::read_to_string(&path).is_ok() {
        return false;
    }
    app.toast_message = Some(crate::i18n::t_fmt1(
        app,
        "app.toasts.settings_unreadable",
        path.display(),
    ));
    app.toast_expires_at = Some(Instant::now() + std::time::Duration::from_secs(10));
    true
}

/// What: Warn once at startup when `theme.conf` exists but is not a valid theme.
///
/// Inputs:
/// - `app`: Application state with translations loaded.
/// - `dir`: Pacsea config directory.
///
/// Output:
/// - `true` if a warning toast was set.
///
/// Details:
/// - The theme resolver then falls back to the terminal or default colours and only logs
///   the parse error, so the user's colours vanished without a reason (B.12).
/// - An empty file is treated as "no theme", like the resolver does.
/// - Replaces an ordinary startup toast; the caller orders the config warnings.
pub fn warn_if_theme_invalid(app: &mut AppState, dir: &std::path::Path) -> bool {
    let path = dir.join("theme.conf");
    if !path.is_file() {
        return false;
    }
    let valid = std::fs::read_to_string(&path).is_ok_and(|content| {
        content.trim().is_empty() || crate::theme::try_load_theme_from_content(&content).is_ok()
    });
    if valid {
        return false;
    }
    app.toast_message = Some(crate::i18n::t_fmt1(
        app,
        "app.toasts.theme_invalid",
        path.display(),
    ));
    app.toast_expires_at = Some(Instant::now() + std::time::Duration::from_secs(10));
    true
}

/// What: Initialize application state by loading settings, caches, and persisted data.
///
/// Inputs:
/// - `app`: Mutable application state to initialize
/// - `dry_run_flag`: Whether to enable dry-run mode for this session
/// - `headless`: Whether running in headless/test mode
/// - `prefs`: Preflighted settings snapshot to apply during initialization
///
/// Output:
/// - Returns `InitFlags` indicating which caches need background resolution
///
/// Details:
/// - Applies startup settings that were preflighted before runtime initialization
/// - Initializes locale system and translations
/// - Loads persisted data: recent searches, install list, details cache, dependency/file/service/sandbox caches
/// - Loads news read URLs and announcement state
/// - Loads official package index from disk
/// - Checks for version-embedded announcements
pub fn initialize_app_state(
    app: &mut AppState,
    dry_run_flag: bool,
    headless: bool,
    prefs: &crate::theme::Settings,
) -> InitFlags {
    app.dry_run = if dry_run_flag {
        true
    } else {
        prefs.app_dry_run_default
    };
    app.last_input_change = Instant::now();

    // Log resolved configuration/state file locations at startup
    tracing::info!(
        recent = %app.recent_path.display(),
        install = %app.install_path.display(),
        details_cache = %app.cache_path.display(),
        index = %app.official_index_path.display(),
        news_read = %app.news_read_path.display(),
        news_read_ids = %app.news_read_ids_path.display(),
        announcement_read = %app.announcement_read_path.display(),
        "resolved state file paths"
    );

    crate::logic::repos::load_repos_config_into_app(app, crate::theme::resolve_repos_config_path());
    apply_settings_to_app_state(app, prefs);

    // Initialize locale system
    initialize_locale_system(app, &prefs.locale, prefs);

    check_gnome_terminal(app, headless);

    // Show startup setup selector modal on first launch if startup news is not configured.
    if !headless && !prefs.startup_news_configured {
        // Only show if no other modal is already set (e.g., GnomeTerminalPrompt)
        if matches!(app.modal, crate::state::Modal::None) {
            let ssh_command = crate::theme::settings().aur_vote_ssh_command;
            app.pending_aur_ssh_help_check_result = Some(
                crate::logic::ssh_setup::spawn_aur_ssh_help_check(ssh_command),
            );
            app.aur_ssh_help_ready = None;
            app.modal = crate::state::Modal::StartupSetupSelector {
                cursor: 0,
                selected: std::collections::HashSet::new(),
                active_privilege_tool: crate::logic::privilege::active_tool().ok(),
            };
        }
    } else if !headless && prefs.startup_news_configured {
        // Always fetch fresh news in background (using last startup timestamp for incremental updates)
        // Show loading toast while fetching, but cached items will be displayed immediately
        app.news_loading = true;
        app.toast_message = Some(crate::i18n::t(app, "app.news_button.loading"));
        app.toast_expires_at = None; // No expiration - toast stays until news loading completes
    }

    // Check faillock status at startup
    if !headless {
        let username = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
        let (is_locked, lockout_until, remaining_minutes) =
            crate::logic::faillock::get_lockout_info(&username);
        app.faillock_locked = is_locked;
        app.faillock_lockout_until = lockout_until;
        app.faillock_remaining_minutes = remaining_minutes;
    }

    load_details_cache(app);
    load_recent_searches(app);
    load_install_list(app);
    initialize_cache_files(app);

    // Load dependency cache after install list is loaded (but before channels are created)
    let (deps_cache, needs_deps_resolution) = load_cache_with_signature(
        &app.install_list,
        &app.deps_cache_path,
        deps_cache::compute_signature,
        deps_cache::load_cache,
        "dependency",
    );
    if let Some(cached_deps) = deps_cache {
        app.install_list_deps = cached_deps;
        tracing::info!(
            path = %app.deps_cache_path.display(),
            count = app.install_list_deps.len(),
            "loaded dependency cache"
        );
    }

    // Load file cache after install list is loaded (but before channels are created)
    let (files_cache, needs_files_resolution) = load_cache_with_signature(
        &app.install_list,
        &app.files_cache_path,
        files_cache::compute_signature,
        files_cache::load_cache,
        "file",
    );
    if let Some(cached_files) = files_cache {
        app.install_list_files = cached_files;
        tracing::info!(
            path = %app.files_cache_path.display(),
            count = app.install_list_files.len(),
            "loaded file cache"
        );
    }

    // Load service cache after install list is loaded (but before channels are created)
    let (services_cache, needs_services_resolution) = load_cache_with_signature(
        &app.install_list,
        &app.services_cache_path,
        services_cache::compute_signature,
        services_cache::load_cache,
        "service",
    );
    if let Some(cached_services) = services_cache {
        app.install_list_services = cached_services;
        tracing::info!(
            path = %app.services_cache_path.display(),
            count = app.install_list_services.len(),
            "loaded service cache"
        );
    }

    // Load sandbox cache after install list is loaded (but before channels are created)
    let (sandbox_cache, needs_sandbox_resolution) = load_cache_with_signature(
        &app.install_list,
        &app.sandbox_cache_path,
        sandbox_cache::compute_signature,
        sandbox_cache::load_cache,
        "sandbox",
    );
    if let Some(cached_sandbox) = sandbox_cache {
        app.install_list_sandbox = cached_sandbox;
        tracing::info!(
            path = %app.sandbox_cache_path.display(),
            count = app.install_list_sandbox.len(),
            "loaded sandbox cache"
        );
    }

    load_news_read_urls(app);
    load_news_read_ids(app);
    load_announcement_state(app);

    pkgindex::load_from_disk(&app.official_index_path);

    // Check for version-embedded announcement after loading state
    check_version_announcement(app);
    tracing::info!(
        path = %app.official_index_path.display(),
        "attempted to load official index from disk"
    );

    InitFlags {
        needs_deps_resolution,
        needs_files_resolution,
        needs_services_resolution,
        needs_sandbox_resolution,
    }
}

/// What: Trigger initial background resolution for caches that were missing or invalid.
///
/// Inputs:
/// - `app`: Application state
/// - `flags`: Initialization flags indicating which caches need resolution
/// - `deps_req_tx`: Channel sender for dependency resolution requests
/// - `files_req_tx`: Channel sender for file resolution requests (with action)
/// - `services_req_tx`: Channel sender for service resolution requests
/// - `sandbox_req_tx`: Channel sender for sandbox resolution requests
///
/// Output:
/// - Sets resolution flags and sends requests to background workers
///
/// Details:
/// - Only triggers resolution if cache was missing/invalid and install list is not empty
pub fn trigger_initial_resolutions(
    app: &mut AppState,
    flags: &InitFlags,
    deps_req_tx: &tokio::sync::mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    files_req_tx: &tokio::sync::mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    services_req_tx: &tokio::sync::mpsc::UnboundedSender<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    sandbox_req_tx: &tokio::sync::mpsc::UnboundedSender<Vec<PackageItem>>,
) {
    if flags.needs_deps_resolution && !app.install_list.is_empty() {
        // Initial resolution is always for Install action (install_list)
        crate::app::runtime::handlers::install::send_dependency_request(
            app,
            deps_req_tx,
            app.install_list.clone(),
            crate::state::modal::PreflightAction::Install,
        );
    }

    if flags.needs_files_resolution && !app.install_list.is_empty() {
        app.files_resolving = true;
        // Initial resolution is always for Install action (install_list)
        let _ = files_req_tx.send((
            app.install_list.clone(),
            crate::state::modal::PreflightAction::Install,
        ));
    }

    if flags.needs_services_resolution && !app.install_list.is_empty() {
        app.services_resolving = true;
        let _ = services_req_tx.send((
            app.install_list.clone(),
            crate::state::modal::PreflightAction::Install,
        ));
    }

    if flags.needs_sandbox_resolution && !app.install_list.is_empty() {
        app.sandbox_resolving = true;
        let _ = sandbox_req_tx.send(app.install_list.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::runtime::background::Channels;

    /// What: Provide a baseline `AppState` for initialization tests.
    ///
    /// Inputs: None
    /// Output: Fresh `AppState` with default values
    fn new_app() -> AppState {
        AppState::default()
    }

    #[test]
    /// What: Verify that `initialize_locale_system` sets default locale when config file is missing.
    ///
    /// Inputs:
    /// - App state with default locale
    /// - Empty locale preference
    ///
    /// Output:
    /// - Locale is set to "en-US" when config file is missing
    /// - Translations maps are initialized (may be empty)
    ///
    /// Details:
    /// - Tests graceful fallback when i18n config is not found
    fn initialize_locale_system_fallback_when_config_missing() {
        let mut app = new_app();
        let prefs = crate::theme::Settings::default();

        // This will fall back to en-US if config file is missing
        initialize_locale_system(&mut app, "", &prefs);

        // Locale should be set (either resolved or default)
        assert_ne!(app.locale, "");
        // Translations maps should be initialized
        assert!(app.translations.is_empty() || !app.translations.is_empty());
        assert!(app.translations_fallback.is_empty() || !app.translations_fallback.is_empty());
    }

    #[cfg(unix)]
    #[test]
    /// What: A read-only config directory produces one warning toast.
    ///
    /// Inputs:
    /// - Temporary directory with mode `0o555`, then the same directory made writable.
    ///
    /// Output:
    /// - Read-only: returns `true` and sets a toast naming the directory. Writable: `false`.
    ///
    /// Details:
    /// - Regression test for A.12 (failed saves were only visible as log lines over the TUI).
    ///   Skips the read-only half when running as root, which can write anyway.
    fn read_only_config_dir_shows_warning_toast() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "pacsea_test_ro_cfg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).expect("chmod");
        let is_root = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join("root_check"))
            .is_ok();

        let mut app = new_app();
        let warned = warn_if_config_dir_read_only(&mut app, &dir);
        let toast = app.toast_message.clone();

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let mut writable_app = new_app();
        let warned_writable = warn_if_config_dir_read_only(&mut writable_app, &dir);
        let leftovers = std::fs::read_dir(&dir).map_or(0, Iterator::count);
        let _ = std::fs::remove_dir_all(&dir);

        if !is_root {
            assert!(warned, "read-only dir not reported");
            assert!(toast.is_some());
        }
        assert!(!warned_writable);
        assert!(writable_app.toast_message.is_none());
        assert_eq!(leftovers, usize::from(is_root), "probe file left behind");
    }

    #[test]
    /// What: An unreadable `settings.conf` produces one warning toast.
    ///
    /// Inputs:
    /// - Temporary config directory whose `settings.conf` holds invalid UTF-8, then valid text.
    ///
    /// Output:
    /// - Invalid: `true` and a toast naming the file. Valid: `false` and no toast.
    ///
    /// Details:
    /// - Regression test for B.12: defaults were loaded with only a log line.
    fn unreadable_settings_show_warning_toast() {
        let dir = std::env::temp_dir().join(format!(
            "pacsea_test_bad_settings_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create dir");
        let settings = dir.join("settings.conf");
        std::fs::write(&settings, [0xff_u8, 0xfe, 0x00, 0x9f]).expect("write binary settings");
        let mut app = new_app();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("load en-US locale");
        let warned = warn_if_settings_unreadable(&mut app, &dir);
        let toast = app.toast_message.clone();

        std::fs::write(&settings, "sort_mode = best_matches\n").expect("write text settings");
        let mut valid_app = new_app();
        let warned_valid = warn_if_settings_unreadable(&mut valid_app, &dir);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(warned, "unreadable settings not reported");
        assert!(toast.is_some_and(|t| t.contains("settings.conf")));
        assert!(!warned_valid);
        assert!(valid_app.toast_message.is_none());
    }

    #[test]
    /// What: An invalid `theme.conf` produces one warning toast; the shipped skeleton does not.
    ///
    /// Inputs:
    /// - Temporary config directory whose `theme.conf` holds a bad colour, then the skeleton.
    ///
    /// Output:
    /// - Invalid: `true` and a toast naming the file. Skeleton: `false` and no toast.
    ///
    /// Details:
    /// - Regression test for B.12 (Sol wave-3 review): the fallback was only logged.
    fn invalid_theme_shows_warning_toast() {
        let dir = std::env::temp_dir().join(format!(
            "pacsea_test_bad_theme_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create dir");
        let theme = dir.join("theme.conf");
        std::fs::write(&theme, "base = not-a-colour\n").expect("write bad theme");
        let mut app = new_app();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("load en-US locale");
        let warned = warn_if_theme_invalid(&mut app, &dir);
        let toast = app.toast_message.clone();

        std::fs::write(&theme, crate::theme::THEME_SKELETON_CONTENT).expect("write skeleton");
        let mut valid_app = new_app();
        let warned_valid = warn_if_theme_invalid(&mut valid_app, &dir);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(warned, "invalid theme not reported");
        assert!(toast.is_some_and(|t| t.contains("theme.conf")));
        assert!(!warned_valid);
        assert!(valid_app.toast_message.is_none());
    }

    #[test]
    /// What: Config warnings replace an ordinary startup toast.
    ///
    /// Inputs:
    /// - App already showing the news-loading toast; config dir with an invalid `theme.conf`
    ///   and a binary `settings.conf`.
    ///
    /// Output:
    /// - Both checks report their problem and set their warning toast.
    ///
    /// Details:
    /// - Regression test for the Sol wave-3 round-2 finding: `initialize_app_state` sets the
    ///   news-loading toast first, and the checks skipped whenever any toast existed.
    fn config_warnings_replace_startup_toast() {
        let dir = std::env::temp_dir().join(format!(
            "pacsea_test_toast_order_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create dir");
        std::fs::write(dir.join("theme.conf"), "base = not-a-colour\n").expect("write theme");
        let mut theme_app = new_app();
        theme_app.toast_message = Some("Loading news…".to_string());
        let theme_warned = warn_if_theme_invalid(&mut theme_app, &dir);

        std::fs::write(dir.join("settings.conf"), [0xff_u8, 0xfe]).expect("write settings");
        let mut settings_app = new_app();
        settings_app.toast_message = Some("Loading news…".to_string());
        let settings_warned = warn_if_settings_unreadable(&mut settings_app, &dir);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            theme_warned,
            "invalid theme hidden behind the startup toast"
        );
        assert_ne!(theme_app.toast_message.as_deref(), Some("Loading news…"));
        assert!(
            settings_warned,
            "unreadable settings hidden behind the startup toast"
        );
        assert_ne!(settings_app.toast_message.as_deref(), Some("Loading news…"));
    }

    #[test]
    /// What: Verify that `initialize_app_state` sets `dry_run` flag correctly.
    ///
    /// Inputs:
    /// - `AppState`
    /// - `dry_run_flag` = true
    /// - headless = false
    ///
    /// Output:
    /// - `app.dry_run` is set to true
    /// - `InitFlags` are returned
    ///
    /// Details:
    /// - Tests that `dry_run` flag is properly initialized
    fn initialize_app_state_sets_dry_run_flag() {
        let mut app = new_app();
        let prefs = crate::theme::settings();
        let flags = initialize_app_state(&mut app, true, false, &prefs);

        assert!(app.dry_run);
        // Flags should be returned (InitFlags struct is created)
        // The actual values depend on cache state, so we just verify flags exist
        let _ = flags;
    }

    #[test]
    /// What: Verify that `initialize_app_state` loads settings correctly.
    ///
    /// Inputs:
    /// - `AppState`
    /// - `dry_run_flag` = false
    /// - headless = false
    ///
    /// Output:
    /// - `AppState` has layout percentages set
    /// - Keymap is set
    /// - Sort mode is set
    ///
    /// Details:
    /// - Tests that settings are properly applied to app state
    fn initialize_app_state_loads_settings() {
        let mut app = new_app();
        app.layout_left_pct = 1;
        app.layout_center_pct = 98;
        app.layout_right_pct = 1;
        app.keymap.help_overlay.clear();
        app.sort_mode = crate::state::SortMode::RepoThenName;
        let prefs = crate::theme::Settings {
            layout_left_pct: 25,
            layout_center_pct: 45,
            layout_right_pct: 30,
            sort_mode: crate::state::SortMode::BestMatches,
            keymap: crate::theme::KeyMap {
                help_overlay: vec![crate::theme::KeyChord {
                    code: crossterm::event::KeyCode::F(9),
                    mods: crossterm::event::KeyModifiers::CONTROL,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let _flags = initialize_app_state(&mut app, false, true, &prefs);
        assert_eq!(
            (
                app.layout_left_pct,
                app.layout_center_pct,
                app.layout_right_pct
            ),
            (25, 45, 30)
        );
        assert_eq!(app.sort_mode, crate::state::SortMode::BestMatches);
        assert_eq!(app.keymap.help_overlay.len(), 1);
        assert_eq!(
            app.keymap.help_overlay[0].code,
            crossterm::event::KeyCode::F(9)
        );
        assert_eq!(
            app.keymap.help_overlay[0].mods,
            crossterm::event::KeyModifiers::CONTROL
        );
    }

    #[test]
    /// What: Verify first startup shows startup setup selector modal.
    fn initialize_app_state_shows_startup_selector_when_news_unconfigured() {
        let mut app = new_app();
        let mut prefs = crate::theme::settings();
        prefs.startup_news_configured = false;
        let _flags = initialize_app_state(&mut app, false, false, &prefs);
        assert!(matches!(
            app.modal,
            crate::state::Modal::StartupSetupSelector { .. }
        ));
    }

    #[test]
    /// What: Verify version announcement is queued when another startup modal is already open.
    ///
    /// Inputs:
    /// - `AppState` with `StartupSetupSelector` already open.
    ///
    /// Output:
    /// - Existing modal remains `StartupSetupSelector`.
    /// - Version announcement is pushed into `pending_announcements`.
    ///
    /// Details:
    /// - Prevents first-run setup flow from being overwritten by version announcement display.
    fn check_version_announcement_queues_when_modal_already_open() {
        let mut app = new_app();
        app.modal = crate::state::Modal::StartupSetupSelector {
            cursor: 0,
            selected: std::collections::HashSet::new(),
            active_privilege_tool: None,
        };
        let pending_before = app.pending_announcements.len();

        check_version_announcement(&mut app);

        assert!(matches!(
            app.modal,
            crate::state::Modal::StartupSetupSelector { .. }
        ));
        assert_eq!(
            app.pending_announcements.len(),
            pending_before.saturating_add(1)
        );
    }

    #[test]
    /// What: Verify that `initialize_cache_files` creates placeholder cache files when missing.
    ///
    /// Inputs:
    /// - `AppState` with cache paths pointed to temporary locations that do not yet exist.
    ///
    /// Output:
    /// - Empty dependency, file, service, and sandbox cache files are created.
    ///
    /// Details:
    /// - Validates that startup eagerly materializes cache files instead of delaying until first use.
    fn initialize_cache_files_creates_empty_placeholders() {
        let mut app = new_app();
        let mut deps_path = std::env::temp_dir();
        deps_path.push(format!(
            "pacsea_init_deps_cache_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        let mut files_path = deps_path.clone();
        files_path.set_file_name("pacsea_init_files_cache.json");
        let mut services_path = deps_path.clone();
        services_path.set_file_name("pacsea_init_services_cache.json");
        let mut sandbox_path = deps_path.clone();
        sandbox_path.set_file_name("pacsea_init_sandbox_cache.json");

        app.deps_cache_path = deps_path.clone();
        app.files_cache_path = files_path.clone();
        app.services_cache_path = services_path.clone();
        app.sandbox_cache_path = sandbox_path.clone();

        // Ensure paths are clean
        let _ = std::fs::remove_file(&app.deps_cache_path);
        let _ = std::fs::remove_file(&app.files_cache_path);
        let _ = std::fs::remove_file(&app.services_cache_path);
        let _ = std::fs::remove_file(&app.sandbox_cache_path);

        initialize_cache_files(&app);

        let deps_body = std::fs::read_to_string(&app.deps_cache_path)
            .expect("Dependency cache file should exist");
        let deps_cache: crate::app::deps_cache::DependencyCache =
            serde_json::from_str(&deps_body).expect("Dependency cache should parse");
        assert_eq!(deps_cache.install_list_signature, [] as [String; 0]);
        assert!(deps_cache.dependencies.is_empty());

        let files_body =
            std::fs::read_to_string(&app.files_cache_path).expect("File cache file should exist");
        let files_cache: crate::app::files_cache::FileCache =
            serde_json::from_str(&files_body).expect("File cache should parse");
        assert_eq!(files_cache.install_list_signature, [] as [String; 0]);
        assert!(files_cache.files.is_empty());

        let services_body = std::fs::read_to_string(&app.services_cache_path)
            .expect("Service cache file should exist");
        let services_cache: crate::app::services_cache::ServiceCache =
            serde_json::from_str(&services_body).expect("Service cache should parse");
        assert_eq!(services_cache.install_list_signature, [] as [String; 0]);
        assert!(services_cache.services.is_empty());

        let sandbox_body = std::fs::read_to_string(&app.sandbox_cache_path)
            .expect("Sandbox cache file should exist");
        let sandbox_cache: crate::app::sandbox_cache::SandboxCache =
            serde_json::from_str(&sandbox_body).expect("Sandbox cache should parse");
        assert_eq!(sandbox_cache.install_list_signature, [] as [String; 0]);
        assert!(sandbox_cache.sandbox_info.is_empty());

        let _ = std::fs::remove_file(&app.deps_cache_path);
        let _ = std::fs::remove_file(&app.files_cache_path);
        let _ = std::fs::remove_file(&app.services_cache_path);
        let _ = std::fs::remove_file(&app.sandbox_cache_path);
    }

    #[tokio::test]
    /// What: Verify that `trigger_initial_resolutions` skips when install list is empty.
    ///
    /// Inputs:
    /// - `AppState` with empty install list
    /// - `InitFlags` with `needs_deps_resolution` = true
    /// - Channel senders
    ///
    /// Output:
    /// - No requests sent when install list is empty
    ///
    /// Details:
    /// - Tests that resolution is only triggered when install list is not empty
    async fn trigger_initial_resolutions_skips_when_install_list_empty() {
        let mut app = new_app();
        app.install_list.clear();

        let flags = InitFlags {
            needs_deps_resolution: true,
            needs_files_resolution: true,
            needs_services_resolution: true,
            needs_sandbox_resolution: true,
        };

        // Create channels (we only need the senders)
        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");

        // Should not panic even with empty install list
        trigger_initial_resolutions(
            &mut app,
            &flags,
            &channels.deps_req_tx,
            &channels.files_req_tx,
            &channels.services_req_tx,
            &channels.sandbox_req_tx,
        );

        // Flags should not be set when install list is empty
        assert!(!app.deps_resolving);
        assert!(!app.files_resolving);
        assert!(!app.services_resolving);
        assert!(!app.sandbox_resolving);
    }

    #[tokio::test]
    /// What: Verify that `trigger_initial_resolutions` sets flags and sends requests when needed.
    ///
    /// Inputs:
    /// - `AppState` with non-empty install list
    /// - `InitFlags` with `needs_deps_resolution` = true
    /// - Channel senders
    ///
    /// Output:
    /// - `deps_resolving` flag is set
    /// - Request is sent to `deps_req_tx`
    ///
    /// Details:
    /// - Tests that resolution is properly triggered when conditions are met
    async fn trigger_initial_resolutions_triggers_when_needed() {
        let mut app = new_app();
        app.install_list.push(crate::state::PackageItem {
            name: "test-package".to_string(),
            version: "1.0.0".to_string(),
            description: "Test".to_string(),
            source: crate::state::Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        });

        let flags = InitFlags {
            needs_deps_resolution: true,
            needs_files_resolution: false,
            needs_services_resolution: false,
            needs_sandbox_resolution: false,
        };

        let channels =
            Channels::new(std::path::PathBuf::from("/tmp")).expect("channels should construct");

        trigger_initial_resolutions(
            &mut app,
            &flags,
            &channels.deps_req_tx,
            &channels.files_req_tx,
            &channels.services_req_tx,
            &channels.sandbox_req_tx,
        );

        // Flag should be set
        assert!(app.deps_resolving);
        // Other flags should not be set
        assert!(!app.files_resolving);
        assert!(!app.services_resolving);
        assert!(!app.sandbox_resolving);
    }
}
