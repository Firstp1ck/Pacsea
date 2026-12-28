#[cfg(test)]
#[allow(clippy::items_after_test_module, clippy::module_inception)]
mod tests {
    use crate::theme::config::settings_ensure::{
        ensure_settings_keys_present, ensure_theme_keys_present,
    };
    use crate::theme::config::settings_save::{
        save_selected_countries, save_show_recent_pane, save_sort_mode,
    };
    use crate::theme::config::skeletons::{SETTINGS_SKELETON_CONTENT, THEME_SKELETON_CONTENT};
    use crate::theme::config::theme_loader::try_load_theme_with_diagnostics;
    use crate::theme::parsing::canonical_for_key;

    #[test]
    /// What: Exercise the theme loader on both valid and invalid theme files.
    ///
    /// Inputs:
    /// - Minimal theme file containing required canonical keys.
    /// - Second file with an unknown key and missing requirements.
    ///
    /// Output:
    /// - Successful load for the valid file and descriptive error messages for the invalid one.
    ///
    /// Details:
    /// - Uses temporary directories to avoid touching user configuration and cleans them up afterwards.
    fn config_try_load_theme_success_and_errors() {
        use std::fs;
        use std::io::Write;
        use std::path::PathBuf;
        // Minimal valid theme with required canonical keys
        let mut dir: PathBuf = std::env::temp_dir();
        dir.push(format!(
            "pacsea_test_theme_cfg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&dir);
        let mut p = dir.clone();
        p.push("theme.conf");
        let content = "base=#000000\nmantle=#000000\ncrust=#000000\nsurface1=#000000\nsurface2=#000000\noverlay1=#000000\noverlay2=#000000\ntext=#000000\nsubtext0=#000000\nsubtext1=#000000\nsapphire=#000000\nmauve=#000000\ngreen=#000000\nyellow=#000000\nred=#000000\nlavender=#000000\n";
        fs::write(&p, content).expect("Failed to write test theme file");
        let t = try_load_theme_with_diagnostics(&p).expect("valid theme");
        let _ = t.base; // use

        // Error case: unknown key + missing required
        let mut pe = dir.clone();
        pe.push("bad.conf");
        let mut f = fs::File::create(&pe).expect("Failed to create test theme file");
        writeln!(f, "unknown_key = #fff").expect("Failed to write to test theme file");
        let err = try_load_theme_with_diagnostics(&pe)
            .expect_err("Expected error for invalid theme file");
        assert!(err.contains("Unknown key"));
        assert!(err.contains("Missing required keys"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    /// What: Verify `ensure_theme_keys_present` appends skeleton defaults for incomplete theme files.
    ///
    /// Inputs:
    /// - Temporary `HOME` with `theme.conf` containing only one color key.
    ///
    /// Output:
    /// - After ensure, `try_load_theme_with_diagnostics` succeeds (all required keys present).
    ///
    /// Details:
    /// - Uses the same path resolution as the real app (`~/.config/pacsea/theme.conf`).
    fn ensure_theme_keys_present_fills_missing_from_skeleton() {
        use std::fs;

        let _guard = crate::theme::test_mutex()
            .lock()
            .expect("Test mutex poisoned");
        let env_guard = SettingsEnvGuard::new();
        let theme_path = env_guard.cfg_dir.join("theme.conf");
        fs::write(&theme_path, "base = #111111\n").expect("write partial theme");

        ensure_theme_keys_present();
        try_load_theme_with_diagnostics(&theme_path).expect("theme should load after ensure");
        drop(env_guard);
    }

    #[test]
    /// What: Validate theme skeleton configuration completeness and parsing.
    ///
    /// Inputs:
    /// - Theme skeleton content and theme loader function.
    ///
    /// Output:
    /// - Confirms skeleton contains all 16 required theme keys and can be parsed successfully.
    ///
    /// Details:
    /// - Verifies that the skeleton includes all canonical theme keys mapped from preferred names.
    /// - Ensures the skeleton can be loaded without errors.
    /// - Tests that a generated skeleton file contains all required keys.
    fn config_theme_skeleton_completeness() {
        use std::collections::HashSet;
        use std::fs;

        // Test 1: Verify all required theme keys are present in skeleton config
        let skeleton_content = THEME_SKELETON_CONTENT;
        let skeleton_keys: HashSet<String> = skeleton_content
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                    return None;
                }
                trimmed.find('=').map(|eq_pos| {
                    let key = trimmed[..eq_pos]
                        .trim()
                        .to_lowercase()
                        .replace(['.', '-', ' '], "_");
                    // Map to canonical key if possible
                    let canon = canonical_for_key(&key).unwrap_or(&key);
                    canon.to_string()
                })
            })
            .collect();

        // All 16 required canonical theme keys
        let required_keys: HashSet<&str> = [
            "base", "mantle", "crust", "surface1", "surface2", "overlay1", "overlay2", "text",
            "subtext0", "subtext1", "sapphire", "mauve", "green", "yellow", "red", "lavender",
        ]
        .into_iter()
        .collect();

        for key in &required_keys {
            assert!(
                skeleton_keys.contains(*key),
                "Missing required key '{key}' in theme skeleton config"
            );
        }

        // Test 2: Verify skeleton can be parsed successfully
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "pacsea_test_theme_skeleton_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&dir);
        let theme_path = dir.join("theme.conf");
        fs::write(&theme_path, skeleton_content).expect("Failed to write test theme skeleton file");

        let theme_result = try_load_theme_with_diagnostics(&theme_path);
        assert!(
            theme_result.is_ok(),
            "Theme skeleton should parse successfully: {:?}",
            theme_result.err()
        );
        let theme = theme_result.expect("Failed to parse theme skeleton in test");
        // Verify all fields are set (they should be non-zero colors)
        let _ = (
            theme.base,
            theme.mantle,
            theme.crust,
            theme.surface1,
            theme.surface2,
            theme.overlay1,
            theme.overlay2,
            theme.text,
            theme.subtext0,
            theme.subtext1,
            theme.sapphire,
            theme.mauve,
            theme.green,
            theme.yellow,
            theme.red,
            theme.lavender,
        );

        // Test 3: Verify generated skeleton file contains all required keys
        let generated_content =
            fs::read_to_string(&theme_path).expect("Failed to read generated theme file");
        let generated_keys: HashSet<String> = generated_content
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                    return None;
                }
                trimmed.find('=').map(|eq_pos| {
                    let key = trimmed[..eq_pos]
                        .trim()
                        .to_lowercase()
                        .replace(['.', '-', ' '], "_");
                    // Map to canonical key if possible
                    let canon = canonical_for_key(&key).unwrap_or(&key);
                    canon.to_string()
                })
            })
            .collect();

        for key in &required_keys {
            assert!(
                generated_keys.contains(*key),
                "Missing required key '{key}' in generated theme skeleton file"
            );
        }

        // Cleanup
        let _ = fs::remove_dir_all(&dir);
    }

    /// What: Verify the `repos.conf` skeleton matches the shipped `config/repos.conf` template.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - None.
    ///
    /// Details:
    /// - Guards an accidentally emptied `REPOS_SKELETON_CONTENT` / broken `include_str!` path.
    #[test]
    fn repos_skeleton_embeds_disabled_repo_recipes() {
        use crate::theme::config::skeletons::REPOS_SKELETON_CONTENT;
        assert!(
            REPOS_SKELETON_CONTENT.contains("[[repo]]"),
            "repos skeleton should include [[repo]] entries"
        );
        assert!(
            REPOS_SKELETON_CONTENT.contains("enabled = false"),
            "repos skeleton should ship rows disabled by default"
        );
        assert!(
            REPOS_SKELETON_CONTENT.contains("chaotic-aur"),
            "repos skeleton should include chaotic-aur"
        );
        assert!(
            REPOS_SKELETON_CONTENT.contains("Pacsea"),
            "repos skeleton should identify itself"
        );
    }

    /// What: Extract keys from config file content.
    ///
    /// Inputs:
    /// - Config file content as string.
    ///
    /// Output:
    /// - `HashSet` of normalized key names extracted from the config.
    ///
    /// Details:
    /// - Skips empty lines, comments, and lines without '='.
    /// - Normalizes keys by lowercasing and replacing special characters with underscores.
    fn extract_config_keys(content: &str) -> std::collections::HashSet<String> {
        content
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                    return None;
                }
                trimmed.find('=').map(|eq_pos| {
                    trimmed[..eq_pos]
                        .trim()
                        .to_lowercase()
                        .replace(['.', '-', ' '], "_")
                })
            })
            .map(|key| {
                if key == "show_recent_pane" {
                    "show_search_history_pane".to_string()
                } else {
                    key
                }
            })
            .collect()
    }

    /// What: Get all expected Settings keys.
    ///
    /// Inputs: None
    ///
    /// Output:
    /// - `HashSet` of expected Settings key names.
    ///
    /// Details:
    /// - Returns the list of all expected Settings keys (excluding keymap which is in keybinds.conf).
    fn get_expected_settings_keys() -> std::collections::HashSet<&'static str> {
        [
            "layout_left_pct",
            "layout_center_pct",
            "layout_right_pct",
            "main_pane_order",
            "vertical_min_results",
            "vertical_max_results",
            "vertical_min_middle",
            "vertical_max_middle",
            "vertical_min_package_info",
            "app_dry_run_default",
            "sort_mode",
            "clipboard_suffix",
            "show_search_history_pane",
            "show_install_pane",
            "show_keybinds_footer",
            "selected_countries",
            "mirror_count",
            "virustotal_api_key",
            "scan_do_clamav",
            "scan_do_trivy",
            "scan_do_semgrep",
            "scan_do_shellcheck",
            "scan_do_virustotal",
            "scan_do_custom",
            "scan_do_sleuth",
            "pkgbuild_shellcheck_exclude",
            "pkgbuild_checks_show_raw_output",
            "news_read_symbol",
            "news_unread_symbol",
            "preferred_terminal",
            "privilege_tool",
            "network_ip_preference",
        ]
        .into_iter()
        .collect()
    }

    /// What: Verify that all expected keys are present in the extracted keys.
    ///
    /// Inputs:
    /// - Extracted keys from config and expected keys set.
    ///
    /// Output: None (panics on failure)
    ///
    /// Details:
    /// - Asserts that all expected keys are present in the extracted keys.
    fn assert_all_keys_present(
        extracted_keys: &std::collections::HashSet<String>,
        expected_keys: &std::collections::HashSet<&str>,
        context: &str,
    ) {
        for key in expected_keys {
            assert!(
                extracted_keys.contains(*key),
                "Missing key '{key}' in {context}"
            );
        }
    }

    /// What: Verify scan toggles and PKGBUILD static-check settings match defaults.
    ///
    /// Inputs:
    /// - `loaded`: Settings after loading from config.
    /// - `defaults`: Baseline `Settings::default()`.
    ///
    /// Output:
    /// - None (panics with field-specific message on mismatch).
    ///
    /// Details:
    /// - Extracted from `assert_settings_match_defaults` to keep cognitive complexity within lint limits.
    fn assert_scan_and_pkgbuild_settings_match_defaults(
        loaded: &crate::theme::types::Settings,
        defaults: &crate::theme::types::Settings,
    ) {
        assert_eq!(
            loaded.scan_do_clamav, defaults.scan_do_clamav,
            "scan_do_clamav should match default"
        );
        assert_eq!(
            loaded.scan_do_trivy, defaults.scan_do_trivy,
            "scan_do_trivy should match default"
        );
        assert_eq!(
            loaded.scan_do_semgrep, defaults.scan_do_semgrep,
            "scan_do_semgrep should match default"
        );
        assert_eq!(
            loaded.scan_do_shellcheck, defaults.scan_do_shellcheck,
            "scan_do_shellcheck should match default"
        );
        assert_eq!(
            loaded.scan_do_virustotal, defaults.scan_do_virustotal,
            "scan_do_virustotal should match default"
        );
        assert_eq!(
            loaded.scan_do_custom, defaults.scan_do_custom,
            "scan_do_custom should match default"
        );
        assert_eq!(
            loaded.scan_do_sleuth, defaults.scan_do_sleuth,
            "scan_do_sleuth should match default"
        );
        assert_eq!(
            loaded.pkgbuild_shellcheck_exclude, defaults.pkgbuild_shellcheck_exclude,
            "pkgbuild_shellcheck_exclude should match default"
        );
        assert_eq!(
            loaded.pkgbuild_checks_show_raw_output, defaults.pkgbuild_checks_show_raw_output,
            "pkgbuild_checks_show_raw_output should match default"
        );
    }

    /// What: Verify that loaded settings match default settings.
    ///
    /// Inputs:
    /// - Loaded settings and default settings.
    ///
    /// Output: None (panics on failure)
    ///
    /// Details:
    /// - Compares all fields of loaded settings against defaults.
    fn assert_settings_match_defaults(
        loaded: &crate::theme::types::Settings,
        defaults: &crate::theme::types::Settings,
    ) {
        assert_eq!(
            loaded.layout_left_pct, defaults.layout_left_pct,
            "layout_left_pct should match default"
        );
        assert_eq!(
            loaded.layout_center_pct, defaults.layout_center_pct,
            "layout_center_pct should match default"
        );
        assert_eq!(
            loaded.layout_right_pct, defaults.layout_right_pct,
            "layout_right_pct should match default"
        );
        assert_eq!(
            loaded.main_pane_order, defaults.main_pane_order,
            "main_pane_order should match default"
        );
        assert_eq!(
            loaded.vertical_min_results, defaults.vertical_min_results,
            "vertical_min_results should match default"
        );
        assert_eq!(
            loaded.vertical_max_results, defaults.vertical_max_results,
            "vertical_max_results should match default"
        );
        assert_eq!(
            loaded.vertical_min_middle, defaults.vertical_min_middle,
            "vertical_min_middle should match default"
        );
        assert_eq!(
            loaded.vertical_max_middle, defaults.vertical_max_middle,
            "vertical_max_middle should match default"
        );
        assert_eq!(
            loaded.vertical_min_package_info, defaults.vertical_min_package_info,
            "vertical_min_package_info should match default"
        );
        assert_eq!(
            loaded.app_dry_run_default, defaults.app_dry_run_default,
            "app_dry_run_default should match default"
        );
        assert_eq!(
            loaded.sort_mode.as_config_key(),
            defaults.sort_mode.as_config_key(),
            "sort_mode should match default"
        );
        assert_eq!(
            loaded.clipboard_suffix, defaults.clipboard_suffix,
            "clipboard_suffix should match default"
        );
        assert_eq!(
            loaded.show_recent_pane, defaults.show_recent_pane,
            "show_recent_pane should match default"
        );
        assert_eq!(
            loaded.show_install_pane, defaults.show_install_pane,
            "show_install_pane should match default"
        );
        assert_eq!(
            loaded.show_keybinds_footer, defaults.show_keybinds_footer,
            "show_keybinds_footer should match default"
        );
        assert_eq!(
            loaded.selected_countries, defaults.selected_countries,
            "selected_countries should match default"
        );
        assert_eq!(
            loaded.mirror_count, defaults.mirror_count,
            "mirror_count should match default"
        );
        assert_eq!(
            loaded.virustotal_api_key, defaults.virustotal_api_key,
            "virustotal_api_key should match default"
        );
        assert_scan_and_pkgbuild_settings_match_defaults(loaded, defaults);
        assert_eq!(
            loaded.news_read_symbol, defaults.news_read_symbol,
            "news_read_symbol should match default"
        );
        assert_eq!(
            loaded.news_unread_symbol, defaults.news_unread_symbol,
            "news_unread_symbol should match default"
        );
        assert_eq!(
            loaded.preferred_terminal, defaults.preferred_terminal,
            "preferred_terminal should match default"
        );
        assert_eq!(
            loaded.privilege_mode, defaults.privilege_mode,
            "privilege_mode should match default"
        );
        assert_eq!(
            loaded.network_ip_preference, defaults.network_ip_preference,
            "network_ip_preference should match default"
        );
    }

    /// What: Verify that config content contains a key-value pair (with flexible spacing).
    ///
    /// Inputs:
    /// - Config content and key-value pair to check.
    ///
    /// Output: None (panics on failure)
    ///
    /// Details:
    /// - Checks for both "key = value" and "key=value" formats.
    fn assert_config_contains(content: &str, key: &str, value: &str, test_context: &str) {
        assert!(
            content.contains(&format!("{key} = {value}"))
                || content.contains(&format!("{key}={value}")),
            "{test_context} should persist {key}"
        );
    }

    /// What: Manage temporary HOME/XDG overrides and cleanup for settings tests.
    ///
    /// Inputs: None
    ///
    /// Output:
    /// - Guard object with paths for isolated settings tests.
    ///
    /// Details:
    /// - Restores `HOME` and `XDG_CONFIG_HOME` and removes the temp tree on drop.
    struct SettingsEnvGuard {
        base: std::path::PathBuf,
        cfg_dir: std::path::PathBuf,
        orig_home: Option<std::ffi::OsString>,
        orig_xdg: Option<std::ffi::OsString>,
        /// Home-resolution flag restored on drop.
        orig_home_config: bool,
        /// Explicitly displaced config root restored on drop.
        original_override: Option<std::path::PathBuf>,
    }

    impl SettingsEnvGuard {
        /// What: Create an isolated settings environment using a temporary HOME.
        ///
        /// Inputs: None
        ///
        /// Output:
        /// - Initialized `SettingsEnvGuard` with generated temp directories.
        ///
        /// Details:
        /// - Removes `XDG_CONFIG_HOME` so resolution follows HOME-based paths in tests.
        fn new() -> Self {
            use std::fs;

            let orig_home = std::env::var_os("HOME");
            let orig_xdg = std::env::var_os("XDG_CONFIG_HOME");
            let base = std::env::temp_dir().join(format!(
                "pacsea_test_config_params_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("System time is before UNIX epoch")
                    .as_nanos()
            ));
            let cfg_dir = base.join(".config").join("pacsea");
            let _ = fs::create_dir_all(&cfg_dir);
            let orig_home_config = crate::theme::home_config_enabled();
            let original_override = crate::theme::config_dir_override();
            crate::theme::set_config_dir_override(None);
            unsafe {
                std::env::set_var("HOME", base.display().to_string());
                std::env::remove_var("XDG_CONFIG_HOME");
            }
            crate::theme::set_home_config_enabled(true);

            Self {
                base,
                cfg_dir,
                orig_home,
                orig_xdg,
                orig_home_config,
                original_override,
            }
        }
    }

    impl Drop for SettingsEnvGuard {
        fn drop(&mut self) {
            crate::theme::set_config_dir_override(self.original_override.take());
            crate::theme::set_home_config_enabled(self.orig_home_config);
            unsafe {
                if let Some(v) = self.orig_home.as_ref() {
                    std::env::set_var("HOME", v);
                } else {
                    std::env::remove_var("HOME");
                }
                if let Some(v) = self.orig_xdg.as_ref() {
                    std::env::set_var("XDG_CONFIG_HOME", v);
                } else {
                    std::env::remove_var("XDG_CONFIG_HOME");
                }
            }
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    /// What: Test that skeleton config contains all expected keys.
    ///
    /// Inputs:
    /// - Expected keys set.
    ///
    /// Output: None (panics on failure)
    ///
    /// Details:
    /// - Verifies that the skeleton configuration contains all required settings keys.
    fn test_skeleton_contains_all_keys(expected_keys: &std::collections::HashSet<&str>) {
        let skeleton_keys = extract_config_keys(SETTINGS_SKELETON_CONTENT);
        assert_all_keys_present(&skeleton_keys, expected_keys, "skeleton config");
    }

    /// What: Test that missing config file is generated with skeleton.
    ///
    /// Inputs:
    /// - Settings path and expected keys.
    ///
    /// Output: None (panics on failure)
    ///
    /// Details:
    /// - Verifies that calling `ensure_settings_keys_present` creates a config file with all required keys.
    fn test_missing_config_generation(
        settings_path: &std::path::Path,
        expected_keys: &std::collections::HashSet<&str>,
    ) {
        use std::fs;
        assert!(
            !settings_path.exists(),
            "Settings file should not exist initially"
        );

        let default_prefs = crate::theme::types::Settings::default();
        ensure_settings_keys_present(&default_prefs);

        assert!(settings_path.exists(), "Settings file should be created");
        let generated_content =
            fs::read_to_string(settings_path).expect("Failed to read generated settings file");
        assert!(
            !generated_content.is_empty(),
            "Generated config file should not be empty"
        );

        let generated_keys = extract_config_keys(&generated_content);
        assert_all_keys_present(&generated_keys, expected_keys, "generated config file");
    }

    /// What: Test that missing keys are added to config with defaults.
    ///
    /// Inputs:
    /// - Settings path and expected keys.
    ///
    /// Output: None (panics on failure)
    ///
    /// Details:
    /// - Creates a minimal config and verifies that `ensure_settings_keys_present` adds missing keys while preserving existing ones.
    fn test_missing_keys_added(
        settings_path: &std::path::Path,
        expected_keys: &std::collections::HashSet<&str>,
    ) {
        use std::fs;
        fs::write(
            settings_path,
            "# Minimal config\nsort_mode = aur_popularity\n",
        )
        .expect("Failed to write test settings file");

        let modified_prefs = crate::theme::types::Settings {
            sort_mode: crate::state::SortMode::AurPopularityThenOfficial,
            ..crate::theme::types::Settings::default()
        };
        ensure_settings_keys_present(&modified_prefs);

        let updated_content =
            fs::read_to_string(settings_path).expect("Failed to read updated settings file");
        let updated_keys = extract_config_keys(&updated_content);
        assert_all_keys_present(
            &updated_keys,
            expected_keys,
            "after ensure_settings_keys_present",
        );

        assert!(
            updated_content.contains("sort_mode = aur_popularity")
                || updated_content.contains("sort_mode=aur_popularity"),
            "sort_mode should be preserved in config"
        );
    }

    /// What: Test that custom parameters can be loaded from config file.
    ///
    /// Inputs:
    /// - Settings path.
    ///
    /// Output: None (panics on failure)
    ///
    /// Details:
    /// - Writes a config file with custom values and verifies all values are loaded correctly.
    fn test_load_custom_parameters(settings_path: &std::path::Path) {
        use std::fs;
        fs::write(
            settings_path,
            "layout_left_pct = 25\n\
             layout_center_pct = 50\n\
             layout_right_pct = 25\n\
             app_dry_run_default = true\n\
             sort_mode = alphabetical\n\
             clipboard_suffix = Custom suffix\n\
             show_search_history_pane = false\n\
             show_install_pane = false\n\
             show_keybinds_footer = false\n\
             selected_countries = Germany, France\n\
             mirror_count = 30\n\
             virustotal_api_key = test_api_key\n\
             scan_do_clamav = false\n\
             scan_do_trivy = false\n\
             scan_do_semgrep = false\n\
             scan_do_shellcheck = false\n\
             scan_do_virustotal = false\n\
             scan_do_custom = false\n\
             scan_do_sleuth = false\n\
             news_read_symbol = READ\n\
             news_unread_symbol = UNREAD\n\
             preferred_terminal = alacritty\n",
        )
        .expect("Failed to write test settings file with custom values");

        let loaded_custom = crate::theme::settings::settings();
        assert_eq!(loaded_custom.layout_left_pct, 25);
        assert_eq!(loaded_custom.layout_center_pct, 50);
        assert_eq!(loaded_custom.layout_right_pct, 25);
        assert!(loaded_custom.app_dry_run_default);
        assert_eq!(loaded_custom.sort_mode.as_config_key(), "alphabetical");
        assert_eq!(loaded_custom.clipboard_suffix, "Custom suffix");
        assert!(!loaded_custom.show_recent_pane);
        assert!(!loaded_custom.show_install_pane);
        assert!(!loaded_custom.show_keybinds_footer);
        assert_eq!(loaded_custom.selected_countries, "Germany, France");
        assert_eq!(loaded_custom.mirror_count, 30);
        assert_eq!(loaded_custom.virustotal_api_key, "test_api_key");
        assert!(!loaded_custom.scan_do_clamav);
        assert!(!loaded_custom.scan_do_trivy);
        assert!(!loaded_custom.scan_do_semgrep);
        assert!(!loaded_custom.scan_do_shellcheck);
        assert!(!loaded_custom.scan_do_virustotal);
        assert!(!loaded_custom.scan_do_custom);
        assert!(!loaded_custom.scan_do_sleuth);
        assert_eq!(loaded_custom.news_read_symbol, "READ");
        assert_eq!(loaded_custom.news_unread_symbol, "UNREAD");
        assert_eq!(loaded_custom.preferred_terminal, "alacritty");
    }

    /// What: Test that save functions persist values correctly.
    ///
    /// Inputs:
    /// - Settings path.
    ///
    /// Output: None (panics on failure)
    ///
    /// Details:
    /// - Tests that save functions correctly persist values to the config file and can be reloaded.
    fn test_save_functions_persist(settings_path: &std::path::Path) {
        use std::fs;
        save_sort_mode(crate::state::SortMode::BestMatches);
        let saved_content =
            fs::read_to_string(settings_path).expect("Failed to read saved settings file");
        assert_config_contains(
            &saved_content,
            "sort_mode",
            "best_matches",
            "save_sort_mode",
        );

        save_show_recent_pane(true);
        let saved_content2 = fs::read_to_string(settings_path)
            .expect("Failed to read saved settings file (second read)");
        assert_config_contains(
            &saved_content2,
            "show_search_history_pane",
            "true",
            "save_show_recent_pane",
        );

        save_selected_countries("Switzerland, Austria");
        let saved_content3 = fs::read_to_string(settings_path)
            .expect("Failed to read saved settings file (third read)");
        assert_config_contains(
            &saved_content3,
            "selected_countries",
            "Switzerland, Austria",
            "save_selected_countries",
        );

        let reloaded = crate::theme::settings::settings();
        assert_eq!(reloaded.sort_mode.as_config_key(), "best_matches");
        assert!(reloaded.show_recent_pane);
        assert_eq!(reloaded.selected_countries, "Switzerland, Austria");
    }

    /// What: Ensure legacy `show_recent_pane` config key remains supported.
    ///
    /// Inputs:
    /// - `settings_path`: Path to the settings configuration file.
    ///
    /// Output:
    /// - None (panics on failure).
    ///
    /// Details:
    /// - Writes a config using the legacy key and verifies it loads into `show_recent_pane`.
    fn test_load_legacy_recent_key(settings_path: &std::path::Path) {
        use std::fs;
        fs::write(
            settings_path,
            "show_recent_pane = false\nshow_install_pane = true\nshow_keybinds_footer = true\n",
        )
        .expect("Failed to write test settings file with legacy recent key");

        let loaded = crate::theme::settings::settings();
        assert!(!loaded.show_recent_pane);
        assert!(loaded.show_install_pane);
        assert!(loaded.show_keybinds_footer);
    }

    #[test]
    /// What: Validate settings configuration scaffolding, persistence, and regeneration paths.
    ///
    /// Inputs:
    /// - Skeleton config content, temporary config directory, and helper functions for ensuring/saving settings.
    ///
    /// Output:
    /// - Confirms skeleton covers all expected keys, missing files regenerate, settings persist, and defaults apply when keys are absent.
    ///
    /// Details:
    /// - Manipulates `HOME`/`XDG_CONFIG_HOME` to isolate test data and cleans up generated files on completion.
    fn config_settings_comprehensive_parameter_check() {
        use std::fs;

        let _guard = crate::theme::test_mutex()
            .lock()
            .expect("Test mutex poisoned");
        let env_guard = SettingsEnvGuard::new();

        let expected_keys = get_expected_settings_keys();
        let settings_path = env_guard.cfg_dir.join("settings.conf");

        // Test 1: Verify all Settings fields are present in skeleton config
        test_skeleton_contains_all_keys(&expected_keys);

        // Test 2: Missing config file is correctly generated with skeleton
        test_missing_config_generation(&settings_path, &expected_keys);

        // Test 3: All parameters are loaded with defaults when missing
        fs::remove_file(&settings_path).expect("Failed to remove test settings file");
        let loaded_settings = crate::theme::settings();
        let default_settings = crate::theme::types::Settings::default();
        assert_settings_match_defaults(&loaded_settings, &default_settings);

        // Test 4: Missing keys are added to config with defaults
        test_missing_keys_added(&settings_path, &expected_keys);

        // Test 5: Parameters can be loaded from config file
        test_load_custom_parameters(&settings_path);

        // Test 6: Legacy key for search history pane is still parsed
        test_load_legacy_recent_key(&settings_path);

        // Test 7: Save functions persist values correctly
        test_save_functions_persist(&settings_path);

        // Test 8: Main vertical order and semantic height limits parse and normalize
        test_main_pane_layout_keys(&settings_path);

        // Explicit drop keeps cleanup before this test returns, while still panic-safe.
        drop(env_guard);
    }

    /// What: Verify `main_pane_order` and vertical height keys load from disk.
    ///
    /// Inputs:
    /// - `settings_path`: Path to the temporary `settings.conf`.
    ///
    /// Output:
    /// - None (panics on failure).
    ///
    /// Details:
    /// - Uses alias keys `vertical_min_search` / `vertical_min_details`; checks normalization
    ///   forces `vertical_max_results >= vertical_min_results`.
    fn test_main_pane_layout_keys(settings_path: &std::path::Path) {
        use std::fs;
        fs::write(
            settings_path,
            "main_pane_order = package_info, search, results\n\
             vertical_min_results = 4\n\
             vertical_max_results = 2\n\
             vertical_min_search = 5\n\
             vertical_max_middle = 6\n\
             vertical_min_details = 2\n",
        )
        .expect("Failed to write main pane layout test settings");

        let loaded = crate::theme::settings();
        assert_eq!(
            loaded.main_pane_order,
            [
                crate::state::MainVerticalPane::PackageInfo,
                crate::state::MainVerticalPane::Middle,
                crate::state::MainVerticalPane::Results,
            ]
        );
        assert_eq!(loaded.vertical_min_results, 4);
        assert_eq!(
            loaded.vertical_max_results, 4,
            "max below min should normalize up"
        );
        assert_eq!(loaded.vertical_min_middle, 5);
        assert_eq!(loaded.vertical_max_middle, 6);
        assert_eq!(loaded.vertical_min_package_info, 2);
    }

    /// What: The generated settings skeleton ships the per-scan token limit as Unlimited.
    #[test]
    fn settings_skeleton_ships_unlimited_per_scan_token_limit() {
        assert!(SETTINGS_SKELETON_CONTENT.contains("\npi_scan_max_tokens_per_scan = 0\n"));
    }

    #[test]
    fn settings_save_preserves_file_on_invalid_utf8() {
        use crate::theme::config::settings_save::save_show_install_pane;
        use std::fs;

        let _guard = crate::theme::test_mutex()
            .lock()
            .expect("Test mutex poisoned");
        let _ = crate::theme::take_settings_save_error_notice();
        let env_guard = SettingsEnvGuard::new();
        let settings_path = env_guard.cfg_dir.join("settings.conf");
        let original = b"preferred_terminal = kitty\nsort_mode = best_matches\n# \xff\xfe\n";
        fs::write(&settings_path, original).expect("write invalid utf-8 settings.conf");

        save_sort_mode(crate::state::SortMode::RepoThenName);
        assert_eq!(
            fs::read(&settings_path).expect("read after save_sort_mode"),
            original,
            "save_sort_mode must not overwrite an invalid UTF-8 settings.conf"
        );
        let notice = crate::theme::take_settings_save_error_notice()
            .expect("save_sort_mode failure must surface a user notice");
        assert!(
            notice.contains("file unchanged"),
            "unexpected notice: {notice}"
        );
        assert!(
            notice.len() <= 76,
            "toast notice must fit in an 80-column terminal: {notice}"
        );

        save_show_install_pane(false);
        assert_eq!(
            fs::read(&settings_path).expect("read after save_show_install_pane"),
            original,
            "save_boolean_key_with_aliases must not overwrite an invalid UTF-8 settings.conf"
        );
        assert!(
            crate::theme::take_settings_save_error_notice().is_some(),
            "save_show_install_pane failure must surface a user notice"
        );

        save_selected_countries("Germany");
        assert_eq!(
            fs::read(&settings_path).expect("read after save_selected_countries"),
            original,
            "save_string_key must not overwrite an invalid UTF-8 settings.conf"
        );
        assert!(
            crate::theme::take_settings_save_error_notice().is_some(),
            "save_selected_countries failure must surface a user notice"
        );
        drop(env_guard);
    }

    #[cfg(unix)]
    #[test]
    fn settings_save_preserves_file_on_permission_error() {
        use crate::theme::config::settings_save::save_show_install_pane;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        if nix::unistd::geteuid().is_root() {
            return;
        }
        let _guard = crate::theme::test_mutex()
            .lock()
            .expect("Test mutex poisoned");
        let _ = crate::theme::take_settings_save_error_notice();
        let env_guard = SettingsEnvGuard::new();
        let settings_path = env_guard.cfg_dir.join("settings.conf");
        let original = b"preferred_terminal = kitty\nsort_mode = best_matches\n";
        fs::write(&settings_path, original).expect("write settings.conf");
        fs::set_permissions(&settings_path, fs::Permissions::from_mode(0o200))
            .expect("set write-only mode");

        save_sort_mode(crate::state::SortMode::RepoThenName);
        save_show_install_pane(false);
        save_selected_countries("Germany");

        fs::set_permissions(&settings_path, fs::Permissions::from_mode(0o600))
            .expect("restore readable mode");
        assert_eq!(
            fs::read(&settings_path).expect("read settings.conf"),
            original,
            "settings_save helpers must not overwrite an unreadable settings.conf"
        );
        let notice = crate::theme::take_settings_save_error_notice()
            .expect("permission error must surface a user notice");
        assert!(
            notice.contains("file unchanged"),
            "unexpected notice: {notice}"
        );
        drop(env_guard);
    }

    #[test]
    fn settings_save_creates_missing_file_from_skeleton() {
        use std::fs;

        let _guard = crate::theme::test_mutex()
            .lock()
            .expect("Test mutex poisoned");
        let env_guard = SettingsEnvGuard::new();
        let settings_path = env_guard.cfg_dir.join("settings.conf");
        assert!(!settings_path.exists());

        save_sort_mode(crate::state::SortMode::RepoThenName);

        let content = fs::read_to_string(&settings_path).expect("missing settings.conf created");
        assert!(content.contains("Pacsea settings"));
        assert_config_contains(&content, "sort_mode", "alphabetical", "missing file save");
        drop(env_guard);
    }

    #[cfg(unix)]
    #[test]
    fn settings_save_preserves_symlink() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let _guard = crate::theme::test_mutex()
            .lock()
            .expect("Test mutex poisoned");
        let env_guard = SettingsEnvGuard::new();
        let real_path = env_guard.base.join("dotfiles_settings.conf");
        let settings_path = env_guard.cfg_dir.join("settings.conf");
        fs::write(
            &real_path,
            "preferred_terminal = kitty\nsort_mode = best_matches\n",
        )
        .expect("write real settings.conf");
        symlink(&real_path, &settings_path).expect("create settings.conf symlink");

        save_sort_mode(crate::state::SortMode::RepoThenName);

        let link_meta = fs::symlink_metadata(&settings_path).expect("symlink metadata");
        assert!(
            link_meta.file_type().is_symlink(),
            "settings.conf symlink must remain a symlink after save"
        );
        let content = fs::read_to_string(&real_path).expect("read symlink target");
        assert!(content.contains("preferred_terminal = kitty"));
        assert_config_contains(&content, "sort_mode", "alphabetical", "symlinked save");
        drop(env_guard);
    }

    #[cfg(unix)]
    #[test]
    fn settings_save_preserves_read_only_file() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        if nix::unistd::geteuid().is_root() {
            return;
        }
        let _guard = crate::theme::test_mutex()
            .lock()
            .expect("Test mutex poisoned");
        let _ = crate::theme::take_settings_save_error_notice();
        let env_guard = SettingsEnvGuard::new();
        let settings_path = env_guard.cfg_dir.join("settings.conf");
        let original = "preferred_terminal = kitty\nsort_mode = best_matches\n";
        fs::write(&settings_path, original).expect("write settings.conf");
        fs::set_permissions(&settings_path, fs::Permissions::from_mode(0o400)).expect("chmod 0400");

        save_sort_mode(crate::state::SortMode::RepoThenName);

        let mode = fs::metadata(&settings_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o400, "read-only settings.conf mode must stay 0o400");
        assert_eq!(
            fs::read_to_string(&settings_path).expect("read settings.conf"),
            original,
            "read-only settings.conf must not be replaced"
        );
        let notice = crate::theme::take_settings_save_error_notice()
            .expect("read-only failure must emit user notice");
        assert!(
            notice.contains("file unchanged"),
            "unexpected notice: {notice}"
        );
        fs::set_permissions(&settings_path, fs::Permissions::from_mode(0o600))
            .expect("restore writable mode");
        drop(env_guard);
    }

    #[cfg(unix)]
    #[test]
    fn settings_save_reports_actual_outcome_on_post_rename_sync_failure() {
        use std::fs;

        let _guard = crate::theme::test_mutex()
            .lock()
            .expect("Test mutex poisoned");
        let _ = crate::theme::take_settings_save_error_notice();
        let env_guard = SettingsEnvGuard::new();
        let settings_path = env_guard.cfg_dir.join("settings.conf");
        let original = "preferred_terminal = kitty\nsort_mode = best_matches\n";
        fs::write(&settings_path, original).expect("write settings.conf");

        crate::theme::fail_next_parent_directory_sync_after_rename();
        save_sort_mode(crate::state::SortMode::RepoThenName);

        let notice = crate::theme::take_settings_save_error_notice()
            .expect("post-rename sync failure must emit user notice");
        assert!(
            notice.contains("prior file restored"),
            "notice should lead with actual rollback outcome: {notice}"
        );
        assert!(
            notice.len() <= 76,
            "rollback toast must fit within 80 columns without clipping: {notice}"
        );
        assert_eq!(
            fs::read_to_string(&settings_path).expect("restored settings.conf"),
            original
        );
        drop(env_guard);
    }
}
