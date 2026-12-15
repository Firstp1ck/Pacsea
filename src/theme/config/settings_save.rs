use std::fs;

use crate::theme::config::skeletons::SETTINGS_SKELETON_CONTENT;
use crate::theme::paths::resolve_settings_config_path;

/// What: Persist the user-selected sort mode into `settings.conf` (or legacy `pacsea.conf`).
///
/// Inputs:
/// - `sm`: Sort mode chosen in the UI, expressed as `crate::state::SortMode`.
///
/// Output:
/// - None.
///
/// Details:
/// - Ensures the target file exists by seeding from the skeleton when missing.
/// - Replaces existing `sort_mode`/`results_sort` entries while preserving comments.
pub fn save_sort_mode(sm: crate::state::SortMode) {
    let path = resolve_settings_config_path()
        .or_else(|| crate::theme::paths::default_config_file_path("settings.conf"));
    let Some(p) = path else {
        return;
    };

    // Ensure directory exists
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }

    // If file doesn't exist or is empty, initialize with skeleton
    let meta = std::fs::metadata(&p).ok();
    let file_exists = meta.is_some();
    let file_empty = meta.is_none_or(|m| m.len() == 0);

    let mut lines: Vec<String> = if file_exists && !file_empty {
        // File exists and has content - read it
        fs::read_to_string(&p)
            .map(|content| content.lines().map(ToString::to_string).collect())
            .unwrap_or_default()
    } else {
        // File doesn't exist or is empty - start with skeleton
        SETTINGS_SKELETON_CONTENT
            .lines()
            .map(ToString::to_string)
            .collect()
    };
    let mut replaced = false;
    for line in &mut lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        if let Some(eq) = trimmed.find('=') {
            let (kraw, _) = trimmed.split_at(eq);
            let key = kraw.trim().to_lowercase().replace(['.', '-', ' '], "_");
            if key == "sort_mode" || key == "results_sort" {
                *line = format!("sort_mode = {}", sm.as_config_key());
                replaced = true;
            }
        }
    }
    if !replaced {
        if let Some(dir) = p.parent() {
            let _ = fs::create_dir_all(dir);
        }
        lines.push(format!("sort_mode = {}", sm.as_config_key()));
    }
    let new_content = if lines.is_empty() {
        format!("sort_mode = {}\n", sm.as_config_key())
    } else {
        lines.join("\n")
    };
    let _ = fs::write(p, new_content);
}

/// What: Persist a single boolean toggle within `settings.conf` while preserving unrelated content.
///
/// Inputs:
/// - `primary_key`: Primary key name to update (lowercase, underscore-separated recommended).
/// - `aliases`: Optional aliases that should map to the same setting (legacy compatibility).
/// - `value`: Boolean flag to serialize as `true` or `false`.
///
/// Output:
/// - None.
///
/// Details:
/// - Creates the configuration file from the skeleton when it is missing or empty.
/// - Rewrites existing entries (including aliases) in place; otherwise appends the primary key.
/// - When an alias is encountered, it is replaced with the primary key to migrate configs forward.
fn save_boolean_key_with_aliases(primary_key: &str, aliases: &[&str], value: bool) {
    let path = resolve_settings_config_path()
        .or_else(|| crate::theme::paths::default_config_file_path("settings.conf"));
    let Some(p) = path else {
        return;
    };

    // Ensure directory exists
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }

    // If file doesn't exist or is empty, initialize with skeleton
    let meta = std::fs::metadata(&p).ok();
    let file_exists = meta.is_some();
    let file_empty = meta.is_none_or(|m| m.len() == 0);

    let mut lines: Vec<String> = if file_exists && !file_empty {
        // File exists and has content - read it
        fs::read_to_string(&p)
            .map(|content| content.lines().map(ToString::to_string).collect())
            .unwrap_or_default()
    } else {
        // File doesn't exist or is empty - start with skeleton
        SETTINGS_SKELETON_CONTENT
            .lines()
            .map(ToString::to_string)
            .collect()
    };
    let bool_text = if value { "true" } else { "false" };
    let primary_norm = primary_key
        .trim()
        .to_lowercase()
        .replace(['.', '-', ' '], "_");
    let alias_norms: Vec<String> = aliases
        .iter()
        .map(|k| k.trim().to_lowercase().replace(['.', '-', ' '], "_"))
        .collect();
    let mut replaced = false;
    for line in &mut lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        if let Some(eq) = trimmed.find('=') {
            let (kraw, _) = trimmed.split_at(eq);
            let key = kraw.trim().to_lowercase().replace(['.', '-', ' '], "_");
            if key == primary_norm || alias_norms.iter().any(|alias| alias == &key) {
                *line = format!("{primary_key} = {bool_text}");
                replaced = true;
            }
        }
    }
    if !replaced {
        if let Some(dir) = p.parent() {
            let _ = fs::create_dir_all(dir);
        }
        lines.push(format!("{primary_key} = {bool_text}"));
    }
    let new_content = if lines.is_empty() {
        format!("{primary_key} = {bool_text}\n")
    } else {
        lines.join("\n")
    };
    let _ = fs::write(p, new_content);
}

/// What: Persist a single boolean toggle within `settings.conf` while preserving unrelated content.
///
/// Inputs:
/// - `key_norm`: Normalized (lowercase, underscore-separated) key name to update.
/// - `value`: Boolean flag to serialize as `true` or `false`.
///
/// Output:
/// - None.
///
/// Details:
/// - Convenience wrapper that delegates to `save_boolean_key_with_aliases` without aliases.
fn save_boolean_key(key_norm: &str, value: bool) {
    save_boolean_key_with_aliases(key_norm, &[], value);
}

/// What: Persist a string-valued setting inside `settings.conf` without disturbing other keys.
///
/// Inputs:
/// - `key_norm`: Normalized key to update.
/// - `value`: String payload that should be written verbatim after trimming handled by the caller.
///
/// Output:
/// - None.
///
/// Details:
/// - Bootstraps the configuration file from the skeleton if necessary.
/// - Updates the existing key in place or appends a new line when absent.
fn save_string_key(key_norm: &str, value: &str) {
    let path = resolve_settings_config_path()
        .or_else(|| crate::theme::paths::default_config_file_path("settings.conf"));
    let Some(p) = path else {
        return;
    };

    // Ensure directory exists
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }

    // If file doesn't exist or is empty, initialize with skeleton
    let meta = std::fs::metadata(&p).ok();
    let file_exists = meta.is_some();
    let file_empty = meta.is_none_or(|m| m.len() == 0);

    let mut lines: Vec<String> = if file_exists && !file_empty {
        // File exists and has content - read it
        fs::read_to_string(&p)
            .map(|content| content.lines().map(ToString::to_string).collect())
            .unwrap_or_default()
    } else {
        // File doesn't exist or is empty - start with skeleton
        SETTINGS_SKELETON_CONTENT
            .lines()
            .map(ToString::to_string)
            .collect()
    };
    let mut replaced = false;
    for line in &mut lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        if let Some(eq) = trimmed.find('=') {
            let (kraw, _) = trimmed.split_at(eq);
            let key = kraw.trim().to_lowercase().replace(['.', '-', ' '], "_");
            if key == key_norm {
                *line = format!("{key_norm} = {value}");
                replaced = true;
            }
        }
    }
    if !replaced {
        if let Some(dir) = p.parent() {
            let _ = fs::create_dir_all(dir);
        }
        lines.push(format!("{key_norm} = {value}"));
    }
    let new_content = if lines.is_empty() {
        format!("{key_norm} = {value}\n")
    } else {
        lines.join("\n")
    };
    let _ = fs::write(p, new_content);
}

/// What: Persist the visibility flag for the Search history pane.
///
/// Inputs:
/// - `value`: Whether the Search history pane should be shown on startup.
///
/// Output:
/// - None.
///
/// Details:
/// - Writes to the canonical `show_search_history_pane` key while migrating legacy
///   `show_recent_pane` entries.
pub fn save_show_recent_pane(value: bool) {
    save_boolean_key_with_aliases("show_search_history_pane", &["show_recent_pane"], value);
}
/// What: Persist the visibility flag for the Install pane.
///
/// Inputs:
/// - `value`: Whether the Install pane should be shown on startup.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("show_install_pane", value)`.
pub fn save_show_install_pane(value: bool) {
    save_boolean_key("show_install_pane", value);
}
/// What: Persist the visibility flag for the keybinds footer.
///
/// Inputs:
/// - `value`: Whether the footer should be rendered.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("show_keybinds_footer", value)`.
pub fn save_show_keybinds_footer(value: bool) {
    save_boolean_key("show_keybinds_footer", value);
}

/// What: Persist the comma-separated list of preferred mirror countries.
///
/// Inputs:
/// - `value`: Country list string (already normalized by caller).
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_string_key("selected_countries", ...)`.
pub fn save_selected_countries(value: &str) {
    save_string_key("selected_countries", value);
}
/// What: Persist the numeric limit on ranked mirrors.
///
/// Inputs:
/// - `value`: Mirror count to record.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_string_key("mirror_count", value)` after converting to text.
pub fn save_mirror_count(value: u16) {
    save_string_key("mirror_count", &value.to_string());
}

/// Accepted spellings of the mirror-country setting besides `selected_countries`.
const SELECTED_COUNTRIES_ALIASES: &[&str] = &["countries", "country"];
/// Accepted spellings of the mirror-count setting besides `mirror_count`.
const MIRROR_COUNT_ALIASES: &[&str] = &["mirrors"];
/// Largest mirror count the settings normalizer keeps.
const MAX_MIRROR_COUNT: u16 = 200;

/// What: Normalize and validate a mirror-country list before it is persisted.
///
/// Inputs:
/// - `countries`: Comma-separated country names (known names, custom entries or `Worldwide`).
///
/// Output:
/// - `Ok("A, B")` in the same form the settings normalizer produces, or an actionable error.
///
/// Details:
/// - Names are not checked against any catalog, so custom countries survive unchanged.
/// - Control characters, `#` and `//` are rejected: the settings parser would treat the
///   latter as an inline comment and silently drop part of the list.
fn normalize_mirror_countries(countries: &str) -> Result<String, String> {
    if countries.chars().any(char::is_control)
        || countries.contains('#')
        || countries.contains("//")
    {
        return Err(
            "the country list contains a line break, '#' or '//', which settings.conf cannot store"
                .to_string(),
        );
    }
    let joined = countries
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    if joined.is_empty() {
        return Err("the country list is empty".to_string());
    }
    Ok(joined)
}

/// What: Persist the mirror countries and mirror count together in one atomic write.
///
/// Inputs:
/// - `countries`: Comma-separated country list used by the successful mirror refresh.
/// - `count`: Mirror count used by that refresh (1..=200).
///
/// Output:
/// - `Ok(normalized_countries)` once both values are on disk, or an actionable error naming
///   what failed; on error neither value was changed.
///
/// Details:
/// - Both keys commit through one same-directory atomic rename, so the file never holds a new
///   country list with an old count or the reverse.
/// - Existing alias lines (`countries`, `country`, `mirrors`) keep their spelling and inline
///   comments; other comments and keys are untouched.
///
/// # Errors
/// - Returns `Err` for an empty or unstorable country list, a count outside 1..=200, a
///   concurrent edit of `settings.conf`, or any read/write failure.
pub fn save_mirror_defaults(countries: &str, count: u16) -> Result<String, String> {
    if !(1..=MAX_MIRROR_COUNT).contains(&count) {
        return Err(format!(
            "mirror count {count} must be between 1 and {MAX_MIRROR_COUNT}"
        ));
    }
    let countries = normalize_mirror_countries(countries)?;
    let count_text = count.to_string();
    crate::theme::config::patch::patch_settings_keys_atomic_preserving_aliases(
        &[
            crate::theme::config::patch::AliasedSettingsPatch {
                key: "selected_countries",
                aliases: SELECTED_COUNTRIES_ALIASES,
                value: &countries,
            },
            crate::theme::config::patch::AliasedSettingsPatch {
                key: "mirror_count",
                aliases: MIRROR_COUNT_ALIASES,
                value: &count_text,
            },
        ],
        false,
    )
    .map(|_| countries)
    .map_err(|error| error.to_string())
}

/// Persist start mode (package/news).
pub fn save_app_start_mode(start_in_news: bool) {
    let v = if start_in_news { "news" } else { "package" };
    save_string_key("app_start_mode", v);
}

/// Persist whether to show Arch news items.
pub fn save_news_filter_show_arch_news(value: bool) {
    save_boolean_key("news_filter_show_arch_news", value);
}

/// Persist whether to show security advisories.
pub fn save_news_filter_show_advisories(value: bool) {
    save_boolean_key("news_filter_show_advisories", value);
}

/// Persist whether to show installed package updates in the News view.
pub fn save_news_filter_show_pkg_updates(value: bool) {
    save_boolean_key("news_filter_show_pkg_updates", value);
}

/// Persist whether to show AUR package updates in the News view.
pub fn save_news_filter_show_aur_updates(value: bool) {
    save_boolean_key("news_filter_show_aur_updates", value);
}

/// Persist whether to show AUR comments in the News view.
pub fn save_news_filter_show_aur_comments(value: bool) {
    save_boolean_key("news_filter_show_aur_comments", value);
}

/// Persist whether to restrict advisories to installed packages.
pub fn save_news_filter_installed_only(value: bool) {
    save_boolean_key("news_filter_installed_only", value);
}

/// Persist whether news filters are collapsed behind the Filters button.
pub fn save_news_filters_collapsed(value: bool) {
    save_boolean_key("news_filters_collapsed", value);
}

/// Persist the maximum age of news items (None = all).
pub fn save_news_max_age_days(value: Option<u32>) {
    let v = value.map_or_else(|| "all".to_string(), |d| d.to_string());
    save_string_key("news_max_age_days", &v);
}

/// Persist whether startup news popup setup has been completed.
pub fn save_startup_news_configured(value: bool) {
    save_boolean_key("startup_news_configured", value);
}

/// Persist whether to show Arch news in startup news popup.
pub fn save_startup_news_show_arch_news(value: bool) {
    save_boolean_key("startup_news_show_arch_news", value);
}

/// Persist whether to show security advisories in startup news popup.
pub fn save_startup_news_show_advisories(value: bool) {
    save_boolean_key("startup_news_show_advisories", value);
}

/// Persist whether to show AUR updates in startup news popup.
pub fn save_startup_news_show_aur_updates(value: bool) {
    save_boolean_key("startup_news_show_aur_updates", value);
}

/// Persist whether to show AUR comments in startup news popup.
pub fn save_startup_news_show_aur_comments(value: bool) {
    save_boolean_key("startup_news_show_aur_comments", value);
}

/// Persist whether to show official package updates in startup news popup.
pub fn save_startup_news_show_pkg_updates(value: bool) {
    save_boolean_key("startup_news_show_pkg_updates", value);
}

/// Persist the maximum age of news items for startup news popup (None = all).
pub fn save_startup_news_max_age_days(value: Option<u32>) {
    let v = value.map_or_else(|| "all".to_string(), |d| d.to_string());
    save_string_key("startup_news_max_age_days", &v);
}

/// What: Persist the `VirusTotal` API key used for scanning packages.
///
/// Inputs:
/// - `value`: API key string supplied by the user.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_string_key("virustotal_api_key", ...)`.
pub fn save_virustotal_api_key(value: &str) {
    save_string_key("virustotal_api_key", value);
}

/// What: Persist the `ClamAV` scan toggle.
///
/// Inputs:
/// - `value`: Whether `ClamAV` scans should run by default.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("scan_do_clamav", value)`.
pub fn save_scan_do_clamav(value: bool) {
    save_boolean_key("scan_do_clamav", value);
}
/// What: Persist the Trivy scan toggle.
///
/// Inputs:
/// - `value`: Whether Trivy scans should run by default.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("scan_do_trivy", value)`.
pub fn save_scan_do_trivy(value: bool) {
    save_boolean_key("scan_do_trivy", value);
}
/// What: Persist the Semgrep scan toggle.
///
/// Inputs:
/// - `value`: Whether Semgrep scans should run by default.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("scan_do_semgrep", value)`.
pub fn save_scan_do_semgrep(value: bool) {
    save_boolean_key("scan_do_semgrep", value);
}
/// What: Persist the `ShellCheck` scan toggle.
///
/// Inputs:
/// - `value`: Whether `ShellCheck` scans should run by default.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("scan_do_shellcheck", value)`.
pub fn save_scan_do_shellcheck(value: bool) {
    save_boolean_key("scan_do_shellcheck", value);
}
/// What: Persist the `VirusTotal` scan toggle.
///
/// Inputs:
/// - `value`: Whether `VirusTotal` scans should run by default.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("scan_do_virustotal", value)`.
pub fn save_scan_do_virustotal(value: bool) {
    save_boolean_key("scan_do_virustotal", value);
}
/// What: Persist the custom scan toggle.
///
/// Inputs:
/// - `value`: Whether user-defined custom scans should run by default.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("scan_do_custom", value)`.
pub fn save_scan_do_custom(value: bool) {
    save_boolean_key("scan_do_custom", value);
}

/// What: Persist the Sleuth scan toggle.
///
/// Inputs:
/// - `value`: Whether Sleuth scans should run by default.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("scan_do_sleuth", value)`.
pub fn save_scan_do_sleuth(value: bool) {
    save_boolean_key("scan_do_sleuth", value);
}

/// What: Persist the fuzzy search toggle.
///
/// Inputs:
/// - `value`: Whether fuzzy search should be enabled.
///
/// Output:
/// - None.
///
/// Details:
/// - Delegates to `save_boolean_key("fuzzy_search", value)`.
pub fn save_fuzzy_search(value: bool) {
    save_boolean_key("fuzzy_search", value);
}

/// What: Persist `results_filter_show_<canonical>` for a dynamic repo filter id from `repos.conf`.
///
/// Inputs:
/// - `canonical_id`: Normalized filter token (`a-z`, `0-9`, `_` only).
/// - `value`: Whether matching packages should appear in Results.
///
/// Output:
/// - None.
///
/// Details:
/// - No-op when `canonical_id` is empty or contains characters outside the safe token alphabet.
/// - Writes the full key name `results_filter_show_<canonical_id>` into `settings.conf`.
pub fn save_results_filter_show_canonical(canonical_id: &str, value: bool) {
    let trimmed = canonical_id.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return;
    }
    let key = format!("results_filter_show_{trimmed}");
    save_boolean_key_with_aliases(&key, &[], value);
}
