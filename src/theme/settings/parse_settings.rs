use std::path::Path;

use crate::theme::parsing::strip_inline_comment;
use crate::theme::types::{PackageMarker, Settings};

/// What: Parse a boolean value from config string.
///
/// Inputs:
/// - `val`: Value string from config
///
/// Output:
/// - `true` if value represents true, `false` otherwise
///
/// Details:
/// - Accepts "true", "1", "yes", "on" (case-insensitive)
fn parse_bool(val: &str) -> bool {
    let lv = val.to_ascii_lowercase();
    lv == "true" || lv == "1" || lv == "yes" || lv == "on"
}

/// What: Parse layout settings.
///
/// Inputs:
/// - `key`: Normalized config key
/// - `val`: Config value
/// - `settings`: Mutable settings to update
///
/// Output:
/// - `true` if key was handled, `false` otherwise
fn parse_layout_settings(key: &str, val: &str, settings: &mut Settings) -> bool {
    match key {
        "layout_left_pct" => {
            if let Ok(v) = val.parse::<u16>() {
                settings.layout_left_pct = v;
            }
            true
        }
        "layout_center_pct" => {
            if let Ok(v) = val.parse::<u16>() {
                settings.layout_center_pct = v;
            }
            true
        }
        "layout_right_pct" => {
            if let Ok(v) = val.parse::<u16>() {
                settings.layout_right_pct = v;
            }
            true
        }
        "main_pane_order" | "layout_main_pane_order" => {
            if let Some(order) = crate::state::parse_main_pane_order(val) {
                settings.main_pane_order = order;
            } else {
                tracing::warn!(
                    value = val,
                    "invalid main_pane_order (need three distinct tokens: results, search, package_info); keeping previous value"
                );
            }
            true
        }
        "vertical_min_results" => {
            if let Ok(v) = val.parse::<u16>() {
                settings.vertical_min_results = v;
            }
            true
        }
        "vertical_max_results" => {
            if let Ok(v) = val.parse::<u16>() {
                settings.vertical_max_results = v;
            }
            true
        }
        "vertical_min_middle" | "vertical_min_search" => {
            if let Ok(v) = val.parse::<u16>() {
                settings.vertical_min_middle = v;
            }
            true
        }
        "vertical_max_middle" | "vertical_max_search" => {
            if let Ok(v) = val.parse::<u16>() {
                settings.vertical_max_middle = v;
            }
            true
        }
        "vertical_min_package_info" | "vertical_min_details" => {
            if let Ok(v) = val.parse::<u16>() {
                settings.vertical_min_package_info = v;
            }
            true
        }
        _ => false,
    }
}

/// What: Parse app/UI settings.
///
/// Inputs:
/// - `key`: Normalized config key
/// - `val`: Config value
/// - `settings`: Mutable settings to update
///
/// Output:
/// - `true` if key was handled, `false` otherwise
fn parse_app_settings(key: &str, val: &str, settings: &mut Settings) -> bool {
    match key {
        "app_dry_run_default" => {
            settings.app_dry_run_default = parse_bool(val);
            true
        }
        "sort_mode" | "results_sort" => {
            if let Some(sm) = crate::state::SortMode::from_config_key(val) {
                settings.sort_mode = sm;
            }
            true
        }
        "clipboard_suffix" | "copy_suffix" => {
            settings.clipboard_suffix = val.to_string();
            true
        }
        "show_search_history_pane" | "show_recent_pane" | "recent_visible" => {
            settings.show_recent_pane = parse_bool(val);
            true
        }
        "show_install_pane" | "install_visible" | "show_install_list" => {
            settings.show_install_pane = parse_bool(val);
            true
        }
        "show_keybinds_footer" | "keybinds_visible" => {
            settings.show_keybinds_footer = parse_bool(val);
            true
        }
        "package_marker" => {
            let lv = val.to_ascii_lowercase();
            settings.package_marker = match lv.as_str() {
                "full" | "full_line" | "line" | "color_line" | "color" => PackageMarker::FullLine,
                "end" | "suffix" => PackageMarker::End,
                _ => PackageMarker::Front,
            };
            true
        }
        "skip_preflight" | "preflight_skip" | "bypass_preflight" => {
            settings.skip_preflight = parse_bool(val);
            true
        }
        _ => false,
    }
}

/// What: Parse optional Pi scanner settings.
///
/// Inputs:
/// - `key`: Normalized config key.
/// - `val`: Config value.
/// - `settings`: Mutable settings target.
///
/// Output:
/// - `true` when the key was handled.
///
/// Details:
/// - Bounds remain visible to [`crate::theme::PiScanSettings::validation_issues`]; parsing never raises a limit.
fn parse_pi_scan_settings(key: &str, val: &str, settings: &mut Settings) -> bool {
    let pi = &mut settings.pi_scan;
    match key {
        "pi_scan_enabled" => pi.enabled = parse_bool(val),
        "pi_scan_background_enabled" => pi.background_enabled = parse_bool(val),
        "pi_scan_binary" => pi.binary = val.trim().to_string(),
        "pi_scan_provider" => pi.provider = val.trim().to_string(),
        "pi_scan_model" => pi.model = val.trim().to_string(),
        "pi_scan_fallback_models" => pi.fallback_models = val.trim().to_string(),
        "pi_scan_thinking" => pi.thinking = val.trim().to_string(),
        "pi_scan_observation_interval_seconds" => {
            return assign_u64(val, &mut pi.observation_interval_seconds);
        }
        "pi_scan_head_query_timeout_seconds" => {
            return assign_u64(val, &mut pi.head_query_timeout_seconds);
        }
        "pi_scan_observation_deadline_seconds" => {
            return assign_u64(val, &mut pi.observation_deadline_seconds);
        }
        "pi_scan_model_attempt_timeout_seconds" => {
            return assign_u64(val, &mut pi.model_attempt_timeout_seconds);
        }
        "pi_scan_logical_timeout_seconds" => {
            return assign_u64(val, &mut pi.logical_timeout_seconds);
        }
        "pi_scan_background_starts_per_hour" => {
            return assign_u32(val, &mut pi.background_starts_per_hour);
        }
        "pi_scan_background_token_cap_24h" => match val.parse::<u64>() {
            Ok(parsed) => {
                pi.background_token_cap_24h = parsed;
                pi.background_token_cap_24h_parse_error = None;
            }
            Err(_) => {
                pi.background_token_cap_24h_parse_error = Some(
                        "pi_scan_background_token_cap_24h must be a non-negative integer no greater than 18446744073709551615"
                            .to_string(),
                    );
            }
        },
        "pi_scan_background_cost_cap_24h" => pi.background_cost_cap_24h = val.trim().to_string(),
        "pi_scan_max_tokens_per_scan" => return assign_u64(val, &mut pi.max_tokens_per_scan),
        "pi_scan_result_retention_days" => return assign_u32(val, &mut pi.result_retention_days),
        "pi_scan_show_raw_output" => pi.show_raw_output = parse_bool(val),
        "pi_scan_https_proxy" => pi.https_proxy = val.trim().to_string(),
        _ => return false,
    }
    true
}

/// Parse and assign a `u64` setting while still consuming malformed known keys.
fn assign_u64(value: &str, target: &mut u64) -> bool {
    if let Ok(parsed) = value.parse() {
        *target = parsed;
    }
    true
}

/// Parse and assign a `u32` setting while still consuming malformed known keys.
fn assign_u32(value: &str, target: &mut u32) -> bool {
    if let Ok(parsed) = value.parse() {
        *target = parsed;
    }
    true
}

/// What: Parse scan-related settings.
///
/// Inputs:
/// - `key`: Normalized config key
/// - `val`: Config value
/// - `settings`: Mutable settings to update
///
/// Output:
/// - `true` if key was handled, `false` otherwise
fn parse_scan_settings(key: &str, val: &str, settings: &mut Settings) -> bool {
    match key {
        "scan_do_clamav" => {
            settings.scan_do_clamav = parse_bool(val);
            true
        }
        "scan_do_trivy" => {
            settings.scan_do_trivy = parse_bool(val);
            true
        }
        "scan_do_semgrep" => {
            settings.scan_do_semgrep = parse_bool(val);
            true
        }
        "scan_do_shellcheck" => {
            settings.scan_do_shellcheck = parse_bool(val);
            true
        }
        "scan_do_virustotal" => {
            settings.scan_do_virustotal = parse_bool(val);
            true
        }
        "scan_do_custom" => {
            settings.scan_do_custom = parse_bool(val);
            true
        }
        "scan_do_sleuth" => {
            settings.scan_do_sleuth = parse_bool(val);
            true
        }
        "pkgbuild_shellcheck_exclude"
        | "pkgbuild_shellcheck_ignores"
        | "shellcheck_pkgbuild_exclude" => {
            settings.pkgbuild_shellcheck_exclude = val.to_string();
            true
        }
        "pkgbuild_checks_show_raw_output"
        | "pkgbuild_check_show_raw_output"
        | "show_pkgbuild_checks_raw_output" => {
            settings.pkgbuild_checks_show_raw_output = parse_bool(val);
            true
        }
        "virustotal_api_key" | "vt_api_key" | "virustotal" => {
            // VirusTotal API key; stored as-is and trimmed later
            settings.virustotal_api_key = val.to_string();
            true
        }
        _ => false,
    }
}

/// What: Parse mirror and country settings.
///
/// Inputs:
/// - `key`: Normalized config key
/// - `val`: Config value
/// - `settings`: Mutable settings to update
///
/// Output:
/// - `true` if key was handled, `false` otherwise
fn parse_mirror_settings(key: &str, val: &str, settings: &mut Settings) -> bool {
    match key {
        "selected_countries" | "countries" | "country" => {
            // Accept comma-separated list; trimming occurs in normalization
            settings.selected_countries = val.to_string();
            true
        }
        "mirror_count" | "mirrors" => {
            if let Ok(v) = val.parse::<u16>() {
                settings.mirror_count = v;
            }
            true
        }
        "aur_helper" => {
            let v = val.trim().to_ascii_lowercase();
            if matches!(v.as_str(), "auto" | "paru" | "yay") {
                settings.aur_helper = v;
            }
            true
        }
        _ => false,
    }
}

/// What: Parse news-related settings.
///
/// Inputs:
/// - `key`: Normalized config key
/// - `val`: Config value
/// - `settings`: Mutable settings to update
///
/// Output:
/// - `true` if key was handled, `false` otherwise
fn parse_news_settings(key: &str, val: &str, settings: &mut Settings) -> bool {
    match key {
        "news_read_symbol" | "news_read_mark" => {
            settings.news_read_symbol = val.to_string();
            true
        }
        "news_unread_symbol" | "news_unread_mark" => {
            settings.news_unread_symbol = val.to_string();
            true
        }
        "news_filter_show_arch_news" | "news_filter_arch" => {
            settings.news_filter_show_arch_news = parse_bool(val);
            true
        }
        "news_filter_show_advisories" | "news_filter_advisories" => {
            settings.news_filter_show_advisories = parse_bool(val);
            true
        }
        "news_filter_show_pkg_updates" | "news_filter_pkg_updates" | "news_filter_updates" => {
            settings.news_filter_show_pkg_updates = parse_bool(val);
            true
        }
        "news_filter_show_aur_updates"
        | "news_filter_aur_updates"
        | "news_filter_aur_upd"
        | "news_filter_aur_upd_updates" => {
            settings.news_filter_show_aur_updates = parse_bool(val);
            true
        }
        "news_filter_show_aur_comments" | "news_filter_aur_comments" | "news_filter_comments" => {
            settings.news_filter_show_aur_comments = parse_bool(val);
            true
        }
        "news_filter_installed_only" | "news_filter_installed" | "news_installed_only" => {
            settings.news_filter_installed_only = parse_bool(val);
            true
        }
        "news_max_age_days" | "news_age_days" | "news_age" => {
            let lv = val.trim().to_ascii_lowercase();
            settings.news_max_age_days = match lv.as_str() {
                "" | "all" | "none" | "unlimited" => None,
                _ => val.parse::<u32>().ok(),
            };
            true
        }
        "startup_news_configured" => {
            settings.startup_news_configured = parse_bool(val);
            true
        }
        "startup_news_show_arch_news" => {
            settings.startup_news_show_arch_news = parse_bool(val);
            true
        }
        "startup_news_show_advisories" => {
            settings.startup_news_show_advisories = parse_bool(val);
            true
        }
        "startup_news_show_aur_updates" => {
            settings.startup_news_show_aur_updates = parse_bool(val);
            true
        }
        "startup_news_show_aur_comments" => {
            settings.startup_news_show_aur_comments = parse_bool(val);
            true
        }
        "startup_news_show_pkg_updates" => {
            settings.startup_news_show_pkg_updates = parse_bool(val);
            true
        }
        "startup_news_max_age_days" => {
            let lv = val.trim().to_ascii_lowercase();
            settings.startup_news_max_age_days = match lv.as_str() {
                "" | "all" | "none" | "unlimited" => None,
                _ => val.parse::<u32>().ok(),
            };
            true
        }
        "news_cache_ttl_days" => {
            if let Ok(days) = val.parse::<u32>() {
                settings.news_cache_ttl_days = days.max(1); // Minimum 1 day
            }
            true
        }
        _ => false,
    }
}

/// What: Parse search-related settings.
///
/// Inputs:
/// - `key`: Normalized config key
/// - `val`: Config value
/// - `settings`: Mutable settings to update
///
/// Output:
/// - `true` if key was handled, `false` otherwise
fn parse_search_settings(key: &str, val: &str, settings: &mut Settings) -> bool {
    match key {
        "search_startup_mode" | "startup_mode" | "search_mode" => {
            let lv = val.to_ascii_lowercase();
            // Accept both boolean and mode name formats
            settings.search_startup_mode = lv == "true"
                || lv == "1"
                || lv == "yes"
                || lv == "on"
                || lv == "normal_mode"
                || lv == "normal";
            true
        }
        "fuzzy_search" | "fuzzy_search_enabled" | "fuzzy_mode" => {
            settings.fuzzy_search = parse_bool(val);
            true
        }
        _ => false,
    }
}

/// What: Parse AUR voting settings.
///
/// Inputs:
/// - `key`: Normalized config key
/// - `val`: Config value
/// - `settings`: Mutable settings to update
///
/// Output:
/// - `true` if key was handled, `false` otherwise
///
/// Details:
/// - Handles `aur_vote_enabled`, `aur_vote_ssh_timeout_seconds`, `aur_vote_ssh_command`.
fn parse_aur_vote_settings(key: &str, val: &str, settings: &mut Settings) -> bool {
    match key {
        "aur_vote_enabled" | "aur_vote" => {
            settings.aur_vote_enabled = parse_bool(val);
            true
        }
        "aur_vote_ssh_timeout_seconds" | "aur_vote_ssh_timeout" | "aur_vote_timeout" => {
            if let Ok(v) = val.parse::<u32>() {
                settings.aur_vote_ssh_timeout_seconds = v.max(1);
            }
            true
        }
        "aur_vote_ssh_command" | "aur_vote_ssh" => {
            settings.aur_vote_ssh_command = val.to_string();
            true
        }
        _ => false,
    }
}

/// What: Parse `results_filter_show_<canonical_id>` lines for dynamic repo filters.
///
/// Inputs:
/// - `key`: Normalized settings key.
/// - `val`: Boolean string.
/// - `settings`: Target settings.
///
/// Output:
/// - `true` when the key was consumed.
///
/// Details:
/// - Keys match [`crate::logic::repos::canonical_results_filter_key`] suffixes (e.g. `vendor_pkgs`).
fn parse_results_filter_dynamic(key: &str, val: &str, settings: &mut Settings) -> bool {
    const PREFIX: &str = "results_filter_show_";
    let Some(suffix) = key.strip_prefix(PREFIX) else {
        return false;
    };
    if suffix.is_empty() {
        return false;
    }
    settings
        .results_filter_toggles
        .insert(suffix.to_string(), parse_bool(val));
    true
}

/// What: Parse miscellaneous settings.
///
/// Inputs:
/// - `key`: Normalized config key
/// - `val`: Config value
/// - `settings`: Mutable settings to update
///
/// Output:
/// - `true` if key was handled, `false` otherwise
///
/// Details:
/// - Handles terminal, locale, updates interval, privilege, and terminal theme settings.
fn parse_misc_settings(key: &str, val: &str, settings: &mut Settings) -> bool {
    match key {
        "preferred_terminal" | "terminal_preferred" | "terminal" => {
            settings.preferred_terminal = val.to_string();
            true
        }
        "app_start_mode" | "start_mode" | "start_in_news" => {
            let lv = val.trim().to_ascii_lowercase();
            settings.start_in_news = matches!(lv.as_str(), "news" | "true" | "1" | "on" | "yes");
            true
        }
        "locale" | "language" => {
            settings.locale = val.trim().to_string();
            true
        }
        "updates_refresh_interval" | "updates_interval" | "refresh_interval" => {
            if let Ok(v) = val.parse::<u64>() {
                // Ensure minimum value of 1 second to prevent invalid intervals
                settings.updates_refresh_interval = v.max(1);
            }
            true
        }
        "get_announcement" | "get_announcements" => {
            settings.get_announcement = parse_bool(val.trim());
            true
        }
        "installed_packages_mode" | "installed_mode" | "installed_filter" => {
            if let Some(mode) = crate::state::InstalledPackagesMode::from_config_key(val) {
                settings.installed_packages_mode = mode;
            }
            true
        }
        "use_passwordless_sudo" | "passwordless_sudo" | "allow_passwordless_sudo" => {
            settings.use_passwordless_sudo = parse_bool(val);
            true
        }
        "privilege_tool" | "privilege_mode" | "priv_tool" => {
            if let Some(mode) = crate::logic::privilege::PrivilegeMode::from_config_key(val) {
                settings.privilege_mode = mode;
            }
            true
        }
        "network_ip_preference" | "ip_preference" => {
            if let Some(preference) = crate::util::network::IpPreference::from_config_key(val) {
                settings.network_ip_preference = preference;
            }
            true
        }
        "auth_mode" | "sudo_auth_mode" | "authentication_mode" => {
            if let Some(mode) = crate::logic::privilege::AuthMode::from_config_key(val) {
                settings.auth_mode = mode;
            }
            true
        }
        "use_terminal_theme" | "terminal_theme" => {
            settings.use_terminal_theme = parse_bool(val);
            true
        }
        _ => false,
    }
}

/// What: Parse non-keybind settings from settings.conf content.
///
/// Inputs:
/// - `content`: Content of the settings.conf file as a string.
/// - `_settings_path`: Path to the settings.conf file (for appending defaults).
/// - `settings`: Mutable reference to `Settings` to populate.
///
/// Output:
/// - None (modifies `settings` in-place).
///
/// Details:
/// - Parses layout percentages, app settings, scan settings, and other configuration.
/// - Missing settings are handled by `ensure_settings_keys_present` with proper comments.
/// - Intentionally ignores keybind_* entries (handled separately).
pub fn parse_settings(content: &str, _settings_path: &Path, settings: &mut Settings) {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        if !trimmed.contains('=') {
            continue;
        }
        let mut parts = trimmed.splitn(2, '=');
        let raw_key = parts.next().unwrap_or("");
        let key = raw_key.trim().to_lowercase().replace(['.', '-', ' '], "_");
        let val_raw = parts.next().unwrap_or("").trim();
        let val = strip_inline_comment(val_raw);

        // Try each category parser in order
        // Note: we intentionally ignore keybind_* in settings.conf now; keybinds load below
        let _ = parse_layout_settings(&key, val, settings)
            || parse_app_settings(&key, val, settings)
            || parse_pi_scan_settings(&key, val, settings)
            || parse_scan_settings(&key, val, settings)
            || parse_mirror_settings(&key, val, settings)
            || parse_news_settings(&key, val, settings)
            || parse_search_settings(&key, val, settings)
            || parse_aur_vote_settings(&key, val, settings)
            || parse_misc_settings(&key, val, settings)
            || parse_results_filter_dynamic(&key, val, settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// What: Verify the `aur_helper` key parses valid helpers and ignores invalid values.
    ///
    /// Inputs:
    /// - Settings content with `aur_helper = yay`, then an invalid value.
    ///
    /// Output:
    /// - Valid values (case-insensitive) are applied; invalid values keep the previous setting.
    ///
    /// Details:
    /// - Guards the CLI helper-preference feature wired through `settings.conf`.
    fn parse_settings_aur_helper_accepts_known_values_only() {
        let path = Path::new("settings.conf");

        let mut settings = Settings::default();
        assert_eq!(settings.aur_helper, "auto");

        parse_settings("aur_helper = yay\n", path, &mut settings);
        assert_eq!(settings.aur_helper, "yay");

        parse_settings("aur_helper = Paru\n", path, &mut settings);
        assert_eq!(settings.aur_helper, "paru");

        parse_settings("aur_helper = pikaur\n", path, &mut settings);
        assert_eq!(settings.aur_helper, "paru");
    }

    #[test]
    /// What: Verify mirror keys still parse alongside the new helper key.
    ///
    /// Inputs:
    /// - Settings content with `selected_countries` and `mirror_count`.
    ///
    /// Output:
    /// - Both values are applied to the settings struct.
    ///
    /// Details:
    /// - Regression guard for the mirror settings consumed by CLI `--update --mirrors`.
    fn parse_settings_mirror_keys_apply() {
        let path = Path::new("settings.conf");
        let mut settings = Settings::default();

        parse_settings(
            "selected_countries = Switzerland, Germany\nmirror_count = 7\n",
            path,
            &mut settings,
        );
        assert_eq!(settings.selected_countries, "Switzerland, Germany");
        assert_eq!(settings.mirror_count, 7);
    }

    #[test]
    /// What: Accept the complete native token-cap range and preserve the prior value on malformed input.
    fn parse_settings_pi_scan_token_cap_handles_native_u64_bounds() {
        let path = Path::new("settings.conf");
        let mut settings = Settings::default();

        parse_settings(
            &format!("pi_scan_background_token_cap_24h = {}\n", u64::MAX),
            path,
            &mut settings,
        );
        assert_eq!(settings.pi_scan.background_token_cap_24h, u64::MAX);

        parse_settings(
            "pi_scan_background_token_cap_24h = 18446744073709551616\n",
            path,
            &mut settings,
        );
        assert_eq!(settings.pi_scan.background_token_cap_24h, u64::MAX);
        assert!(settings.pi_scan.validation_issues().iter().any(|issue| {
            issue.contains("pi_scan_background_token_cap_24h")
                && issue.contains("18446744073709551615")
        }));
        parse_settings(
            "pi_scan_background_token_cap_24h = malformed\n",
            path,
            &mut settings,
        );
        assert_eq!(settings.pi_scan.background_token_cap_24h, u64::MAX);
        assert_ne!(settings.pi_scan.validation_issues(), [] as [String; 0]);
        parse_settings(
            "pi_scan_background_token_cap_24h = 0\n",
            path,
            &mut settings,
        );
        assert_eq!(settings.pi_scan.background_token_cap_24h, 0);
        assert_eq!(settings.pi_scan.validation_issues(), [] as [String; 0]);
    }

    #[test]
    /// What: Surface malformed startup token caps even when parsing starts from fresh defaults.
    fn parse_settings_pi_scan_invalid_token_cap_marks_default_invalid() {
        let path = Path::new("settings.conf");
        let mut settings = Settings::default();

        parse_settings(
            "pi_scan_background_token_cap_24h = malformed\n",
            path,
            &mut settings,
        );

        assert_eq!(settings.pi_scan.background_token_cap_24h, 500_000);
        assert!(settings.pi_scan.validation_issues().iter().any(|issue| {
            issue.contains("pi_scan_background_token_cap_24h") && issue.contains("non-negative")
        }));
    }

    #[test]
    /// What: Parse every optional Pi scanner setting without enabling unspecified behavior.
    fn parse_settings_pi_scan_keys_apply_exactly() {
        let path = Path::new("settings.conf");
        let mut settings = Settings::default();
        parse_settings(
            "pi_scan_enabled = true\npi_scan_background_enabled = true\npi_scan_binary = /usr/bin/pi\npi_scan_provider = provider\npi_scan_model = model\npi_scan_fallback_models = fallback-a,fallback-b\npi_scan_thinking = low\npi_scan_observation_interval_seconds = 1200\npi_scan_head_query_timeout_seconds = 10\npi_scan_observation_deadline_seconds = 80\npi_scan_model_attempt_timeout_seconds = 240\npi_scan_logical_timeout_seconds = 600\npi_scan_background_starts_per_hour = 4\npi_scan_background_token_cap_24h = 400000\npi_scan_background_cost_cap_24h = 1.25\npi_scan_result_retention_days = 14\npi_scan_show_raw_output = true\npi_scan_https_proxy = https://proxy.example\n",
            path,
            &mut settings,
        );
        let pi = settings.pi_scan;
        assert!(pi.enabled && pi.background_enabled && pi.show_raw_output);
        assert_eq!(pi.binary, "/usr/bin/pi");
        assert_eq!(pi.provider, "provider");
        assert_eq!(pi.model, "model");
        assert_eq!(pi.fallback_models, "fallback-a,fallback-b");
        assert_eq!(pi.thinking, "low");
        assert_eq!(pi.observation_interval_seconds, 1200);
        assert_eq!(pi.head_query_timeout_seconds, 10);
        assert_eq!(pi.observation_deadline_seconds, 80);
        assert_eq!(pi.model_attempt_timeout_seconds, 240);
        assert_eq!(pi.logical_timeout_seconds, 600);
        assert_eq!(pi.background_starts_per_hour, 4);
        assert_eq!(pi.background_token_cap_24h, 400_000);
        assert_eq!(pi.background_cost_cap_24h, "1.25");
        assert_eq!(pi.result_retention_days, 14);
        assert_eq!(pi.https_proxy, "https://proxy.example");
        assert_eq!(pi.validation_issues(), [] as [String; 0]);
    }

    #[test]
    /// What: The per-scan token limit defaults to Unlimited, round-trips through the shipped
    /// example, and keeps the default when an older file omits the key.
    fn parse_settings_pi_scan_max_tokens_per_scan_defaults_to_unlimited() {
        let path = Path::new("settings.conf");
        assert_eq!(Settings::default().pi_scan.max_tokens_per_scan, 0);

        let mut legacy = Settings::default();
        parse_settings(
            "pi_scan_background_token_cap_24h = 500000
",
            path,
            &mut legacy,
        );
        assert_eq!(legacy.pi_scan.max_tokens_per_scan, 0);

        let shipped = include_str!("../../../config/settings.conf");
        assert!(shipped.contains("pi_scan_max_tokens_per_scan = 0\n"));
        let mut parsed = Settings::default();
        parsed.pi_scan.max_tokens_per_scan = 7;
        parse_settings(shipped, path, &mut parsed);
        assert_eq!(parsed.pi_scan.max_tokens_per_scan, 0);

        let mut limited = Settings::default();
        parse_settings("pi_scan_max_tokens_per_scan = 250000\n", path, &mut limited);
        assert_eq!(limited.pi_scan.max_tokens_per_scan, 250_000);
        parse_settings("pi_scan_max_tokens_per_scan = bogus\n", path, &mut limited);
        assert_eq!(limited.pi_scan.max_tokens_per_scan, 250_000);
    }

    #[test]
    /// What: Verify `network_ip_preference` parses known values and its alias.
    ///
    /// Inputs:
    /// - Settings content with valid values, the `ip_preference` alias, and an invalid value.
    ///
    /// Output:
    /// - Valid values apply; an invalid value keeps the previous policy.
    ///
    /// Details:
    /// - The default is `system`, which keeps reqwest's own resolver.
    fn parse_settings_network_ip_preference() {
        use crate::util::network::IpPreference;
        let path = Path::new("settings.conf");
        let mut settings = Settings::default();
        assert_eq!(settings.network_ip_preference, IpPreference::System);

        parse_settings("network_ip_preference = prefer_ipv6\n", path, &mut settings);
        assert_eq!(settings.network_ip_preference, IpPreference::PreferIpv6);

        parse_settings("ip_preference = IPv4_Only\n", path, &mut settings);
        assert_eq!(settings.network_ip_preference, IpPreference::Ipv4Only);

        parse_settings("network_ip_preference = ipv7\n", path, &mut settings);
        assert_eq!(settings.network_ip_preference, IpPreference::Ipv4Only);
    }
}
